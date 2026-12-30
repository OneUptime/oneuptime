//! A service's recent changes, as OneUptime weighs them (Node's `AI/SRE/RecentChangesContext`,
//! the part a production review reads): the change events recorded for some services, the
//! events of one deploy folded into one change, and whether each of the first few made its
//! service measurably worse ([`crate::change_impact`]).
//!
//! Ported so far: what a production review reads of a repository's deploys
//! ([`crate::production_review::repository_profile`]). How a change stands to an
//! investigation's subject, and the investigation's section of changes, are not.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::join_all;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::change_impact::{
    assess_change_impact, ChangeImpact, ChangeWindowStats, NewExceptionType,
};

/// How long on either side of a change its service's telemetry is compared
/// (`IMPACT_WINDOW_MINUTES`).
pub const IMPACT_WINDOW_MINUTES: i64 = 30;

/// How long before a change an exception type first seen in its version still counts as one
/// it brought (`NEW_EXCEPTION_LEAD_MINUTES`).
pub const NEW_EXCEPTION_LEAD_MINUTES: i64 = 10;

/// How long the impact checks of one read may take, all together (`IMPACT_CHECK_BUDGET_IN_MS`).
pub const IMPACT_CHECK_BUDGET: Duration = Duration::from_millis(20_000);

/// The events of one deploy recorded within this long of its first are one change
/// (`CHANGE_GROUP_WINDOW_MINUTES`).
pub const CHANGE_GROUP_WINDOW_MINUTES: i64 = 10;

/// The most changes whose telemetry is checked (`MAX_CHECKED_CHANGES`).
pub const MAX_CHECKED_CHANGES: usize = 4;

/// The most changes listed in one summary (`MAX_LISTED_CHANGES`).
pub const MAX_LISTED_CHANGES: usize = 8;

/// The most change events read (`MAX_CHANGES_READ`).
pub const MAX_CHANGES_READ: u32 = 200;

/// A failed step of a change (`ChangeEventStatus.Failed`).
pub(crate) const FAILED: &str = "failed";

/// Where each field of a change event may be found in its attributes, best first
/// (`CHANGE_EVENT_FIELD_KEYS`, and `ChangeEventAttribute` for OneUptime's own).
pub(crate) const VERSION_KEYS: &[&str] = &["service.version", "version", "release", "app.version"];
pub(crate) const COMMIT_SHA_KEYS: &[&str] = &[
    "vcs.ref.head.revision",
    "vcs.repository.ref.revision",
    "git.commit.sha",
    "git.sha",
    "commit.sha",
    "commit_sha",
    "commitSha",
    "commit",
    "sha",
];
const STATUS_KEYS: &[&str] = &["oneuptime.change.status"];
/// The version a change replaced (`CHANGE_EVENT_FIELD_KEYS.previousVersion`).
const PREVIOUS_VERSION_KEYS: &[&str] = &[
    "oneuptime.change.previous_version",
    "previous_version",
    "previousVersion",
];
/// Where a change was made (`CHANGE_EVENT_FIELD_KEYS.environment`).
const ENVIRONMENT_KEYS: &[&str] = &[
    "deployment.environment.name",
    "deployment.environment",
    "environment",
    "env",
];
/// Where a change came from (`ChangeEventAttribute.Source`).
pub(crate) const SOURCE_KEYS: &[&str] = &["oneuptime.change.source"];
/// The repository a change was built from (`CHANGE_EVENT_FIELD_KEYS.repositoryUrl`).
pub(crate) const REPOSITORY_URL_KEYS: &[&str] = &[
    "vcs.repository.url.full",
    "repository.url",
    "repository_url",
    "repositoryUrl",
    "repository",
    "repo",
];
const KUBERNETES_CLUSTER_ID_KEYS: &[&str] = &["oneuptime.kubernetes.cluster.id"];
const KUBERNETES_CLUSTER_NAME_KEYS: &[&str] = &["k8s.cluster.name"];
const KUBERNETES_NAMESPACE_KEYS: &[&str] = &["k8s.namespace.name"];
const KUBERNETES_DEPLOYMENT_KEYS: &[&str] = &["k8s.deployment.name"];
const KUBERNETES_REPLICASET_KEYS: &[&str] = &["k8s.replicaset.name"];
const PREVIOUS_REPLICASET_KEYS: &[&str] = &["oneuptime.change.previous_replicaset"];
const BRANCH_KEYS: &[&str] = &["vcs.ref.head.name", "vcs.repository.ref.name", "branch"];
const PULL_REQUEST_KEYS: &[&str] = &[
    "vcs.change.id",
    "vcs.repository.change.id",
    "pull_request",
    "pullRequest",
    "pr",
];
const COMMAND_KEYS: &[&str] = &["oneuptime.command"];
const CLOUD_ACCOUNT_ID_KEYS: &[&str] = &["cloud.account.id"];
const CLOUD_REGION_KEYS: &[&str] = &["cloud.region"];
const CLOUD_RESOURCE_ID_KEYS: &[&str] = &["cloud.resource_id"];
const CLOUD_OPERATION_KEYS: &[&str] = &["oneuptime.cloud.operation"];
const CLOUD_ACTOR_KEYS: &[&str] = &["oneuptime.cloud.actor"];
const APP_PLATFORM_APP_KEYS: &[&str] = &["oneuptime.app_platform.app"];
const APP_PLATFORM_REVISION_KEYS: &[&str] = &["oneuptime.app_platform.revision"];
const PREVIOUS_REVISION_KEYS: &[&str] = &["oneuptime.change.previous_revision"];
/// The incident or alert a change was made to fix.
const INCIDENT_ID_KEYS: &[&str] = &["oneuptime.incident.id"];
const ALERT_ID_KEYS: &[&str] = &["oneuptime.alert.id"];
/// The host, container host or other resource it was made to.
const RESOURCE_ID_KEYS: &[&str] = &["oneuptime.resource.id"];

/// What a change event's attributes say, of what grouping and weighing a change read
/// (`ChangeEventFields`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeFields {
    pub source: Option<String>,
    pub version: Option<String>,
    pub previous_version: Option<String>,
    pub environment: Option<String>,
    pub commit_sha: Option<String>,
    pub branch: Option<String>,
    pub pull_request: Option<String>,
    pub status: Option<String>,
    pub kubernetes_cluster_id: Option<String>,
    pub kubernetes_cluster_name: Option<String>,
    pub kubernetes_namespace: Option<String>,
    pub kubernetes_deployment: Option<String>,
    pub kubernetes_replica_set: Option<String>,
    pub previous_replica_set: Option<String>,
    pub command: Option<String>,
    pub cloud_account_id: Option<String>,
    pub cloud_region: Option<String>,
    pub cloud_resource_id: Option<String>,
    pub cloud_operation: Option<String>,
    pub cloud_actor: Option<String>,
    pub app_platform_app: Option<String>,
    pub app_platform_revision: Option<String>,
    pub previous_revision: Option<String>,
    pub repository_url: Option<String>,
    pub incident_id: Option<String>,
    pub alert_id: Option<String>,
    pub resource_id: Option<String>,
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// The value of the first of `keys` the attributes hold one for (`firstValue`): a text,
/// trimmed, or a finite number as text.
pub(crate) fn first_value(attributes: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match attributes.get(*key)? {
        Value::String(text) => Some(js_trim(text))
            .filter(|text| !text.is_empty())
            .map(ToString::to_string),
        Value::Number(number) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .map(|_| number.to_string()),
        _ => None,
    })
}

impl ChangeFields {
    /// The fields `attributes` hold, each from the first key that has a value
    /// (`readChangeEventFields`).
    pub fn read(attributes: &Map<String, Value>) -> Self {
        let read = |keys: &[&str]| first_value(attributes, keys);
        Self {
            source: read(SOURCE_KEYS),
            version: read(VERSION_KEYS),
            previous_version: read(PREVIOUS_VERSION_KEYS),
            environment: read(ENVIRONMENT_KEYS),
            commit_sha: read(COMMIT_SHA_KEYS),
            branch: read(BRANCH_KEYS),
            pull_request: read(PULL_REQUEST_KEYS),
            status: read(STATUS_KEYS),
            kubernetes_cluster_id: read(KUBERNETES_CLUSTER_ID_KEYS),
            kubernetes_cluster_name: read(KUBERNETES_CLUSTER_NAME_KEYS),
            kubernetes_namespace: read(KUBERNETES_NAMESPACE_KEYS),
            kubernetes_deployment: read(KUBERNETES_DEPLOYMENT_KEYS),
            kubernetes_replica_set: read(KUBERNETES_REPLICASET_KEYS),
            previous_replica_set: read(PREVIOUS_REPLICASET_KEYS),
            command: read(COMMAND_KEYS),
            cloud_account_id: read(CLOUD_ACCOUNT_ID_KEYS),
            cloud_region: read(CLOUD_REGION_KEYS),
            cloud_resource_id: read(CLOUD_RESOURCE_ID_KEYS),
            cloud_operation: read(CLOUD_OPERATION_KEYS),
            cloud_actor: read(CLOUD_ACTOR_KEYS),
            app_platform_app: read(APP_PLATFORM_APP_KEYS),
            app_platform_revision: read(APP_PLATFORM_REVISION_KEYS),
            previous_revision: read(PREVIOUS_REVISION_KEYS),
            repository_url: read(REPOSITORY_URL_KEYS),
            incident_id: read(INCIDENT_ID_KEYS),
            alert_id: read(ALERT_ID_KEYS),
            resource_id: read(RESOURCE_ID_KEYS),
        }
    }

    /// Fills each field it lacks from `other`.
    fn fill_from(&mut self, other: &Self) {
        let fill = |mine: &mut Option<String>, theirs: &Option<String>| {
            if mine.is_none() {
                mine.clone_from(theirs);
            }
        };
        fill(&mut self.source, &other.source);
        fill(&mut self.version, &other.version);
        fill(&mut self.previous_version, &other.previous_version);
        fill(&mut self.environment, &other.environment);
        fill(&mut self.commit_sha, &other.commit_sha);
        fill(&mut self.branch, &other.branch);
        fill(&mut self.pull_request, &other.pull_request);
        fill(&mut self.status, &other.status);
        fill(
            &mut self.kubernetes_cluster_id,
            &other.kubernetes_cluster_id,
        );
        fill(
            &mut self.kubernetes_cluster_name,
            &other.kubernetes_cluster_name,
        );
        fill(&mut self.kubernetes_namespace, &other.kubernetes_namespace);
        fill(
            &mut self.kubernetes_deployment,
            &other.kubernetes_deployment,
        );
        fill(
            &mut self.kubernetes_replica_set,
            &other.kubernetes_replica_set,
        );
        fill(&mut self.previous_replica_set, &other.previous_replica_set);
        fill(&mut self.command, &other.command);
        fill(&mut self.cloud_account_id, &other.cloud_account_id);
        fill(&mut self.cloud_region, &other.cloud_region);
        fill(&mut self.cloud_resource_id, &other.cloud_resource_id);
        fill(&mut self.cloud_operation, &other.cloud_operation);
        fill(&mut self.cloud_actor, &other.cloud_actor);
        fill(&mut self.app_platform_app, &other.app_platform_app);
        fill(
            &mut self.app_platform_revision,
            &other.app_platform_revision,
        );
        fill(&mut self.previous_revision, &other.previous_revision);
        fill(&mut self.repository_url, &other.repository_url);
        fill(&mut self.incident_id, &other.incident_id);
        fill(&mut self.alert_id, &other.alert_id);
        fill(&mut self.resource_id, &other.resource_id);
    }
}

/// First 7 characters of a 12..=64 hex commit SHA, otherwise as written (`shortCommitSha`).
pub fn short_commit_sha(sha: &str) -> &str {
    let trimmed = sha.trim();
    if (12..=64).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        &trimmed[..7]
    } else {
        trimmed
    }
}

/// How a change event's source is named to a reader (`describeChangeEventSource`).
pub fn describe_change_event_source(source: &str) -> &str {
    match source {
        "api" => "the change-events API",
        "service-version" => "a new service.version in telemetry",
        "kubernetes" => "a new Kubernetes ReplicaSet",
        "app-platform" => "a new revision on an app platform",
        "oneuptime-ai" => "a fix OneUptime AI ran",
        "runbook" => "a runbook OneUptime ran",
        "cloud" => "the cloud account's activity log",
        "cloud-health" => "the cloud provider's health events",
        "openstack" => "the OpenStack cloud's own notifications",
        "github" => "a GitHub webhook",
        other => other,
    }
}

/// The facts of a change in one line (`describeChangeEventFields`).
pub fn describe_change_event_fields(fields: &ChangeFields) -> String {
    let mut parts: Vec<String> = Vec::new();
    match (
        fields.previous_version.as_deref(),
        fields.version.as_deref(),
    ) {
        (Some(prev), Some(version)) => parts.push(format!("{prev} \u{2192} {version}")),
        (None, Some(version)) => parts.push(format!("version {version}")),
        _ => {}
    }
    if let Some(deployment) = fields.kubernetes_deployment.as_deref() {
        let ns = fields
            .kubernetes_namespace
            .as_deref()
            .map(|ns| format!("{ns}/"))
            .unwrap_or_default();
        parts.push(format!("deployment {ns}{deployment}"));
    }
    if let Some(app) = fields.app_platform_app.as_deref() {
        parts.push(format!("app {app}"));
    }
    match (
        fields.previous_revision.as_deref(),
        fields.app_platform_revision.as_deref(),
    ) {
        (Some(prev), Some(rev)) => parts.push(format!("revision {prev} \u{2192} {rev}")),
        (None, Some(rev)) => parts.push(format!("revision {rev}")),
        _ => {}
    }
    match (
        fields.previous_replica_set.as_deref(),
        fields.kubernetes_replica_set.as_deref(),
    ) {
        (Some(prev), Some(rs)) => parts.push(format!("ReplicaSet {prev} \u{2192} {rs}")),
        (None, Some(rs)) => parts.push(format!("ReplicaSet {rs}")),
        _ => {}
    }
    if let Some(sha) = fields.commit_sha.as_deref() {
        parts.push(format!("commit {}", short_commit_sha(sha)));
    }
    if let Some(pr) = fields.pull_request.as_deref() {
        parts.push(format!("PR {pr}"));
    }
    if let Some(branch) = fields.branch.as_deref() {
        parts.push(format!("branch {branch}"));
    }
    if let Some(env) = fields.environment.as_deref() {
        parts.push(env.to_string());
    }
    if let Some(command) = fields.command.as_deref() {
        parts.push(format!("command: {command}"));
    }
    if let Some(op) = fields.cloud_operation.as_deref() {
        match fields.cloud_actor.as_deref() {
            Some(actor) => parts.push(format!("{op} by {actor}")),
            None => parts.push(op.to_string()),
        }
    }
    if let Some(resource) = fields.cloud_resource_id.as_deref() {
        parts.push(format!("on {resource}"));
    }
    if let Some(account) = fields.cloud_account_id.as_deref() {
        match fields.cloud_region.as_deref() {
            Some(region) => parts.push(format!("account {account}, {region}")),
            None => parts.push(format!("account {account}")),
        }
    }
    if let Some(status) = fields.status.as_deref() {
        parts.push(status.to_string());
    }
    if let Some(source) = fields.source.as_deref() {
        parts.push(format!(
            "recorded from {}",
            describe_change_event_source(source)
        ));
    }
    parts.join(", ")
}

/// What a change's impact check found, in one sentence (`RecentChangesContext.describeImpact`).
pub fn describe_impact(change: &RecentChange) -> String {
    let Some(impact) = &change.impact else {
        let reason = change
            .not_checked
            .map(NotChecked::describe)
            .unwrap_or_else(|| "only the first changes are checked".to_string());
        return format!("Not checked: {reason}.");
    };
    match impact.verdict {
        crate::change_impact::ChangeImpactVerdict::Suspect => {
            if change.fields.source.as_deref() == Some("openstack") {
                format!("Suspect because {}.", impact.reasons.join("; "))
            } else {
                format!(
                    "In the {IMPACT_WINDOW_MINUTES} minutes after it: {}.",
                    impact.reasons.join("; ")
                )
            }
        }
        crate::change_impact::ChangeImpactVerdict::NoStep => format!(
            "In the {IMPACT_WINDOW_MINUTES} minutes after it, its service's errors, latency and exceptions did not jump."
        ),
        crate::change_impact::ChangeImpactVerdict::Unknown => {
            "Too little telemetry, or too little time since it, to tell whether it hurt its service."
                .to_string()
        }
    }
}

/// One change event as it is read (`RecordedChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedChange {
    pub id: String,
    pub time: DateTime<Utc>,
    pub event_type: String,
    pub title: String,
    /// The service it is of.
    pub service_id: Option<Uuid>,
    pub fields: ChangeFields,
}

/// Why a change's telemetry was not checked (`notCheckedReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotChecked {
    /// It names no service.
    NoService,
    /// Only the first [`MAX_CHECKED_CHANGES`] changes that name a service are checked.
    TooMany,
    /// Its service's telemetry could not be read.
    Unread,
    /// Its service's telemetry took too long to read.
    TookTooLong,
}

impl NotChecked {
    /// Why, in words.
    pub fn describe(self) -> String {
        match self {
            Self::NoService => "it names no service".to_string(),
            Self::TooMany => format!(
                "only the first {MAX_CHECKED_CHANGES} changes that name a service are checked"
            ),
            Self::Unread => "its service's telemetry could not be read".to_string(),
            Self::TookTooLong => "its service's telemetry took too long to read".to_string(),
        }
    }
}

/// One change: one event, or the events of one deploy recorded together (`RecentChange`).
#[derive(Debug, Clone, PartialEq)]
pub struct RecentChange {
    /// The id of its first event.
    pub id: String,
    pub ids: Vec<String>,
    /// When its first event was recorded.
    pub time: DateTime<Utc>,
    pub event_type: String,
    pub titles: Vec<String>,
    pub service_id: Option<Uuid>,
    /// Every field its events know, the first event's first.
    pub fields: ChangeFields,
    pub impact: Option<ChangeImpact>,
    pub not_checked: Option<NotChecked>,
}

/// What makes two events the same change (`changeGroupKey`): the service they belong to, the
/// Deployment they rolled out, the cloud resource they changed, or nothing (each its own).
fn change_group_key(change: &RecordedChange) -> String {
    if let Some(service_id) = change.service_id {
        return format!("service:{service_id}");
    }
    let fields = &change.fields;
    if let Some(deployment) = &fields.kubernetes_deployment {
        let cluster = fields
            .kubernetes_cluster_id
            .as_deref()
            .or(fields.kubernetes_cluster_name.as_deref())
            .unwrap_or_default();
        let namespace = fields.kubernetes_namespace.as_deref().unwrap_or_default();
        return format!("deployment:{cluster}:{namespace}:{deployment}");
    }
    if let Some(resource) = &fields.cloud_resource_id {
        let account = fields.cloud_account_id.as_deref().unwrap_or_default();
        return format!("cloud:{account}:{resource}");
    }
    format!("event:{}", change.id)
}

/// The changes, with the events of one deploy (same service or Deployment, within
/// [`CHANGE_GROUP_WINDOW_MINUTES`] of the group's first) folded into one, oldest first
/// (`groupRecordedChanges`).
pub fn group_recorded_changes(changes: &[RecordedChange]) -> Vec<RecentChange> {
    let mut sorted: Vec<&RecordedChange> = changes.iter().collect();
    sorted.sort_by_key(|change| change.time);
    let mut groups: Vec<RecentChange> = Vec::new();
    let mut open_groups: HashMap<String, usize> = HashMap::new();
    let window = chrono::Duration::minutes(CHANGE_GROUP_WINDOW_MINUTES);
    for change in sorted {
        let key = change_group_key(change);
        let open = open_groups.get(&key).copied().filter(|index| {
            groups
                .get(*index)
                .is_some_and(|open| change.time - open.time <= window)
        });
        if let Some(open) = open.and_then(|index| groups.get_mut(index)) {
            open.ids.push(change.id.clone());
            if !change.title.is_empty() && !open.titles.contains(&change.title) {
                open.titles.push(change.title.clone());
            }
            open.fields.fill_from(&change.fields);
            // A step of it that failed is the change having failed, whichever came first.
            if change.fields.status.as_deref() == Some(FAILED) {
                open.fields.status = Some(FAILED.to_string());
            }
            continue;
        }
        open_groups.insert(key, groups.len());
        groups.push(RecentChange {
            id: change.id.clone(),
            ids: vec![change.id.clone()],
            time: change.time,
            event_type: change.event_type.clone(),
            titles: if change.title.is_empty() {
                Vec::new()
            } else {
                vec![change.title.clone()]
            },
            service_id: change.service_id,
            fields: change.fields.clone(),
            impact: None,
            not_checked: None,
        });
    }
    groups
}

/// What a change's impact is read from: its service's telemetry on either side of it, and the
/// exception types first seen in its version.
#[async_trait]
pub trait ChangeTelemetry: Send + Sync {
    /// The service's spans and exceptions over one window (`readWindowStats`).
    async fn window_stats(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<ChangeWindowStats, String>;

    /// The exception types of the service first seen in `version`, first seen between `from`
    /// and `to` (`readNewExceptionTypes`).
    async fn new_exception_types(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        version: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<NewExceptionType>, String>;
}

/// Whether one change hurt its service (`readImpact`): its service's spans and exceptions in
/// the [`IMPACT_WINDOW_MINUTES`] on either side of it, and the exception types first seen in
/// the version it shipped.
pub async fn read_impact(
    telemetry: &dyn ChangeTelemetry,
    project_id: Uuid,
    service_id: Uuid,
    time: DateTime<Utc>,
    version: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ChangeImpact, String> {
    let window = chrono::Duration::minutes(IMPACT_WINDOW_MINUTES);
    let before_start = time - window;
    let after_end = (time + window).min(now);
    let new_types = async {
        match version.filter(|version| !version.is_empty()) {
            Some(version) => {
                telemetry
                    .new_exception_types(
                        project_id,
                        service_id,
                        version,
                        time - chrono::Duration::minutes(NEW_EXCEPTION_LEAD_MINUTES),
                        after_end,
                    )
                    .await
            }
            None => Ok(Vec::new()),
        }
    };
    let (before, after, new_types) = tokio::join!(
        window_stats(telemetry, project_id, service_id, before_start, time),
        window_stats(telemetry, project_id, service_id, time, after_end),
        new_types,
    );
    Ok(assess_change_impact(
        Some(before?),
        Some(after?),
        &new_types?,
        version,
    ))
}

/// A service's telemetry over one window: none to read for a window of no time.
async fn window_stats(
    telemetry: &dyn ChangeTelemetry,
    project_id: Uuid,
    service_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<ChangeWindowStats, String> {
    if end <= start {
        return Ok(ChangeWindowStats::default());
    }
    telemetry
        .window_stats(project_id, service_id, start, end)
        .await
}

/// Checks the first [`MAX_CHECKED_CHANGES`] changes that name a service, all at once and within
/// [`IMPACT_CHECK_BUDGET`] (`checkImpact`); says why the others were not checked.
pub async fn check_impact(
    telemetry: Arc<dyn ChangeTelemetry>,
    project_id: Uuid,
    changes: &mut [RecentChange],
    now: DateTime<Utc>,
    budget: Duration,
) {
    let mut to_check: Vec<usize> = Vec::new();
    for (index, change) in changes.iter_mut().enumerate() {
        if change.service_id.is_none() {
            change.not_checked = Some(NotChecked::NoService);
        } else if to_check.len() >= MAX_CHECKED_CHANGES {
            change.not_checked = Some(NotChecked::TooMany);
        } else {
            to_check.push(index);
        }
    }
    if to_check.is_empty() {
        return;
    }
    let asked: Vec<(usize, Uuid, DateTime<Utc>, Option<String>)> = to_check
        .into_iter()
        .filter_map(|index| {
            let change = changes.get(index)?;
            Some((
                index,
                change.service_id?,
                change.time,
                change.fields.version.clone(),
            ))
        })
        .collect();
    // A check that ends after the budget is spent changes nothing.
    let deadline = tokio::time::Instant::now() + budget;
    let checks = asked.into_iter().map(|(index, service_id, time, version)| {
        let telemetry = Arc::clone(&telemetry);
        async move {
            let impact = tokio::time::timeout_at(
                deadline,
                read_impact(
                    telemetry.as_ref(),
                    project_id,
                    service_id,
                    time,
                    version.as_deref(),
                    now,
                ),
            )
            .await;
            (index, impact)
        }
    });
    for (index, impact) in join_all(checks).await {
        let Some(change) = changes.get_mut(index) else {
            continue;
        };
        match impact {
            Ok(Ok(impact)) => change.impact = Some(impact),
            Ok(Err(error)) => {
                tracing::debug!(change = %change.id, "Recent changes: could not check a change: {error}");
                change.not_checked = Some(NotChecked::Unread);
            }
            Err(_) => change.not_checked = Some(NotChecked::TookTooLong),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;
    use crate::change_impact::ChangeImpactVerdict;

    const CHECKOUT: Uuid = Uuid::from_u128(0x1111);
    const BILLING: Uuid = Uuid::from_u128(0x2222);

    /// When the changes of the tests were made: a fixed time, so a window read later still
    /// starts where the change does.
    fn declared() -> DateTime<Utc> {
        DateTime::from_timestamp(1_795_000_000, 0).unwrap_or_default()
    }

    fn recorded(minutes: i64, service_id: Option<Uuid>, title: &str) -> RecordedChange {
        RecordedChange {
            id: Uuid::new_v4().to_string(),
            time: declared() + chrono::Duration::minutes(minutes),
            event_type: "deployment".to_string(),
            title: title.to_string(),
            service_id,
            fields: ChangeFields::default(),
        }
    }

    #[test]
    fn a_change_events_fields_come_from_the_first_key_that_holds_one() {
        let attributes = json!({
                "version": " 2.3.1 ",
                "service.version": "",
                "sha": 42,
                "oneuptime.change.status": "failed",
                "k8s.deployment.name": "api",
                "k8s.namespace.name": "web",
                "oneuptime.kubernetes.cluster.id": "cluster-1",
                "cloud.resource_id": "i-123",
                "cloud.account.id": "acct",
        });
        let fields = ChangeFields::read(attributes.as_object().unwrap_or(&Map::new()));
        assert_eq!(fields.version.as_deref(), Some("2.3.1"));
        assert_eq!(fields.commit_sha.as_deref(), Some("42"));
        assert_eq!(fields.status.as_deref(), Some(FAILED));
        assert_eq!(fields.kubernetes_deployment.as_deref(), Some("api"));
        assert_eq!(fields.cloud_resource_id.as_deref(), Some("i-123"));
        assert_eq!(ChangeFields::read(&Map::new()), ChangeFields::default());
    }

    #[test]
    fn one_deploys_events_on_one_service_fold_into_one_change() {
        let mut api_event = recorded(-12, Some(CHECKOUT), "Deploy 2.3.1");
        api_event.fields.version = Some("2.3.1".to_string());
        api_event.fields.commit_sha = Some("abc".to_string());
        let mut version_event = recorded(-10, Some(CHECKOUT), "Deployed checkout 2.3.1");
        version_event.fields.version = Some("2.3.1".to_string());
        version_event.fields.status = Some(FAILED.to_string());
        let groups = group_recorded_changes(&[version_event.clone(), api_event.clone()]);
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group.id, api_event.id);
        assert_eq!(group.ids, [api_event.id.clone(), version_event.id.clone()]);
        assert_eq!(group.time, api_event.time);
        assert_eq!(group.titles, ["Deploy 2.3.1", "Deployed checkout 2.3.1"]);
        assert_eq!(group.service_id, Some(CHECKOUT));
        // The first event's fields first, the rest filled in; a failed step fails the change.
        assert_eq!(group.fields.commit_sha.as_deref(), Some("abc"));
        assert_eq!(group.fields.status.as_deref(), Some(FAILED));
    }

    #[test]
    fn events_apart_in_time_service_deployment_or_anything_are_apart() {
        assert_eq!(
            group_recorded_changes(&[
                recorded(-60, Some(CHECKOUT), ""),
                recorded(-49, Some(CHECKOUT), "")
            ])
            .len(),
            2
        );
        assert_eq!(
            group_recorded_changes(&[
                recorded(0, Some(CHECKOUT), ""),
                recorded(0, Some(BILLING), "")
            ])
            .len(),
            2
        );
        let rollout = |minutes: i64, namespace: &str| {
            let mut change = recorded(minutes, None, "");
            change.fields.kubernetes_cluster_id = Some("cluster-1".to_string());
            change.fields.kubernetes_namespace = Some(namespace.to_string());
            change.fields.kubernetes_deployment = Some("api".to_string());
            change
        };
        assert_eq!(
            group_recorded_changes(&[
                rollout(0, "web"),
                rollout(-9, "web"),
                rollout(-9, "staging")
            ])
            .len(),
            2
        );
        assert_eq!(
            group_recorded_changes(&[recorded(0, None, ""), recorded(0, None, "")]).len(),
            2
        );
    }

    /// Telemetry of the test's own: errors jump after the change on `jumps`, and a check of
    /// `stuck` never ends.
    struct Telemetry {
        jumps: Uuid,
        stuck: Option<Uuid>,
        failing: Option<Uuid>,
        reads: AtomicUsize,
    }

    #[async_trait]
    impl ChangeTelemetry for Telemetry {
        async fn window_stats(
            &self,
            _project_id: Uuid,
            service_id: Uuid,
            start: DateTime<Utc>,
            end: DateTime<Utc>,
        ) -> Result<ChangeWindowStats, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if Some(service_id) == self.stuck {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            if Some(service_id) == self.failing {
                return Err("ClickHouse is away".to_string());
            }
            let after = start >= declared();
            Ok(ChangeWindowStats {
                duration_minutes: (end - start).num_seconds() as f64 / 60.0,
                span_count: 1000,
                error_span_count: if after && service_id == self.jumps {
                    64
                } else {
                    2
                },
                p99_ms: 200.0,
                exception_count: 0,
            })
        }

        async fn new_exception_types(
            &self,
            _project_id: Uuid,
            _service_id: Uuid,
            version: &str,
            _from: DateTime<Utc>,
            _to: DateTime<Utc>,
        ) -> Result<Vec<NewExceptionType>, String> {
            Ok(if version == "with-new-types" {
                vec![NewExceptionType {
                    exception_type: "TypeError".to_string(),
                    message: String::new(),
                    occurrence_count: 5,
                    stack_trace: None,
                }]
            } else {
                Vec::new()
            })
        }
    }

    fn change_of(service_id: Option<Uuid>, version: Option<&str>) -> RecentChange {
        let mut change = group_recorded_changes(&[recorded(0, service_id, "Deploy")])
            .pop()
            .unwrap_or_else(|| RecentChange {
                id: String::new(),
                ids: Vec::new(),
                time: declared(),
                event_type: String::new(),
                titles: Vec::new(),
                service_id,
                fields: ChangeFields::default(),
                impact: None,
                not_checked: None,
            });
        change.fields.version = version.map(ToString::to_string);
        change
    }

    #[tokio::test]
    async fn the_first_changes_that_name_a_service_are_checked_the_rest_say_why_not() {
        let telemetry = Arc::new(Telemetry {
            jumps: CHECKOUT,
            stuck: None,
            failing: Some(Uuid::from_u128(0x9999)),
            reads: AtomicUsize::new(0),
        });
        let mut changes = vec![
            change_of(None, None),
            change_of(Some(CHECKOUT), None),
            change_of(Some(BILLING), Some("with-new-types")),
            change_of(Some(BILLING), None),
            change_of(Some(Uuid::from_u128(0x9999)), None),
            change_of(Some(BILLING), None),
        ];
        check_impact(
            telemetry.clone(),
            Uuid::nil(),
            &mut changes,
            Utc::now(),
            IMPACT_CHECK_BUDGET,
        )
        .await;
        let verdicts: Vec<Option<ChangeImpactVerdict>> = changes
            .iter()
            .map(|change| change.impact.as_ref().map(|impact| impact.verdict))
            .collect();
        assert_eq!(
            verdicts,
            [
                None,
                Some(ChangeImpactVerdict::Suspect),
                Some(ChangeImpactVerdict::Suspect),
                Some(ChangeImpactVerdict::NoStep),
                None,
                None
            ]
        );
        let reasons: Vec<Option<NotChecked>> =
            changes.iter().map(|change| change.not_checked).collect();
        assert_eq!(
            reasons,
            [
                Some(NotChecked::NoService),
                None,
                None,
                None,
                Some(NotChecked::Unread),
                Some(NotChecked::TooMany)
            ]
        );
        assert_eq!(
            changes[1]
                .impact
                .as_ref()
                .map(|impact| impact.reasons.clone()),
            Some(vec!["span error rate 0.2% → 6.4%".to_string()])
        );
        assert_eq!(
            NotChecked::TooMany.describe(),
            "only the first 4 changes that name a service are checked"
        );
    }

    #[tokio::test]
    async fn a_check_still_reading_when_the_budget_is_spent_is_not_checked_the_others_keep_theirs()
    {
        let stuck = Uuid::from_u128(0x7777);
        let telemetry = Arc::new(Telemetry {
            jumps: CHECKOUT,
            stuck: Some(stuck),
            failing: None,
            reads: AtomicUsize::new(0),
        });
        let mut changes = vec![
            change_of(Some(CHECKOUT), None),
            change_of(Some(stuck), None),
        ];
        check_impact(
            telemetry,
            Uuid::nil(),
            &mut changes,
            Utc::now(),
            Duration::from_millis(300),
        )
        .await;
        assert_eq!(
            changes[0].impact.as_ref().map(|impact| impact.verdict),
            Some(ChangeImpactVerdict::Suspect)
        );
        assert_eq!(changes[1].impact, None);
        assert_eq!(changes[1].not_checked, Some(NotChecked::TookTooLong));
    }
}

#[cfg(test)]
#[path = "recent_changes_tests.rs"]
mod coverage_tests;

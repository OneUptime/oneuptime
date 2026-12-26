//! What changed in a project: its deploys and other change events, new exceptions, monitors that
//! went down or up, and maintenance, in one feed
//! (`Common/Server/Utils/AI/Toolbox/RecentChangesTools.ts`), with what a change event says of
//! itself read and written as everything else that shows one does
//! (`Common/Utils/Telemetry/ChangeEventFields.ts`).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_ai::setup_actions::words::Sentence;
use ou_sandbox::js::utf16::utf16_slice;
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};

use super::args::{iso, Args, TimeRange};
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{between, moment, number, plain, text, wire_date, Page, Reader};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::shown::{figure, window as window_of};
use super::ToolOutput;

/// The attribute of the cloud account a change was made in: what tells the changes a connected
/// cloud recorded from the rest.
const CLOUD_PROVIDER: &str = "cloud.provider";
const CLOUD_ACCOUNT_ID: &str = "cloud.account.id";
const RESOURCE_ID: &str = "oneuptime.resource.id";

/// The longest title a change event's line keeps, in UTF-16 units.
const MAX_CHANGE_TITLE_LENGTH: usize = 300;

/// What a change event's attributes say of it (`readChangeEventFields`): each fact under the name
/// OneUptime writes it by, or one of the names pipelines send it by.
pub(super) struct ChangeFacts<'a>(pub(super) &'a Map<String, Value>);

impl ChangeFacts<'_> {
    /// The first of `names` with a value.
    fn first(&self, names: &[&str]) -> Option<String> {
        names.iter().find_map(|name| match self.0.get(*name)? {
            Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
            Value::Number(number) => number.as_f64().map(number_to_js_string),
            _ => None,
        })
    }

    pub(super) fn version(&self) -> Option<String> {
        self.first(&["service.version", "version", "release", "app.version"])
    }

    pub(super) fn previous_version(&self) -> Option<String> {
        self.first(&[
            "oneuptime.change.previous_version",
            "previous_version",
            "previousVersion",
        ])
    }

    pub(super) fn environment(&self) -> Option<String> {
        self.first(&[
            "deployment.environment.name",
            "deployment.environment",
            "environment",
            "env",
        ])
    }

    pub(super) fn commit(&self) -> Option<String> {
        self.first(&[
            "vcs.ref.head.revision",
            "vcs.repository.ref.revision",
            "git.commit.sha",
            "git.sha",
            "commit.sha",
            "commit_sha",
            "commitSha",
            "commit",
            "sha",
        ])
    }

    pub(super) fn branch(&self) -> Option<String> {
        self.first(&["vcs.ref.head.name", "vcs.repository.ref.name", "branch"])
    }

    /// The repository's address (`CHANGE_EVENT_FIELD_KEYS.repositoryUrl`).
    pub(super) fn repository_url(&self) -> Option<String> {
        self.first(&[
            "vcs.repository.url.full",
            "repository.url",
            "repository_url",
            "repositoryUrl",
            "repository",
            "repo",
        ])
    }

    /// The fact OneUptime writes under `name` alone.
    pub(super) fn one(&self, name: &str) -> Option<String> {
        self.first(&[name])
    }

    pub(super) fn pull_request(&self) -> Option<String> {
        self.first(&[
            "vcs.change.id",
            "vcs.repository.change.id",
            "pull_request",
            "pullRequest",
            "pr",
        ])
    }

    /// The facts in one line (`describeChangeEventFields`): "2.3.0 → 2.3.1, commit 1a2b3c4,
    /// production, recorded from the change-events API".
    pub(super) fn describe(&self) -> String {
        let one = |name: &str| self.first(&[name]);
        // From what it was to what it is now, or only what it is now.
        let moved = |what: &str, from: Option<String>, to: Option<String>| match (from, to) {
            (Some(from), Some(to)) => Some(format!("{what}{from} \u{2192} {to}")),
            (None, Some(to)) => Some(format!("{what}{to}")),
            _ => None,
        };
        let version = match (self.previous_version(), self.version()) {
            (None, Some(version)) => Some(format!("version {version}")),
            (from, to) => moved("", from, to),
        };
        let deployment = one("k8s.deployment.name").map(|deployment| {
            let namespace = one("k8s.namespace.name")
                .map_or_else(String::new, |namespace| format!("{namespace}/"));
            format!("deployment {namespace}{deployment}")
        });
        let operation =
            one("oneuptime.cloud.operation").map(|did| match one("oneuptime.cloud.actor") {
                Some(who) => format!("{did} by {who}"),
                None => did,
            });
        let account = one(CLOUD_ACCOUNT_ID).map(|account| match one("cloud.region") {
            Some(region) => format!("account {account}, {region}"),
            None => format!("account {account}"),
        });
        [
            version,
            deployment,
            one("oneuptime.app_platform.app").map(|app| format!("app {app}")),
            moved(
                "revision ",
                one("oneuptime.change.previous_revision"),
                one("oneuptime.app_platform.revision"),
            ),
            moved(
                "ReplicaSet ",
                one("oneuptime.change.previous_replicaset"),
                one("k8s.replicaset.name"),
            ),
            self.commit()
                .map(|commit| format!("commit {}", short_commit(&commit))),
            self.pull_request().map(|number| format!("PR {number}")),
            self.branch().map(|branch| format!("branch {branch}")),
            self.environment(),
            one("oneuptime.command").map(|command| format!("command: {command}")),
            operation,
            one("cloud.resource_id").map(|resource| format!("on {resource}")),
            account,
            one("oneuptime.change.status"),
            one("oneuptime.change.source")
                .map(|source| format!("recorded from {}", describe_source(&source))),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// A commit's SHA as people read it: the first seven characters of a full one, anything else as
/// it was written (`shortCommitSha`).
pub(super) fn short_commit(sha: &str) -> &str {
    let sha = sha.trim();
    let is_full =
        (12..=64).contains(&sha.len()) && sha.bytes().all(|byte| byte.is_ascii_hexdigit());
    match is_full {
        true => &sha[..7],
        false => sha,
    }
}

/// Where a change event came from, as a reader is told (`describeChangeEventSource`).
pub(super) fn describe_source(source: &str) -> &str {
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

/// An entry of the feed.
struct Change {
    at: DateTime<Utc>,
    kind: String,
    detail: String,
    /// The change event's id, for `get_change_details`.
    id: Option<String>,
}

/// Whose change events a feed is of.
#[derive(Clone, Copy, Default)]
struct Scope<'a> {
    service: Option<&'a str>,
    cloud_resource: Option<&'a str>,
    cloud_account: Option<&'a str>,
}

impl Scope<'_> {
    /// The reads its change events take (`getChangeEventScopes`), each with a limit of its own:
    /// one service's, one cloud resource's or account's - or, of the whole project, the changes
    /// its clouds recorded apart from the rest, so that a busy cloud account cannot crowd a
    /// deploy out of the feed.
    fn queries(&self) -> Vec<Value> {
        if self.cloud_resource.is_some() || self.cloud_account.is_some() {
            let attributes: Map<String, Value> = [
                (RESOURCE_ID, self.cloud_resource),
                (CLOUD_ACCOUNT_ID, self.cloud_account),
            ]
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_owned(), json!(value?))))
            .collect();
            let mut query = json!({ "attributes": attributes });
            if let Some(service) = self.service {
                query["primaryEntityId"] = json!(service);
            }
            return vec![query];
        }
        if let Some(service) = self.service {
            return vec![json!({ "primaryEntityId": service })];
        }
        ["IncludesNone", "Includes"]
            .iter()
            .map(|operator| {
                json!({ "attributeKeys": { "_type": operator, "value": [CLOUD_PROVIDER] } })
            })
            .collect()
    }
}

/// The change events of `scope` in the window, each named by its service as the caller may read
/// it: one they may not see is left unnamed.
async fn change_events(
    read: Reader<'_>,
    scope: Scope<'_>,
    window: TimeRange,
    limit: u32,
) -> Result<Vec<Change>, ToolError> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut events = Vec::new();
    for mut query in scope.queries() {
        query["time"] = between(window.start, window.end);
        let found = read
            .telemetry(
                "ChangeEventV1",
                query,
                &[
                    "_id",
                    "time",
                    "eventType",
                    "title",
                    "primaryEntityId",
                    "attributes",
                ],
                json!({ "time": "DESC" }),
                Page::first(limit),
            )
            .await?;
        events.extend(
            found
                .into_iter()
                .filter(|event| text(event, "_id").is_none_or(|id| seen.insert(id))),
        );
    }
    let names = service_names(read, &events).await;
    Ok(events
        .iter()
        .filter_map(|event| {
            let nothing = Map::new();
            let attributes = plain(event, "attributes")
                .and_then(Value::as_object)
                .unwrap_or(&nothing);
            let title = text(event, "title").unwrap_or_else(|| "Change".to_owned());
            let title = utf16_slice(&title, 0, MAX_CHANGE_TITLE_LENGTH);
            let service = text(event, "primaryEntityId")
                .and_then(|id| names.get(&id.to_lowercase()))
                .map_or_else(String::new, |name| format!("{name}: "));
            let facts = match ChangeFacts(attributes).describe() {
                facts if facts.is_empty() => facts,
                facts => format!(" ({facts})"),
            };
            Some(Change {
                at: plain(event, "time").and_then(moment)?,
                kind: text(event, "eventType").unwrap_or_else(|| "change".to_owned()),
                detail: format!("{service}{title}{facts}"),
                id: text(event, "_id"),
            })
        })
        .collect())
}

/// The names of the services `events` are of, by id, of those the caller may read.
pub(super) async fn service_names(
    read: Reader<'_>,
    events: &[Map<String, Value>],
) -> HashMap<String, String> {
    let ids: HashSet<String> = events
        .iter()
        .filter_map(|event| text(event, "primaryEntityId"))
        .map(|id| id.to_lowercase())
        .collect();
    if ids.is_empty() {
        return HashMap::new();
    }
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let ids: Vec<String> = ids.into_iter().collect();
    match read
        .records(
            "Service",
            json!({ "_id": { "_type": "Includes", "value": ids } }),
            json!({ "_id": true, "name": true }),
            json!({}),
            Page::first(limit),
        )
        .await
    {
        Ok(services) => services
            .iter()
            .filter_map(|service| {
                Some((text(service, "_id")?.to_lowercase(), text(service, "name")?))
            })
            .collect(),
        Err(error) => {
            tracing::debug!(error = %error.message, "the services of change events were not named");
            HashMap::new()
        }
    }
}

/// The exceptions first seen in the window, of one service when it is named.
async fn new_exceptions(
    read: Reader<'_>,
    service: Option<&str>,
    window: TimeRange,
    limit: u32,
) -> Result<Vec<Change>, ToolError> {
    let mut query = json!({ "firstSeenAt": between(window.start, window.end) });
    if let Some(service) = service {
        query["primaryEntityId"] = json!(service);
    }
    let exceptions = read
        .records(
            "TelemetryException",
            query,
            json!({
                "message": true, "exceptionType": true, "firstSeenAt": true,
                "occuranceCount": true, "firstSeenInRelease": true,
            }),
            json!({ "firstSeenAt": "DESC" }),
            Page::first(limit),
        )
        .await?;
    Ok(exceptions
        .iter()
        .filter_map(|exception| {
            let release = text(exception, "firstSeenInRelease")
                .map_or_else(String::new, |release| format!(", first seen in {release}"));
            Some(Change {
                at: plain(exception, "firstSeenAt").and_then(moment)?,
                kind: "new_exception".to_owned(),
                detail: format!(
                    "{}: {} (x{}{release})",
                    text(exception, "exceptionType").unwrap_or_else(|| "Exception".to_owned()),
                    text(exception, "message").unwrap_or_default(),
                    number_to_js_string(number(exception, "occuranceCount").unwrap_or(0.0)),
                ),
                id: None,
            })
        })
        .collect())
}

/// What a record names by `relation`, or `otherwise`.
fn named(record: &Map<String, Value>, relation: &str, otherwise: &str) -> String {
    record
        .get(relation)
        .and_then(Value::as_object)
        .and_then(|related| text(related, "name"))
        .unwrap_or_else(|| otherwise.to_owned())
}

/// The monitors that went from one status to another in the window.
async fn monitor_changes(
    read: Reader<'_>,
    window: TimeRange,
    limit: u32,
) -> Result<Vec<Change>, ToolError> {
    let changes = read
        .records(
            "MonitorStatusTimeline",
            json!({ "createdAt": between(window.start, window.end) }),
            json!({
                "createdAt": true, "monitor": { "name": true }, "monitorStatus": { "name": true },
            }),
            json!({ "createdAt": "DESC" }),
            Page::first(limit),
        )
        .await?;
    Ok(changes
        .iter()
        .filter_map(|change| {
            Some(Change {
                at: plain(change, "createdAt").and_then(moment)?,
                kind: "monitor_status_change".to_owned(),
                detail: format!(
                    "{} \u{2192} {}",
                    named(change, "monitor", "Monitor"),
                    named(change, "monitorStatus", "unknown")
                ),
                id: None,
            })
        })
        .collect())
}

/// The maintenance that overlaps the window: begun before it ends, and over after it begins.
async fn maintenance(
    read: Reader<'_>,
    window: TimeRange,
    limit: u32,
) -> Result<Vec<Change>, ToolError> {
    let events = read
        .records(
            "ScheduledMaintenance",
            json!({
                "startsAt": { "_type": "LessThanOrEqual", "value": wire_date(window.end) },
                "endsAt": { "_type": "GreaterThanOrEqual", "value": wire_date(window.start) },
            }),
            json!({
                "title": true, "startsAt": true, "endsAt": true,
                "currentScheduledMaintenanceState": { "name": true },
            }),
            json!({ "startsAt": "DESC" }),
            Page::first(limit),
        )
        .await?;
    Ok(events
        .iter()
        .filter_map(|event| {
            Some(Change {
                at: plain(event, "startsAt").and_then(moment)?,
                kind: "scheduled_maintenance".to_owned(),
                detail: format!(
                    "{} ({})",
                    text(event, "title").unwrap_or_else(|| "Maintenance".to_owned()),
                    named(event, "currentScheduledMaintenanceState", "scheduled")
                ),
                id: None,
            })
        })
        .collect())
}

/// `recent_changes`: what changed in a window, from every source, the newest first.
pub(super) async fn recent_changes(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let window = args.time_range(24, 30)?;
    let limit = u32::try_from(args.number("limitPerSource", 15, 1, 30)).unwrap_or(15);
    let scope = Scope {
        service: args.string("serviceId"),
        cloud_resource: args.string("cloudResourceId"),
        cloud_account: args.string("cloudAccountId"),
    };

    let (events, exceptions, monitors, maintenance) = futures::join!(
        change_events(read, scope, window, limit),
        new_exceptions(read, scope.service, window, limit),
        monitor_changes(read, window, limit),
        maintenance(read, window, limit),
    );
    let sources = [
        ("deploys and other change events", events),
        ("new exceptions", exceptions),
        ("monitor status changes", monitors),
        ("scheduled maintenance", maintenance),
    ];
    let all = sources.len();
    let (mut changes, mut unread, mut why) = (Vec::new(), Vec::new(), None);
    for (source, found) in sources {
        match found {
            Ok(found) => changes.extend(found),
            Err(error) => {
                tracing::debug!(source, error = %error.message, "recent_changes left a source out");
                unread.push(source);
                why.get_or_insert(error);
            }
        }
    }
    // Nothing read at all is no list in which nothing changed.
    if let Some(error) = why.filter(|_| unread.len() == all) {
        return Err(error);
    }
    changes.sort_by_key(|change| std::cmp::Reverse(change.at));

    let rows: Vec<Row> = changes
        .iter()
        .map(|change| {
            let mut row = vec![
                ("at", json!(iso(change.at))),
                ("change", json!(change.kind)),
                ("detail", json!(change.detail)),
            ];
            if let Some(id) = &change.id {
                row.push(("changeId", json!(id)));
            }
            row
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    if !unread.is_empty() {
        // A source left out is not one nothing changed in.
        result.text = format!(
            "{}\nNot read, so not in this list: {}.",
            result.text,
            unread.join(", ")
        );
    }
    let mut values = window_of(window.start, window.end);
    values.push(("count", figure(result.row_count)));
    let label = Sentence::of("Changes {{start}} → {{end}} ({{count}} events)", values);
    // One service's feed opens its page, which draws its deploys on its charts; the whole
    // project's is on no single page.
    let target = match (scope.service, scope.cloud_resource) {
        (Some(service), _) => Some(CitationTarget::page("ServiceView").with("serviceId", service)),
        (None, Some(resource)) => Some(
            CitationTarget::page("TelemetryResourceView")
                .with("resourceType", "CloudResource")
                .with("resourceId", resource),
        ),
        (None, None) => None,
    };
    Ok(ToolOutput::of(result, label, target))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn described(attributes: Value) -> String {
        ChangeFacts(attributes.as_object().unwrap_or(&Map::new())).describe()
    }

    #[test]
    fn a_change_says_its_facts_however_its_sender_named_them() {
        assert_eq!(
            described(json!({
                "service.version": "2.3.1",
                "oneuptime.change.previous_version": "2.3.0",
                "vcs.ref.head.revision": "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d",
                "deployment.environment.name": "production",
                "oneuptime.change.source": "api"
            })),
            "2.3.0 \u{2192} 2.3.1, commit 1a2b3c4, production, recorded from the change-events API"
        );
        assert_eq!(
            described(
                json!({ "version": " 2 ", "sha": "main", "pr": 41, "branch": "", "env": "qa" })
            ),
            "version 2, commit main, PR 41, qa"
        );
        assert_eq!(
            described(json!({
                "k8s.namespace.name": "shop",
                "k8s.deployment.name": "checkout",
                "k8s.replicaset.name": "checkout-7d9",
                "oneuptime.change.previous_replicaset": "checkout-5f1",
                "oneuptime.change.source": "kubernetes"
            })),
            "deployment shop/checkout, ReplicaSet checkout-5f1 \u{2192} checkout-7d9, recorded from a new Kubernetes ReplicaSet"
        );
        assert_eq!(
            described(json!({
                "oneuptime.cloud.operation": "ModifyDBInstance",
                "oneuptime.cloud.actor": "deployer",
                "cloud.resource_id": "orders-db",
                "cloud.account.id": "123456789012",
                "cloud.region": "eu-west-1",
                "oneuptime.change.status": "failed",
                "oneuptime.change.source": "cloud"
            })),
            "ModifyDBInstance by deployer, on orders-db, account 123456789012, eu-west-1, failed, recorded from the cloud account's activity log"
        );
        // The version before one nobody named says nothing.
        assert_eq!(
            described(json!({ "previousVersion": "1", "oneuptime.change.source": "my-ci" })),
            "recorded from my-ci"
        );
        for (source, words) in [
            ("service-version", "a new service.version in telemetry"),
            ("app-platform", "a new revision on an app platform"),
            ("oneuptime-ai", "a fix OneUptime AI ran"),
            ("runbook", "a runbook OneUptime ran"),
            ("cloud-health", "the cloud provider's health events"),
            ("openstack", "the OpenStack cloud's own notifications"),
            ("github", "a GitHub webhook"),
        ] {
            assert_eq!(describe_source(source), words, "{source}");
        }
    }

    #[test]
    fn a_projects_feed_reads_its_clouds_apart_from_the_rest() {
        let whole = Scope::default().queries();
        assert_eq!(
            whole,
            [
                json!({ "attributeKeys": { "_type": "IncludesNone", "value": ["cloud.provider"] } }),
                json!({ "attributeKeys": { "_type": "Includes", "value": ["cloud.provider"] } }),
            ]
        );
        let service = Scope {
            service: Some("s1"),
            ..Scope::default()
        };
        assert_eq!(service.queries(), [json!({ "primaryEntityId": "s1" })]);
        let account = Scope {
            cloud_account: Some("123"),
            ..service
        };
        assert_eq!(
            account.queries(),
            [json!({ "attributes": { "cloud.account.id": "123" }, "primaryEntityId": "s1" })]
        );
    }
}

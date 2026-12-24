//! The label and owner rules of a project's resources (Node's `<Resource>LabelRuleEngineService`
//! and `<Resource>OwnerRuleEngineService`, #14664), applied two ways with one evaluation, as
//! Node's engines applied them with one `applyRules`:
//!
//! - as a resource is created ([`apply_rules_to_new_resource`], `applyRulesTo<Resource>`): every
//!   enabled rule of its project, the label rules first, then the owner rules, which read what
//!   the label rules added. [`NewResourceRuleHooks`] apply them to what is created through a
//!   table; ingest and discovery, which create resources with SQL of their own, call it for each
//!   resource they create. A job that is queued with the resource does it where they did not get
//!   to it ([`APPLY_RULES_JOB`]);
//! - by Run now ([`run_resource_pass`], `applyRulesToExistingResource`, run by `RuleRunner`): one
//!   rule, applied to the resources of its kind that are there already. A rule fires when a
//!   resource is created, so one written later never reaches the resources before it.
//!
//! A run goes over the project a bounded pass at a time ([`RESOURCES_PER_PASS`]), by the
//! resources' ids, and each pass hands back where the next one starts: applying a rule changes no
//! id, so no resource is skipped or evaluated twice while the run writes.
//!
//! Every kind of resource is matched alike ([`RuledResource`]): by the rule's conditions when it
//! has any, each asked of the one column it names ([`RuleQuestions`]); else by its columns - one
//! of the resource's labels the rule names, and each pattern the rule sets matched against the
//! text of the resource it reads, a regular expression without regard to case (an SLO's and a
//! network device's may also be a `*` wildcard). A few kinds read more: a cloud resource's and a
//! data store's tags, a message queue's messaging system; a cloud rule is for one product's rows
//! only, and an OpenStack rule that names a project or a domain is about what opens there, never
//! the cloud.
//!
//! A label rule adds the labels it names that are the project's and the resource has not; an
//! owner rule its people who are members of the project and its teams that are the project's
//! teams, each told unless the rule says not to or the run was not asked to tell them - of
//! several rules naming one owner, once, and told when one of them tells. What a run adds is
//! written on behalf of the person who ran it, what the rules add to a new resource as
//! OneUptime's own, and the resources that keep a feed say which rules did it, in Node's words. A
//! database's and a message queue's record what a rule added on its own
//! (`automaticAssignments`), which does not keep them from being archived.

pub(super) use crate::feed::{
    columns, create_feed_item, display_name, invitee_name, member_name, pending_invitee_name,
    text_of, FeedItem, FeedTable,
};
pub(super) use crate::js;
pub(super) use crate::owner_feeds::{record_automatic_assignments, OwnedResource, OWNED_RESOURCES};
pub(super) use crate::rule_matching::RuleQuestions;
pub(super) use crate::rule_patterns;
pub(super) use crate::slo_owners::slo_markdown_link;
pub(super) use crate::{DashboardUrl, ModelHookDeps};
pub(super) use async_trait::async_trait;
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_pg::relation_id::read as read_id;
pub(super) use ou_db_pg::{
    find_relation, find_table, join_table_columns, DbError, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService, RecordChange,
};
pub(super) use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
pub(super) use ou_wire::LIMIT_PER_PROJECT;
pub(super) use serde::Serialize;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::sync::{Arc, RwLock};
pub(super) use uuid::Uuid;

mod execution;
mod queued;
#[cfg(test)]
mod tests;

pub use execution::*;
pub use queued::{apply_queued_rules, queue_rules_of_discovered_resource, APPLY_RULES_JOB};

#[cfg(any(test, feature = "testing"))]
pub mod testing;

/// The resources one pass evaluates (`RULE_RUN_RESOURCES_PER_PASS`).
pub const RESOURCES_PER_PASS: usize = 200;

/// The colour of a rule's feed item on a resource (`Purple500`).
const PURPLE_500: &str = "#a855f7";

/// The colour of a rule's feed item on a monitor (`Indigo500`).
const INDIGO_500: &str = "#6366f1";

/// A monitor's feed (`MonitorFeed`).
const MONITOR_FEED: FeedTable = FeedTable {
    table: "MonitorFeed",
    record_column: "monitorId",
    event_type_column: "monitorFeedEventType",
};

/// An SLO's feed (`ServiceLevelObjectiveFeed`).
const SLO_FEED: FeedTable = FeedTable {
    table: "ServiceLevelObjectiveFeed",
    record_column: "serviceLevelObjectiveId",
    event_type_column: "serviceLevelObjectiveFeedEventType",
};

/// What a rule does to the resources it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceRuleAction {
    /// Adds labels to them.
    AddLabels,
    /// Adds owners to them.
    AddOwners,
}

/// How a kind of resource is matched beyond its labels and its patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extra {
    /// Nothing more.
    Nothing,
    /// Its cloud tags, each `key=value`, by the rule's `cloudTagPattern`
    /// (`getCloudTagRuleMatchValues`).
    CloudTags,
    /// Its cloud tags, and the rule is for the product of its row (`doesCloudRuleApplyToKind`):
    /// a run walks those rows only (`getCloudRuleResourceScope`).
    CloudTagsOfKind,
    /// Its messaging system, by the rule's `messageQueueSystemPattern`
    /// (`getMessagingSystemRuleMatchValues`).
    MessagingSystem,
    /// A rule that names an OpenStack project or domain is about what opens there, and adds
    /// nothing to the cloud (`isOpenStackRuleScoped`).
    OpenStackScope,
}

/// How a rule's patterns are matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patterns {
    /// As a regular expression, without regard to case (`RulePatternMatchUtil.testRegex`).
    Regex,
    /// As a regular expression, else as a `*` wildcard (`RulePatternMatchUtil.matches`).
    RegexOrWildcard,
}

/// What a resource's feed says when its rules did something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feed {
    /// Nothing: its engines write no feed.
    Nothing,
    /// "🏷️ 2 label(s) were attached to [Host web-1](…) by label rule." with the rules that
    /// matched beside it, in its own feed ([`OWNED_RESOURCES`]).
    Owned,
    /// The same of an SLO, the rules' names in bold.
    Slo,
    /// "🏷️ **Monitor Label Rule executed:** **Prod**" and what it added.
    Monitor,
}

/// How an owner rule adds its owners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerWrites {
    /// People, then teams; when every owner it had to add was skipped, the resource could not
    /// be updated (`OwnerRuleFeed.getResult`), and its feed credits the rules that added one.
    Each,
    /// Teams, then people (`<Resource>Service.addOwners`); what was skipped is said too.
    AddOwners,
    /// People, then teams, a refusal of one counted as one the run could not add; its feed
    /// credits every rule that matched.
    Slo,
}

/// A kind of resource whose label and owner rules a run applies.
#[derive(Debug, Clone, Copy)]
pub struct RuledResource {
    /// Its table (`Host`): its rules are `HostLabelRule` and `HostOwnerRule`, its owners
    /// `HostOwnerUser` and `HostOwnerTeam`.
    pub table: &'static str,
    /// The column its owner rows name it by (`hostId`).
    pub record_column: &'static str,
    /// Whether it has label rules.
    pub has_label_rules: bool,
    /// The rules' column of the labels one of which it must have (`hostLabels`).
    pub labels: Option<&'static str>,
    /// The rules' patterns, each with the column of the resource it is matched against.
    pub patterns: &'static [(&'static str, &'static str)],
    /// How they are matched.
    pub matched_as: Patterns,
    /// What more it is matched by.
    pub extra: Extra,
    /// What its feed says.
    pub feed: Feed,
    /// How its owner rules add owners.
    pub owner_writes: OwnerWrites,
    /// Whether what its rules add is recorded as theirs (`recordAutomaticAssignments`).
    pub records_assignments: bool,
    /// What a log line calls one (`host`).
    pub noun: &'static str,
}

impl RuledResource {
    /// The table of its rules of `action`.
    pub fn rule_table(&self, action: ResourceRuleAction) -> String {
        match action {
            ResourceRuleAction::AddLabels => format!("{}LabelRule", self.table),
            ResourceRuleAction::AddOwners => format!("{}OwnerRule", self.table),
        }
    }

    /// The table of its owners of `column` (`userId`, `teamId`).
    fn owner_table(&self, column: &str) -> String {
        if column == "userId" {
            format!("{}OwnerUser", self.table)
        } else {
            format!("{}OwnerTeam", self.table)
        }
    }

    /// The rules' columns its conditions may name (`legacyFields`).
    fn legacy_columns(&self) -> Vec<&'static str> {
        let extra = match self.extra {
            Extra::Nothing | Extra::OpenStackScope => None,
            Extra::CloudTags | Extra::CloudTagsOfKind => Some("cloudTagPattern"),
            Extra::MessagingSystem => Some("messageQueueSystemPattern"),
        };
        self.labels
            .into_iter()
            .chain(self.patterns.iter().map(|(column, _)| *column))
            .chain(extra)
            .collect()
    }

    /// The rules' columns besides their conditions that a run reads.
    fn rule_columns(&self) -> Vec<&'static str> {
        let mut read = self.legacy_columns();
        // A label list is read as a relation.
        read.retain(|column| Some(*column) != self.labels);
        match self.extra {
            Extra::CloudTagsOfKind => read.push("cloudResourceKind"),
            Extra::OpenStackScope => read.extend(["openStackProjectId", "openStackDomainId"]),
            Extra::Nothing | Extra::CloudTags | Extra::MessagingSystem => {}
        }
        read
    }

    /// The columns of the resource its rules read, its labels besides.
    fn record_columns(&self) -> Vec<&'static str> {
        let mut read = vec!["_id", "projectId"];
        read.extend(self.patterns.iter().map(|(_, column)| *column));
        match self.extra {
            Extra::Nothing | Extra::OpenStackScope => {}
            Extra::CloudTags => read.push("cloudTags"),
            Extra::CloudTagsOfKind => read.extend(["cloudTags", "cloudResourceKind"]),
            Extra::MessagingSystem => read.push("messagingSystem"),
        }
        read
    }

    /// Its feed and how an item names it, when it keeps one its engines write.
    fn owned(&self) -> Option<&'static OwnedResource> {
        OWNED_RESOURCES
            .iter()
            .find(|resource| resource.table == self.table)
    }
}

/// The patterns of a resource with a name and a description, by the rules' columns.
macro_rules! named {
    ($name:literal, $description:literal) => {
        &[($name, "name"), ($description, "description")]
    };
}

/// A kind whose rules read its labels, its name and its description by columns of its own name,
/// as regular expressions, and whose owner rules add each owner and credit the rules that did.
macro_rules! ruled {
    ($table:literal, $column:literal, $labels:literal, $name:literal, $description:literal, $feed:expr, $noun:literal) => {
        RuledResource {
            table: $table,
            record_column: $column,
            has_label_rules: true,
            labels: Some($labels),
            patterns: named!($name, $description),
            matched_as: Patterns::Regex,
            extra: Extra::Nothing,
            feed: $feed,
            owner_writes: OwnerWrites::Each,
            records_assignments: false,
            noun: $noun,
        }
    };
}

/// Every kind of resource whose label and owner rules are run (`RuleRunRegistry`).
pub static RULED_RESOURCES: &[RuledResource] = &[
    ruled!(
        "CephCluster",
        "cephClusterId",
        "cephClusterLabels",
        "cephClusterNamePattern",
        "cephClusterDescriptionPattern",
        Feed::Owned,
        "Ceph cluster"
    ),
    RuledResource {
        labels: Some("matchLabels"),
        patterns: named!("nameRegexPattern", "descriptionRegexPattern"),
        extra: Extra::CloudTagsOfKind,
        ..ruled!(
            "CloudResource",
            "cloudResourceId",
            "",
            "",
            "",
            Feed::Owned,
            "cloud resource"
        )
    },
    ruled!(
        "Dashboard",
        "dashboardId",
        "dashboardLabels",
        "dashboardNamePattern",
        "dashboardDescriptionPattern",
        Feed::Nothing,
        "dashboard"
    ),
    RuledResource {
        labels: Some("matchLabels"),
        patterns: &[
            ("nameRegexPattern", "name"),
            ("databaseRegexPattern", "dataStoreName"),
            ("schemaRegexPattern", "schemaName"),
        ],
        ..ruled!(
            "DataAsset",
            "dataAssetId",
            "",
            "",
            "",
            Feed::Owned,
            "data asset"
        )
    },
    RuledResource {
        has_label_rules: false,
        labels: None,
        patterns: &[
            ("nameRegexPattern", "jobName"),
            ("namespaceRegexPattern", "jobNamespace"),
        ],
        ..ruled!(
            "DataPipeline",
            "dataPipelineId",
            "",
            "",
            "",
            Feed::Nothing,
            "data pipeline"
        )
    },
    RuledResource {
        labels: Some("matchLabels"),
        patterns: named!("nameRegexPattern", "descriptionRegexPattern"),
        extra: Extra::CloudTags,
        ..ruled!(
            "DataStore",
            "dataStoreId",
            "",
            "",
            "",
            Feed::Owned,
            "data store"
        )
    },
    RuledResource {
        records_assignments: true,
        ..ruled!(
            "DatabaseServer",
            "databaseServerId",
            "databaseServerLabels",
            "databaseServerNamePattern",
            "databaseServerDescriptionPattern",
            Feed::Owned,
            "database"
        )
    },
    ruled!(
        "DockerHost",
        "dockerHostId",
        "dockerHostLabels",
        "dockerHostNamePattern",
        "dockerHostDescriptionPattern",
        Feed::Owned,
        "Docker host"
    ),
    ruled!(
        "DockerSwarmCluster",
        "dockerSwarmClusterId",
        "dockerSwarmClusterLabels",
        "dockerSwarmClusterNamePattern",
        "dockerSwarmClusterDescriptionPattern",
        Feed::Owned,
        "Docker Swarm cluster"
    ),
    ruled!(
        "Host",
        "hostId",
        "hostLabels",
        "hostNamePattern",
        "hostDescriptionPattern",
        Feed::Owned,
        "host"
    ),
    ruled!(
        "IncomingCallPolicy",
        "incomingCallPolicyId",
        "incomingCallPolicyLabels",
        "incomingCallPolicyNamePattern",
        "incomingCallPolicyDescriptionPattern",
        Feed::Nothing,
        "incoming call policy"
    ),
    ruled!(
        "IoTFleet",
        "iotFleetId",
        "iotFleetLabels",
        "iotFleetNamePattern",
        "iotFleetDescriptionPattern",
        Feed::Nothing,
        "IoT fleet"
    ),
    ruled!(
        "KubernetesCluster",
        "kubernetesClusterId",
        "kubernetesClusterLabels",
        "kubernetesClusterNamePattern",
        "kubernetesClusterDescriptionPattern",
        Feed::Owned,
        "Kubernetes cluster"
    ),
    RuledResource {
        extra: Extra::MessagingSystem,
        records_assignments: true,
        ..ruled!(
            "MessageQueue",
            "messageQueueId",
            "messageQueueLabels",
            "messageQueueNamePattern",
            "messageQueueDescriptionPattern",
            Feed::Nothing,
            "queue"
        )
    },
    RuledResource {
        owner_writes: OwnerWrites::AddOwners,
        ..ruled!(
            "Monitor",
            "monitorId",
            "monitorLabels",
            "monitorNamePattern",
            "monitorDescriptionPattern",
            Feed::Monitor,
            "monitor"
        )
    },
    RuledResource {
        matched_as: Patterns::RegexOrWildcard,
        ..ruled!(
            "NetworkDevice",
            "networkDeviceId",
            "networkDeviceLabels",
            "networkDeviceNamePattern",
            "networkDeviceDescriptionPattern",
            Feed::Nothing,
            "network device"
        )
    },
    ruled!(
        "OnCallDutyPolicy",
        "onCallDutyPolicyId",
        "onCallDutyPolicyLabels",
        "onCallDutyPolicyNamePattern",
        "onCallDutyPolicyDescriptionPattern",
        Feed::Nothing,
        "on-call policy"
    ),
    ruled!(
        "OnCallDutyPolicySchedule",
        "onCallDutyPolicyScheduleId",
        "onCallDutyPolicyScheduleLabels",
        "onCallDutyPolicyScheduleNamePattern",
        "onCallDutyPolicyScheduleDescriptionPattern",
        Feed::Nothing,
        "on-call schedule"
    ),
    RuledResource {
        extra: Extra::OpenStackScope,
        ..ruled!(
            "OpenStackCloud",
            "openStackCloudId",
            "openStackCloudLabels",
            "openStackCloudNamePattern",
            "openStackCloudDescriptionPattern",
            Feed::Owned,
            "OpenStack cloud"
        )
    },
    ruled!(
        "PodmanHost",
        "podmanHostId",
        "podmanHostLabels",
        "podmanHostNamePattern",
        "podmanHostDescriptionPattern",
        Feed::Owned,
        "Podman host"
    ),
    ruled!(
        "ProxmoxCluster",
        "proxmoxClusterId",
        "proxmoxClusterLabels",
        "proxmoxClusterNamePattern",
        "proxmoxClusterDescriptionPattern",
        Feed::Owned,
        "Proxmox cluster"
    ),
    RuledResource {
        labels: Some("matchLabels"),
        patterns: named!("nameRegexPattern", "descriptionRegexPattern"),
        ..ruled!(
            "RumApplication",
            "rumApplicationId",
            "",
            "",
            "",
            Feed::Nothing,
            "RUM application"
        )
    },
    ruled!(
        "Runbook",
        "runbookId",
        "runbookLabels",
        "runbookNamePattern",
        "runbookDescriptionPattern",
        Feed::Nothing,
        "runbook"
    ),
    RuledResource {
        labels: Some("matchLabels"),
        patterns: named!("nameRegexPattern", "descriptionRegexPattern"),
        ..ruled!(
            "ServerlessFunction",
            "serverlessFunctionId",
            "",
            "",
            "",
            Feed::Nothing,
            "serverless function"
        )
    },
    ruled!(
        "Service",
        "serviceId",
        "serviceLabels",
        "serviceNamePattern",
        "serviceDescriptionPattern",
        Feed::Owned,
        "service"
    ),
    RuledResource {
        matched_as: Patterns::RegexOrWildcard,
        owner_writes: OwnerWrites::Slo,
        ..ruled!(
            "ServiceLevelObjective",
            "serviceLevelObjectiveId",
            "serviceLevelObjectiveLabels",
            "serviceLevelObjectiveNamePattern",
            "serviceLevelObjectiveDescriptionPattern",
            Feed::Slo,
            "SLO"
        )
    },
    RuledResource {
        owner_writes: OwnerWrites::AddOwners,
        ..ruled!(
            "StatusPage",
            "statusPageId",
            "statusPageLabels",
            "statusPageNamePattern",
            "statusPageDescriptionPattern",
            Feed::Nothing,
            "status page"
        )
    },
    ruled!(
        "StorageArray",
        "storageArrayId",
        "storageArrayLabels",
        "storageArrayNamePattern",
        "storageArrayDescriptionPattern",
        Feed::Owned,
        "storage array"
    ),
    ruled!(
        "VMwareVCenter",
        "vmwareVCenterId",
        "vmwareVCenterLabels",
        "vmwareVCenterNamePattern",
        "vmwareVCenterDescriptionPattern",
        Feed::Owned,
        "vCenter"
    ),
    ruled!(
        "Workflow",
        "workflowId",
        "workflowLabels",
        "workflowNamePattern",
        "workflowDescriptionPattern",
        Feed::Nothing,
        "workflow"
    ),
    ruled!(
        "XcpNgPool",
        "xcpNgPoolId",
        "xcpNgPoolLabels",
        "xcpNgPoolNamePattern",
        "xcpNgPoolDescriptionPattern",
        Feed::Owned,
        "XCP-ng pool"
    ),
];

/// The kind of resource a rule of `rule_type` is over, and what it does to them; `None` for any
/// other kind of rule.
pub fn resource_rule_of(rule_type: &str) -> Option<(&'static RuledResource, ResourceRuleAction)> {
    RULED_RESOURCES
        .iter()
        .find_map(|kind| match rule_type.strip_prefix(kind.table)? {
            "LabelRule" if kind.has_label_rules => Some((kind, ResourceRuleAction::AddLabels)),
            "OwnerRule" => Some((kind, ResourceRuleAction::AddOwners)),
            _ => None,
        })
}

/// One pass of a run, as it was asked for.
#[derive(Debug, Clone)]
pub struct ResourceRulePass {
    /// The resources the rule is over.
    pub kind: &'static RuledResource,
    /// What it does to them.
    pub action: ResourceRuleAction,
    /// The rule.
    pub rule_id: Uuid,
    /// The project it is run in.
    pub project_id: Uuid,
    /// Where the pass starts: what the one before it answered.
    pub cursor: Option<Uuid>,
    /// Whether the owners it adds are told, when the rule says so.
    pub notify_owners: bool,
    /// Who runs it.
    pub props: InteractionProps,
}

/// What a pass did (`RuleRunPassResult`), as the Dashboard reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcePassResult {
    /// The resources it evaluated.
    pub resources_evaluated: usize,
    /// Those the rule matched.
    pub resources_matched: usize,
    /// Those it changed.
    pub resources_updated: usize,
    /// The labels or owners it added.
    pub items_added: usize,
    /// None: these rules only add.
    pub items_removed: usize,
    /// The resources it could not change. The log says why.
    pub resources_failed: usize,
    /// Where the next pass starts; `None` once every resource was evaluated.
    pub next_cursor: Option<Uuid>,
    /// Whether the owners it added are told.
    pub owners_notified: bool,
}

/// Where the rules applied to a resource write, and whose their writes are.
struct Scope<'a> {
    /// The kind of resource.
    kind: &'static RuledResource,
    /// Its project.
    project_id: Uuid,
    /// What the rules write is written as (`RuleRunWriteProps`): on behalf of whoever ran the
    /// rule, or as OneUptime itself for the rules applied as the resource is created.
    by: InteractionProps,
    /// Whether the owners the rules add are told, when their rule says so
    /// (`allowOwnerNotification`): always on create, at the asking of whoever runs a rule.
    notify_owners: bool,
    dashboard_url: &'a DashboardUrl,
}

impl Scope<'_> {
    fn project(&self) -> String {
        self.project_id.to_string()
    }
}

/// What applying the rule to one resource did (`RuleApplicationResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Applied {
    matched: bool,
    added: usize,
    failed: bool,
}

impl Applied {
    const NO_MATCH: Self = Self {
        matched: false,
        added: 0,
        failed: false,
    };
    const ALREADY_APPLIED: Self = Self {
        matched: true,
        added: 0,
        failed: false,
    };
    const FAILED: Self = Self {
        matched: true,
        added: 0,
        failed: true,
    };

    const fn updated(added: usize) -> Self {
        Self {
            matched: true,
            added,
            failed: false,
        }
    }
}

pub(crate) fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

fn refused(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

pub(crate) fn database(error: &sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// The ids a list column of `row` holds, each once, in order.
pub(crate) fn list_ids(row: &PgRow, column: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for entry in row
        .get(column)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = match entry {
            Value::Object(record) => record.get("_id").and_then(read_id),
            other => read_id(other),
        };
        if let Some(id) = id.filter(|id| !id.is_empty() && !ids.contains(id)) {
            ids.push(id);
        }
    }
    ids
}

/// Whether `ids` holds `id`, without regard to case.
fn holds(ids: &[String], id: &str) -> bool {
    ids.iter().any(|known| known.eq_ignore_ascii_case(id))
}

/// A rule's name as a resource's feed names it: its name, or its id.
fn rule_name(rule: &PgRow) -> String {
    text_of(rule, "name")
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| rule.get("_id").and_then(read_id))
        .unwrap_or_else(|| "Unnamed rule".to_string())
}

/// A rule's name as a monitor's feed names it.
pub(crate) fn monitor_rule_name(rule: &PgRow) -> String {
    text_of(rule, "name")
        .filter(|name| !name.is_empty())
        .unwrap_or("Unnamed Rule")
        .to_string()
}

/// The lists of what a rule of `action` adds (`getRuleActionColumns`).
fn added_lists(action: ResourceRuleAction) -> &'static [&'static str] {
    match action {
        ResourceRuleAction::AddLabels => &["labelsToAdd"],
        ResourceRuleAction::AddOwners => &["ownerUsers", "ownerTeams"],
    }
}

/// What evaluation reads of a rule of `action` over `kind` (`ruleSelect`).
fn rule_select(kind: &RuledResource, action: ResourceRuleAction) -> Map<String, Value> {
    let mut select = columns(&["_id", "name", "criteria", "isEnabled"]);
    select.extend(columns(&kind.rule_columns()));
    if let Some(labels) = kind.labels {
        select.insert(labels.to_string(), json!({ "_id": true }));
    }
    if action == ResourceRuleAction::AddOwners {
        select.insert("notifyOwners".to_string(), json!(true));
    }
    for list in added_lists(action) {
        select.insert((*list).to_string(), json!({ "_id": true }));
    }
    select
}

/// The rule, read in the run's project, and refused when there is none, when it is turned off,
/// and when it adds nothing (`assertRuleCanRun`).
async fn rule_to_run(service: &PgService, pass: &ResourceRulePass) -> Result<PgRow, DbError> {
    let rule_table = pass.kind.rule_table(pass.action);
    let select = rule_select(pass.kind, pass.action);
    let lists = added_lists(pass.action);
    let query = Map::from_iter([
        ("_id".to_string(), json!(pass.rule_id.to_string())),
        ("projectId".to_string(), json!(pass.project_id.to_string())),
    ]);
    let found = service
        .find_by(
            table(&rule_table)?,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let rule = found
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| refused("Rule not found."))?;
    // Turned off by someone: running it by hand would say otherwise than its switch.
    if rule.get("isEnabled") != Some(&Value::Bool(true)) {
        return Err(refused(
            "This rule is disabled. Enable it before running it.",
        ));
    }
    if lists.iter().all(|list| list_ids(&rule, list).is_empty()) {
        return Err(refused(match pass.action {
            ResourceRuleAction::AddLabels => {
                "This rule has no labels to add, so running it would do nothing."
            }
            ResourceRuleAction::AddOwners => {
                "This rule has no owners to add, so running it would do nothing."
            }
        }));
    }
    Ok(rule)
}

/// The project's enabled rules of `action` over `kind`, as many as one evaluation reads
/// (`MAX_RULES_EVALUATED_PER_PROJECT`), newest first as Node's `findBy` read them; a project
/// with that many is said in the log, as the rules past them are never evaluated
/// (`logIfRuleReadWasTruncated`).
pub(crate) async fn enabled_rules(
    service: &PgService,
    kind: &RuledResource,
    action: ResourceRuleAction,
    project_id: Uuid,
) -> Result<Vec<PgRow>, DbError> {
    let rule_table = kind.rule_table(action);
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("isEnabled".to_string(), json!(true)),
    ]);
    let found = service
        .find_by(
            table(&rule_table)?,
            query,
            Some(&rule_select(kind, action)),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    if found.rows.len() >= usize::try_from(LIMIT_PER_PROJECT).unwrap_or(usize::MAX) {
        tracing::error!(
            %project_id,
            "{rule_table}: this project has at least {LIMIT_PER_PROJECT} enabled rules, which is the most one evaluation reads. Rules beyond that are NOT being evaluated, and resources they would match will silently go without. Reduce or consolidate the project's {rule_table} rows."
        );
    }
    Ok(found.rows)
}

/// `isCloudResourceKind`: one of the two kinds, spelled as stored.
fn cloud_kind(value: Option<&str>) -> Option<&'static str> {
    match value {
        Some("environment") => Some("environment"),
        Some("resource") => Some("resource"),
        _ => None,
    }
}

/// The resources of the pass: the next of the project's, in id order, of the rule's product
/// when it is a cloud rule (`getCloudRuleResourceScope`).
async fn resources_of_pass(
    pool: &PgPool,
    pass: &ResourceRulePass,
    rule: &PgRow,
) -> Result<Vec<Uuid>, DbError> {
    let of_kind = pass.kind.extra == Extra::CloudTagsOfKind;
    let scope = if of_kind {
        cloud_kind(text_of(rule, "cloudResourceKind"))
    } else {
        None
    };
    // The rule's product, on the one table whose rows have one.
    let scoped = if of_kind {
        r#"AND ($3::text IS NULL OR "cloudResourceKind" = $3)"#
    } else {
        "AND $3::text IS NULL"
    };
    // The table is one of the kinds', never the caller's.
    let sql = format!(
        r#"SELECT "_id" FROM "{}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ($2::uuid IS NULL OR "_id" > $2)
             {scoped}
           ORDER BY "_id" ASC
           LIMIT $4"#,
        pass.kind.table
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(pass.project_id)
        .bind(pass.cursor)
        .bind(scope)
        .bind(i64::try_from(RESOURCES_PER_PASS).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await
        .map_err(|error| database(&error))
}

// ============================================================================
// Matching (`doesMatchRule`, `doesMatchLegacyRule`)
// ============================================================================

/// `normalizeCloudTags`'s limits.
const CLOUD_TAGS_MAX: usize = 50;
const CLOUD_TAG_KEY_MAX_LENGTH: usize = 128;
const CLOUD_TAG_VALUE_MAX_LENGTH: usize = 256;

/// `asText`: a string trimmed, a number or a boolean as written, anything else nothing.
fn as_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => js::trim(text).to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

/// `clamp`: at most `max` UTF-16 units.
fn clamp(text: String, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text;
    }
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect()
}

/// `getCloudTagRuleMatchValues`: a resource's tags as a rule matches them - each `key=value`, so
/// one pattern can say a key, a value or both - from AWS's `[{ Key, Value }]` list or a
/// `{ key: value }` map (`normalizeCloudTags`).
pub fn cloud_tag_values(tags: Option<&Value>) -> Vec<String> {
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut add = |key: Option<&Value>, value: Option<&Value>| {
        if seen.len() >= CLOUD_TAGS_MAX {
            return;
        }
        let name = clamp(as_text(key), CLOUD_TAG_KEY_MAX_LENGTH);
        if name.is_empty() || seen.iter().any(|(known, _)| *known == name) {
            return;
        }
        seen.push((name, clamp(as_text(value), CLOUD_TAG_VALUE_MAX_LENGTH)));
    };
    match tags {
        Some(Value::Array(entries)) => {
            for entry in entries.iter().filter_map(Value::as_object) {
                let key = entry
                    .get("Key")
                    .filter(|v| !v.is_null())
                    .or_else(|| entry.get("key"));
                let value = entry
                    .get("Value")
                    .filter(|v| !v.is_null())
                    .or_else(|| entry.get("value"));
                add(key, value);
            }
        }
        Some(Value::Object(map)) => {
            for (key, value) in map {
                add(Some(&Value::String(key.clone())), Some(value));
            }
        }
        _ => {}
    }
    seen.into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect()
}

/// The messaging systems the Queues product knows: each by its value, its display name and
/// the other values it is written as (`MESSAGING_SYSTEMS`).
const MESSAGING_SYSTEMS: &[(&str, &str, &[&str])] = &[
    ("kafka", "Apache Kafka", &[]),
    ("rabbitmq", "RabbitMQ", &[]),
    (
        "activemq",
        "Apache ActiveMQ",
        &["artemis", "activemq_artemis"],
    ),
    ("jms", "JMS", &[]),
    ("aws_sqs", "Amazon SQS", &["aws.sqs", "amazonsqs", "sqs"]),
    ("aws.sns", "Amazon SNS", &["aws_sns", "amazonsns", "sns"]),
    (
        "gcp_pubsub",
        "Google Cloud Pub/Sub",
        &["gcp.pubsub", "pubsub", "google_pubsub"],
    ),
    (
        "servicebus",
        "Azure Service Bus",
        &[
            "azure_servicebus",
            "azure.servicebus",
            "microsoft.servicebus",
        ],
    ),
    (
        "eventhubs",
        "Azure Event Hubs",
        &["azure_eventhubs", "azure.eventhubs", "microsoft.eventhub"],
    ),
    (
        "eventgrid",
        "Azure Event Grid",
        &["azure_eventgrid", "azure.eventgrid", "microsoft.eventgrid"],
    ),
    ("pulsar", "Apache Pulsar", &["apache_pulsar"]),
    ("rocketmq", "Apache RocketMQ", &[]),
    ("nats", "NATS", &["jetstream"]),
    ("bullmq", "BullMQ", &[]),
];

/// The system written as `canonical` (lower case, trimmed), aliases accepted.
fn messaging_system(canonical: &str) -> Option<(&'static str, &'static str)> {
    MESSAGING_SYSTEMS
        .iter()
        .find(|(system, _, aliases)| *system == canonical || aliases.contains(&canonical))
        .map(|(system, display, _)| (*system, *display))
}

/// `WELL_FORMED_SYSTEM_PATTERN`: a lowercase letter or digit, then letters, digits, `.`, `_` or
/// `-`, at most 64 in all.
fn is_well_formed_system(text: &str) -> bool {
    let mut chars = text.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && text.chars().count() <= 64
        && chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// `getMessagingSystemRuleMatchValues`: the values a rule's messaging system pattern is matched
/// against - the system's own value and its display name, each once, empty ones dropped; an
/// unknown system as stored.
pub fn messaging_system_values(system: Option<&str>) -> Vec<String> {
    let raw = js::trim(system.unwrap_or_default()).to_string();
    let canonical_raw = raw.to_lowercase();
    // `normalizeMessagingSystem(raw) || raw`.
    let canonical = if canonical_raw.is_empty() || canonical_raw == "spring_integration" {
        raw.clone()
    } else if let Some((system, _)) = messaging_system(&canonical_raw) {
        system.to_string()
    } else if is_well_formed_system(&canonical_raw) {
        canonical_raw
    } else {
        raw.clone()
    };
    // `getMessagingSystemDisplayName(canonical)`.
    let display = messaging_system(&js::trim(&canonical).to_lowercase())
        .map(|(_, display)| display.to_string())
        .unwrap_or_else(|| js::trim(&canonical).to_string());
    let mut values: Vec<String> = Vec::new();
    for value in [canonical, display] {
        if !value.is_empty() && !values.contains(&value) {
            values.push(value);
        }
    }
    values
}

/// A text a rule sets: one that is not empty.
fn set_text<'a>(rule: &'a PgRow, column: &str) -> Option<&'a str> {
    text_of(rule, column).filter(|text| !text.is_empty())
}

/// Whether `value` meets the pattern a rule of `kind` set: a pattern that cannot run matches
/// nothing.
fn pattern_matches(kind: &RuledResource, pattern: &str, value: &str) -> bool {
    match kind.matched_as {
        Patterns::Regex => rule_patterns::test_regex(pattern, value) == Some(true),
        Patterns::RegexOrWildcard => rule_patterns::matches(Some(value), Some(pattern)),
    }
}

/// `doesMatchLegacyRule`: one of the resource's labels the rule names, when it names any; each
/// pattern it sets matched against what the resource holds, which must not be empty; and the
/// kind's own.
fn matches_legacy_rule(kind: &RuledResource, rule: &PgRow, resource: &PgRow) -> bool {
    if let Some(labels) = kind.labels {
        let wanted = list_ids(rule, labels);
        let has = list_ids(resource, "labels");
        if !wanted.is_empty() && !wanted.iter().any(|id| holds(&has, id)) {
            return false;
        }
    }
    for (rule_column, resource_column) in kind.patterns {
        let Some(pattern) = set_text(rule, rule_column) else {
            continue;
        };
        let value = text_of(resource, resource_column).unwrap_or_default();
        if value.is_empty() || !pattern_matches(kind, pattern, value) {
            return false;
        }
    }
    let (pattern_column, values) = match kind.extra {
        Extra::Nothing | Extra::OpenStackScope => return true,
        Extra::CloudTags | Extra::CloudTagsOfKind => (
            "cloudTagPattern",
            cloud_tag_values(resource.get("cloudTags")),
        ),
        Extra::MessagingSystem => (
            "messageQueueSystemPattern",
            messaging_system_values(text_of(resource, "messagingSystem")),
        ),
    };
    match set_text(rule, pattern_column) {
        None => true,
        Some(pattern) => values
            .iter()
            .any(|value| pattern_matches(kind, pattern, value)),
    }
}

/// `doesCloudRuleApplyToKind`: a rule that names no product is for every row; else for the
/// rows of its product, a row with no kind an environment.
fn does_cloud_rule_apply(rule: &PgRow, resource: &PgRow) -> bool {
    let Some(rule_kind) = set_text(rule, "cloudResourceKind") else {
        return true;
    };
    let row_kind = if text_of(resource, "cloudResourceKind") == Some("resource") {
        "resource"
    } else {
        "environment"
    };
    rule_kind == row_kind
}

/// `isOpenStackRuleScoped`: the rule names an OpenStack project or a domain.
pub(crate) fn is_open_stack_rule_scoped(rule: &PgRow) -> bool {
    ["openStackProjectId", "openStackDomainId"]
        .iter()
        .any(|column| !js::trim(text_of(rule, column).unwrap_or_default()).is_empty())
}

/// `doesMatchRule`: by its conditions when it has any (a rule whose conditions are an empty list
/// matching every resource), else by its columns.
pub fn matches_rule(kind: &RuledResource, rule: &PgRow, resource: &PgRow) -> bool {
    match kind.extra {
        Extra::CloudTagsOfKind if !does_cloud_rule_apply(rule, resource) => return false,
        Extra::OpenStackScope if is_open_stack_rule_scoped(rule) => return false,
        _ => {}
    }
    matches_rule_conditions(kind, rule, resource)
}

/// The rule's conditions on the resource alone (`RuleCriteriaMatcher.matchesWithLegacySync`):
/// what an OpenStack rule on a project or domain asks of its cloud
/// (`doesOpenStackCloudMatchRule`).
pub(crate) fn matches_rule_conditions(
    kind: &RuledResource,
    rule: &PgRow,
    resource: &PgRow,
) -> bool {
    RuleQuestions::of(rule, &kind.legacy_columns(), true)
        .matches(&|asked| Some(matches_legacy_rule(kind, asked, resource)))
        .unwrap_or(false)
}

//! The label and owner rules of a project's resources (Node's `<Resource>LabelRuleEngineService`
//! and `<Resource>OwnerRuleEngineService`, #14664), applied two ways with one evaluation, as
//! Node's engines applied them with one `applyRules`:
//!
//! - as a resource is created ([`apply_rules_to_new_resource`], `applyRulesTo<Resource>`): every
//!   enabled rule of its project, the label rules first, then the owner rules, which read what
//!   the label rules added. [`NewResourceRuleHooks`] apply them to what is created through a
//!   table; ingest and discovery, which create resources with SQL of their own, call it for each
//!   resource they create;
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

use crate::feed::{
    columns, create_feed_item, display_name, invitee_name, member_name, pending_invitee_name,
    text_of, FeedItem, FeedTable,
};
use crate::js;
use crate::owner_feeds::{record_automatic_assignments, OwnedResource, OWNED_RESOURCES};
use crate::rule_matching::RuleQuestions;
use crate::rule_patterns;
use crate::slo_owners::slo_markdown_link;
use crate::{DashboardUrl, ModelHookDeps};
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::{
    find_relation, find_table, join_table_columns, DbError, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_wire::LIMIT_PER_PROJECT;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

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

fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

fn refused(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

fn database(error: &sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// The ids a list column of `row` holds, each once, in order.
fn list_ids(row: &PgRow, column: &str) -> Vec<String> {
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
fn monitor_rule_name(rule: &PgRow) -> String {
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
async fn enabled_rules(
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
fn is_open_stack_rule_scoped(rule: &PgRow) -> bool {
    ["openStackProjectId", "openStackDomainId"]
        .iter()
        .any(|column| !js::trim(text_of(rule, column).unwrap_or_default()).is_empty())
}

/// `doesMatchRule`: by its conditions when it has any (a rule whose conditions are an empty list
/// matching every resource), else by its columns.
fn matches_rule(kind: &RuledResource, rule: &PgRow, resource: &PgRow) -> bool {
    match kind.extra {
        Extra::CloudTagsOfKind if !does_cloud_rule_apply(rule, resource) => return false,
        Extra::OpenStackScope if is_open_stack_rule_scoped(rule) => return false,
        _ => {}
    }
    RuleQuestions::of(rule, &kind.legacy_columns(), true)
        .matches(&|asked| Some(matches_legacy_rule(kind, asked, resource)))
        .unwrap_or(false)
}

// ============================================================================
// What a run writes
// ============================================================================

/// The resource as its rules read it: what they match, and its labels; `None` when it is gone.
async fn read_resource(
    service: &PgService,
    kind: &RuledResource,
    id: Uuid,
) -> Result<Option<PgRow>, DbError> {
    let mut select = columns(&kind.record_columns());
    if kind.labels.is_some() {
        select.insert("labels".to_string(), json!({ "_id": true }));
    }
    let query = Map::from_iter([("_id".to_string(), json!(id.to_string()))]);
    let found = service
        .find_by(
            table(kind.table)?,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

/// Of `ids`, the labels of the project, in the order they are named
/// (`RuleRecordScope.keepIdsInProject`): a rule saved before its labels were checked may name
/// another project's.
async fn labels_of_project(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[String],
) -> Result<Vec<Uuid>, DbError> {
    let wanted: Vec<Uuid> = ids
        .iter()
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let kept: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Label"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&wanted)
    .fetch_all(pool)
    .await
    .map_err(|error| database(&error))?;
    let (kept, dropped): (Vec<Uuid>, Vec<Uuid>) =
        wanted.into_iter().partition(|id| kept.contains(id));
    if !dropped.is_empty() {
        tracing::warn!(
            %project_id,
            "Some labels of a label rule are not in this project and were not added: {dropped:?}"
        );
    }
    Ok(kept)
}

/// Adds `labels` to the resource with the one statement of the relation's join table, and has
/// the audit log say who added them (`RuleAddedLabels.add`). Answers how many it added.
async fn add_labels(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    id: Uuid,
    labels: &[Uuid],
) -> Result<usize, DbError> {
    let resources = table(scope.kind.table)?;
    let relation = find_relation(resources, "labels").ok_or_else(|| {
        DbError::Database(format!("{} has no labels to add to.", scope.kind.table))
    })?;
    let join_table = relation.join_table.ok_or_else(|| {
        DbError::Database(format!(
            "{}'s labels are kept in no table.",
            scope.kind.table
        ))
    })?;
    let (record_column, label_column) = join_table_columns(resources, relation);
    // The names are the schema's own, never the caller's.
    let sql = format!(
        r#"INSERT INTO "{join_table}" ("{record_column}", "{label_column}")
           SELECT $1::uuid, label FROM UNNEST($2::uuid[]) AS label
           ON CONFLICT DO NOTHING"#
    );
    let written = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(labels)
        .execute(pool)
        .await
        .map_err(|error| database(&error))?;
    let added = usize::try_from(written.rows_affected()).unwrap_or(0);
    if added > 0 {
        service
            .record_update_in_audit_log(resources, id, scope.project_id, &scope.by)
            .await;
    }
    Ok(added)
}

/// Adds `id` to `ids` unless it is there already.
fn push_once(ids: &mut Vec<String>, id: &str) {
    if !ids.iter().any(|known| known == id) {
        ids.push(id.to_string());
    }
}

/// Applies label `rules` to one resource (`applyRules` of a label rule engine): the labels of
/// every rule that matches it, each once, that are the project's and that it has not, in one
/// statement, with one feed item naming the rules - those that add a label, or on a monitor
/// every rule that matched. Every rule is matched against the resource as it was before any of
/// them added a label.
async fn apply_label_rules(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    rules: &[PgRow],
    id: Uuid,
) -> Result<Applied, DbError> {
    let kind = scope.kind;
    if rules.is_empty() {
        return Ok(Applied::NO_MATCH);
    }
    let Some(resource) = read_resource(service, kind, id).await? else {
        return Ok(Applied::NO_MATCH);
    };
    let mut wanted: Vec<String> = Vec::new();
    let mut credited: Vec<String> = Vec::new();
    let mut matched_any = false;
    for rule in rules {
        if !matches_rule(kind, rule, &resource) {
            continue;
        }
        matched_any = true;
        let labels = list_ids(rule, "labelsToAdd");
        if kind.feed == Feed::Monitor {
            credited.push(monitor_rule_name(rule));
        } else if !labels.is_empty() {
            credited.push(rule_name(rule));
        }
        for label in &labels {
            push_once(&mut wanted, label);
        }
    }
    if !matched_any {
        return Ok(Applied::NO_MATCH);
    }
    let has = list_ids(&resource, "labels");
    let new: Vec<String> = wanted
        .into_iter()
        .filter(|label| !holds(&has, label))
        .collect();
    let new = labels_of_project(pool, scope.project_id, &new).await?;
    if new.is_empty() {
        return Ok(Applied::ALREADY_APPLIED);
    }
    let added = add_labels(pool, service, scope, id, &new).await?;
    if added == 0 {
        return Ok(Applied::ALREADY_APPLIED);
    }
    if kind.records_assignments {
        let ids: Vec<String> = new.iter().map(Uuid::to_string).collect();
        record_automatic_assignments(service, kind.table, &id.to_string(), "labelIds", &ids).await;
    }
    write_rule_feed(pool, service, scope, id, &credited, RuleDid::Labelled(&new)).await;
    Ok(Applied::updated(added))
}

/// What became of one owner a rule names (`OwnerAddOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerAdd {
    Added,
    AlreadyOwner,
    NotProjectMember,
    NotProjectRecord,
}

/// What the project-reference check of an owner row answers for a team or a person that is not
/// the project's (`ProjectScopedReferenceException`).
const NOT_IN_PROJECT: &str = " references records that are not in this project: ";

/// `TeamMemberService.isUserMemberOfProject`: the person accepted a membership of the project.
async fn is_project_member(
    pool: &PgPool,
    project_id: Uuid,
    user_id: &str,
) -> Result<bool, DbError> {
    let Ok(user_id) = Uuid::try_parse(user_id) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL)"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|error| database(&error))
}

/// `OwnerRuleAssignment.createOwnerWithOutcome`: the owner row, written through its table as
/// the rules write - a person who is not a member of the project skipped, a row there already
/// answered as such, and a team that is not the project's too.
async fn create_owner(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    id: Uuid,
    (column, owner_id): (&str, &str),
    notify: bool,
) -> Result<OwnerAdd, DbError> {
    let kind = scope.kind;
    if column == "userId" && !is_project_member(pool, scope.project_id, owner_id).await? {
        return Ok(OwnerAdd::NotProjectMember);
    }
    let owner = Map::from_iter([
        (kind.record_column.to_string(), json!(id.to_string())),
        ("projectId".to_string(), json!(scope.project())),
        (column.to_string(), json!(owner_id)),
        ("isOwnerNotified".to_string(), json!(!notify)),
    ]);
    match service
        .create(
            table(&kind.owner_table(column))?,
            owner,
            &scope.by,
            Vec::new(),
        )
        .await
    {
        Ok(_) => Ok(OwnerAdd::Added),
        Err(DbError::ValueTaken { .. } | DbError::NameTaken { .. }) => Ok(OwnerAdd::AlreadyOwner),
        Err(DbError::BadData(message)) if message.contains(NOT_IN_PROJECT) => {
            Ok(OwnerAdd::NotProjectRecord)
        }
        Err(error) => Err(error),
    }
}

/// Of `ids`, the owners of `column` the resource has not yet (`getOwnersNotYetAssigned`).
async fn owners_not_yet_assigned(
    service: &PgService,
    scope: &Scope<'_>,
    id: Uuid,
    column: &str,
    ids: &[String],
) -> Result<Vec<String>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let kind = scope.kind;
    let query = Map::from_iter([
        (kind.record_column.to_string(), json!(id.to_string())),
        (
            column.to_string(),
            json!({ "_type": "Includes", "value": ids }),
        ),
    ]);
    let found = service
        .find_by(
            table(&kind.owner_table(column))?,
            query,
            Some(&columns(&[column])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let there: Vec<String> = found
        .rows
        .iter()
        .filter_map(|row| row.get(column).and_then(read_id))
        .collect();
    Ok(ids
        .iter()
        .filter(|owner| !holds(&there, owner))
        .cloned()
        .collect())
}

/// An owner a rule named that was not added, and why (`OwnerNotAdded`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnerNotAdded {
    column: &'static str,
    id: String,
    /// Refused by the owner's table, rather than skipped as not the project's: an SLO's owner
    /// rule counts it as one it could not add, and its log says so.
    refusal: Option<String>,
}

/// What a run added to one resource, and what it skipped (`OwnersAdded`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OwnersAdded {
    user_ids: Vec<String>,
    team_ids: Vec<String>,
    not_added: Vec<OwnerNotAdded>,
}

impl OwnersAdded {
    fn added(&self) -> usize {
        self.user_ids.len() + self.team_ids.len()
    }

    fn is_empty(&self) -> bool {
        self.added() == 0 && self.not_added.is_empty()
    }

    /// `OwnerRuleFeed.getResult`: updated by the owners added; failed when every owner it had
    /// to add was skipped; applied already when the resource had them all.
    fn result(&self) -> Applied {
        match (self.added(), self.not_added.is_empty()) {
            (0, true) => Applied::ALREADY_APPLIED,
            (0, false) => Applied::FAILED,
            (added, _) => Applied::updated(added),
        }
    }
}

/// The owners the matching rules of one resource name, each once, apart by whether their rule
/// tells them (`usersByNotify`, `teamsByNotify`).
#[derive(Debug, Default)]
struct OwnersNamed {
    /// The people and teams of the rules that tell their owners.
    told: (Vec<String>, Vec<String>),
    /// Those of the rules that add them without a word.
    untold: (Vec<String>, Vec<String>),
    /// Every person named, each once.
    users: Vec<String>,
    /// Every team named, each once.
    teams: Vec<String>,
}

/// Takes `id` out of `left`, answering whether it was there (`Set.delete`).
fn take(left: &mut Vec<String>, id: &str) -> bool {
    match left.iter().position(|known| known.eq_ignore_ascii_case(id)) {
        Some(at) => {
            left.remove(at);
            true
        }
        None => false,
    }
}

/// `OwnerRuleFeed.getRulesThatAdded`: of the rules that matched, those that name an owner the
/// rules added - each of several rules naming one owner who was added.
fn rules_that_added<'a>(rules: &[&'a PgRow], outcome: &OwnersAdded) -> Vec<&'a PgRow> {
    rules
        .iter()
        .copied()
        .filter(|rule| {
            list_ids(rule, "ownerUsers")
                .iter()
                .any(|user| holds(&outcome.user_ids, user))
                || list_ids(rule, "ownerTeams")
                    .iter()
                    .any(|team| holds(&outcome.team_ids, team))
        })
        .collect()
}

/// Applies owner `rules` to one resource (`applyRules` of an owner rule engine): the people and
/// teams of every rule that matches it, each once, that it has not yet - those of a rule that
/// tells its owners first, so an owner two rules disagree about is added once, and told.
async fn apply_owner_rules(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    rules: &[PgRow],
    id: Uuid,
) -> Result<Applied, DbError> {
    let kind = scope.kind;
    if rules.is_empty() {
        return Ok(Applied::NO_MATCH);
    }
    let Some(resource) = read_resource(service, kind, id).await? else {
        return Ok(Applied::NO_MATCH);
    };
    let mut named = OwnersNamed::default();
    // The rules that matched and name an owner.
    let mut matched: Vec<&PgRow> = Vec::new();
    let mut matched_any = false;
    for rule in rules {
        if !matches_rule(kind, rule, &resource) {
            continue;
        }
        matched_any = true;
        let tells = rule.get("notifyOwners") != Some(&Value::Bool(false)) && scope.notify_owners;
        let (users, teams) = if tells {
            &mut named.told
        } else {
            &mut named.untold
        };
        let rule_users = list_ids(rule, "ownerUsers");
        let rule_teams = list_ids(rule, "ownerTeams");
        for user in &rule_users {
            push_once(users, user);
            push_once(&mut named.users, user);
        }
        for team in &rule_teams {
            push_once(teams, team);
            push_once(&mut named.teams, team);
        }
        if !rule_users.is_empty() || !rule_teams.is_empty() {
            matched.push(rule);
        }
    }
    if !matched_any {
        return Ok(Applied::NO_MATCH);
    }
    // The rules that matched name no owners, so there is nothing to add.
    if matched.is_empty() {
        return Ok(Applied::ALREADY_APPLIED);
    }
    let mut users_left =
        owners_not_yet_assigned(service, scope, id, "userId", &named.users).await?;
    let mut teams_left =
        owners_not_yet_assigned(service, scope, id, "teamId", &named.teams).await?;
    let mut outcome = OwnersAdded::default();
    for (notify, (users, teams)) in [(true, &named.told), (false, &named.untold)] {
        let users: Vec<String> = users
            .iter()
            .filter(|user| take(&mut users_left, user))
            .cloned()
            .collect();
        let teams: Vec<String> = teams
            .iter()
            .filter(|team| take(&mut teams_left, team))
            .cloned()
            .collect();
        // `addOwners` adds a resource's teams first; the engines of the others add its people
        // first.
        let order: [(&'static str, &[String]); 2] = if kind.owner_writes == OwnerWrites::AddOwners {
            [("teamId", teams.as_slice()), ("userId", users.as_slice())]
        } else {
            [("userId", users.as_slice()), ("teamId", teams.as_slice())]
        };
        for (column, ids) in order {
            for owner_id in ids {
                let owner = (column, owner_id.as_str());
                let added = create_owner(pool, service, scope, id, owner, notify).await;
                let added = match added {
                    Ok(added) => added,
                    // An SLO's owner rule counts an owner its table refuses as one it could not
                    // add, and goes on.
                    Err(DbError::BadData(why)) if kind.owner_writes == OwnerWrites::Slo => {
                        outcome.not_added.push(OwnerNotAdded {
                            column,
                            id: owner_id.clone(),
                            refusal: Some(why),
                        });
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                match added {
                    OwnerAdd::Added if column == "userId" => {
                        outcome.user_ids.push(owner_id.clone());
                    }
                    OwnerAdd::Added => outcome.team_ids.push(owner_id.clone()),
                    OwnerAdd::AlreadyOwner => {}
                    OwnerAdd::NotProjectMember | OwnerAdd::NotProjectRecord => {
                        outcome.not_added.push(OwnerNotAdded {
                            column,
                            id: owner_id.clone(),
                            refusal: None,
                        });
                    }
                }
            }
        }
    }
    if !outcome.not_added.is_empty() {
        let skipped: Vec<String> = outcome
            .not_added
            .iter()
            .map(|owner| {
                let what = if owner.column == "userId" {
                    "user"
                } else {
                    "team"
                };
                match &owner.refusal {
                    Some(why) => format!("{what} {} ({why})", owner.id),
                    None => format!("{what} {}", owner.id),
                }
            })
            .collect();
        tracing::warn!(
            project_id = %scope.project_id,
            "{}OwnerRuleEngine did not add {} of the owners its rules name to {} {id}: {}",
            kind.table,
            outcome.not_added.len(),
            kind.noun,
            skipped.join(", ")
        );
    }
    if kind.owner_writes == OwnerWrites::AddOwners && outcome.is_empty() {
        return Ok(Applied::ALREADY_APPLIED);
    }
    if outcome.added() == 0 && kind.owner_writes != OwnerWrites::AddOwners {
        return Ok(outcome.result());
    }
    if kind.records_assignments {
        let record = id.to_string();
        for (assigned, ids) in [
            ("ownerUserIds", &outcome.user_ids),
            ("ownerTeamIds", &outcome.team_ids),
        ] {
            record_automatic_assignments(service, kind.table, &record, assigned, ids).await;
        }
    }
    // An SLO's and a monitor's feed credit every rule that matched and names an owner; the
    // others' the rules that brought an owner who was added.
    let credited: Vec<String> = match kind.feed {
        Feed::Nothing => Vec::new(),
        Feed::Monitor => matched.iter().map(|rule| monitor_rule_name(rule)).collect(),
        Feed::Slo => matched.iter().map(|rule| rule_name(rule)).collect(),
        Feed::Owned => rules_that_added(&matched, &outcome)
            .into_iter()
            .map(rule_name)
            .collect(),
    };
    write_rule_feed(
        pool,
        service,
        scope,
        id,
        &credited,
        RuleDid::Owned(&outcome),
    )
    .await;
    Ok(outcome.result())
}

// ============================================================================
// Feed items
// ============================================================================

/// What a rule did to a resource, for its feed.
enum RuleDid<'a> {
    /// Added these labels.
    Labelled(&'a [Uuid]),
    /// Added, or skipped, these owners.
    Owned(&'a OwnersAdded),
}

/// `RuleFeedMarkdown.matchedRulesLine`: `**<kind> rules that matched**: `a`, `b`` - in bold
/// rather than as code for an SLO.
fn matched_rules_line(rule_kind: &str, rule_names: &[String], in_bold: bool) -> MarkdownText {
    let names: Vec<MarkdownText> = rule_names
        .iter()
        .map(|name| {
            if in_bold {
                FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)])
            } else {
                FeedMarkdown::code(name)
            }
        })
        .collect();
    let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
    let opening = format!("**{rule_kind} rules that matched**: ");
    let joined = FeedMarkdown::join(&names, ", ");
    FeedMarkdown::template(&[opening.as_str(), ""], &[MarkdownArg::Markdown(&joined)])
}

/// `RuleFeedMarkdown.executedLine`: `🏷️ **Monitor Label Rule executed:** **Prod**`, or "Rules"
/// and every rule's name.
fn executed_line(emoji: &str, rule_kind: &str, rule_names: &[String]) -> MarkdownText {
    let names: Vec<MarkdownText> = rule_names
        .iter()
        .map(|name| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)]))
        .collect();
    let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&names, ", ");
    let plural = if rule_names.len() > 1 { "s" } else { "" };
    let opening = format!("{emoji} **{rule_kind}{plural} executed:** ");
    FeedMarkdown::template(&[opening.as_str(), ""], &[MarkdownArg::Markdown(&joined)])
}

/// "🏷️ 2 label(s) were attached to [Host web-1](…) by label rule." or "👥 Owners were added to
/// [Host web-1](…) by 1 owner rule.", and the rules beside it.
fn resource_feed_lines(
    did: &RuleDid<'_>,
    link: &MarkdownText,
    rule_names: &[String],
    in_bold: bool,
) -> (MarkdownText, MarkdownText) {
    let rules = if rule_names.len() == 1 {
        "rule"
    } else {
        "rules"
    };
    match did {
        RuleDid::Labelled(labels) => {
            let opening = format!("🏷️ {} label(s) were attached to ", labels.len());
            let closing = format!(" by label {rules}.");
            let info = FeedMarkdown::template(
                &[opening.as_str(), closing.as_str()],
                &[MarkdownArg::Markdown(link)],
            );
            (info, matched_rules_line("Label", rule_names, in_bold))
        }
        RuleDid::Owned(_) => {
            let closing = format!(" by {} owner {rules}.", rule_names.len());
            let info = FeedMarkdown::template(
                &["👥 Owners were added to ", closing.as_str()],
                &[MarkdownArg::Markdown(link)],
            );
            (info, matched_rules_line("Owner", rule_names, in_bold))
        }
    }
}

/// The names of `labels` that have one, in their order (`LabelService.findBy`).
async fn label_names(pool: &PgPool, labels: &[Uuid]) -> Result<Vec<String>, DbError> {
    let rows: Vec<(Uuid, Option<String>)> =
        sqlx::query_as(r#"SELECT "_id", "name" FROM "Label" WHERE "_id" = ANY($1)"#)
            .bind(labels)
            .fetch_all(pool)
            .await
            .map_err(|error| database(&error))?;
    Ok(labels
        .iter()
        .filter_map(|label| rows.iter().find(|(id, _)| id == label))
        .filter_map(|(_, name)| name.clone().filter(|name| !name.is_empty()))
        .collect())
}

/// A person as a rule's feed names them (`FeedPersonNameRule.getName`): someone only invited to
/// the project by the name typed for them; a member by their name, else their address's.
async fn person_name(
    service: &PgService,
    project_id: &str,
    user: &PgRow,
) -> Result<String, DbError> {
    let user_id = user.get("_id").and_then(read_id).unwrap_or_default();
    Ok(
        match pending_invitee_name(service, &user_id, project_id).await? {
            Some(typed) => invitee_name(typed.as_deref()),
            None => member_name(text_of(user, "name"), text_of(user, "email")),
        },
    )
}

/// The people `ids`, as the feed reads them, in their order.
async fn read_people(service: &PgService, ids: &[String]) -> Result<Vec<PgRow>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    )]);
    let found = service
        .find_by(
            table("User")?,
            query,
            Some(&columns(&["_id", "name", "email"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(ids
        .iter()
        .filter_map(|id| {
            found
                .rows
                .iter()
                .find(|user| {
                    user.get("_id")
                        .and_then(read_id)
                        .is_some_and(|known| known.eq_ignore_ascii_case(id))
                })
                .cloned()
        })
        .collect())
}

/// The names of the teams `ids` that are there, in their order.
async fn read_team_names(service: &PgService, ids: &[String]) -> Result<Vec<String>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    )]);
    let found = service
        .find_by(
            table("Team")?,
            query,
            Some(&columns(&["_id", "name"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(ids
        .iter()
        .filter_map(|id| {
            found.rows.iter().find(|team| {
                team.get("_id")
                    .and_then(read_id)
                    .is_some_and(|known| known.eq_ignore_ascii_case(id))
            })
        })
        .map(|team| {
            text_of(team, "name")
                .filter(|name| !name.is_empty())
                .unwrap_or("Unnamed Team")
                .to_string()
        })
        .collect())
}

/// `OwnerRuleFeed.readOutcome`: "Assigned the following owners to the monitor:" with the owners
/// added, and "Did not assign the following owners to the monitor:" with each owner skipped and
/// why - a part with no owner in it left out.
async fn owner_outcome(
    service: &PgService,
    project_id: &str,
    record_noun: &str,
    outcome: &OwnersAdded,
) -> Result<MarkdownText, DbError> {
    let skipped_users: Vec<String> = outcome
        .not_added
        .iter()
        .filter(|owner| owner.column == "userId")
        .map(|owner| owner.id.clone())
        .collect();
    let added_users = read_people(service, &outcome.user_ids).await?;
    let skipped_people = read_people(service, &skipped_users).await?;
    let team_names = read_team_names(service, &outcome.team_ids).await?;

    let mut parts: Vec<MarkdownText> = Vec::new();
    if outcome.added() > 0 {
        let mut owners: Vec<MarkdownText> = Vec::new();
        for user in &added_users {
            let name = person_name(service, project_id, user).await?;
            let name = if name.is_empty() {
                "Unknown User".to_string()
            } else {
                name
            };
            owners.push(FeedMarkdown::template(
                &["👤 ", ""],
                &[MarkdownArg::Text(&name)],
            ));
        }
        for team in &team_names {
            owners.push(FeedMarkdown::template(
                &["👥 ", ""],
                &[MarkdownArg::Text(team)],
            ));
        }
        let named = owners.len();
        let owners: Vec<MarkdownArg<'_>> = owners.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&owners, Some("(no named owners)"));
        let plural = if named == 1 { "" } else { "s" };
        let opening = format!("Assigned the following owner{plural} to the {record_noun}:\n");
        parts.push(FeedMarkdown::template(
            &[opening.as_str(), ""],
            &[MarkdownArg::Markdown(&list)],
        ));
    }
    if !outcome.not_added.is_empty() {
        let mut owners: Vec<MarkdownText> = Vec::new();
        // People first, then teams, as the owners added are listed.
        for owner in outcome
            .not_added
            .iter()
            .filter(|owner| owner.column == "userId")
        {
            let user = skipped_people.iter().find(|user| {
                user.get("_id")
                    .and_then(read_id)
                    .is_some_and(|known| known.eq_ignore_ascii_case(&owner.id))
            });
            let invited = pending_invitee_name(service, &owner.id, project_id).await?;
            owners.push(match invited {
                Some(typed) => {
                    let typed = display_name(typed.as_deref());
                    if typed.is_empty() {
                        FeedMarkdown::template(
                            &["👤 Someone who has not accepted the invitation to this project yet"],
                            &[],
                        )
                    } else {
                        FeedMarkdown::template(
                            &[
                                "👤 ",
                                ", who has not accepted the invitation to this project yet",
                            ],
                            &[MarkdownArg::Text(&typed)],
                        )
                    }
                }
                None => {
                    let name = user
                        .map(|user| member_name(text_of(user, "name"), text_of(user, "email")))
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "Unknown User".to_string());
                    FeedMarkdown::template(
                        &["👤 ", ", who is not a member of this project"],
                        &[MarkdownArg::Text(&name)],
                    )
                }
            });
        }
        for owner in outcome
            .not_added
            .iter()
            .filter(|owner| owner.column == "teamId")
        {
            let code = FeedMarkdown::code(&owner.id);
            owners.push(FeedMarkdown::template(
                &["👥 A team that is not one of this project's teams (", ")"],
                &[MarkdownArg::Markdown(&code)],
            ));
        }
        let owners: Vec<MarkdownArg<'_>> = owners.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&owners, None);
        let plural = if outcome.not_added.len() == 1 {
            ""
        } else {
            "s"
        };
        let opening = format!("Did not assign the following owner{plural} to the {record_noun}:\n");
        parts.push(FeedMarkdown::template(
            &[opening.as_str(), ""],
            &[MarkdownArg::Markdown(&list)],
        ));
    }
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    Ok(FeedMarkdown::join(&parts, "\n\n"))
}

/// A monitor's feed item: the rules that ran, and what they added (`createRuleExecutedFeedItem`).
async fn monitor_feed_item(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    names: &[String],
    did: &RuleDid<'_>,
) -> Result<(String, MarkdownText), DbError> {
    Ok(match did {
        RuleDid::Labelled(labels) => {
            let label_names = label_names(pool, labels).await?;
            let names_list: Vec<MarkdownArg<'_>> = label_names
                .iter()
                .map(|name| MarkdownArg::Text(name.as_str()))
                .collect();
            let list = FeedMarkdown::bullet_list(&names_list, Some("(no named labels)"));
            let line = executed_line("🏷️", "Monitor Label Rule", names);
            let plural = if label_names.len() == 1 { "" } else { "s" };
            let middle = format!("\n\nAdded the following label{plural} to the monitor:\n");
            (
                "LabelRuleExecuted".to_string(),
                FeedMarkdown::template(
                    &["", middle.as_str(), ""],
                    &[MarkdownArg::Markdown(&line), MarkdownArg::Markdown(&list)],
                ),
            )
        }
        RuleDid::Owned(outcome) => {
            let line = executed_line("🛡️", "Monitor Owner Rule", names);
            let what = owner_outcome(service, &scope.project(), "monitor", outcome).await?;
            (
                "OwnerRuleExecuted".to_string(),
                FeedMarkdown::template(
                    &["", "\n\n", ""],
                    &[MarkdownArg::Markdown(&line), MarkdownArg::Markdown(&what)],
                ),
            )
        }
    })
}

/// The feed item that says which rules did it, `names`, on a resource that keeps a feed its
/// engines write: labels or owners arriving from a rule rather than from a person is what its
/// page cannot explain. A feed item that cannot be written is logged: what the rules added stays.
async fn write_rule_feed(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    id: Uuid,
    names: &[String],
    did: RuleDid<'_>,
) {
    let kind = scope.kind;
    let project = scope.project();
    let record = id.to_string();
    let item = match kind.feed {
        Feed::Nothing => return,
        Feed::Monitor => monitor_feed_item(pool, service, scope, names, &did)
            .await
            .map(|(event, info)| (MONITOR_FEED, event, info, None, INDIGO_500)),
        Feed::Owned | Feed::Slo => {
            let link = match kind.feed {
                Feed::Slo => slo_markdown_link(service, scope.dashboard_url, &project, &record)
                    .await
                    .map(|link| (SLO_FEED, link)),
                _ => match kind.owned() {
                    Some(owned) => owned
                        .link
                        .markdown_link(kind.table, service, scope.dashboard_url, &project, &record)
                        .await
                        .map(|link| (owned.feed, link)),
                    None => Err(DbError::Database(format!(
                        "{} keeps no feed for its rules to write in.",
                        kind.table
                    ))),
                },
            };
            link.map(|(feed, link)| {
                let (info, more) = resource_feed_lines(&did, &link, names, kind.feed == Feed::Slo);
                let event = match &did {
                    RuleDid::Labelled(_) => "LabelRuleExecuted",
                    RuleDid::Owned(_) => "OwnerRuleExecuted",
                };
                (feed, event.to_string(), info, Some(more), PURPLE_500)
            })
        }
    };
    match item {
        Ok((feed, event_type, info, more, color)) => {
            create_feed_item(
                service,
                feed,
                FeedItem {
                    record_id: record,
                    project_id: project,
                    event_type,
                    feed_info_in_markdown: info.as_str().to_string(),
                    more_information_in_markdown: more.map(|more| more.as_str().to_string()),
                    display_color: Some(color.to_string()),
                    ..FeedItem::default()
                },
            )
            .await;
        }
        Err(error) => tracing::error!(
            project_id = %project,
            "Error writing the rule feed item of {} {record}: {error}",
            kind.noun,
        ),
    }
}

// ============================================================================
// A pass
// ============================================================================

/// Runs one pass of Run now on a resource rule (`RuleRunner.runPass`): the rule, refused when it
/// cannot run, applied to the next of the project's resources of its kind, on behalf of whoever
/// ran it. A resource the rule could not be applied to is counted as failed, and logged.
pub async fn run_resource_pass(
    pool: &PgPool,
    service: &PgService,
    dashboard_url: &DashboardUrl,
    asked: &ResourceRulePass,
) -> Result<ResourcePassResult, DbError> {
    let rule = rule_to_run(service, asked).await?;
    let resources = resources_of_pass(pool, asked, &rule).await?;
    let scope = Scope {
        kind: asked.kind,
        project_id: asked.project_id,
        by: asked.props.on_behalf_of(),
        notify_owners: asked.notify_owners,
        dashboard_url,
    };
    let mut result = ResourcePassResult {
        resources_evaluated: resources.len(),
        owners_notified: asked.action == ResourceRuleAction::AddOwners
            && asked.notify_owners
            && rule.get("notifyOwners") != Some(&Value::Bool(false)),
        ..ResourcePassResult::default()
    };
    let rules = std::slice::from_ref(&rule);
    for &id in &resources {
        let applied = match asked.action {
            ResourceRuleAction::AddLabels => {
                apply_label_rules(pool, service, &scope, rules, id).await
            }
            ResourceRuleAction::AddOwners => {
                apply_owner_rules(pool, service, &scope, rules, id).await
            }
        };
        let applied = applied.unwrap_or_else(|error| {
            tracing::error!(
                project_id = %asked.project_id,
                rule_id = %asked.rule_id,
                "Error running {} rules on {} {id}: {error}",
                asked.kind.noun,
                asked.kind.noun,
            );
            Applied::FAILED
        });
        result.resources_matched += usize::from(applied.matched);
        if applied.failed {
            result.resources_failed += 1;
            continue;
        }
        if applied.added > 0 {
            result.resources_updated += 1;
            result.items_added += applied.added;
        }
    }
    // A full page only suggests there is more: the next pass settles it by coming back empty.
    result.next_cursor = resources
        .last()
        .copied()
        .filter(|_| resources.len() == RESOURCES_PER_PASS);
    Ok(result)
}

// ============================================================================
// A resource just created
// ============================================================================

/// The kinds whose own hooks apply their rules as one is created: a data asset's and a data
/// store's with an engine of their own (`ou-domain-platform`'s `security_data_hooks`), a data
/// pipeline's too ([`crate::data_pipeline_owner_rules`]), and an on-call policy's with this one
/// ([`apply_rules_to_new_resource`]), from its own hooks (`ou-domain-incidents`) between holding
/// its announcement and writing its "On-Call Policy Created" entry, which names the labels they
/// add, as `OnCallDutyPolicyService.onCreateSuccess` ran them.
pub const RULES_APPLIED_BY_THEIR_OWN_HOOKS: [&str; 4] =
    ["DataAsset", "DataPipeline", "DataStore", "OnCallDutyPolicy"];

/// The kind of resource kept in `table`, when this engine applies its rules.
pub fn ruled_resource(table: &str) -> Option<&'static RuledResource> {
    RULED_RESOURCES.iter().find(|kind| kind.table == table)
}

/// The kinds of resource whose rules [`NewResourceRuleHooks`] apply as one is created.
pub fn kinds_ruled_on_create() -> impl Iterator<Item = &'static RuledResource> {
    RULED_RESOURCES
        .iter()
        .filter(|kind| !RULES_APPLIED_BY_THEIR_OWN_HOOKS.contains(&kind.table))
}

/// Applies its project's enabled label rules, then its owner rules, to the resource `id` of
/// `kind` just created (Node's `<Resource>LabelRuleEngineService.applyRulesTo<Resource>` and
/// its owner twin, run by `<Resource>Service.onCreateSuccess`, and by what ingest and discovery
/// create): as OneUptime itself, the owners they add told when their rule says so. The labels
/// come first, and the owner rules read the resource again, so an owner rule matches the labels
/// a label rule added. Never fails the create: what goes wrong is logged, and what was added
/// before it stays.
pub async fn apply_rules_to_new_resource(
    pool: &PgPool,
    service: &PgService,
    dashboard_url: &DashboardUrl,
    kind: &'static RuledResource,
    project_id: Uuid,
    id: Uuid,
) {
    let scope = Scope {
        kind,
        project_id,
        by: InteractionProps::root(),
        notify_owners: true,
        dashboard_url,
    };
    for action in [ResourceRuleAction::AddLabels, ResourceRuleAction::AddOwners] {
        if action == ResourceRuleAction::AddLabels && !kind.has_label_rules {
            continue;
        }
        let applied = match enabled_rules(service, kind, action, project_id).await {
            Ok(rules) => match action {
                ResourceRuleAction::AddLabels => {
                    apply_label_rules(pool, service, &scope, &rules, id).await
                }
                ResourceRuleAction::AddOwners => {
                    apply_owner_rules(pool, service, &scope, &rules, id).await
                }
            },
            Err(error) => Err(error),
        };
        if let Err(error) = applied {
            let rules = match action {
                ResourceRuleAction::AddLabels => "label",
                ResourceRuleAction::AddOwners => "owner",
            };
            tracing::error!(
                %project_id,
                resource_id = %id,
                "Error applying {} {rules} rules: {error}",
                kind.noun,
            );
        }
    }
}

/// The rules of a kind of resource, applied as one is created through its table
/// ([`apply_rules_to_new_resource`]): after the table's own hooks, which add the owners its
/// create form picked, so a rule does not add one of them again.
#[derive(Debug)]
pub struct NewResourceRuleHooks {
    kind: &'static RuledResource,
    dashboard_url: DashboardUrl,
    postgres: Option<PgPool>,
}

#[async_trait]
impl ModelHooks for NewResourceRuleHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let read = |column: &str| {
            created
                .get(column)
                .and_then(read_id)
                .and_then(|id| Uuid::try_parse(&id).ok())
        };
        let (Some(project_id), Some(id)) = (read("projectId"), read("_id")) else {
            return Ok(created);
        };
        match self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            Some(pool) => {
                apply_rules_to_new_resource(
                    pool,
                    ctx.service,
                    &self.dashboard_url,
                    self.kind,
                    project_id,
                    id,
                )
                .await;
            }
            None => tracing::error!(
                %project_id,
                resource_id = %id,
                "Error applying {} rules: the database is not reachable from this process",
                self.kind.noun,
            ),
        }
        Ok(created)
    }
}

/// What applies its project's rules to a resource ingest or discovery creates with SQL of its
/// own, where no hook runs - where Node created it through its service, whose `onCreateSuccess`
/// applied them, or created it without hooks and then ran its `runCreatedSideEffects`
/// ([`apply_rules_to_new_resource`]). The owners the rules add are written through the tables
/// of `service`: the server's own service, whose hooks every crate registers and whose writes
/// the audit log records; or, where a process has none, one with this crate's hooks
/// ([`NewResourceRules::over`]), the owners' feed entries among them.
#[derive(Clone)]
pub struct NewResourceRules {
    service: Arc<PgService>,
    dashboard_url: DashboardUrl,
}

impl std::fmt::Debug for NewResourceRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewResourceRules").finish_non_exhaustive()
    }
}

impl NewResourceRules {
    /// The rules, written through `service`, their feed items linking to `dashboard_url`.
    pub fn new(service: Arc<PgService>, dashboard_url: DashboardUrl) -> Self {
        Self {
            service,
            dashboard_url,
        }
    }

    /// The rules over `pool`, written through a service with this crate's model hooks, for a
    /// process that has no service of the server's to hand: what they add is applied the same,
    /// and the owners' own feed entries are written, but not the hooks of other crates nor the
    /// audit log.
    pub fn over(pool: PgPool, dashboard_url: DashboardUrl) -> Self {
        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_dashboard_url(dashboard_url.clone());
        if let Err(error) = crate::register_model_hooks(&mut hooks, &deps) {
            tracing::error!("The model hooks the rules write through were not registered: {error}");
        }
        let service = PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool, None)),
            ou_db_pg::PgServiceConfig {
                hooks,
                ..ou_db_pg::PgServiceConfig::default()
            },
        );
        Self::new(Arc::new(service), dashboard_url)
    }

    /// Applies its project's rules to the row `id` of `table` just created in `project_id`,
    /// when `table` keeps a kind whose rules this engine applies. Never fails: what goes wrong
    /// is logged.
    pub async fn apply(&self, table: &str, project_id: &str, id: &str) {
        let Some(kind) = kinds_ruled_on_create().find(|kind| kind.table == table) else {
            return;
        };
        let (Ok(project_id), Ok(id)) = (Uuid::try_parse(project_id), Uuid::try_parse(id)) else {
            tracing::error!(
                project_id,
                resource_id = id,
                "Error applying {} rules: the resource is not named by its id",
                kind.noun,
            );
            return;
        };
        match self.service.primary_pool() {
            Some(pool) => {
                apply_rules_to_new_resource(
                    pool,
                    &self.service,
                    &self.dashboard_url,
                    kind,
                    project_id,
                    id,
                )
                .await;
            }
            None => tracing::error!(
                %project_id,
                resource_id = %id,
                "Error applying {} rules: the database is not reachable from this process",
                kind.noun,
            ),
        }
    }
}

/// The rules the server applies to what ingest and discovery create, written through its own
/// service ([`install_new_resource_rules`]).
static INSTALLED_RULES: RwLock<Option<NewResourceRules>> = RwLock::new(None);

/// Has [`apply_rules_to_discovered_resource`] write what the rules add through `rules`: the
/// server installs its own service once it has built it, as it configures the rest of what
/// ingest shares. The last installed is used.
pub fn install_new_resource_rules(rules: NewResourceRules) {
    match INSTALLED_RULES.write() {
        Ok(mut installed) => *installed = Some(rules),
        Err(poisoned) => *poisoned.into_inner() = Some(rules),
    }
}

/// The rules installed, if any.
fn installed_rules() -> Option<NewResourceRules> {
    match INSTALLED_RULES.read() {
        Ok(installed) => installed.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

/// Applies its project's rules to the row `id` of `table` that ingest or discovery has just
/// created in `project_id` with SQL of its own: through the server's service where it was
/// installed ([`install_new_resource_rules`]), else through rules over `pool`
/// ([`NewResourceRules::over`]). A table whose rules this engine does not apply is passed over.
/// Never fails the ingest: what goes wrong is logged.
pub async fn apply_rules_to_discovered_resource(
    pool: &PgPool,
    table: &str,
    project_id: &str,
    id: &str,
) {
    if !kinds_ruled_on_create().any(|kind| kind.table == table) {
        return;
    }
    match installed_rules() {
        Some(rules) => rules.apply(table, project_id, id).await,
        None => {
            let env = EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new());
            NewResourceRules::over(pool.clone(), DashboardUrl::from_env(&env))
                .apply(table, project_id, id)
                .await;
        }
    }
}

/// The kinds whose rules run before the other hooks of a create that read their labels: a
/// monitor's, before its SLOs' and status pages' monitor rules place it
/// ([`crate::monitor_rules`]), as `MonitorService.onCreateSuccess` applied its label rules first
/// so a monitor given labels only by a rule still lands where they say. The rules of the other
/// kinds run after their feed says how they came ([`crate::resource_feeds`]).
pub const RULED_BEFORE_WHAT_READS_THEIR_LABELS: [&str; 1] = ["Monitor"];

/// When [`register_new_resource_rule_hooks`] registers the hooks of a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleHooksTurn {
    /// Before the hooks that read what labels a new resource has: the kinds of
    /// [`RULED_BEFORE_WHAT_READS_THEIR_LABELS`].
    BeforeWhatReadsLabels,
    /// After the hooks that tell of a new resource: every other kind.
    AfterWhatTellsOfIt,
}

/// Registers [`NewResourceRuleHooks`] for the kinds of [`kinds_ruled_on_create`] whose `turn`
/// it is, after the hooks each table has of its own and after the additional hooks registered
/// before them.
pub fn register_new_resource_rule_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
    turn: RuleHooksTurn,
) -> Result<(), HookRegistryError> {
    for kind in kinds_ruled_on_create() {
        let early = RULED_BEFORE_WHAT_READS_THEIR_LABELS.contains(&kind.table);
        if early != (turn == RuleHooksTurn::BeforeWhatReadsLabels) {
            continue;
        }
        registry.register_additional(
            kind.table,
            Arc::new(NewResourceRuleHooks {
                kind,
                dashboard_url: deps.dashboard_url.clone(),
                postgres: deps.postgres.clone(),
            }),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::find_column;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    /// Every kind is a table of this server's, with the rules, owners and columns a run reads.
    #[test]
    fn every_kind_is_a_table_with_its_rules_and_owners() {
        assert_eq!(RULED_RESOURCES.len(), 31);
        for kind in RULED_RESOURCES {
            let resources = find_table(kind.table);
            assert!(resources.is_some(), "{}", kind.table);
            for column in kind.record_columns() {
                let has = resources.and_then(|table| find_column(table, column));
                assert!(has.is_some(), "{}.{column}", kind.table);
            }
            for action in [ResourceRuleAction::AddLabels, ResourceRuleAction::AddOwners] {
                let rule_table = kind.rule_table(action);
                let rules = find_table(&rule_table);
                let expected = action == ResourceRuleAction::AddOwners || kind.has_label_rules;
                assert_eq!(rules.is_some(), expected, "{rule_table}");
                let Some(rules) = rules else {
                    continue;
                };
                let found = resource_rule_of(&rule_table).map(|(of, does)| (of.table, does));
                assert_eq!(found, Some((kind.table, action)), "{rule_table}");
                for column in kind.rule_columns() {
                    let has = find_column(rules, column);
                    assert!(has.is_some(), "{rule_table}.{column}");
                }
                let lists: &[&str] = match action {
                    ResourceRuleAction::AddLabels => &["labelsToAdd"],
                    ResourceRuleAction::AddOwners => &["ownerUsers", "ownerTeams"],
                };
                for list in kind.labels.iter().chain(lists) {
                    assert!(find_relation(rules, list).is_some(), "{rule_table}.{list}");
                }
            }
            for column in ["userId", "teamId"] {
                let owner_table = kind.owner_table(column);
                let owners = find_table(&owner_table);
                for owner_column in [kind.record_column, column, "isOwnerNotified"] {
                    let has = owners.and_then(|table| find_column(table, owner_column));
                    assert!(has.is_some(), "{owner_table}.{owner_column}");
                }
            }
            if kind.has_label_rules {
                assert!(
                    resources.and_then(|t| find_relation(t, "labels")).is_some(),
                    "{} labels",
                    kind.table
                );
            }
            if kind.records_assignments {
                let has = resources.and_then(|table| find_column(table, "automaticAssignments"));
                assert!(has.is_some(), "{}.automaticAssignments", kind.table);
            }
            // A resource whose feed its rules write keeps one.
            assert_eq!(
                kind.owned().is_some(),
                kind.feed == Feed::Owned,
                "{} feed",
                kind.table
            );
        }
    }

    #[test]
    fn the_rules_of_other_records_are_not_resource_rules() {
        for other in [
            "IncidentLabelRule",
            "AlertOwnerRule",
            "DataPipelineLabelRule",
            "MonitorPrivacyRule",
            "StatusPageMonitorRule",
            "HostLabel",
            "",
        ] {
            assert!(resource_rule_of(other).is_none(), "{other}");
        }
        // A kind whose name begins another's is not taken for it.
        assert_eq!(
            resource_rule_of("DockerHostOwnerRule").map(|(of, _)| of.table),
            Some("DockerHost")
        );
        assert_eq!(
            resource_rule_of("OnCallDutyPolicyScheduleLabelRule").map(|(of, _)| of.table),
            Some("OnCallDutyPolicySchedule")
        );
        assert_eq!(
            resource_rule_of("ServiceLevelObjectiveOwnerRule").map(|(of, _)| of.table),
            Some("ServiceLevelObjective")
        );
    }

    #[test]
    fn a_cloud_tag_is_key_and_value() {
        let aws = json!([{ "Key": "env", "Value": "prod" }, { "key": "team", "value": 7 }, { "Key": "env", "Value": "dup" }]);
        assert_eq!(cloud_tag_values(Some(&aws)), vec!["env=prod", "team=7"]);
        let map = json!({ " tier ": "web", "": "nothing", "on": true });
        assert_eq!(cloud_tag_values(Some(&map)), vec!["tier=web", "on=true"]);
        assert!(cloud_tag_values(None).is_empty());
        assert!(cloud_tag_values(Some(&json!("env=prod"))).is_empty());
    }

    #[test]
    fn a_messaging_system_is_its_value_and_its_name() {
        assert_eq!(
            messaging_system_values(Some("Kafka")),
            vec!["kafka", "Apache Kafka"]
        );
        assert_eq!(
            messaging_system_values(Some(" sqs ")),
            vec!["aws_sqs", "Amazon SQS"]
        );
        assert_eq!(messaging_system_values(Some("my_bus")), vec!["my_bus"]);
        assert_eq!(messaging_system_values(Some("My Bus!")), vec!["My Bus!"]);
        assert!(messaging_system_values(None).is_empty());
    }

    fn kind(table: &str) -> &'static RuledResource {
        RULED_RESOURCES
            .iter()
            .find(|kind| kind.table == table)
            .unwrap_or(&RULED_RESOURCES[0])
    }

    #[test]
    fn a_rule_matches_by_its_labels_and_patterns() {
        let host = kind("Host");
        let web = row(json!({ "name": "web-1", "description": "", "labels": [{ "_id": "AA" }] }));
        let labelled = row(json!({ "hostLabels": [{ "_id": "aa" }, { "_id": "bb" }] }));
        assert!(matches_rule(host, &labelled, &web));
        let other_label = row(json!({ "hostLabels": [{ "_id": "cc" }] }));
        assert!(!matches_rule(host, &other_label, &web));
        let named = row(json!({ "hostNamePattern": "^WEB" }));
        assert!(matches_rule(host, &named, &web));
        // A pattern on what the host does not have matches nothing.
        let described = row(json!({ "hostDescriptionPattern": ".*" }));
        assert!(!matches_rule(host, &described, &web));
        // A rule that asks nothing matches every host.
        assert!(matches_rule(host, &row(json!({})), &web));
        // Not a wildcard here.
        assert!(!matches_rule(
            host,
            &row(json!({ "hostNamePattern": "*-1" })),
            &web
        ));
        let slo = kind("ServiceLevelObjective");
        let checkout = row(json!({ "name": "checkout-api" }));
        let wildcard = row(json!({ "serviceLevelObjectiveNamePattern": "checkout-*" }));
        assert!(matches_rule(slo, &wildcard, &checkout));
    }

    #[test]
    fn a_cloud_rule_is_for_its_product_and_its_tags() {
        let cloud = kind("CloudResource");
        let bucket = row(
            json!({ "name": "logs", "cloudResourceKind": "resource", "cloudTags": [{ "Key": "env", "Value": "prod" }] }),
        );
        let environment = row(json!({ "name": "logs", "cloudTags": { "env": "prod" } }));
        let for_resources =
            row(json!({ "cloudResourceKind": "resource", "cloudTagPattern": "^env=prod$" }));
        assert!(matches_rule(cloud, &for_resources, &bucket));
        assert!(!matches_rule(cloud, &for_resources, &environment));
        let for_both = row(json!({ "cloudTagPattern": "env=staging" }));
        assert!(!matches_rule(cloud, &for_both, &bucket));
        assert!(matches_rule(
            cloud,
            &row(json!({ "cloudTagPattern": "env" })),
            &environment
        ));
    }

    #[test]
    fn an_open_stack_rule_on_a_project_adds_nothing_to_the_cloud() {
        let open_stack = kind("OpenStackCloud");
        let cloud = row(json!({ "name": "east" }));
        assert!(matches_rule(open_stack, &row(json!({})), &cloud));
        let scoped = row(json!({ "openStackProjectId": "p-1" }));
        assert!(!matches_rule(open_stack, &scoped, &cloud));
        let blank = row(json!({ "openStackDomainId": "  " }));
        assert!(matches_rule(open_stack, &blank, &cloud));
    }

    #[test]
    fn a_queue_rule_reads_its_messaging_system() {
        let queues = kind("MessageQueue");
        let orders = row(json!({ "name": "orders", "messagingSystem": "sqs" }));
        assert!(matches_rule(
            queues,
            &row(json!({ "messageQueueSystemPattern": "^Amazon" })),
            &orders
        ));
        assert!(!matches_rule(
            queues,
            &row(json!({ "messageQueueSystemPattern": "kafka" })),
            &orders
        ));
    }

    #[test]
    fn what_a_resource_s_feed_says() {
        let link = FeedMarkdown::template(&["[Host web\\-1](https://x/h)"], &[]);
        let names = ["Prod *web*".to_string()];
        let labels = [Uuid::from_u128(1), Uuid::from_u128(2)];
        let (info, more) = resource_feed_lines(&RuleDid::Labelled(&labels), &link, &names, false);
        assert_eq!(
            info.as_str(),
            "🏷️ 2 label(s) were attached to [Host web\\-1](https://x/h) by label rule."
        );
        assert_eq!(more.as_str(), "**Label rules that matched**: `Prod *web*`");
        let outcome = OwnersAdded::default();
        let (info, more) = resource_feed_lines(&RuleDid::Owned(&outcome), &link, &names, true);
        assert_eq!(
            info.as_str(),
            "👥 Owners were added to [Host web\\-1](https://x/h) by 1 owner rule."
        );
        assert_eq!(
            more.as_str(),
            "**Owner rules that matched**: **Prod \\*web\\***"
        );
        assert_eq!(
            executed_line("🏷️", "Monitor Label Rule", &names).as_str(),
            "🏷️ **Monitor Label Rule executed:** **Prod \\*web\\***"
        );
    }

    /// The rules applied as a resource is created are this engine's hooks' for every kind but
    /// those whose own hooks apply theirs, and a monitor's run before what reads its labels.
    #[test]
    fn every_kind_but_four_is_ruled_on_create_by_these_hooks() {
        let ruled: Vec<&str> = kinds_ruled_on_create().map(|kind| kind.table).collect();
        assert_eq!(
            ruled.len(),
            RULED_RESOURCES.len() - RULES_APPLIED_BY_THEIR_OWN_HOOKS.len()
        );
        for own in RULES_APPLIED_BY_THEIR_OWN_HOOKS {
            assert!(ruled_resource(own).is_some(), "{own}");
            assert!(!ruled.contains(&own), "{own}");
        }
        for early in RULED_BEFORE_WHAT_READS_THEIR_LABELS {
            assert!(ruled.contains(&early), "{early}");
        }
        assert!(ruled_resource("Incident").is_none());
    }

    /// A resource's feed credits the rules that brought an owner who was added: several rules
    /// naming one owner each, and none whose owners were all skipped or there already.
    #[test]
    fn the_rules_credited_are_those_that_added_an_owner() {
        let ada = row(json!({ "name": "Ada", "ownerUsers": [{ "_id": "AAA" }] }));
        let also_ada = row(
            json!({ "name": "Also Ada", "ownerUsers": [{ "_id": "aaa" }], "ownerTeams": [{ "_id": "t-2" }] }),
        );
        let team = row(json!({ "name": "Team", "ownerTeams": [{ "_id": "t-1" }] }));
        let skipped = row(json!({ "name": "Bob", "ownerUsers": [{ "_id": "bbb" }] }));
        let outcome = OwnersAdded {
            user_ids: vec!["aaa".to_string()],
            team_ids: vec!["T-1".to_string()],
            not_added: vec![OwnerNotAdded {
                column: "userId",
                id: "bbb".to_string(),
                refusal: None,
            }],
        };
        let matched = [&ada, &also_ada, &team, &skipped];
        let credited: Vec<String> = rules_that_added(&matched, &outcome)
            .into_iter()
            .map(rule_name)
            .collect();
        assert_eq!(credited, ["Ada", "Also Ada", "Team"]);
    }

    /// An owner is taken once from what is left to add, whatever its case.
    #[test]
    fn an_owner_left_to_add_is_taken_once() {
        let mut left = vec!["AAA".to_string(), "bbb".to_string()];
        assert!(take(&mut left, "aaa"));
        assert!(!take(&mut left, "aaa"));
        assert_eq!(left, ["bbb"]);
        let mut ids = vec!["a".to_string()];
        push_once(&mut ids, "a");
        push_once(&mut ids, "b");
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn an_owner_run_reports_what_it_could_do() {
        let mut outcome = OwnersAdded::default();
        assert_eq!(outcome.result(), Applied::ALREADY_APPLIED);
        outcome.not_added.push(OwnerNotAdded {
            column: "userId",
            id: "u".to_string(),
            refusal: None,
        });
        assert_eq!(outcome.result(), Applied::FAILED);
        outcome.team_ids.push("t".to_string());
        assert_eq!(outcome.result(), Applied::updated(1));
    }
}

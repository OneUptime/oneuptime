//! What this server does less of than Node did, each with the GitHub issue
//! that tracks its port (#14403). It succeeds [`crate::not_served`]'s
//! `NOT_SERVED`, which refuses whole tables and is empty, with three
//! registers:
//!
//! - jobs: `ou_workers::not_ported::NOT_PORTED_JOBS`, which the scheduler
//!   reads (a job whose work is not ported is neither scheduled nor run);
//! - routes: [`NOT_PORTED_ROUTES`], the routes that answer that what they
//!   were asked is "not served by this OneUptime server yet" instead of
//!   doing what Node did;
//! - hooks: [`NOT_PORTED_HOOKS`], the tables whose Node service did
//!   something when a record was created, changed, deleted or read that the
//!   Rust server does not do.
//!
//! The start-up log names all three ([`log`]) and `/api/runtime-info` lists
//! them under `notPorted` ([`to_json`]).
//!
//! # Changing a register
//!
//! Entries are sorted (routes by their answer, hooks by table).
//!
//! - Port a route: remove it from its entry's `routes`, and the entry with
//!   its refusal once no route answers it. The test `tests/app/not_ported.rs`
//!   reads the source of every crate and fails while an answer the register
//!   names is no longer in it, or while a refusal in it is in neither the
//!   register nor the test's list of refusals no route answers: a new
//!   refusal gets an entry, with its issue, in the same change.
//! - Port a table's hooks: remove its entry, or make it [`Gap::Partial`]
//!   and say what is still missing. The same test fails while the server
//!   registers hooks of its own for a table whose entry says
//!   [`Gap::NotRun`], and while a table whose Node service had hooks has
//!   none here, no entry, and is not in the test's list of tables whose
//!   hooks' work is done elsewhere.
//! - The jobs' register says in its own documentation how to change it.

use ou_workers::not_ported::{self as jobs, Gap, NOT_PORTED_JOBS};
use serde::Serialize;
use serde_json::{json, Value};

/// When a Node service's hooks ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum When {
    /// `onBeforeCreate`, `onCreateSuccess` and the rest of a create.
    Create,
    /// `onBeforeUpdate`, `onUpdateSuccess` and the rest of an update.
    Update,
    /// `onBeforeDelete`, `onDeleteSuccess` and the rest of a delete.
    Delete,
    /// `onBeforeFind`, `onFindSuccess` and the rest of a read.
    Read,
}

/// A refusal that routes answer instead of doing what Node did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotPortedRoute {
    /// The refusal, as written in the source.
    pub answer: &'static str,
    /// The routes that answer it to a caller Node's checks let through:
    /// their methods and paths as served, `:name` for a parameter.
    pub routes: &'static [&'static str],
    /// The GitHub issue that tracks their port.
    pub issue: u32,
}

impl NotPortedRoute {
    /// What the refusal names: its answer without "is not served by this
    /// OneUptime server yet."
    pub fn what(&self) -> &'static str {
        [" is not served", " are not served"]
            .iter()
            .find_map(|tail| self.answer.split_once(tail).map(|(what, _)| what))
            .unwrap_or(self.answer)
    }
}

/// A table whose Node service did something when a record was created,
/// changed, deleted or read that this server does not do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotPortedHook {
    /// The table, as its model names it.
    pub table: &'static str,
    /// When Node's hooks ran: the operations they checked or acted on.
    pub when: &'static [When],
    /// How much of what they did this server does: [`Gap::NotRun`] none of
    /// it, [`Gap::Partial`] part of it, outside a hook of the table's own (a
    /// check every table gets, a unique index, a read filter).
    pub gap: Gap,
    /// The GitHub issue that tracks their port.
    pub issue: u32,
    /// What Node's hooks did that this server does not.
    pub missing: &'static str,
}

/// The refusals routes answer instead of doing what Node did, sorted by
/// answer; each entry's routes sorted.
pub const NOT_PORTED_ROUTES: &[NotPortedRoute] = &[
    NotPortedRoute {
        answer: "A breakdown by cost group is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/cloud-cost/breakdown",
        ],
        issue: 14597,
    },
    NotPortedRoute {
        answer: "Adding people to a record's channels is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/workspace-channel-members/:recordType/:recordId/add",
        ],
        issue: 14510,
    },
    NotPortedRoute {
        answer: "Approving OneUptime AI case actions is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case/:caseId/ai-response/actions/:actionId/approve",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Asking the project's members to connect their accounts is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/workspace-ask-to-connect/:workspaceType",
        ],
        issue: 14510,
    },
    NotPortedRoute {
        answer: "Attack campaigns are not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-event/attack-campaigns",
            "POST /api/security-event/attack-campaigns/block",
            "POST /api/security-event/attack-campaigns/block-check",
            "POST /api/security-event/attack-campaigns/network-challenge",
            "POST /api/security-event/attack-campaigns/network-check",
            "POST /api/security-event/attack-campaigns/of-case-address",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Checking a log line is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-log-lines/check",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Checking an address is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-block/check",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Checking whether the people on your on-call policies can be paged is not served by this OneUptime server yet.",
        routes: &[
            "GET /api/setup-health",
            "GET /api/setup-health/summary",
        ],
        issue: 14672,
    },
    NotPortedRoute {
        answer: "Checking whether this server can send email is not served by this OneUptime server yet.",
        routes: &[
            "GET /api/setup-health",
            "GET /api/setup-health/summary",
        ],
        issue: 14672,
    },
    NotPortedRoute {
        answer: "Checking whom your monitors' incidents and alerts would page is not served by this OneUptime server yet.",
        routes: &[
            "GET /api/setup-health",
            "GET /api/setup-health/record",
            "GET /api/setup-health/summary",
        ],
        issue: 14672,
    },
    NotPortedRoute {
        answer: "Cloud WAFs are not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-block-cloud-waf/:cloudWafId/check",
            "POST /api/security-block-cloud-waf/:cloudWafId/put-back",
            "POST /api/security-block-cloud-waf/:cloudWafId/remove",
            "POST /api/security-block-cloud-waf/candidates",
            "POST /api/security-block-cloud-waf/check-access",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Converting a query with OneUptime AI is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/dashboard/import/convert-query-with-ai",
        ],
        issue: 14462,
    },
    NotPortedRoute {
        answer: "Counting how often a custom field's options are used is not served by this OneUptime server yet.",
        routes: &[
            "GET, POST /api/alert-custom-field/:id/option-usage",
            "GET, POST /api/incident-custom-field/:id/option-usage",
            "GET, POST /api/inventory-item-custom-field/:id/option-usage",
            "GET, POST /api/monitor-custom-field/:id/option-usage",
            "GET, POST /api/on-call-duty-policy-custom-field/:id/option-usage",
            "GET, POST /api/scheduled-maintenance-custom-field/:id/option-usage",
            "GET, POST /api/security-case-custom-field/:id/option-usage",
            "GET, POST /api/service-custom-field/:id/option-usage",
            "GET, POST /api/status-page-custom-field/:id/option-usage",
            "GET, POST /api/team-custom-field/:id/option-usage",
            "GET, POST /api/team-member-custom-field/:id/option-usage",
        ],
        issue: 14518,
    },
    NotPortedRoute {
        answer: "Data Observability is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/data-observability/alerts/:id/explanation",
            "POST /api/data-observability/alerts/:id/feedback",
            "POST /api/data-observability/alerts/:id/lineage",
            "POST /api/data-observability/attention/count",
            "POST /api/data-observability/bi-connections",
            "POST /api/data-observability/bi-connections/:id/refresh-alert",
            "POST /api/data-observability/bi-connections/:id/sync",
            "POST /api/data-observability/checks/:id/alert",
            "POST /api/data-observability/checks/:id/run-now",
            "POST /api/data-observability/checks/health",
            "POST /api/data-observability/checks/suggest",
            "POST /api/data-observability/circuit-breaker",
            "POST /api/data-observability/data-products/:id/badge/reset",
            "POST /api/data-observability/data-products/:id/sync",
            "POST /api/data-observability/database-agents",
            "POST /api/data-observability/issues",
            "POST /api/data-observability/lineage/expand",
            "POST /api/data-observability/lineage/map",
            "POST /api/data-observability/overview",
            "POST /api/data-observability/pipelines/:id/circuit-breaker",
            "POST /api/data-observability/pipelines/lineage",
            "POST /api/data-observability/quality",
            "POST /api/data-observability/reconciliations/:id/run-now",
            "POST /api/data-observability/reconciliations/:id/sync",
            "POST /api/data-observability/spend/summary",
            "POST /api/data-observability/storage-paths",
            "POST /api/data-observability/storage-paths/:id",
            "POST /api/data-observability/stores",
            "POST /api/data-observability/stores/:id/collect-now",
            "POST /api/data-observability/stores/:id/delete",
            "POST /api/data-observability/stores/:id/remove",
            "POST /api/data-observability/stores/:id/settings",
            "POST /api/data-observability/stores/:id/update",
            "POST /api/data-observability/stores/:id/watch",
            "POST /api/data-observability/stores/connect",
            "POST /api/data-observability/stores/of-database-server",
            "POST /api/data-observability/stores/suggestions",
            "POST /api/data-observability/tables/ai-apps",
            "POST /api/data-observability/tables/dashboards",
            "POST /api/data-observability/tables/errors",
            "POST /api/data-observability/tables/freshness",
            "POST /api/data-observability/tables/lineage",
            "POST /api/data-observability/tables/lineage/answer",
            "POST /api/data-observability/tables/sensitivity",
            "POST /api/data-observability/watched-tables",
        ],
        issue: 14516,
    },
    NotPortedRoute {
        answer: "Data Security is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/data-security-actions/run",
            "POST /api/data-security-ai-proposal/:id/approve",
            "POST /api/data-security-ai-proposal/:id/dismiss",
            "POST /api/data-security-ai-proposal/:id/undo",
            "POST /api/data-security-custom-data-type/draft-with-ai",
            "POST /api/data-security-issue-group/:id/fix",
            "POST /api/data-security-issue-group/:id/fix-plan",
            "POST /api/data-security-issue/:id/analysis",
            "POST /api/data-security-issue/:id/code-fix",
            "POST /api/data-security-issue/:id/containment",
            "POST /api/data-security-issue/:id/explain",
            "POST /api/data-security-issue/:id/fix-plan",
            "POST /api/data-security-issue/:id/fix-with-ai",
            "POST /api/data-security/ai-input",
            "POST /api/data-security/audit-evidence",
            "POST /api/data-security/audit-evidence/draft",
            "POST /api/data-security/audit-evidence/edit",
            "POST /api/data-security/compliance",
            "POST /api/data-security/issue-groups",
            "POST /api/data-security/overview",
            "POST /api/data-security/record-of-processing",
            "POST /api/data-security/resource-compliance",
            "POST /api/data-security/resource-scope",
            "POST /api/data-store-finding/:id/apply-to-similar",
            "POST /api/data-store-finding/:id/drop-metric",
            "POST /api/data-store-finding/:id/drop-metric-impact",
            "POST /api/data-store-finding/:id/occurrences",
            "POST /api/data-store-finding/:id/scrub",
            "POST /api/data-store-finding/:id/scrub-impact",
            "POST /api/data-store-finding/:id/similar",
            "POST /api/data-store/:id/check-now",
            "POST /api/data-store/:id/declared",
            "POST /api/data-store/:id/draft-record",
            "POST /api/data-store/:id/impact-assessment",
            "POST /api/data-store/:id/impact-assessment/draft",
            "POST /api/data-store/:id/impact-assessment/edit",
            "POST /api/data-store/:id/record-field",
            "POST /api/data-store/:id/respond",
            "POST /api/data-store/:id/response-actions",
            "POST /api/data-store/:id/scan-now",
            "POST /api/security-case/:caseId/exposure-assessment",
            "POST /api/security-case/:caseId/exposure-assessment/assess",
            "POST /api/security-case/:caseId/exposure-assessment/draft",
            "POST /api/security-case/:caseId/exposure-assessment/edit",
            "POST /api/security-case/:caseId/exposure-assessment/held-for",
            "POST /api/security-case/:caseId/exposure-assessment/people",
            "POST /api/security-case/:caseId/exposure-assessment/read-logs",
        ],
        issue: 14516,
    },
    NotPortedRoute {
        answer: "Data product badges are not served by this OneUptime server yet.",
        routes: &[
            "GET /api/data-observability/data-products/:id/badge",
        ],
        issue: 14516,
    },
    NotPortedRoute {
        answer: "Declining OneUptime AI case actions is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case/:caseId/ai-response/actions/:actionId/decline",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Drafting a detection rule with OneUptime AI is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/detection-rule/draft-with-ai",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Drafting a note with OneUptime AI is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/scheduled-maintenance/generate-note-from-ai/:scheduledMaintenanceId",
        ],
        issue: 14462,
    },
    NotPortedRoute {
        answer: "Finding the status pages that list a monitor is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/status-page/listing-monitors",
        ],
        issue: 14518,
    },
    NotPortedRoute {
        answer: "Finding your trusted proxies is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-trusted-proxies/automatic",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Importing values into a watchlist is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-watchlist/import",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Lifting CrowdSec's bans is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-event-connection/:connectionId/crowdsec/lift-ban",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Making a change of this kind from OneUptime is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/cloud-savings/action/:actionId/approve",
            "POST /api/cloud-savings/action/:actionId/undo",
            "POST /api/cloud-savings/apply",
        ],
        issue: 14468,
    },
    NotPortedRoute {
        answer: "On-call user groups in Slack and Microsoft Teams are not served by this OneUptime server yet.",
        routes: &[
            "GET /api/workspace-user-group/available",
            "GET /api/workspace-user-group/schedule/:scheduleId",
            "POST /api/workspace-user-group/connect",
            "POST /api/workspace-user-group/disconnect",
            "POST /api/workspace-user-group/sync/:workspaceUserGroupId",
        ],
        issue: 14510,
    },
    NotPortedRoute {
        answer: "Opening a pull request for a saving is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/cloud-savings/fix-in-code",
        ],
        issue: 14468,
    },
    NotPortedRoute {
        answer: "Reading a Kubernetes object with its pods and findings is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/kubernetes-resource/part/:clusterId",
        ],
        issue: 14503,
    },
    NotPortedRoute {
        answer: "Reading a list from its address is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-watchlist/read-now",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading an external calendar now is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/scheduled-maintenance-external-calendar/:id/read-now",
        ],
        issue: 14518,
    },
    NotPortedRoute {
        answer: "Reading an incident's security cases is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case/incident-security",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading automatic response policies is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-automatic-response-policy/overview",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading how far an erasure has got is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-user-erasure-request/progress",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading how long security events are kept is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/detection-rule/retention",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading how security is set up is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case/setup/status",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading security events is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case-context/impact",
            "POST /api/security-case-context/matches",
            "POST /api/security-case-context/story",
            "POST /api/security-case/connections",
            "POST /api/security-case/connections/telemetry",
            "POST /api/security-case/entity-activity",
            "POST /api/security-case/resource-security",
            "POST /api/security-case/resource-security-scope",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading the events your rules did not check is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/detection-rule/late-arrivals",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading what OneUptime protects is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-protected-entity/automatic",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading what needs attention in a Kubernetes cluster is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/kubernetes-resource/needs-attention/:clusterId",
        ],
        issue: 14503,
    },
    NotPortedRoute {
        answer: "Reading what your rules could not count is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/detection-rule/uncounted",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading where the blocklist is enforced is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-block/destinations",
            "POST /api/security-block/for-values",
            "POST /api/security-block/repeat-offenders",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading which rules read a watchlist is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-watchlist/readers",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Reading who is in a record's channels is not served by this OneUptime server yet.",
        routes: &[
            "GET /api/workspace-channel-members/:recordType/:recordId",
        ],
        issue: 14510,
    },
    NotPortedRoute {
        answer: "Responding to a security case with OneUptime AI is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case/:caseId/ai-response/start",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Running a rule is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/rule-run/:ruleType/:ruleId/run",
        ],
        issue: 14518,
    },
    NotPortedRoute {
        answer: "Running a rule on past events is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/detection-rule/retrohunt",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Running a security test is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case/setup/test",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Running connection diagnostics is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-event-connection/:connectionId/run",
            "POST /api/security-event-connection/field-choices",
            "POST /api/security-event-connection/test",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Scoring a Kubernetes cluster's compliance is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/kubernetes-resource/compliance/:clusterId",
        ],
        issue: 14503,
    },
    NotPortedRoute {
        answer: "Sending a status page's report is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/status-page/test-email-report",
        ],
        issue: 14518,
    },
    NotPortedRoute {
        answer: "Testing a destination is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-event-destination/test",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Testing a workspace notification rule is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/workspace-notification-rule/test/:workspaceNotifcationRuleId",
        ],
        issue: 14510,
    },
    NotPortedRoute {
        answer: "Testing a workspace summary is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/workspace-notification-summary/test/:workspaceNotificationSummaryId",
        ],
        issue: 14510,
    },
    NotPortedRoute {
        answer: "Triaging a security case with OneUptime AI is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case/:caseId/ai-triage/start",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Triaging an AI insight again is not served by this OneUptime server yet.",
        routes: &["POST /api/ai-insight/triage-try-again"],
        issue: 14462,
    },
    NotPortedRoute {
        answer: "Turning blocking on and off is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-event-connection/:connectionId/blocking/:action",
        ],
        issue: 14511,
    },
    NotPortedRoute {
        answer: "Turning on the recommended security setup is not served by this OneUptime server yet.",
        routes: &[
            "POST /api/security-case/setup/turn-on-recommended",
        ],
        issue: 14511,
    },
];

/// The tables whose Node service did something on a create, update, delete
/// or read that this server does not do, wholly or in part, sorted by table.
pub const NOT_PORTED_HOOKS: &[NotPortedHook] = &[
    NotPortedHook {
        table: "AIAgentTaskPullRequest",
        when: &[When::Update, When::Delete, When::Read],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Showed, changed or deleted an AI pull request only for people who may see the AI run that opened it, or the private incident or alert behind it.",
    },
    NotPortedHook {
        table: "AIRun",
        when: &[When::Create, When::Read],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Refused runs while AI is off, linked the incidents and alerts a run names, numbered code-fix tasks, and showed people only code-fix runs or their own, never those of private incidents.",
    },
    NotPortedHook {
        table: "ApiKeyPermission",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14521,
        missing: "Refused grants the person does not hold themselves, permissions API keys may never have and allow and block label clashes, locked role-copied rows, and refreshed the key's permissions at once.",
    },
    NotPortedHook {
        table: "CephClusterOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a Ceph cluster feed entry when a team was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "CephClusterOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a Ceph cluster feed entry when a person was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "CloudAccount",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked the account's AI settings and who may widen them, wrote its feed, and on delete settled running AI fixes and removed its AI agent.",
    },
    NotPortedHook {
        table: "CloudBudget",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked and tidied budgets (positive amount, currency, thresholds, scope, period, monthly plan summing to the amount) and measured spend against each right after saving.",
    },
    NotPortedHook {
        table: "CloudCostGroup",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked the rules, the shared-cost split (Proportional by default), that percentages name groups of the same view and a per-view group limit, and kept people from changing automatic groups.",
    },
    NotPortedHook {
        table: "CloudCostReport",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked a report's name, scope, recipients, period and interval, let only Cloud admins add outside recipients, and worked out its send times, without which the worker never sends it.",
    },
    NotPortedHook {
        table: "CloudResourceOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a cloud resource feed entry when a team was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "CloudResourceOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a cloud resource feed entry when a person was added or removed as an owner.",
    },
    NotPortedHook {
        table: "DashboardOIDC",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Filled a new OIDC provider's defaults (discovery address, scopes, claims) and, when it was switched off, ended its dashboard sign-ins.",
    },
    NotPortedHook {
        table: "DashboardPlaylist",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Checked a playlist's dashboard list was well formed and its rotation interval between 10 seconds and one day.",
    },
    NotPortedHook {
        table: "DashboardSSO",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Filled a new SAML provider's defaults (signature and digest methods) and, when it was switched off, ended its dashboard sign-ins.",
    },
    NotPortedHook {
        table: "DataAsset",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Required the freshness column to be one of the table's columns, and applied the project's label and owner rules to newly found tables.",
    },
    NotPortedHook {
        table: "DataAssetOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a data asset feed entry when a team was added or removed as an owner.",
    },
    NotPortedHook {
        table: "DataAssetOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote added-as-owner and removed-as-owner entries on the data asset's timeline.",
    },
    NotPortedHook {
        table: "DataBiConnection",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked the BI tool, required and cleaned an http or https base URL, required credentials as a JSON object, and removed the failed-refresh monitor on delete.",
    },
    NotPortedHook {
        table: "DataIssueReport",
        when: &[When::Create],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Marked a report caught first when an alert was already open on the table or on a table directly upstream.",
    },
    NotPortedHook {
        table: "DataObservabilitySetting",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked the per-check scan cap is a whole number of GB from 1 to 10000, and deleted the kept failing rows when failing-row capture was turned off.",
    },
    NotPortedHook {
        table: "DataPipeline",
        when: &[When::Create],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Assigned a new pipeline's owners from the project's data pipeline owner rules.",
    },
    NotPortedHook {
        table: "DataProduct",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked the freshness promise, filled defaults, made a badge token, and deleted the product's monitor and SLO with it.",
    },
    NotPortedHook {
        table: "DataSecurityCheckSetting",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Refused unknown check IDs and invalid severities, and queued a fresh Data Security evaluation of the project after each change.",
    },
    NotPortedHook {
        table: "DataSecurityComplianceSetting",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Validated resource, framework, requirement, object, note and a future expiry, refused duplicates and other projects' resources, recorded who turned it off and queued the compliance summary.",
    },
    NotPortedHook {
        table: "DataSecurityCustomDataType",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked a custom data type's name, category, sensitivity, keywords and pattern (it must compile, run in linear time and not match empty), then queued a scan.",
    },
    NotPortedHook {
        table: "DataSecurityIssuePullRequest",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked the issue, the pull request address and its connected repository, refused duplicates and closed pull requests, stored their details and wrote issue timeline entries.",
    },
    NotPortedHook {
        table: "DataSecurityResidencyRule",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Validated the name, regions, data categories and countries, and queued an evaluation of the rule.",
    },
    NotPortedHook {
        table: "DataSecuritySetting",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Refused scan limits outside their ranges, and made the project's probe-scanned stores due at once when content scanning was turned on.",
    },
    NotPortedHook {
        table: "DataSource",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Refused data sources of unknown type, web-based ones without a URL and database ones without a host.",
    },
    NotPortedHook {
        table: "DataStoreFinding",
        when: &[When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Refused automatic writes marking a finding not sensitive, and on a person's review set the reason, confidence and decision time and queued re-evaluation and scan tuning.",
    },
    NotPortedHook {
        table: "DataStoreOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a data store feed entry when a team was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "DataStoreOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a data store feed entry when a person was added or removed as an owner.",
    },
    NotPortedHook {
        table: "DatabaseServerOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::Partial,
        issue: 14522,
        missing: "Wrote owner feed entries, and made a person-added owner keep a discovered database from being archived automatically.",
    },
    NotPortedHook {
        table: "DatabaseServerOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::Partial,
        issue: 14522,
        missing: "Wrote owner feed entries, and made a person-added owner keep a discovered database from being archived automatically.",
    },
    NotPortedHook {
        table: "DetectionRuleException",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Required a rule, checked each exception's kind, value, dates and expiry, tidied text, cleared fields of other kinds, and capped exceptions per rule.",
    },
    NotPortedHook {
        table: "DockerHostOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote team-added-as-owner and team-removed-as-owner entries on the Docker host's timeline.",
    },
    NotPortedHook {
        table: "DockerHostOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a Docker host feed entry when a person was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "DockerSwarmClusterOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a Docker Swarm cluster feed entry when a team was added or removed as an owner.",
    },
    NotPortedHook {
        table: "DockerSwarmClusterOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote added-as-owner and removed-as-owner entries on the Docker Swarm cluster's timeline.",
    },
    NotPortedHook {
        table: "ExceptionSavedView",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Made a project's first saved exception view its default, and took the default away from the others when another became the default.",
    },
    NotPortedHook {
        table: "FormOIDC",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Filled a new OIDC provider's defaults and, when it was switched off, stamped when its form sign-ins ended, so sessions from before stopped counting.",
    },
    NotPortedHook {
        table: "FormSSO",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Filled a new SAML provider's defaults and, when it was switched off, stamped when its form sign-ins ended.",
    },
    NotPortedHook {
        table: "HostCollectorConfig",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Validated name, OS and policy, kept a version history of each saved policy with its hash, and refreshed caches after an edit.",
    },
    NotPortedHook {
        table: "HostConnectionTest",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Limited active tests per project, checked protocol, address, fingerprint and credentials, filled them from a saved host, and woke the probe.",
    },
    NotPortedHook {
        table: "HostLogSession",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Checked Android log requests (device, duration, level, note), refused a second active one, set an expiry and settled stale requests.",
    },
    NotPortedHook {
        table: "HostOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a host feed entry when a team was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "HostOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a host feed entry when a person was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "IncidentEpisodeRoleMember",
        when: &[When::Create, When::Update, When::Delete, When::Read],
        gap: Gap::Partial,
        issue: 14522,
        missing: "Copied role assignments onto the episode's incidents, refused duplicates on reassign, and invited members to the episode's chat channels.",
    },
    NotPortedHook {
        table: "IncomingCallLogItem",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Filed each call step written through the API under the incoming call policy of its call, whatever policy the write named.",
    },
    NotPortedHook {
        table: "IncomingCallPolicyPhoneNumber",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Copied the policy's oldest remaining number onto the policy's older single-number fields after a number was attached or removed.",
    },
    NotPortedHook {
        table: "KubernetesAiAgent",
        when: &[When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14521,
        missing: "Cleared the cached agent sign-in when an agent was edited or deleted, so a deleted agent's key stopped working at once on every server process.",
    },
    NotPortedHook {
        table: "KubernetesClusterOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a Kubernetes cluster feed entry when a team was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "KubernetesClusterOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a Kubernetes cluster feed entry when a person was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "KubernetesCostAllocation",
        when: &[When::Create],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Worked out each new cost row's efficiency weight and weighted efficiency from its CPU cost, memory cost and efficiency, for rows written through the API.",
    },
    NotPortedHook {
        table: "LlmCostBudget",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Required a daily budget above zero, checked how spend is counted, and dropped the service when counting from providers.",
    },
    NotPortedHook {
        table: "LlmModelPrice",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Refused an empty model prefix, negative or non-numeric prices and duplicate prefixes, and stored prefixes trimmed and lower-cased.",
    },
    NotPortedHook {
        table: "LogSavedView",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Tidied the view's page scope, made a page's first saved view its default, and unset the old default when a new one was chosen.",
    },
    NotPortedHook {
        table: "MessageQueueOwnerTeam",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14522,
        missing: "Counted a team added by a person as hand-picked, which keeps the queue from being archived automatically.",
    },
    NotPortedHook {
        table: "MessageQueueOwnerUser",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14522,
        missing: "Stopped treating a rule-assigned owner as automatic once a person added them.",
    },
    NotPortedHook {
        table: "Metric",
        when: &[When::Read],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Sped up metric list reads that look for exemplars with an extra filter, so they did not time out; the results were the same.",
    },
    NotPortedHook {
        table: "MetricSavedView",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Made the project's first saved metrics view its default, and unset the old default when another view was made default.",
    },
    NotPortedHook {
        table: "MonitorOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote monitor feed entries when a team was added to or removed from its owners, and invited the team to the monitor's chat channels.",
    },
    NotPortedHook {
        table: "MonitorOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote monitor feed entries, posted to Slack and Teams, when owners were added or removed, and invited a new owner into the monitor's workspace channels.",
    },
    NotPortedHook {
        table: "NetworkAddressName",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Checked and normalized the address or subnet and tidied the name, so the same address written differently gets one name.",
    },
    NotPortedHook {
        table: "NetworkDeviceAutoImportRule",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Validated match criteria, patterns, addresses and polling interval, checked the monitor template's type, steps and alert policies, and re-armed recent scan results.",
    },
    NotPortedHook {
        table: "NetworkDeviceDiagnostic",
        when: &[When::Create],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Required a device in the project with a hostname and probe, a valid type and walk settings and no concurrent walk, set it pending and woke the probe; without it a diagnostic never runs.",
    },
    NotPortedHook {
        table: "NetworkDeviceLabelRule",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Refused device name and description patterns that are neither a valid regular expression nor a wildcard.",
    },
    NotPortedHook {
        table: "NetworkDeviceLink",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Refused linking a device to itself and required the parent to be one of the two ends, on create and update.",
    },
    NotPortedHook {
        table: "NetworkDeviceNamingRule",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Validated conditions, address ranges, sites, patterns, the name template and the lookup table, and trimmed the entries.",
    },
    NotPortedHook {
        table: "NetworkDeviceOwnerRule",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Refused device name and description patterns that are neither a valid regular expression nor a wildcard.",
    },
    NotPortedHook {
        table: "NetworkEndpoint",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Marked devices as edited by a person when people changed their vendor, address or site, or created them with an API key or workflow, so age-out would not remove them.",
    },
    NotPortedHook {
        table: "NetworkSiteAssignmentRule",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Checked the rule's conditions: at least one, valid IPv4 ranges, supported fields and operators, and sane hostname patterns.",
    },
    NotPortedHook {
        table: "NetworkSiteStatusTimeline",
        when: &[When::Delete],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Refused deleting a site's current status or any status change from the last 90 days.",
    },
    NotPortedHook {
        table: "NetworkTopologySuppression",
        when: &[When::Create],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Trimmed and required the hidden node's key and refused hiding the same node twice.",
    },
    NotPortedHook {
        table: "OnCallDutyPolicyExecutionLogTimeline",
        when: &[When::Create, When::Update, When::Read],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Wrote a feed entry on the incident, alert or episode for each paging step: paged, acknowledged, passed on or failed.",
    },
    NotPortedHook {
        table: "OnCallDutyPolicyUserOverride",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Checked override times, people and team permissions, refused overlapping overrides, protected past ones, posted feed and Slack or Teams messages and refreshed the roster at once.",
    },
    NotPortedHook {
        table: "OpenStackCloudCheck",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Allowed one check per cloud, validated settings against the cloud's credentials, regions and lifecycle, filled secret-saved flags and due times, bumped the settings version and logged who changed what.",
    },
    NotPortedHook {
        table: "OpenStackCloudConnectionTest",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Cleaned up URL, interface, region and fingerprint, required a probe that may collect, reused the cloud's saved secret, capped running tests and woke the probe.",
    },
    NotPortedHook {
        table: "OpenStackCloudOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote an OpenStack cloud feed entry when a team was added or removed as an owner.",
    },
    NotPortedHook {
        table: "OpenStackCloudOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote an OpenStack cloud feed entry when a person was added or removed as an owner.",
    },
    NotPortedHook {
        table: "PacketCapture",
        when: &[When::Create, When::Delete],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Checked the probe's capability and interface, the device, filter, limits and free capture slots, reset name, status and results, and deleted the stored capture file on delete.",
    },
    NotPortedHook {
        table: "PodmanHostOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a Podman host feed entry when a team was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "PodmanHostOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a Podman host feed entry when a person was added or removed as an owner.",
    },
    NotPortedHook {
        table: "ProxmoxClusterOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote team-added-as-owner and team-removed-as-owner entries on the Proxmox cluster's timeline.",
    },
    NotPortedHook {
        table: "ProxmoxClusterOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote added-as-owner and removed-as-owner entries on the Proxmox cluster's timeline.",
    },
    NotPortedHook {
        table: "ResourceAiAgent",
        when: &[When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14521,
        missing: "Dropped the cached agent credentials after an update or delete, so a deleted agent stopped signing in at once on every server process.",
    },
    NotPortedHook {
        table: "RumProductAnalyticsSavedView",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Required a trimmed name, checked and stripped the saved definition for its view type, kept the view type fixed and capped views per application and kind.",
    },
    NotPortedHook {
        table: "RumSessionPin",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Recorded the requester as the person who pinned the session.",
    },
    NotPortedHook {
        table: "RunbookRule",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Refused rule conditions that do not fit the rule's trigger: incident, alert or scheduled maintenance.",
    },
    NotPortedHook {
        table: "RunbookVariable",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Checked variable names, the secret and plain value rules and runner access, kept secret-ness fixed and refused secrets for Kubernetes-agent runners.",
    },
    NotPortedHook {
        table: "ScheduledMaintenanceExternalCalendar",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Capped calendars per project, checked the link and changed webcal to https, picked a colour, rounded the interval and read again at once after a change.",
    },
    NotPortedHook {
        table: "SecurityBlockEnforcement",
        when: &[When::Read],
        gap: Gap::Partial,
        issue: 14524,
        missing: "Showed an applied block's destination's last confirmation time when newer than its own.",
    },
    NotPortedHook {
        table: "SecurityCaseEvidence",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked evidence (files the project's uploads with size and checksum, links http or https only) and noted additions and removals on the case timeline.",
    },
    NotPortedHook {
        table: "SecurityCaseNote",
        when: &[When::Create],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Added a note-added entry to the security case's timeline, credited to the note's author.",
    },
    NotPortedHook {
        table: "SecurityCasePullRequest",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked a linked pull request (case, cap, address, connected readable repository, not linked, open), filled its details, wrote case timeline entries and matched merges to deploys.",
    },
    NotPortedHook {
        table: "SecurityCaseTask",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Checked a task's title, assignee and response step, recorded who finished it, logged changes on the case timeline, emailed the assignee and rechecked the case's steps.",
    },
    NotPortedHook {
        table: "SecurityEntityCriticality",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Validated the entity's value, type and criticality, refused duplicates regardless of case, and recomputed the entity's risk score.",
    },
    NotPortedHook {
        table: "SecurityEvent",
        when: &[When::Create, When::Read],
        gap: Gap::Partial,
        issue: 14524,
        missing: "Lower-cased and de-duplicated Azure resource IDs in events created through the API.",
    },
    NotPortedHook {
        table: "SecurityLogSource",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Allowed one log source per project, started scanning from now on create and when turned back on, and cleared the last error.",
    },
    NotPortedHook {
        table: "SecurityPlaybook",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Made containment steps need approval unless a Security Admin turned it off, and required step connections, priorities and statuses to match the product and project.",
    },
    NotPortedHook {
        table: "SecurityProtectedEntity",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14524,
        missing: "Accepted only users, hosts, containers, addresses, domains and file hashes, normalized each value and refused a value already protected.",
    },
    NotPortedHook {
        table: "SecurityTelemetrySource",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14524,
        missing: "Required a valid kind, refused a second source of that kind per project, and read from now on create and on re-enable, clearing the last error.",
    },
    NotPortedHook {
        table: "ServiceAINote",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Trimmed note text and refused empty notes or notes over 2000 characters, on create and update.",
    },
    NotPortedHook {
        table: "ServiceLevelObjectiveLabelRule",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Refused SLO name or description patterns that are neither a valid regular expression nor a wildcard.",
    },
    NotPortedHook {
        table: "ServiceLevelObjectiveMonitorRule",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Checked criteria and patterns, adopted the SLO's legacy monitor labels, wrote SLO feed entries and synced matching monitors after every change.",
    },
    NotPortedHook {
        table: "ServiceLevelObjectiveOwnerRule",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Refused SLO name and description patterns that are neither a valid regular expression nor a wildcard.",
    },
    NotPortedHook {
        table: "ServiceLevelObjectiveOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Refused an SLO or team from another project, and wrote team-added and team-removed entries on the SLO's timeline.",
    },
    NotPortedHook {
        table: "ServiceLevelObjectiveOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Checked the SLO is the project's and the user a project member, and wrote SLO feed entries when owners were added or removed.",
    },
    NotPortedHook {
        table: "ServiceOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a service feed entry when a team was added or removed as an owner.",
    },
    NotPortedHook {
        table: "ServiceOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote added-as-owner and removed-as-owner entries on the service's timeline.",
    },
    NotPortedHook {
        table: "StatusPageHeaderLink",
        when: &[When::Create, When::Delete],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Refused deletes by query that do not name one link by id, as a workflow's delete-many can make.",
    },
    NotPortedHook {
        table: "StatusPageHistoryChartBarColorRule",
        when: &[When::Create, When::Delete],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Refused deletes by query that do not name one rule by id, as a workflow's delete-many can make.",
    },
    NotPortedHook {
        table: "StatusPageMonitorGroupRule",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Checked that the rule matches something and its name pattern, and added, removed or restored matching monitor groups on the page.",
    },
    NotPortedHook {
        table: "StatusPageMonitorRule",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Checked the match criteria and patterns, published matching monitors on the page on save, and on delete handed them to the remaining rules.",
    },
    NotPortedHook {
        table: "StatusPagePrivateUserSession",
        when: &[When::Update],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Recorded each revoked status page reader session's end, with reason and address, in the project's audit log.",
    },
    NotPortedHook {
        table: "StatusPageSubscriberNotificationTemplate",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Refused templates that place incident labels or custom fields unless the writer may read them for every incident.",
    },
    NotPortedHook {
        table: "StatusPageSubscriberNotificationTemplateStatusPage",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Applied the same incident-record check when a template was linked to a status page or a link was moved.",
    },
    NotPortedHook {
        table: "StorageArrayConnection",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Checked and normalized platform, address and credentials, named unnamed connections, marked the password set, and collected again with a probe wake-up after an edit.",
    },
    NotPortedHook {
        table: "StorageArrayConnectionTest",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Validated and cleaned up system type, address, user, fingerprint and password, reused the array's saved password, capped running tests and woke the probe.",
    },
    NotPortedHook {
        table: "StorageArrayOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote team-added-as-owner and team-removed-as-owner entries on the storage array's timeline.",
    },
    NotPortedHook {
        table: "StorageArrayOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a storage array feed entry when a person was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "TeamComplianceSetting",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Checked the rule type, tidied channels and options, refused a rule identical to another for the team, and refused turning on a rule left without severities.",
    },
    NotPortedHook {
        table: "TelemetryDsym",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Checked and normalized a binary's UUID, symbols, name and architecture and recorded size and symbol count for writes through the generic API.",
    },
    NotPortedHook {
        table: "TelemetryExceptionActivity",
        when: &[When::Read],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Showed an exception's activity only to people who can read that exception, and required a read to name at most 100 exceptions.",
    },
    NotPortedHook {
        table: "TelemetryIngestionTeamLabelBudget",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Required exactly one of team or label, budgets above zero and within the project's, and kept the target fixed; ingest does not read these budgets.",
    },
    NotPortedHook {
        table: "TraceSavedView",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14525,
        missing: "Made a project's first saved trace view its default and took the default away from its other views when another became the default.",
    },
    NotPortedHook {
        table: "UserNotificationEmailRollupBatch",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14521,
        missing: "Refused anyone but the server itself, master admins included, creating, changing or deleting email rollup batches.",
    },
    NotPortedHook {
        table: "UserNotificationEmailRollupItem",
        when: &[When::Create, When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14521,
        missing: "Refused anyone but the server itself, master admins included, creating, changing or deleting queued rollup emails.",
    },
    NotPortedHook {
        table: "UserNotificationEmailRollupSetting",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Refused a second rollup setting for the same person in the same project.",
    },
    NotPortedHook {
        table: "UserOnCallLogTimeline",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14525,
        missing: "Wrote feed lines for failed, unanswered or repeated notifications, kept the step's channel list, refreshed the chat message and re-checked undelivered levels.",
    },
    NotPortedHook {
        table: "UserSession",
        when: &[When::Update, When::Delete],
        gap: Gap::Partial,
        issue: 14521,
        missing: "Announced sessions deleted through the API so every server refused their tokens at once and closed their live updates, and wrote session-end audit entries.",
    },
    NotPortedHook {
        table: "VMwareHealthRuleOverride",
        when: &[When::Create, When::Update],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Checked the scope and part, copied the part's names, allowed one override per target, and checked and tidied the rules for the scope.",
    },
    NotPortedHook {
        table: "VMwareHealthSetting",
        when: &[When::Create, When::Update],
        gap: Gap::NotRun,
        issue: 14523,
        missing: "Checked health thresholds are whole numbers in range, and saved empty thresholds as off and empty waits as zero.",
    },
    NotPortedHook {
        table: "VMwareVCenterConnectionTest",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Validated address, user, fingerprint and password, reused a saved vCenter's password only for the same address, probe and certificate, capped active tests and woke the probe.",
    },
    NotPortedHook {
        table: "VMwareVCenterOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a vCenter feed entry when a team was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "VMwareVCenterOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote a vCenter feed entry when a person was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "VercelMarketplaceInstallation",
        when: &[When::Read],
        gap: Gap::NotRun,
        issue: 14521,
        missing: "Never returned an installation's Vercel access token through the API, not even to master admins.",
    },
    NotPortedHook {
        table: "XcpNgConnectionTest",
        when: &[When::Create],
        gap: Gap::Partial,
        issue: 14523,
        missing: "Checked connection type, address, fingerprint and secrets, reused saved secrets, capped running tests and woke the probe.",
    },
    NotPortedHook {
        table: "XcpNgPoolOwnerTeam",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote an XCP-ng pool feed entry when a team was added to or removed from its owners.",
    },
    NotPortedHook {
        table: "XcpNgPoolOwnerUser",
        when: &[When::Create, When::Delete],
        gap: Gap::NotRun,
        issue: 14522,
        missing: "Wrote an XCP-ng pool feed entry when a person was added or removed as an owner.",
    },
];

/// `entries`, grouped by the issue that tracks them, `#N: a, b; #M: c`.
fn by_issue<'a>(entries: impl Iterator<Item = (u32, &'a str)>) -> String {
    let mut groups: Vec<(u32, Vec<&str>)> = Vec::new();
    for (issue, name) in entries {
        match groups.iter_mut().find(|(group, _)| *group == issue) {
            Some((_, names)) => names.push(name),
            None => groups.push((issue, vec![name])),
        }
    }
    groups.sort_by_key(|(issue, _)| *issue);
    groups
        .into_iter()
        .map(|(issue, names)| format!("#{issue}: {}", names.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Says in the log what is not ported yet: the routes that refuse, and
/// the tables whose Node hooks do not run. The jobs are named by the
/// background jobs when they start, as they read their register.
pub fn log() {
    if !NOT_PORTED_ROUTES.is_empty() {
        tracing::warn!(
            "{} routes are not ported to Rust yet and answer that what they were asked is not served (by the issue that tracks each; /api/runtime-info lists the routes): {}.",
            route_count(),
            by_issue(NOT_PORTED_ROUTES.iter().map(|entry| (entry.issue, entry.what())))
        );
    }
    if !NOT_PORTED_HOOKS.is_empty() {
        tracing::warn!(
            "{} tables' Node hooks are not ported to Rust yet, so what Node did when their records were created, changed or deleted is not done (by the issue that tracks each; /api/runtime-info says what each misses): {}.",
            NOT_PORTED_HOOKS.len(),
            by_issue(NOT_PORTED_HOOKS.iter().map(|entry| (entry.issue, entry.table)))
        );
    }
}

/// How many routes answer a refusal of [`NOT_PORTED_ROUTES`].
fn route_count() -> usize {
    NOT_PORTED_ROUTES
        .iter()
        .map(|entry| entry.routes.len())
        .sum()
}

/// What `/api/runtime-info` says under `notPorted`: the three registers,
/// whatever this server's role runs.
pub fn to_json() -> Value {
    let jobs_of = |gap: Gap| jobs::jobs_of(gap).collect::<Vec<_>>();
    json!({
        "jobs": {
            "notRun": jobs_of(Gap::NotRun),
            "partial": jobs_of(Gap::Partial),
        },
        "routes": NOT_PORTED_ROUTES,
        "hooks": NOT_PORTED_HOOKS,
        "counts": {
            "jobs": NOT_PORTED_JOBS.len(),
            "routes": route_count(),
            "hooks": NOT_PORTED_HOOKS.len(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::{by_issue, NotPortedRoute};

    #[test]
    fn a_refusal_names_what_it_refuses() {
        let route = |answer| NotPortedRoute {
            answer,
            routes: &[],
            issue: 1,
        };
        assert_eq!(
            route("Receiving gaps are not served by this OneUptime server yet.").what(),
            "Receiving gaps"
        );
        assert_eq!(
            route("Running a rule is not served by this OneUptime server yet.").what(),
            "Running a rule"
        );
        assert_eq!(route("Something else.").what(), "Something else.");
    }

    #[test]
    fn entries_are_grouped_by_their_issue_in_issue_order() {
        assert_eq!(
            by_issue([(2, "b"), (1, "a"), (2, "c")].into_iter()),
            "#1: a; #2: b, c"
        );
        assert_eq!(by_issue(std::iter::empty()), "");
    }
}

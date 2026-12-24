//! The typed catalog of the Community Edition worker jobs, and the
//! registry of the Rust executors that run them.
//!
//! The catalog names every job of `packages/App/FeatureSet/Workers/Jobs/**`
//! (20 `WorkerCritical`, 19 `WorkerNotifications`, 65 owner-dispatched + 1
//! `OwnerNotifications:Dispatch`, 1 `BasicCron` `ServerAlerts:Standby`, plus
//! the other scheduled crons and one-off `JobDictionary` handlers; none with
//! `allowOverlap = true`). A job is scheduled and run only when an executor
//! is registered for it and [`crate::not_ported::NOT_PORTED_JOBS`] does not
//! say its work is not done here: the others are listed in the start-up log
//! and in `/api/runtime-info`, never recorded as a success.
//! - Enterprise Edition job specifications live exclusively in `ee/Rust/ou-ee` and are
//!   injected at boot via [`DomainExecutorRegistry::register_extra_jobs`]. When
//!   `ee_enabled == false`, Community Edition registers no-op placeholder handlers for the
//!   19 scheduled Enterprise job names (`EnterpriseLoader.registerMissingJobPlaceholders`
//!   parity) so legacy schedules never fail.

use crate::cron::{
    cron_time, CronOptions, CronRegistrationOutcome, HandlerError, JobDictionary, WorkerJobContext,
    WorkerJobHandler,
};
use crate::not_ported::{self, NotPortedJob};
use crate::owner_dispatch::OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME;
use crate::queues::{QueueName, WorkerQueuesSetting};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

#[path = "catalog_data.rs"]
mod catalog_data;

/// How many core OneUptime worker jobs the catalog lists.
pub const CORE_JOB_COUNT: usize = catalog_data::CORE_JOBS.len();

/// Exact count of scheduled Enterprise-owned job names (`ENTERPRISE_OWNED_JOB_NAMES`).
pub const ENTERPRISE_SCHEDULED_JOB_COUNT: usize = 20;

/// Exact 20 scheduled Enterprise-owned job names (`App/Utils/EnterpriseLoader.ts`, and what
/// settles the balance recharges, which Node had not).
pub const ENTERPRISE_OWNED_SCHEDULED_JOB_NAMES: [&str; 20] = [
    "AuditLog:EndSessionsThatRanOut",
    "AuditLogExport:ExportAuditLogs",
    "Backup:RunBackups",
    "EnterpriseLicense:ReconcileInstanceUsage",
    "EnterpriseLicense:ReportUserCount",
    "EnterpriseLicense:SendCustomerLicenseEmails",
    "EnterpriseLicense:SendLicenseNotificationEmails",
    "EnterpriseMarketplace:ReportUsage",
    "InstanceHealth:EvaluatePostgresHealth",
    "InstanceHealth:EvaluateRedisHealth",
    "Marketplace:ReportUsage",
    "Marketplace:SyncPurchases",
    "Marketplace:VercelBilling",
    "MeteredPlan:ReportTelemetryMeteredPlan",
    "OnCallDutyPolicy:AddCustomChannelToEveryonesRules",
    "PaymentProvider:CheckSubscriptionStatus",
    "PaymentProvider:PopulatePlanNameInProject",
    "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue",
    "PaymentProvider:SettleBalanceRecharges",
    "PaymentProvider:UpdateTeamMembersIfNull",
];

/// Functional domain owning a worker job across Wave A, Wave B, and Enterprise Edition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum JobDomain {
    /// AI & AI Agent autonomy/PR/token lifecycle.
    Ai,
    /// AI Chat investigations & daily limit recovery.
    AiChat,
    /// Preventive AI Insights telemetry scan.
    AiInsight,
    /// Auto-remediation suggestion settlement & verification.
    AutoRemediation,
    /// Alert retention & cleanup.
    Alert,
    /// Alert episode auto-resolve & inactivity resolution.
    AlertEpisode,
    /// Alert-to-incident declaration rules.
    AlertIncidentRule,
    /// Incident lifecycle, subscriber notifications, retention.
    Incident,
    /// Incident episode lifecycle & subscriber notifications.
    IncidentEpisode,
    /// Incident SLA breach & reminder checks.
    IncidentSla,
    /// Collaborative postmortem document settlement & mentions.
    Postmortem,
    /// On-call duty policies, schedules, reminders, shift handoffs.
    OnCallDuty,
    /// User on-call notification log execution & settlement.
    UserOnCallLog,
    /// Monitors, heartbeats, incoming requests/email, templates, stored checks.
    Monitor,
    /// Probe connectivity, version lag, and probe status monitors.
    Probe,
    /// Telemetry monitor evaluation scheduler.
    TelemetryMonitor,
    /// Status pages, reports, and stuck subscriber notifications.
    StatusPage,
    /// Status page announcement subscriber fan-outs.
    Announcement,
    /// Scheduled maintenance state transitions, calendars, and subscriber notifications.
    ScheduledMaintenance,
    /// Core SSL, custom domain verification, ACME orders, and renewals.
    Certificates,
    /// Cloud connections, streams, FinOps budgets/commitments/cost groups/savings.
    Cloud,
    /// Infrastructure inventory sweepers (Ceph, DB, Docker, Swarm, Host, IoT, K8s, MQ, Podman, Serverless, StorageArray).
    Infrastructure,
    /// Virtualization platforms (OpenStack, Proxmox, VMware, XCP-ng).
    Virtualization,
    /// Network controllers, discovery, alert policies, device monitors, site rollups.
    Network,
    /// Packet capture lifecycle & expiration.
    PacketCapture,
    /// Device management fleet sync (Esper).
    DeviceManagement,
    /// Logs/Metrics/Traces recording rules, entities, exceptions, usage, budgets.
    Telemetry,
    /// Service Level Objective evaluations.
    Slo,
    /// LLM observability cost budgets and provider connection pulls.
    LlmObservability,
    /// RUM & Session Replay finalization, pinning, erasure, retention, budgets.
    Rum,
    /// Data Observability store collection, lineage, pipelines, products, BI dashboards.
    DataObservability,
    /// Data Security discovery, scanning, classification, compliance records.
    DataSecurity,
    /// Security SIEM event polling, log/telemetry scanning, forwarding, risk, hunts, watchlists, erasure.
    SecuritySiem,
    /// Real-time and scheduled SIEM detection rules.
    SecurityDetection,
    /// Security blocklists & automatic response sweeps.
    SecurityBlocklist,
    /// Security cases, response targets/steps, AI triage & digests.
    SecurityCases,
    /// Security playbook execution & run recovery.
    SecurityPlaybooks,
    /// Threat intelligence feed polling & indicator matching.
    ThreatIntel,
    /// Workflow zombie/timeout sweeper.
    Workflow,
    /// Runbook scheduled runs, lost-run requeue, and timeout sweeps.
    Runbook,
    /// Runner live connectivity status updates.
    Runner,
    /// Messaging, video call, email rollup, push receipt, and tool import integrations.
    Integrations,
    /// Platform security hygiene (credentials/keys at rest, shown images, sign-in emails, updates, check-in).
    Platform,
    /// OneUptime Health capacity, certificate, findings, heartbeat, weekly digest.
    InstanceHealth,
    /// Master admin self-health alerts & local standby failover.
    ServerAlerts,
    /// Database hard-delete & retention maintenance.
    Maintenance,
    /// Single-SQL `OwnerNotifications:Dispatch` and all 65 dispatched owner notification jobs.
    OwnerNotifications,
    /// EE audit log session timeout & export.
    EnterpriseAudit,
    /// EE scheduled backup runner.
    EnterpriseBackup,
    /// EE billing subscriptions, metered plans, seat sync, active monitor usage.
    EnterpriseBilling,
    /// EE cloud & self-hosted marketplace usage reporting and sync.
    EnterpriseMarketplace,
    /// EE license reporting, usage reconciliation, and customer license emails.
    EnterpriseLicense,
    /// EE Postgres & Redis instance health evaluations.
    EnterpriseHealth,
    /// EE custom notification channel fan-out rules.
    EnterpriseNotifications,
}

impl JobDomain {
    /// Canonical human-readable domain name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ai => "AI",
            Self::AiChat => "AIChat",
            Self::AiInsight => "AIInsight",
            Self::AutoRemediation => "AutoRemediation",
            Self::Alert => "Alert",
            Self::AlertEpisode => "AlertEpisode",
            Self::AlertIncidentRule => "AlertIncidentRule",
            Self::Incident => "Incident",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::IncidentSla => "IncidentSla",
            Self::Postmortem => "Postmortem",
            Self::OnCallDuty => "OnCallDuty",
            Self::UserOnCallLog => "UserOnCallLog",
            Self::Monitor => "Monitor",
            Self::Probe => "Probe",
            Self::TelemetryMonitor => "TelemetryMonitor",
            Self::StatusPage => "StatusPage",
            Self::Announcement => "Announcement",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
            Self::Certificates => "Certificates",
            Self::Cloud => "Cloud",
            Self::Infrastructure => "Infrastructure",
            Self::Virtualization => "Virtualization",
            Self::Network => "Network",
            Self::PacketCapture => "PacketCapture",
            Self::DeviceManagement => "DeviceManagement",
            Self::Telemetry => "Telemetry",
            Self::Slo => "Slo",
            Self::LlmObservability => "LlmObservability",
            Self::Rum => "Rum",
            Self::DataObservability => "DataObservability",
            Self::DataSecurity => "DataSecurity",
            Self::SecuritySiem => "SecuritySiem",
            Self::SecurityDetection => "SecurityDetection",
            Self::SecurityBlocklist => "SecurityBlocklist",
            Self::SecurityCases => "SecurityCases",
            Self::SecurityPlaybooks => "SecurityPlaybooks",
            Self::ThreatIntel => "ThreatIntel",
            Self::Workflow => "Workflow",
            Self::Runbook => "Runbook",
            Self::Runner => "Runner",
            Self::Integrations => "Integrations",
            Self::Platform => "Platform",
            Self::InstanceHealth => "InstanceHealth",
            Self::ServerAlerts => "ServerAlerts",
            Self::Maintenance => "Maintenance",
            Self::OwnerNotifications => "OwnerNotifications",
            Self::EnterpriseAudit => "EnterpriseAudit",
            Self::EnterpriseBackup => "EnterpriseBackup",
            Self::EnterpriseBilling => "EnterpriseBilling",
            Self::EnterpriseMarketplace => "EnterpriseMarketplace",
            Self::EnterpriseLicense => "EnterpriseLicense",
            Self::EnterpriseHealth => "EnterpriseHealth",
            Self::EnterpriseNotifications => "EnterpriseNotifications",
        }
    }
}

impl fmt::Display for JobDomain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Execution trigger mode for a catalog job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum JobKind {
    /// Standard recurring cron scheduled on its target queue.
    ScheduledCron {
        /// Production cron schedule expression.
        schedule: &'static str,
        /// Optional faster development schedule expression.
        dev_schedule: Option<&'static str>,
        /// Whether to trigger a rollout-deduplicated run at startup.
        run_on_startup: bool,
    },
    /// Owner notification job dispatched on demand by `OwnerNotifications:Dispatch` (no own cron).
    OwnerDispatched,
    /// On-demand one-off job registered in `JobDictionary` (no cron schedule).
    OneOff,
    /// Local non-overlapping in-process `BasicCron` job (`ServerAlerts:Standby`).
    BasicLocalCron {
        /// Cron expression evaluated locally per process.
        schedule: &'static str,
        /// Whether to run immediately on boot.
        run_on_startup: bool,
    },
}

/// Static typed descriptor for one OneUptime worker job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct JobSpec {
    /// Exact canonical job name matching TypeScript `RunCron` / `JobDictionary`.
    pub name: &'static str,
    /// Owning functional domain.
    pub domain: JobDomain,
    /// Trigger & scheduling mode.
    pub kind: JobKind,
    /// Target queue (`Worker`, `WorkerCritical`, or `WorkerNotifications`).
    pub queue: QueueName,
    /// Timeout limit in milliseconds (default 5m = 300,000ms).
    pub timeout_ms: u64,
    /// Overlap policy (`false` for every job in OneUptime).
    pub allow_overlap: bool,
    /// `true` when this job belongs to OneUptime Enterprise Edition (`ee/`).
    pub is_enterprise: bool,
}

impl JobSpec {
    /// Returns the raw schedule expression for this job (choosing `dev_schedule` when
    /// `is_development` is `true`), or `None` for one-off jobs.
    pub const fn schedule_for(&self, is_development: bool) -> Option<&'static str> {
        match self.kind {
            JobKind::ScheduledCron {
                schedule,
                dev_schedule,
                ..
            } => {
                if is_development {
                    match dev_schedule {
                        Some(dev) => Some(dev),
                        None => Some(schedule),
                    }
                } else {
                    Some(schedule)
                }
            }
            JobKind::OwnerDispatched => Some(cron_time::EVERY_MINUTE),
            JobKind::BasicLocalCron { schedule, .. } => Some(schedule),
            JobKind::OneOff => None,
        }
    }
}

/// 30 minutes for the jobs that notify the subscribers of status pages: a page may have very many
/// of them, and a run begins no message in its last 10 minutes (`#14446`, `#18834`).
pub const SUBSCRIBER_NOTIFICATION_JOB_TIMEOUT_MS: u64 = 30 * 60 * 1_000;

/// The jobs that notify the subscribers of status pages.
pub const SUBSCRIBER_NOTIFICATION_JOBS: [&str; 15] = [
    "Announcement:SendNotificationToSubscribers",
    "Announcement:SendUpdateNotificationToSubscribers",
    "Incident:SendNotificationToSubscribers",
    "Incident:SendPostmortemNotificationToSubscribers",
    "IncidentPublicNote:SendNotificationToSubscribers",
    "IncidentPublicNote:SendUpdateNotificationToSubscribers",
    "IncidentStateTimeline:SendNotificationToSubscribers",
    "IncidentEpisode:SendNotificationToSubscribers",
    "IncidentEpisodePublicNote:SendNotificationToSubscribers",
    "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers",
    "IncidentEpisodeStateTimeline:SendNotificationToSubscribers",
    "ScheduledMaintenance:SendNotificationToSubscribers",
    "ScheduledMaintenancePublicNote:SendNotificationToSubscribers",
    "ScheduledMaintenancePublicNote:SendUpdateNotificationToSubscribers",
    "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers",
];

/// Returns all core OneUptime worker job descriptors.
pub fn core_job_catalog() -> &'static [JobSpec] {
    static CATALOG: OnceLock<Vec<JobSpec>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        catalog_data::CORE_JOBS
            .iter()
            .copied()
            .map(|mut spec| {
                if SUBSCRIBER_NOTIFICATION_JOBS.contains(&spec.name) {
                    spec.timeout_ms = SUBSCRIBER_NOTIFICATION_JOB_TIMEOUT_MS;
                }
                spec
            })
            .collect()
    })
}

/// Returns all core jobs in the Community catalog. Enterprise jobs
/// are owned by `ee/Rust/ou-ee` and attached via
/// [`DomainExecutorRegistry::register_extra_jobs`].
pub fn all_jobs(_ee_enabled: bool) -> Vec<&'static JobSpec> {
    core_job_catalog().iter().collect()
}

/// Looks up a core job specification by exact name.
pub fn find_job_spec(name: &str, _ee_enabled: bool) -> Option<&'static JobSpec> {
    core_job_catalog().iter().find(|s| s.name == name)
}

/// Returns all core jobs belonging to `domain`.
pub fn jobs_in_domain(domain: JobDomain, _ee_enabled: bool) -> Vec<&'static JobSpec> {
    core_job_catalog()
        .iter()
        .filter(|s| s.domain == domain)
        .collect()
}

// ============================================================================
// Domain Executor Adapter Architecture
// ============================================================================

/// Outcome returned by a [`DomainJobExecutor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobExecutionResult {
    /// Number of records/items processed during this run.
    pub records_processed: u64,
    /// Brief human-readable completion note.
    pub summary: String,
}

/// Trait-based domain execution adapter allowing domain crates (`ou-workflow`,
/// `ou-runbook`, `ou-ai`, `ou-telemetry`, etc.) to plug real handlers into the
/// unified worker catalog cleanly.
#[async_trait]
pub trait DomainJobExecutor: Send + Sync + fmt::Debug {
    /// Executes the job described by `spec` under `ctx`.
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError>;
}

/// Recorded execution entry captured by [`InMemoryDomainExecutor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionLogEntry {
    /// Job name executed.
    pub job_name: String,
    /// Owning domain.
    pub domain: JobDomain,
    /// Queue processed on.
    pub queue: QueueName,
    /// Attempt number (1-indexed).
    pub attempt: i32,
    /// JSON payload received.
    pub payload: Value,
}

/// Working in-memory [`DomainJobExecutor`] that records invocations, respects
/// cooperative `deadline.has_passed()`, and supports injectable errors for testing.
#[derive(Debug, Default)]
pub struct InMemoryDomainExecutor {
    log: Mutex<Vec<ExecutionLogEntry>>,
    failing_jobs: Mutex<HashMap<String, String>>,
    partial_error_jobs: Mutex<HashMap<String, (String, u64, u64, String)>>,
}

impl InMemoryDomainExecutor {
    /// Creates a fresh in-memory domain executor.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures `job_name` to return `HandlerError::Failed(msg)`.
    pub fn fail_job(&self, job_name: impl Into<String>, msg: impl Into<String>) {
        self.failing_jobs.lock().insert(job_name.into(), msg.into());
    }

    /// Configures `job_name` to record a partial failure in `ctx.report` while returning `Ok`.
    pub fn record_partial_failure_for(
        &self,
        job_name: impl Into<String>,
        what: impl Into<String>,
        failed: u64,
        done: u64,
        err: impl Into<String>,
    ) {
        self.partial_error_jobs
            .lock()
            .insert(job_name.into(), (what.into(), failed, done, err.into()));
    }

    /// Returns all executed job log entries in order.
    pub fn executed_jobs(&self) -> Vec<ExecutionLogEntry> {
        self.log.lock().clone()
    }

    /// Returns how many times `job_name` was executed.
    pub fn execution_count(&self, job_name: &str) -> usize {
        self.log
            .lock()
            .iter()
            .filter(|e| e.job_name == job_name)
            .count()
    }
}

#[async_trait]
impl DomainJobExecutor for InMemoryDomainExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        self.log.lock().push(ExecutionLogEntry {
            job_name: spec.name.to_string(),
            domain: spec.domain,
            queue: ctx.queue,
            attempt: ctx.attempt,
            payload: ctx.payload.clone(),
        });

        if ctx.deadline.has_passed() {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("{}: stopped cooperatively at deadline", spec.name),
            });
        }

        if let Some((what, failed, done, err)) =
            self.partial_error_jobs.lock().get(spec.name).cloned()
        {
            ctx.report.partial(what, failed, done, Some(err));
        }

        if let Some(err) = self.failing_jobs.lock().get(spec.name).cloned() {
            return Err(HandlerError::Failed(err));
        }

        Ok(JobExecutionResult {
            records_processed: 1,
            summary: format!("executed {} ({})", spec.name, spec.domain),
        })
    }
}

/// The default of a registry made by [`DomainExecutorRegistry::ported_only`]:
/// it runs nothing, and fails saying so, so a job it is asked to run is never
/// reported done.
#[derive(Debug)]
struct NoRustExecutor;

#[async_trait]
impl DomainJobExecutor for NoRustExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        Err(HandlerError::Failed(format!(
            "no Rust executor for {}",
            spec.name
        )))
    }
}

/// The jobs of a domain `ou-workers` has an executor for whose work a domain crate does,
/// registering its own executor for each of them by name: `ou_ai` keeps the queue of OneUptime
/// AI's runs, its insight scan reads with its detectors and redaction, its GitHub run
/// outcomes answer a run's GitHub thread as the OneUptime GitHub App, its pull request sync
/// reads OneUptime AI's pull requests from their code hosts, its production reviews poll
/// GitLab's, Forgejo's and Gitea's pull requests and review the ones that are due against
/// production (with `ou_domain_platform`'s reads of their data), its minted token sweep revokes
/// the short-lived GitLab tokens code fixes pushed with on GitLab, its sweeps over OneUptime
/// AI's fixes settle those their runs left undone and see whether the others helped, and its
/// evaluator has a rule whose fixes stopped helping ask again, its AI connections' reads read
/// the projects' OpenAI, Anthropic, Azure OpenAI, Vertex AI, Bedrock and Cursor accounts and
/// their Claude Enterprise and Microsoft 365 Copilot conversations with its connectors, `ou_domain_core`'s cloud budgets and
/// commitments raise alerts from the costs
/// read, its cloud cost reports read each reader's costs from ClickHouse, its cloud cost views
/// get a group per value of their tag or per owner team, its cloud savings make changes in
/// customers' clouds (stops, resizes, clean-ups), its cloud tag watch catches the resources
/// missing a required tag and tells their people, its retired cloud metrics' move moves the
/// monitors, dashboards and SLOs still on a metric its cloud deprecates by what each Cosmos DB
/// account reported in ClickHouse, its cloud stream reader reads the event hubs
/// an Azure connection streams its metrics and logs to, it publishes the telemetry ingestion
/// budgets as metrics, its
/// certificate jobs check custom domains' CNAME records, order, re-order and renew their
/// certificates and `HOST`'s from the ACME server and tell the domains' owners
/// (`ou_domain_core::custom_domain_certificates`, with the server's ACME client),
/// its network jobs roll sites up, add a Meraki organization's devices, import and age out
/// what discovery found and provision alert policies' monitors through the services' hooks,
/// its network controller and device management connections' reads store what Meraki and the
/// device management services list, its OpenStack capacity job works out each reporting cloud's
/// capacity snapshot and series (`ou_domain_core::infra_jobs::openstack_capacity`),
/// `ou_domain_incidents`' reminders follow the reminder rules it matches, and its incidents'
/// call transcripts are got from the providers, read by OneUptime AI and posted, and taken back
/// with the sign-in they were read through (`ou_app::call_transcripts`),
/// `ou_domain_platform` evaluates SLOs, polls the security products a project is connected
/// to and closes a closed case's alerts in them, follows the pull requests linked to security
/// cases on their code hosts, runs scheduled hunts as the people who set them and tells their
/// people what they found, and, for Data Security, finds each project's data stores, evaluates them, samples their content, groups
/// their issues and tells their owners
/// (`ou_domain_platform::data_security::executor::JOBS`), and has OneUptime AI work on each
/// new issue and propose owners for the stores that have none, and the owner rules they share,
/// through the project's AI (`ou_domain_platform::data_security::ai::executor::JOBS`),
/// `ou_domain_security` takes a security playbook run's steps on its case and queues again
/// or fails the runs their queue or worker lost, `ou_telemetry_jobs` meters telemetry usage and
/// publishes it as metrics, erases the session recordings people ask to have erased, deletes the
/// telemetry of deleted projects, publishes
/// the session replay budgets, works out the values of the measurements projects define,
/// merges back the exceptions a failed lookup split before #11027 and finds the databases
/// running in Kubernetes, Docker and Podman (`ou_telemetry_jobs::container_databases`), and
/// `ou_monitor` judges the monitors checked on a schedule rather than by a result (telemetry,
/// Probe Status, and silent Server, Incoming Request and Incoming Email ones), and keeps how far
/// behind each probe is. The
/// domain's executor here refuses them, and a registry without the domain crate's executors
/// neither schedules nor takes them.
pub const RUN_BY_A_DOMAIN_CRATE: &[&str] = &[
    "AI:EvaluateAdaptiveAutonomy",
    "AIAgent:FindPullRequestsToReviewInProduction",
    "AIAgent:ReportGitHubRunOutcomes",
    "AIAgent:ReviewPullRequestsInProduction",
    "AIAgent:RevokeMintedRepositoryTokens",
    "AIAgent:SyncPullRequestStates",
    "AIAgent:VerifyFixesInProduction",
    "AIChat:InvestigateAfterDailyLimitReset",
    "AIChat:InvestigateAfterRuleWait",
    "AIChat:ProcessQueuedInvestigations",
    "AIChat:TimeoutStuckRuns",
    "AIInsight:ScanForInsights",
    "AlertEpisode:AutoResolve",
    "AlertEpisode:ResolveInactiveEpisodes",
    "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp",
    "AlertOwner:SendUnresolvedReminderNotification",
    "AutoRemediation:SettleStrandedSuggestions",
    "AutoRemediation:VerifyRemediations",
    "Certificates:NotifyCustomDomainOwners",
    "Cloud:CleanupStaleResources",
    "Cloud:EvaluateCloudBudgets",
    "Cloud:EvaluateCloudCommitments",
    "Cloud:MakeCloudCostGroups",
    "Cloud:MoveOffRetiredCloudMetrics",
    "Cloud:SendCloudCostReports",
    "Cloud:WatchCloudTags",
    "CloudConnection:Read",
    "CloudConnection:ReadDueConnections",
    "CloudSavings:RunOffHoursSchedules",
    "CloudSavings:StepActions",
    "CloudStream:ReadDueEventHubs",
    "CloudStream:ReadEventHubs",
    "CoreSSL:EnsurePrimaryHostCertificate",
    "DashboardCerts:CheckOrderStatus",
    "DashboardCerts:CheckSslProvisioningStatus",
    "DashboardCerts:OrderSSL",
    "DashboardCerts:RenewCerts",
    "DashboardCerts:VerifyCnameWhoseCnameisNotVerified",
    "DataObservability:CheckBiRefreshes",
    "DataObservability:CheckDataProducts",
    "DataObservability:CheckPipelineSchedules",
    "DataObservability:CollectDueStores",
    "DataObservability:CollectStore",
    "DataObservability:CompareReconciliations",
    "DataObservability:CountWatchedTables",
    "DataObservability:DiscoverTableUsage",
    "DataObservability:DiscoverTableUsageForProjects",
    "DataObservability:SetUpSavedRecords",
    "DataObservability:SyncBiDashboards",
    "DataObservability:WriteOwedMetrics",
    "DataSecurity:AiEvaluateIssue",
    "DataSecurity:AssessExposure",
    "DataSecurity:DecideDataTypes",
    "DataSecurity:Discover",
    "DataSecurity:DiscoverDataTypes",
    "DataSecurity:DiscoverProject",
    "DataSecurity:DraftRecords",
    "DataSecurity:DraftRecordsOfProcessing",
    "DataSecurity:EvaluateAll",
    "DataSecurity:EvaluateProject",
    "DataSecurity:GroupIssues",
    "DataSecurity:JudgeFindings",
    "DataSecurity:NotifyOwners",
    "DataSecurity:ProposeOwnerRules",
    "DataSecurity:ProposeProjectStoreOwners",
    "DataSecurity:ProposeStoreOwners",
    "DataSecurity:ProposeTelemetryFixes",
    "DataSecurity:ReadConnection",
    "DataSecurity:ReadDueConnections",
    "DataSecurity:RecordProjectStoreChanges",
    "DataSecurity:RecordStoreChanges",
    "DataSecurity:ScanDueStores",
    "DataSecurity:ScanProjectTelemetry",
    "DataSecurity:ScanStore",
    "DataSecurity:ScanTelemetry",
    "DataSecurity:SuggestFieldTypes",
    "DataSecurity:TuneScans",
    "DatabaseServer:CleanupStaleResources",
    "DatabaseServer:DiscoverContainerDatabases",
    "DetectionRules:EvaluateDetectionRules",
    "DetectionRules:EvaluateRealTime",
    "DeviceManagementConnection:Read",
    "DeviceManagementConnection:ReadDueConnections",
    "FormCerts:CheckOrderStatus",
    "FormCerts:CheckSslProvisioningStatus",
    "FormCerts:OrderSSL",
    "FormCerts:RenewCerts",
    "FormCerts:VerifyCnameWhoseCnameisNotVerified",
    "HardDelete:DeleteTelemetryOfDeletedProjects",
    "Host:ExpireConnectionTests",
    "IncidentEpisode:AutoResolve",
    "IncidentEpisode:ResolveInactiveEpisodes",
    "IncidentOwner:SendUnresolvedReminderNotification",
    "IncidentSla:CheckSlaBreaches",
    "IncidentSla:SendNoteReminders",
    "IncomingEmailMonitor:CheckOnlineStatus",
    "IncomingRequestMonitor:CheckHeartbeat",
    "LlmObservability:PullConnection",
    "LlmObservability:PullDueConnections",
    "Measurement:Backfill",
    "MessageQueue:CleanupStaleResources",
    "NetworkAlertPolicy:ReconcilePolicies",
    "NetworkControllerConnection:AddDevices",
    "NetworkControllerConnection:Read",
    "NetworkControllerConnection:ReadDueConnections",
    "NetworkDeviceDiscovery:AgeOutDiscoveredDevices",
    "NetworkDeviceDiscovery:ProcessAutoImportRules",
    "NetworkDeviceDiscovery:RequeueRecurringScans",
    "NetworkDeviceDiscovery:RunDiscoveryImports",
    "NetworkDeviceDiscovery:SweepDiscoveryImports",
    "NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory",
    "NetworkDeviceMonitor:CheckStalePolls",
    "NetworkSite:RecomputeDueRollups",
    "NetworkSite:RecomputeStaleRollups",
    "OpenStack:ExpireConnectionTests",
    "OpenStack:RefreshCapacity",
    "OpenStack:RefreshUsage",
    "OpenStack:SendProjectNotices",
    "PacketCapture:DeleteExpiredCaptures",
    "PacketCapture:FailStaleCaptures",
    "Probe:UpdateBehind",
    "ProbeStatusMonitor:CheckProbeStatus",
    "Rum:CleanupStaleResources",
    "Rum:ProcessSessionErasureRequests",
    "Rum:PublishSessionReplayBudgetMetrics",
    "ScheduledMaintenance:ScheduleRecurringEvents",
    "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification",
    "SecurityAutomaticResponse:Decide",
    "SecurityAutomaticResponse:FinishTrials",
    "SecurityAutomaticResponse:LiftOnDoubt",
    "SecurityAutomaticResponse:RecordBlocksTakingHold",
    "SecurityBlocklist:CheckFeedsAreRead",
    "SecurityBlocklist:ExpireSecurityBlocks",
    "SecurityBlocklist:PurgeFeedFetches",
    "SecurityBlocklist:ReconcileProject",
    "SecurityBlocklist:ReconcileSecurityBlocklist",
    "SecurityCases:CheckResponseSteps",
    "SecurityCases:CheckResponseStepsNow",
    "SecurityCases:CheckResponseTargets",
    "SecurityCases:CloseSourceAlerts",
    "SecurityCases:FollowLinkedPullRequests",
    "SecurityCases:ReviewAiHolds",
    "SecurityCases:SendAiWeeklyDigest",
    "SecurityCases:SendNotification",
    "SecurityCases:WorkCasesWithAi",
    "SecurityEntityRisk:RecomputeProject",
    "SecurityEntityRisk:Refresh",
    "SecurityEvents:EraseUsers",
    "SecurityEvents:ForwardSecurityEvents",
    "SecurityEvents:PollSecurityEventConnections",
    "SecurityEvents:RunSecurityEventConnection",
    "SecurityEvents:ScanLogsForSecurityEvents",
    "SecurityEvents:ScanTelemetryForSecurityEvents",
    "SecurityHunts:RunScheduledHunts",
    "SecurityHunts:SendNotification",
    "SecurityPlaybooks:RecoverRuns",
    "SecurityPlaybooks:RunPlaybook",
    "SecurityWatchlists:ReadListsFromUrls",
    "SecurityWatchlists:RemoveExpiredValues",
    "ServerMonitor:CheckOnlineStatus",
    "Slo:EvaluateSlos",
    "StatusPageCerts:CheckOrderStatus",
    "StatusPageCerts:CheckSslProvisioningStatus",
    "StatusPageCerts:OrderSSL",
    "StatusPageCerts:RenewCerts",
    "StatusPageCerts:VerifyCnameWhoseCnameisNotVerified",
    "StorageArray:ExpireConnectionTests",
    "TelemetryEntity:ComputeServiceDependencies",
    "TelemetryEntity:PruneStaleEntities",
    "TelemetryEntity:SyncInventoryEntities",
    "TelemetryException:MergeBackExceptionsSplitByFailedLookups",
    "TelemetryIngestionBudget:PublishTelemetryIngestionBudgetMetrics",
    "TelemetryMonitor:MonitorTelemetryMonitor",
    "TelemetryUsage:DeleteOldTelemetryUsage",
    "TelemetryUsage:MeterTelemetryUsage",
    "TelemetryUsage:PublishTelemetryUsageMetrics",
    "ThreatIntel:MatchThreatIntelIndicators",
    "ThreatIntel:PollThreatIntelFeeds",
    "ToolImport:RunToolImport",
    "ToolImport:SweepStaleToolImports",
    "VMware:ExpireConnectionTests",
    "VideoCall:DeleteTranscriptsOfRemovedSignIns",
    "VideoCall:GetIncidentCallTranscripts",
    "VideoCall:KeepVideoCallSignInsAlive",
    "XcpNg:ExpireConnectionTests",
    "XcpNg:WarnExpiringApiTokens",
];

/// Whether `job_name` is one of [`RUN_BY_A_DOMAIN_CRATE`].
pub fn is_run_by_a_domain_crate(job_name: &str) -> bool {
    RUN_BY_A_DOMAIN_CRATE.contains(&job_name)
}

/// Routes job execution to per-job overrides, per-domain executors, or the default fallback.
pub struct DomainExecutorRegistry {
    default_executor: Arc<dyn DomainJobExecutor>,
    /// Whether the default runs a job: a stand-in's does, [`Self::ported_only`]'s does not.
    default_runs: bool,
    by_domain: HashMap<JobDomain, Arc<dyn DomainJobExecutor>>,
    by_job: HashMap<String, Arc<dyn DomainJobExecutor>>,
    /// Additional catalog specs injected outside Community core (for example, Enterprise
    /// Edition jobs from `ee/Rust/ou-ee`, #13991).
    extra_specs: Vec<&'static JobSpec>,
}

impl fmt::Debug for DomainExecutorRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DomainExecutorRegistry")
            .field("domain_overrides", &self.by_domain.len())
            .field("job_overrides", &self.by_job.len())
            .field("extra_specs", &self.extra_specs.len())
            .finish()
    }
}

impl DomainExecutorRegistry {
    /// Creates a registry backed by `default_executor`, which runs every job
    /// no executor is registered for.
    pub fn new(default_executor: Arc<dyn DomainJobExecutor>) -> Self {
        Self {
            default_executor,
            default_runs: true,
            by_domain: HashMap::new(),
            by_job: HashMap::new(),
            extra_specs: Vec::new(),
        }
    }

    /// A server's registry: a job runs only with an executor registered for
    /// it or its domain. The others are unported: the catalog neither
    /// schedules nor takes them, and one resolved anyway fails with
    /// "no Rust executor for <job>" rather than being reported done.
    pub fn ported_only() -> Self {
        Self {
            default_executor: Arc::new(NoRustExecutor),
            default_runs: false,
            by_domain: HashMap::new(),
            by_job: HashMap::new(),
            extra_specs: Vec::new(),
        }
    }

    /// Appends additional job descriptors (e.g. Enterprise Edition jobs registered by
    /// `ee/Rust/ou-ee`) to the catalog registered by [`register_catalog`].
    pub fn register_extra_jobs(&mut self, specs: &'static [JobSpec]) {
        for spec in specs {
            if !self
                .extra_specs
                .iter()
                .any(|existing| existing.name == spec.name)
            {
                self.extra_specs.push(spec);
            }
        }
    }

    /// Returns any extra catalog specs attached via [`Self::register_extra_jobs`].
    pub fn extra_jobs(&self) -> &[&'static JobSpec] {
        &self.extra_specs
    }

    /// A registry with `ou-workers`' own executors ([`crate::register_executors`])
    /// on [`Self::ported_only`]: the jobs the domain crates own, and those
    /// [`crate::not_ported::NOT_PORTED_JOBS`] says are not run, do not run
    /// on it. `OwnerNotifications:Dispatch` is activated on catalog
    /// initialization when an owner job runs.
    pub fn all_ported(deps: &crate::ExecutorDeps) -> Self {
        let mut registry = Self::ported_only();
        crate::register_executors(&mut registry, deps);
        registry
    }

    /// Whether `spec` runs here: an executor is registered for it or its
    /// domain, or the default runs jobs, and the job's work is done here
    /// (it is no [`crate::not_ported::Gap::NotRun`] entry of [`crate::not_ported::NOT_PORTED_JOBS`]).
    pub fn runs(&self, spec: &JobSpec) -> bool {
        !not_ported::is_not_run(spec.name) && self.has_executor(spec)
    }

    /// Whether an executor is registered for `spec` or its domain, or the
    /// default runs jobs, whatever the register says of the job. A domain's
    /// executor is none for the jobs a domain crate runs ([`RUN_BY_A_DOMAIN_CRATE`]).
    pub fn has_executor(&self, spec: &JobSpec) -> bool {
        self.default_runs
            || self.by_job.contains_key(spec.name)
            || (self.by_domain.contains_key(&spec.domain) && !is_run_by_a_domain_crate(spec.name))
    }

    /// Registers an executor override for all jobs in `domain`.
    pub fn register_domain(&mut self, domain: JobDomain, executor: Arc<dyn DomainJobExecutor>) {
        self.by_domain.insert(domain, executor);
    }

    /// Registers an executor override for one specific `job_name`.
    pub fn register_job(
        &mut self,
        job_name: impl Into<String>,
        executor: Arc<dyn DomainJobExecutor>,
    ) {
        self.by_job.insert(job_name.into(), executor);
    }

    /// The jobs with an executor of their own, sorted.
    pub fn job_overrides(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.by_job.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    /// Core catalog jobs that have BOTH a per-job override (`by_job`) AND an
    /// active domain-level executor (`by_domain`) without being listed in
    /// [`RUN_BY_A_DOMAIN_CRATE`].
    ///
    /// A non-empty list means `ou-workers` still claims the job through a
    /// domain executor that would silently run if a domain crate's override
    /// were ever omitted (`#14410` Finding 2). Excludes the two
    /// `ScheduledMaintenance` state-transition jobs that `ou-workers` itself
    /// registers as dedicated per-job executors alongside `StatusPagesExecutor`.
    pub fn shadowed_domain_jobs(&self) -> Vec<&'static str> {
        let mut shadowed: Vec<&'static str> = core_job_catalog()
            .iter()
            .filter(|spec| {
                self.by_job.contains_key(spec.name)
                    && self.by_domain.contains_key(&spec.domain)
                    && !is_run_by_a_domain_crate(spec.name)
                    && !matches!(
                        spec.name,
                        "ScheduledMaintenance:ChangeStateToOngoing"
                            | "ScheduledMaintenance:ChangeStateToEnded"
                    )
            })
            .map(|spec| spec.name)
            .collect();
        shadowed.sort_unstable();
        shadowed
    }

    /// Resolves the executor for `spec` (job override -> domain override -> default); a job a
    /// domain crate runs ([`RUN_BY_A_DOMAIN_CRATE`]) skips the domain override.
    pub fn resolve(&self, spec: &JobSpec) -> Arc<dyn DomainJobExecutor> {
        if let Some(exec) = self.by_job.get(spec.name) {
            return Arc::clone(exec);
        }
        if !is_run_by_a_domain_crate(spec.name) {
            if let Some(exec) = self.by_domain.get(&spec.domain) {
                return Arc::clone(exec);
            }
        }
        Arc::clone(&self.default_executor)
    }
}

struct CatalogJobHandler {
    spec: &'static JobSpec,
    executor: Arc<dyn DomainJobExecutor>,
}

impl fmt::Debug for CatalogJobHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatalogJobHandler")
            .field("job", &self.spec.name)
            .field("domain", &self.spec.domain)
            .finish()
    }
}

#[async_trait]
impl WorkerJobHandler for CatalogJobHandler {
    /// Runs the job, and keeps what it did (how many records, and its
    /// summary) in the run's report, which the run's history records.
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let done = self.executor.execute(self.spec, &ctx).await?;
        tracing::debug!(
            job = self.spec.name,
            records = done.records_processed,
            "{}",
            done.summary
        );
        ctx.report.done(done);
        Ok(())
    }
}

/// No-op handler registered in Community Edition (`ee_enabled = false`) for the 19
/// `ENTERPRISE_OWNED_SCHEDULED_JOB_NAMES` so legacy Enterprise schedules never fail.
#[derive(Debug)]
struct CommunityEnterprisePlaceholderHandler {
    job_name: &'static str,
}

#[async_trait]
impl WorkerJobHandler for CommunityEnterprisePlaceholderHandler {
    async fn run(&self, _ctx: WorkerJobContext) -> Result<(), HandlerError> {
        tracing::debug!(
            job = self.job_name,
            "Skipped Enterprise-owned job in Community Edition"
        );
        Ok(())
    }
}

/// Summary returned by [`register_catalog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRegistrationSummary {
    /// Total catalog specs registered (the core ones, and those of the
    /// Enterprise Edition with it, less the [`Self::unported`] ones).
    pub catalog_jobs_registered: usize,
    /// Number of recurring cron jobs actively scheduled on this process.
    pub scheduled_active: usize,
    /// Number of owner notification jobs delegated to `OwnerNotifications:Dispatch`.
    pub dispatched_owner_jobs: usize,
    /// Number of one-off `JobDictionary` handlers registered.
    pub one_off_jobs: usize,
    /// Number of local `BasicCron` jobs (`ServerAlerts:Standby`).
    pub basic_local_jobs: usize,
    /// Number of scheduled jobs registered metadata-only (`DISABLE_QUEUE_WORKERS` or excluded queue).
    pub metadata_only_jobs: usize,
    /// Number of Community no-op placeholders registered for Enterprise-owned job names.
    pub enterprise_placeholders: usize,
    /// Scheduled jobs requesting `runOnStartup`: `(job_name, queue, raw_schedule)`.
    pub startup_candidates: Vec<(String, QueueName, String)>,
    /// The jobs with no executor here, or whose work is not done here
    /// ([`crate::not_ported::Gap::NotRun`]), in catalog order: neither registered, scheduled
    /// nor taken.
    pub unported: Vec<UnportedJob>,
    /// The jobs that run here and do less than Node's did ([`crate::not_ported::Gap::Partial`]),
    /// in catalog order.
    pub partly_ported: Vec<&'static NotPortedJob>,
}

/// A catalog job this server does not run: it has no executor here, or its
/// work is not ported ([`crate::not_ported::Gap::NotRun`]). It is not scheduled, and a run of it
/// someone queues is handed back for a worker that runs it, and fails when
/// none takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnportedJob {
    /// The job's name, as Node's `RunCron` and `JobDictionary` know it.
    pub job_name: &'static str,
    /// The queue its runs go to.
    pub queue: QueueName,
    /// Its schedule as Node writes it, `None` for a job run once when queued.
    pub schedule: Option<&'static str>,
    /// The issue that tracks its port, when the register names it.
    pub issue: Option<u32>,
    /// What Node did that this server does not, when the register names it.
    pub missing: Option<&'static str>,
}

impl UnportedJob {
    /// `spec`, which does not run here, with what the register says of it.
    fn of(spec: &'static JobSpec, is_development: bool) -> Self {
        let entry = not_ported::not_ported_job(spec.name);
        Self {
            job_name: spec.name,
            queue: spec.queue,
            schedule: spec.schedule_for(is_development),
            issue: entry.map(|entry| entry.issue),
            missing: entry.map(|entry| entry.missing),
        }
    }
}

/// `names`, grouped by the issue that tracks them: `#14403: A, B; C` with
/// the names no issue tracks last.
fn by_issue<'a>(jobs: impl Iterator<Item = (&'a str, Option<u32>)>) -> String {
    let mut groups: Vec<(Option<u32>, Vec<&str>)> = Vec::new();
    for (name, issue) in jobs {
        match groups.iter_mut().find(|(group, _)| *group == issue) {
            Some((_, names)) => names.push(name),
            None => groups.push((issue, vec![name])),
        }
    }
    groups.sort_by_key(|(issue, _)| (issue.is_none(), *issue));
    groups
        .into_iter()
        .map(|(issue, names)| match issue {
            Some(issue) => format!("#{issue}: {}", names.join(", ")),
            None => names.join(", "),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The line [`crate::WorkerRuntime::init_catalog`] logs once for the jobs
/// this server does not run, with the issues that track them.
pub(crate) fn unported_words(unported: &[UnportedJob]) -> String {
    format!(
        "{} jobs are not ported to Rust yet, so this server neither schedules nor runs them (by the issue that tracks each): {}. A run of one that is queued waits for a worker that can run it, and fails after 30 minutes if none takes it.",
        unported.len(),
        by_issue(unported.iter().map(|job| (job.job_name, job.issue)))
    )
}

/// The line [`crate::WorkerRuntime::init_catalog`] logs once for the jobs
/// that run here and do less than Node's did.
pub(crate) fn partly_ported_words(partly: &[&'static NotPortedJob]) -> String {
    format!(
        "{} jobs run, but do less than Node's did (by the issue that tracks each; /api/runtime-info says what each leaves out): {}.",
        partly.len(),
        by_issue(partly.iter().map(|job| (job.job, Some(job.issue))))
    )
}

/// Registers the OneUptime worker job catalog (the core jobs, with the Enterprise
/// ones when `ee_enabled` and placeholders for them otherwise) into `dictionary`, but for
/// the jobs this server does not run ([`DomainExecutorRegistry::runs`]): those
/// are listed in the summary's `unported`, neither scheduled nor taken.
pub fn register_catalog(
    dictionary: &JobDictionary,
    executors: Arc<DomainExecutorRegistry>,
    ee_enabled: bool,
    is_development: bool,
    disable_queue_workers: bool,
    worker_queues: &WorkerQueuesSetting,
    stagger_enabled: bool,
) -> CatalogRegistrationSummary {
    let mut summary = CatalogRegistrationSummary {
        catalog_jobs_registered: 0,
        scheduled_active: 0,
        dispatched_owner_jobs: 0,
        one_off_jobs: 0,
        basic_local_jobs: 0,
        metadata_only_jobs: 0,
        enterprise_placeholders: 0,
        startup_candidates: Vec::new(),
        unported: Vec::new(),
        partly_ported: Vec::new(),
    };

    let specs: Vec<&'static JobSpec> = core_job_catalog()
        .iter()
        .chain(
            executors
                .extra_jobs()
                .iter()
                .copied()
                .filter(|spec| ee_enabled || !spec.is_enterprise),
        )
        .collect();

    for spec in specs {
        if !executors.runs(spec) {
            summary.unported.push(UnportedJob::of(spec, is_development));
            continue;
        }
        if let Some(entry) = not_ported::not_ported_job(spec.name) {
            summary.partly_ported.push(entry);
        }
        summary.catalog_jobs_registered += 1;
        let handler: Arc<dyn WorkerJobHandler> = Arc::new(CatalogJobHandler {
            spec,
            executor: executors.resolve(spec),
        });

        let mut opts = match spec.kind {
            JobKind::OneOff => {
                dictionary.register_handler(spec.name, Some(spec.timeout_ms), handler);
                summary.one_off_jobs += 1;
                continue;
            }
            JobKind::BasicLocalCron { .. } => {
                // Registered in JobDictionary so health/tests can inspect & invoke it;
                // scheduled locally via BasicCronRegistry outside the queue subsystem.
                dictionary.register_handler(spec.name, Some(spec.timeout_ms), handler);
                summary.basic_local_jobs += 1;
                continue;
            }
            JobKind::OwnerDispatched => {
                let mut opts = CronOptions::new(cron_time::EVERY_MINUTE);
                opts.dispatched_by = Some(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME.to_string());
                opts
            }
            JobKind::ScheduledCron { run_on_startup, .. } => {
                let mut opts = CronOptions::new(
                    spec.schedule_for(is_development)
                        .unwrap_or(cron_time::EVERY_MINUTE),
                );
                opts.run_on_startup = run_on_startup;
                opts
            }
        };
        opts.timeout_ms = Some(spec.timeout_ms);
        opts.queue_name = Some(spec.queue);
        opts.allow_overlap = spec.allow_overlap;
        opts.domain = spec.domain.as_str().to_string();
        opts.is_enterprise = spec.is_enterprise;
        let raw_schedule = opts.schedule.clone();

        // One count per outcome: an owner job always comes back DispatchedBy
        // (it has a dispatcher), a scheduled job never does.
        match dictionary.register_cron(
            spec.name,
            opts,
            handler,
            disable_queue_workers,
            worker_queues,
            stagger_enabled,
        ) {
            CronRegistrationOutcome::Scheduled {
                queue,
                run_on_startup: true,
                ..
            } => {
                summary.scheduled_active += 1;
                summary
                    .startup_candidates
                    .push((spec.name.to_string(), queue, raw_schedule));
            }
            CronRegistrationOutcome::Scheduled {
                run_on_startup: false,
                ..
            } => {
                summary.scheduled_active += 1;
            }
            CronRegistrationOutcome::MetadataOnlyDisabledWorkers
            | CronRegistrationOutcome::MetadataOnlyExcludedQueue { .. } => {
                summary.metadata_only_jobs += 1;
            }
            CronRegistrationOutcome::DispatchedBy { .. } => {
                summary.dispatched_owner_jobs += 1;
            }
        }
    }

    if !ee_enabled {
        for &ee_name in &ENTERPRISE_OWNED_SCHEDULED_JOB_NAMES {
            if !dictionary.has(ee_name) {
                dictionary.register_handler(
                    ee_name,
                    None,
                    Arc::new(CommunityEnterprisePlaceholderHandler { job_name: ee_name }),
                );
                summary.enterprise_placeholders += 1;
            }
        }
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::{
        find_job_spec, register_catalog, DomainExecutorRegistry, DomainJobExecutor,
        InMemoryDomainExecutor, JobDomain, JobKind, SUBSCRIBER_NOTIFICATION_JOBS,
        SUBSCRIBER_NOTIFICATION_JOB_TIMEOUT_MS,
    };
    use crate::cron::JobDictionary;
    use crate::executors::shown_images::{CLIENT_TIMEOUT_MARGIN, MIN_STATEMENT_TIME};
    use crate::executors::status_page_subscribers::SubscriberNotificationJobKind;
    use crate::executors::stored_checks::StoredCheckLimits;
    use crate::queues::read_worker_queues;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn subscriber_notification_jobs_use_30_minute_timeout() {
        assert_eq!(SUBSCRIBER_NOTIFICATION_JOB_TIMEOUT_MS, 1_800_000);
        let mut jobs = SubscriberNotificationJobKind::ALL.map(|kind| kind.job_name());
        jobs.sort_unstable();
        let mut named = SUBSCRIBER_NOTIFICATION_JOBS;
        named.sort_unstable();
        assert_eq!(named, jobs);
        for name in SUBSCRIBER_NOTIFICATION_JOBS {
            let spec = find_job_spec(name, false);
            assert!(spec.is_some(), "missing catalog spec for {name}");
            assert_eq!(
                spec.map(|s| s.timeout_ms),
                Some(SUBSCRIBER_NOTIFICATION_JOB_TIMEOUT_MS),
                "expected 30m timeout for {name}"
            );
        }

        let dict = JobDictionary::new();
        let registry = Arc::new(DomainExecutorRegistry::new(Arc::new(
            InMemoryDomainExecutor::new(),
        )));
        let queues = read_worker_queues(None, None);
        let _ = register_catalog(&dict, registry, false, false, false, &queues, false);
        for name in SUBSCRIBER_NOTIFICATION_JOBS {
            assert_eq!(
                dict.timeout_ms(name),
                SUBSCRIBER_NOTIFICATION_JOB_TIMEOUT_MS,
                "expected JobDictionary timeout of 30m for {name}"
            );
        }
    }

    /// The one-off jobs whose Node function set a time limit of its own
    /// (`JobDictionary.setTimeoutInMs` next to the job, at `9d77202ce4e`), with that limit: the
    /// worker cuts a run off at its catalog time limit, so a run Node let finish is not cut off
    /// here (#15580). The constants Node used are resolved: `DATA_SECURITY_TURN_TIME_LIMIT_IN_MS`
    /// (8 minutes) + 60 s, the connection reads' 9 minutes, `EMAIL_JOB_TIMEOUT_IN_MS`'s 2 minutes,
    /// `TOOL_IMPORT_RUN_TIMEOUT_MS`'s 70.
    const NODE_ONE_OFF_TIME_LIMITS_MS: &[(&str, u64)] = &[
        ("CloudConnection:Read", 540_000),
        ("CloudStream:ReadEventHubs", 55_000),
        ("DataObservability:CollectStore", 300_000),
        ("DataObservability:DiscoverTableUsage", 300_000),
        ("DataSecurity:DiscoverProject", 600_000),
        ("DataSecurity:ScanProjectTelemetry", 540_000),
        ("DataSecurity:EvaluateProject", 600_000),
        ("DataSecurity:ScanStore", 540_000),
        ("DataSecurity:ReadConnection", 540_000),
        ("DataSecurity:DiscoverDataTypes", 600_000),
        ("DataSecurity:SuggestFieldTypes", 300_000),
        ("DataSecurity:JudgeFindings", 300_000),
        ("DataSecurity:TuneScans", 300_000),
        ("DataSecurity:AiEvaluateIssue", 300_000),
        ("DataSecurity:NotifyOwners", 300_000),
        ("DataSecurity:ProposeProjectStoreOwners", 900_000),
        ("DataSecurity:DraftRecords", 1_800_000),
        ("DataSecurity:AssessExposure", 300_000),
        ("DataSecurity:ProposeOwnerRules", 300_000),
        ("DataSecurity:GroupIssues", 600_000),
        ("DataSecurity:ProposeTelemetryFixes", 600_000),
        ("DetectionRules:EvaluateRealTime", 300_000),
        ("DeviceManagementConnection:Read", 540_000),
        ("LlmObservability:PullConnection", 540_000),
        ("MonitorTemplate:RunTemplateChanges", 3_600_000),
        ("NetworkControllerConnection:AddDevices", 3_600_000),
        ("NetworkControllerConnection:Read", 540_000),
        ("NetworkDeviceDiscovery:RunDiscoveryImports", 3_600_000),
        ("SecurityAutomaticResponse:Decide", 300_000),
        ("SecurityEvents:RunSecurityEventConnection", 600_000),
        ("SecurityPlaybooks:RunPlaybook", 600_000),
        ("SignInSettingsCleared:SendEmail", 120_000),
        ("ToolImport:RunToolImport", 4_200_000),
    ];

    #[test]
    fn one_off_jobs_run_under_the_time_limits_node_gave_them() {
        let dict = JobDictionary::new();
        let registry = Arc::new(DomainExecutorRegistry::new(Arc::new(
            InMemoryDomainExecutor::new(),
        )));
        let queues = read_worker_queues(None, None);
        let _ = register_catalog(&dict, registry, false, false, false, &queues, false);
        for &(name, node_ms) in NODE_ONE_OFF_TIME_LIMITS_MS {
            let spec = find_job_spec(name, false);
            assert_eq!(
                spec.map(|spec| (spec.timeout_ms, spec.kind == JobKind::OneOff)),
                Some((node_ms, true)),
                "{name}: Node ran it as a one-off job under {node_ms} ms"
            );
            // One this release does not run yet is not in the dictionary: the
            // day it runs, it runs under its catalog limit.
            if !crate::not_ported::is_not_run(name) {
                assert_eq!(dict.timeout_ms(name), node_ms, "{name}");
            }
        }
    }

    /// The scheduled jobs Node gave more than the five minutes of a job that says nothing, and
    /// that this catalog once ended after those five (#17575, #17576). The constants Node used
    /// are resolved: `RETENTION_TIME_BUDGET_MS`' 10 minutes and the 8 of the two discovery jobs
    /// have 2 more, `RETIRE_FORMER_FINGERPRINTS_TIME_BUDGET_MS`' 10 have 5.
    const NODE_SCHEDULED_TIME_LIMITS_IN_MINUTES: &[(&str, u64)] = &[
        ("AIInsight:ScanForInsights", 14),
        ("Alert:DeleteResolvedAlerts", 12),
        ("Incident:DeleteResolvedIncidents", 12),
        ("NetworkDeviceDiscovery:AgeOutDiscoveredDevices", 10),
        ("NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory", 10),
        ("SecurityEvents:EraseUsers", 10),
        ("ServerAlerts:TellMasterAdmins", 15),
        ("TelemetryEntity:ComputeServiceDependencies", 8),
        ("TelemetryEntity:PruneStaleEntities", 15),
        ("TelemetryEntity:SyncInventoryEntities", 14),
        ("TelemetryException:RetireFormerFingerprints", 15),
        ("TelemetryUsage:DeleteOldTelemetryUsage", 30),
        ("VideoCall:KeepVideoCallSignInsAlive", 30),
    ];

    #[test]
    fn scheduled_jobs_have_the_time_node_gave_them() {
        for &(name, minutes) in NODE_SCHEDULED_TIME_LIMITS_IN_MINUTES {
            let limit = find_job_spec(name, false).map(|spec| spec.timeout_ms);
            assert_eq!(limit, Some(minutes * 60_000), "{name}");
        }
    }

    /// The worker ends a run when its job's time is up, so a run that plans with more is cut off
    /// in the middle, time and again. A job whose runs plan with a time of their own has its line
    /// here, or, where another crate runs it, in `ou-app`'s `job_time_limits`.
    #[test]
    fn runs_plan_with_less_time_than_their_job_has() {
        let retention = crate::executors::incidents::RETENTION_TIME_BUDGET;
        let purge = crate::executors::retention::PURGE_TIME_BUDGET;
        let calendars = crate::external_calendars::READ_RUN_BUDGET;
        let subscribers = crate::executors::status_page_subscribers::SUBSCRIBER_SEND_WINDOW;
        let stored_checks = StoredCheckLimits::default().time_budget;
        let shown_images = MIN_STATEMENT_TIME + CLIENT_TIMEOUT_MARGIN;
        let mut planned = vec![
            ("Alert:DeleteResolvedAlerts", retention),
            ("Incident:DeleteResolvedIncidents", retention),
            ("HardDelete:HardDeleteItemsInDatabase", purge),
            ("HardDelete:HardDeleteOlderItemsInDatabase", purge),
            ("Monitor:ClearStoredLogScreenshots", stored_checks),
            ("Monitor:TrimAgedStoredChecks", stored_checks),
            ("Monitor:TrimOversizedStoredChecks", stored_checks),
            ("ScheduledMaintenance:RefreshExternalCalendars", calendars),
            ("ShownImages:RecordMissedDuringUpgrade", shown_images),
        ];
        planned.extend(SUBSCRIBER_NOTIFICATION_JOBS.map(|job| (job, subscribers)));
        for (name, planned) in planned {
            let limit = find_job_spec(name, false).map(|spec| spec.timeout_ms);
            let limit = limit.map(Duration::from_millis);
            assert!(
                limit > Some(planned),
                "{name} plans with {planned:?} of {limit:?}"
            );
        }
    }

    #[test]
    fn registry_job_overrides_and_shadowed_domain_jobs_detect_shadowing() {
        let mut reg = DomainExecutorRegistry::new(Arc::new(InMemoryDomainExecutor::new()));
        let exec: Arc<dyn DomainJobExecutor> = Arc::new(InMemoryDomainExecutor::new());
        reg.register_domain(JobDomain::Monitor, Arc::clone(&exec));
        reg.register_job("Monitor:TrimAgedStoredChecks", Arc::clone(&exec));
        reg.register_job(
            "ScheduledMaintenance:ChangeStateToOngoing",
            Arc::clone(&exec),
        );
        assert_eq!(
            reg.job_overrides(),
            vec![
                "Monitor:TrimAgedStoredChecks",
                "ScheduledMaintenance:ChangeStateToOngoing"
            ]
        );
        assert_eq!(
            reg.shadowed_domain_jobs(),
            vec!["Monitor:TrimAgedStoredChecks"]
        );
    }
}

//! The background jobs this server does less of than Node did, each with
//! the GitHub issue that tracks its port (#14403). For jobs it is what
//! `ou_app::not_served::NOT_SERVED` is for routes; `ou_app::not_ported`
//! keeps the same register for routes and for Node's model hooks.
//!
//! # The register
//!
//! [`NOT_PORTED_JOBS`] has one entry per job, sorted by the job's name:
//!
//! - `job`: the job's name, as Node's `RunCron` and `JobDictionary` know it
//!   (`<Folder>:<Job>`), and as the catalog lists it.
//! - `gap`:
//!   - [`Gap::NotRun`]: the Rust code does not do the job's work: it does
//!     nothing, stamps a date, a "told" flag, a status or a count, or does
//!     something Node did not, which would do harm. The catalog
//!     neither schedules nor takes the job
//!     ([`crate::catalog::DomainExecutorRegistry::runs`]), so no run of it is
//!     ever recorded as a success, and a run someone queues fails, saying so.
//!     The start-up log and `/api/runtime-info` (`unportedJobs`) name it.
//!   - [`Gap::Partial`]: it does real work, but less than Node did. It runs;
//!     the start-up log and `/api/runtime-info` (`partlyPortedJobs`) say what
//!     it leaves out.
//! - `issue`: the issue on github.com/OneUptime/oneuptime that tracks the
//!   port.
//! - `missing`: what Node did that this server does not, in one sentence.
//!
//! # Changing it
//!
//! - Port a job: remove its entry in the same change (or make a `NotRun`
//!   entry `Partial`, saying what is still missing), and give the job a test
//!   that makes its input the way production does and checks the effect (a
//!   row made, a message or request sent), not a date it stamped.
//! - Find a job that does less than Node did: add it here, in name order,
//!   with the issue that tracks it (file one when there is none). Prefer
//!   `NotRun` to a run that reports a success for work it did not do.
//!
//! The tests in `tests/not_ported.rs` keep the register in order: every
//! entry names a catalog job once, in name order, with an issue and a
//! sentence.

use serde::Serialize;

/// How much of a job's work this server does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Gap {
    /// None of it: the job is neither scheduled nor run.
    NotRun,
    /// A part of it: the job runs, and does less than Node's did.
    Partial,
}

/// A job this server does less of than Node did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotPortedJob {
    /// The job's name (`<Folder>:<Job>`).
    pub job: &'static str,
    /// How much of its work this server does.
    pub gap: Gap,
    /// The GitHub issue that tracks its port.
    pub issue: u32,
    /// What Node did that this server does not.
    pub missing: &'static str,
}

impl NotPortedJob {
    /// The issue's address.
    pub fn issue_url(&self) -> String {
        issue_url(self.issue)
    }
}

/// The address of issue `number` of OneUptime's repository.
pub fn issue_url(number: u32) -> String {
    format!("https://github.com/OneUptime/oneuptime/issues/{number}")
}

/// `job`, whose work this server does not do: never scheduled, never run.
pub const fn not_run(job: &'static str, issue: u32, missing: &'static str) -> NotPortedJob {
    NotPortedJob {
        job,
        gap: Gap::NotRun,
        issue,
        missing,
    }
}

/// `job`, which runs and does a part of its work.
pub const fn partial(job: &'static str, issue: u32, missing: &'static str) -> NotPortedJob {
    NotPortedJob {
        job,
        gap: Gap::Partial,
        issue,
        missing,
    }
}

/// The owner notifications, but the unresolved reminders, tell the owners in words of their own
/// (#14567): Node built each SMS with `buildNotificationSms`, saying how to turn them off, and
/// each call ended saying how to unsubscribe.
const OWNERS_TOLD_IN_WORDS_OF_ITS_OWN: &str =
    "Tells the owners, but its SMS and call are not worded as Node's, which said how to turn them off.";
/// ... and their feed item counts whom they told (`OwnerNotificationFeedText`).
const OWNERS_TOLD_COUNTED_NOT_NAMED: &str = "Tells the owners, but its SMS and call are not worded as Node's, which said how to turn them off, and its feed item counts the owners told where Node's named them.";
/// ... nor names those the record's on-call page reached (`reachedByPageMarkdown`).
const OWNERS_TOLD_COUNTED_NOT_NAMED_NOR_THOSE_PAGED: &str = "Tells the owners, but its SMS and call are not worded as Node's, which said how to turn them off, and its feed item counts the owners told where Node's named them and those the on-call page had reached.";
/// ... and they write a monitor feed item Node did not (`writesFeedItem: false`).
const OWNERS_TOLD_ON_A_MONITOR_FEED_NODE_DID_NOT_WRITE: &str = "Tells the owners, but its SMS and call are not worded as Node's, which said how to turn them off, and it writes a feed item on the monitor, which Node did not.";
/// ... and they write a feed item for each new owner, which Node did not.
const NEW_OWNERS_TOLD_ON_A_FEED_NODE_DID_NOT_WRITE: &str = "Tells the new owners, but its SMS and call are not worded as Node's, which said how to turn them off, and it writes a feed item for each owner told, which Node did not.";

/// The jobs this server does less of than Node did, sorted by name.
pub const NOT_PORTED_JOBS: &[NotPortedJob] = &[
    partial(
        "AI:EvaluateAdaptiveAutonomy",
        14507,
        "Demotes failing full-auto rules only; Node also emailed owners, posted a timeline note and kept promotion recommendations and detector tuning.",
    ),
    partial(
        "AIAgent:FailOrphanedQueuedCodeFixRuns",
        14464,
        "Errors every code-fix run queued over 30 minutes, even when a runner could take it; Node did so only when none could, and said why.",
    ),
    not_run(
        "AIAgent:FindPullRequestsToReviewInProduction",
        14464,
        "Polled GitLab, Forgejo and Gitea for pull requests and queued production reviews; nothing here asks a code host.",
    ),
    not_run(
        "AIAgent:ReportGitHubRunOutcomes",
        14464,
        "Posted finished GitHub-task run outcomes back to GitHub; nothing here sends them.",
    ),
    not_run(
        "AIAgent:ReviewPullRequestsInProduction",
        14464,
        "Ran the due AI reviews of pull requests against production and posted them; nothing here runs them.",
    ),
    not_run(
        "AIAgent:RevokeMintedRepositoryTokens",
        14464,
        "Revoked GitLab project access tokens no longer needed, marking them revoked only when GitLab confirmed; here they would be marked revoked without asking GitLab.",
    ),
    not_run(
        "AIAgent:SyncPullRequestStates",
        14464,
        "Read each open fix pull request's state and CI from GitHub or GitLab and started CI auto-repair; nothing here asks the code host.",
    ),
    partial(
        "AIAgent:UpdateConnectionStatus",
        14464,
        "Flips agents connected or disconnected, but tells no owner, and does not allow for gaps in receiving as Node did.",
    ),
    not_run(
        "AIAgent:VerifyFixesInProduction",
        14464,
        "Checked merged fixes against production telemetry and marked them verified, regressed or unverifiable; nothing here checks them.",
    ),
    partial(
        "AIAgentOwner:SendOwnerAddedEmail",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "AIChat:InvestigateAfterDailyLimitReset",
        14466,
        "Nothing records an investigation skipped for the daily limit, so nothing is queued when the limit resets; the eligibility and budget checks are missing too.",
    ),
    partial(
        "AIChat:InvestigateAfterRuleWait",
        14466,
        "Ends due rule waits and queues the run on project switches only; Node re-checked the rule, severity and budget and kept the rule's wait and LLM provider.",
    ),
    partial(
        "AIChat:ProcessQueuedInvestigations",
        14466,
        "Expires and re-sends queued investigations, but writes its own decision instead of handing expired ones to the auto-remediation rules as Node did.",
    ),
    partial(
        "AIChat:TimeoutStuckRuns",
        14466,
        "Handles stuck chat and investigation runs, but allows three attempts, never requeues remediation and security runs, and hands nothing to remediation.",
    ),
    not_run(
        "AIInsight:ScanForInsights",
        14466,
        "Ran about 20 detectors over exceptions, logs, traces, metrics, RUM and LLM data with triage; the one rule here counted lifetime exceptions as if from the last day.",
    ),
    partial(
        "ActiveMonitoring:ReportUsage",
        14512,
        "Reports to Stripe, but reads the project from the wrong place in the job, so every event sweeps every project.",
    ),
    partial(
        "AlertEpisodeOwner:SendAlertAddedEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "AlertEpisodeOwner:SendCreatedResourceEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED_NOR_THOSE_PAGED,
    ),
    partial(
        "AlertEpisodeOwner:SendOwnerAddedEmail",
        14567,
        NEW_OWNERS_TOLD_ON_A_FEED_NODE_DID_NOT_WRITE,
    ),
    partial(
        "AlertEpisodeOwner:SendStateChangeEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "AlertEpisodeOwner:SendsNotePostedEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "AlertOwner:SendCreatedResourceEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED_NOR_THOSE_PAGED,
    ),
    partial(
        "AlertOwner:SendOwnerAddedEmail",
        14567,
        NEW_OWNERS_TOLD_ON_A_FEED_NODE_DID_NOT_WRITE,
    ),
    partial(
        "AlertOwner:SendStateChangeEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "AlertOwner:SendUnresolvedReminderNotification",
        14513,
        "Reminds the owners and the alert's channels; the email names only the alert's monitor among the resources affected, and moving a reminder on starts none of the workflows that watch it.",
    ),
    partial(
        "AlertOwner:SendsNotePostedEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "AuditLogExport:ExportAuditLogs",
        14512,
        "Exports one batch per export per run, without the license check; Node sent up to 20 batches and emailed admins about failures and expiring entries.",
    ),
    partial(
        "AutoRemediation:SettleStrandedSuggestions",
        14507,
        "Settles stranded suggestions with a generic reason and posts no incident or alert feed item as Node did.",
    ),
    partial(
        "AutoRemediation:VerifyRemediations",
        14507,
        "Settles verifications from execution only; no rollback on failure, no GitOps fix on success, and no telemetry or SLO recovery check.",
    ),
    partial(
        "Backup:RunBackups",
        14512,
        "Runs backups and uploads them, but inline under the one-hour limit and without the license check; restores skip Node's side database.",
    ),
    partial(
        "CephClusterOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "Certificates:NotifyCustomDomainOwners",
        14509,
        "Told project owners once per new certificate problem, including failed Let's Encrypt orders and whose fault they were; the job here emailed a generic line to team members every day.",
    ),
    partial(
        "Cloud:CleanupStaleResources",
        14468,
        "Disconnects and archives stale cloud resources, but archives again those a person restored, and prunes no cloud apps or links.",
    ),
    not_run(
        "Cloud:EvaluateCloudBudgets",
        14468,
        "Summed each budget's month spend, set its alert state and raised alerts; nothing here reads cloud costs.",
    ),
    not_run(
        "Cloud:EvaluateCloudCommitments",
        14468,
        "Checked active commitments for use and expiry and alerted; the job here matched none of Node's commitments.",
    ),
    not_run(
        "Cloud:MakeCloudCostGroups",
        14468,
        "Built cost groups from the costs read; the job here only stamped a time.",
    ),
    not_run(
        "Cloud:MoveOffRetiredCloudMetrics",
        14468,
        "Moved monitors, dashboards, SLOs and feeds off retired Azure and Pub/Sub metrics; the job here matched none of Node's metric names.",
    ),
    not_run(
        "Cloud:SendCloudCostReports",
        14468,
        "Emailed due cost reports with their spend to their recipients on each schedule; the job here marked them sent with no content.",
    ),
    not_run(
        "Cloud:WatchCloudTags",
        14468,
        "Checked resources against tag watches and told people about changes; the job here only stamped a time.",
    ),
    partial(
        "CloudConnection:Read",
        14468,
        "Signs in to AWS, Azure or Google Cloud and records the connection's status only; Node read resources, metrics, inventory and costs.",
    ),
    partial(
        "CloudResourceOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "CloudStream:ReadDueEventHubs",
        14468,
        "Queued Event Hubs reads for Azure streaming connections; not run while the read itself is not ported.",
    ),
    not_run(
        "CloudStream:ReadEventHubs",
        14468,
        "Read Azure Event Hubs into telemetry; nothing here speaks AMQP.",
    ),
    partial(
        "CredentialsAtRest:EncryptInPlace",
        14508,
        "Encrypts 7 of the 12 global settings, the keys, Twilio and 3 of 4 SNMP columns; Node also encrypted project credentials, webhook addresses and discovery SNMP, and masked webhook addresses in logs.",
    ),
    not_run(
        "DashboardCerts:CheckOrderStatus",
        14509,
        "Re-ordered the missing certificates of domains already ordered, with a cap and back-off; the job here only reset flags.",
    ),
    partial(
        "DashboardCerts:CheckSslProvisioningStatus",
        14509,
        "Sets provisioned from the stored certificate only; Node probed the domain over HTTPS and un-verified domains whose CNAME was gone.",
    ),
    partial(
        "DashboardCerts:OrderSSL",
        14509,
        "Orders certificates, but cannot save why an order failed, so failing domains stay first in line; it ignores the dashboard CNAME switch and reissues Node-era requests.",
    ),
    partial(
        "DashboardCerts:RenewCerts",
        14509,
        "Renews the 50 domains updated longest ago rather than those expiring first, so with more domains some can lapse; no CNAME check.",
    ),
    not_run(
        "DashboardCerts:VerifyCnameWhoseCnameisNotVerified",
        14509,
        "Checked unverified domains' CNAME and verification URL on a back-off and ordered their certificate; until ported, a domain is verified with Check now on its page.",
    ),
    partial(
        "DashboardOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "DataAssetOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "DataObservability:CheckBiRefreshes",
        14516,
        "Wrote a failed-refresh metric per Power BI dataset from what reading the BI dashboards saved; it is not run while that read is not ported.",
    ),
    partial(
        "DataObservability:CollectDueStores",
        14516,
        "Collects table sizes from PostgreSQL, MySQL and ClickHouse only, with no checks, metrics or schema changes, and fails every other kind of store.",
    ),
    partial(
        "DataObservability:CountWatchedTables",
        14516,
        "Recounts each store's watched tables, but reports nothing to billing as Node did with billing on.",
    ),
    not_run(
        "DataObservability:DiscoverTableUsage",
        14516,
        "Read a warehouse's query history to record which tables are used; nothing here does.",
    ),
    not_run(
        "DataObservability:DiscoverTableUsageForProjects",
        14516,
        "Queued the table usage read per project; nothing here reads it.",
    ),
    not_run(
        "DataObservability:SyncBiDashboards",
        14516,
        "Pulled Power BI datasets and their refresh history; nothing here calls Power BI.",
    ),
    partial(
        "DataPipelineOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "DataSecurity:AiEvaluateIssue",
        14516,
        "Had OneUptime AI evaluate one Data Security issue; nothing here does.",
    ),
    not_run(
        "DataSecurity:AssessExposure",
        14516,
        "Assessed a store's exposure; nothing here does.",
    ),
    not_run(
        "DataSecurity:DecideDataTypes",
        14516,
        "Queued custom data type discovery for projects with types to prove; nothing here discovers them.",
    ),
    not_run(
        "DataSecurity:Discover",
        14516,
        "Queued store discovery for projects with cloud connections; nothing here discovers stores.",
    ),
    not_run(
        "DataSecurity:DiscoverDataTypes",
        14516,
        "Had OneUptime AI discover a project's custom data types; nothing here does.",
    ),
    not_run(
        "DataSecurity:DiscoverProject",
        14516,
        "Discovered a project's data stores through its cloud connections; nothing here calls a cloud.",
    ),
    not_run(
        "DataSecurity:DraftRecords",
        14516,
        "Had OneUptime AI draft a project's records of processing; nothing here does.",
    ),
    not_run(
        "DataSecurity:DraftRecordsOfProcessing",
        14516,
        "Queued record drafting for projects with automatic AI on; nothing here drafts them.",
    ),
    partial(
        "DataSecurity:EvaluateAll",
        14516,
        "Runs one posture check of its own over up to 500 stores; Node ran about 35 posture checks per project and opened and resolved issues.",
    ),
    not_run(
        "DataSecurity:GroupIssues",
        14516,
        "Had OneUptime AI group related Data Security issues; nothing here does.",
    ),
    not_run(
        "DataSecurity:JudgeFindings",
        14516,
        "Had OneUptime AI judge a store's findings; nothing here does.",
    ),
    not_run(
        "DataSecurity:NotifyOwners",
        14516,
        "Told a store's owners about a new Data Security issue; the job here emailed project members instead.",
    ),
    not_run(
        "DataSecurity:ProposeOwnerRules",
        14516,
        "Had OneUptime AI propose owner rules; nothing here does.",
    ),
    not_run(
        "DataSecurity:ProposeProjectStoreOwners",
        14516,
        "Had OneUptime AI propose owners for a project's stores; nothing here does.",
    ),
    not_run(
        "DataSecurity:ProposeStoreOwners",
        14516,
        "Queued store owner proposals for projects with automatic AI on; nothing here proposes them.",
    ),
    not_run(
        "DataSecurity:ProposeTelemetryFixes",
        14516,
        "Had OneUptime AI propose fixes for sensitive data found in telemetry; nothing here does.",
    ),
    not_run(
        "DataSecurity:ReadConnection",
        14516,
        "Read one cloud connection's stores and data; nothing here calls a cloud.",
    ),
    not_run(
        "DataSecurity:ReadDueConnections",
        14516,
        "Queued a read for each cloud connection due; nothing here reads them.",
    ),
    partial(
        "DataSecurity:ScanDueStores",
        14516,
        "Scans PostgreSQL, MySQL and ClickHouse stores in place with its own classifiers and fails every other kind; Node queued scans of nine kinds of store.",
    ),
    not_run(
        "DataSecurity:ScanProjectTelemetry",
        14516,
        "Scanned a project's logs and traces for secrets and personal data; nothing here does.",
    ),
    not_run(
        "DataSecurity:ScanTelemetry",
        14516,
        "Queued a telemetry scan per project; nothing here scans telemetry.",
    ),
    not_run(
        "DataSecurity:SuggestFieldTypes",
        14516,
        "Had OneUptime AI suggest field types for a store; nothing here does.",
    ),
    not_run(
        "DataSecurity:TuneScans",
        14516,
        "Had OneUptime AI propose scan tuning for a project; nothing here does.",
    ),
    partial(
        "DataStoreOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "DatabaseServer:CleanupStaleResources",
        14440,
        "Disconnects and archives stale database servers, without Node's guards for untouched rows and quiet parents, and keeps client-socket servers Node deleted.",
    ),
    not_run(
        "DatabaseServer:DiscoverContainerDatabases",
        14440,
        "Recorded the databases running in Kubernetes, Docker and Podman with Node's sources and names; the job here wrote its own, duplicating Node's rows.",
    ),
    partial(
        "DatabaseServerOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "DetectionRules:EvaluateDetectionRules",
        14511,
        "Creates cases, detections and risk only, ignoring the rule's flags and exceptions; Node also created alerts, incidents and findings and ran the case hooks.",
    ),
    not_run(
        "DetectionRules:EvaluateRealTime",
        14511,
        "Evaluated real-time rules for each write as ingest queued them; nothing here queues or reads Node's payload.",
    ),
    partial(
        "DeviceManagementConnection:Read",
        14515,
        "Makes one call to Esper, Intune, Workspace ONE or SOTI and records a device count; Node read the fleet's devices, groups, apps and check-ins.",
    ),
    partial(
        "Docker:CleanupStaleResources",
        14440,
        "Archives stale containers, but does not refresh each host's running, stopped and paused counts as Node did.",
    ),
    partial(
        "DockerHostOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "DockerSwarmClusterOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "EnterpriseLicense:SendCustomerLicenseEmails",
        14512,
        "Sends license-ready emails only; renewals are not told, and a failure is retried every minute without limit.",
    ),
    partial(
        "EnterpriseLicense:SendLicenseNotificationEmails",
        14512,
        "Sends expiry reminders only; Node also sent weekly emails when the user limit was exceeded.",
    ),
    partial(
        "EnterpriseMarketplace:ReportUsage",
        14512,
        "Reports usage to Azure only; the AWS request is not signed as AWS takes it and Google Cloud gets nothing.",
    ),
    not_run(
        "FormCerts:CheckOrderStatus",
        14509,
        "Re-ordered the missing certificates of form domains already ordered, with a cap and back-off; the job here only reset flags.",
    ),
    partial(
        "FormCerts:CheckSslProvisioningStatus",
        14509,
        "Sets provisioned from the stored certificate only; Node probed the domain over HTTPS and un-verified domains whose CNAME was gone.",
    ),
    partial(
        "FormCerts:OrderSSL",
        14509,
        "Orders certificates, but cannot save why an order failed, so failing domains stay first in line; it ignores the form CNAME switch and reissues Node-era requests.",
    ),
    partial(
        "FormCerts:RenewCerts",
        14509,
        "Renews the 50 domains updated longest ago rather than those expiring first, so with more domains some can lapse; no CNAME check.",
    ),
    not_run(
        "FormCerts:VerifyCnameWhoseCnameisNotVerified",
        14509,
        "Checked unverified form domains' CNAME and verification URL on a back-off and ordered their certificate; until ported, a domain is verified with Check now on its page.",
    ),
    not_run(
        "HardDelete:HardDeleteItemsInDatabase",
        14508,
        "Hard-deleted rows soft-deleted over 30 days ago: in every table with billing on, network endpoints only otherwise; the job here purged eight fixed tables on every server.",
    ),
    partial(
        "HardDelete:HardDeleteOlderItemsInDatabase",
        14508,
        "Purges log retention, AI history, status history and the every-install windows; the 137 windows Node applied only with billing on are never purged.",
    ),
    partial(
        "HostOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "IncidentEpisode:SendNotificationToSubscribers",
        14513,
        "Notifies every status page the member incidents' monitors reach; Node left out the pages a scoped member incident was kept off, and sent each person one email or SMS.",
    ),
    partial(
        "IncidentEpisodeOwner:SendCreatedResourceEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED_NOR_THOSE_PAGED,
    ),
    partial(
        "IncidentEpisodeOwner:SendIncidentAddedEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "IncidentEpisodeOwner:SendOwnerAddedEmail",
        14567,
        NEW_OWNERS_TOLD_ON_A_FEED_NODE_DID_NOT_WRITE,
    ),
    partial(
        "IncidentEpisodeOwner:SendStateChangeEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "IncidentEpisodeOwner:SendsNotePostedEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "IncidentEpisodePublicNote:SendNotificationToSubscribers",
        14513,
        "Notifies every status page the member incidents' monitors reach; Node left out the pages a scoped member incident was kept off.",
    ),
    partial(
        "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers",
        14513,
        "Notifies every status page the member incidents' monitors reach; Node left out the pages a scoped member incident was kept off.",
    ),
    partial(
        "IncidentEpisodeStateTimeline:SendNotificationToSubscribers",
        14513,
        "Notifies every status page the member incidents' monitors reach; Node left out the pages a scoped member incident was kept off.",
    ),
    partial(
        "IncidentOwner:SendCreatedResourceEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED_NOR_THOSE_PAGED,
    ),
    partial(
        "IncidentOwner:SendOwnerAddedEmail",
        14567,
        NEW_OWNERS_TOLD_ON_A_FEED_NODE_DID_NOT_WRITE,
    ),
    partial(
        "IncidentOwner:SendStateChangeEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "IncidentOwner:SendUnresolvedReminderNotification",
        14513,
        "Reminds the owners and the incident's channels as each rule asks; the card in the channels has no Join call, Add Note or View Incident buttons, the email and the card name only the monitors among the resources affected, and moving a reminder on starts none of the workflows that watch it.",
    ),
    partial(
        "IncidentOwner:SendsNotePostedEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "IncidentSla:CheckSlaBreaches",
        14513,
        "Moves SLAs to at risk and breached and sends SMS, calls and push, but its breach email names a template that does not exist, so no email goes out.",
    ),
    partial(
        "IncidentSla:SendNoteReminders",
        14513,
        "Posts reminder notes on schedule with their placeholders unfilled, tells owners about them, and always tells subscribers about public ones.",
    ),
    partial(
        "IncomingCallPolicyOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "IncomingEmailMonitor:CheckOnlineStatus",
        14514,
        "Re-checked incoming email monitors so a silent mailbox changed status; the job here never matched a monitor's criteria and only stamped a time.",
    ),
    not_run(
        "InstanceHealth:EvaluatePostgresHealth",
        14399,
        "Checked PostgreSQL storage, connections, transaction-ID wraparound and replication slots, recorded health and emailed master admins; the job here recorded nothing.",
    ),
    not_run(
        "InstanceHealth:EvaluateRedisHealth",
        14399,
        "Checked Valkey memory, connections, evictions and persistence, recorded health and emailed admins; the job here recorded nothing.",
    ),
    not_run(
        "InstanceHealth:EvaluateServedCertificate",
        14399,
        "Opened a TLS connection to the host, read the served certificate and failed orders, and emailed master admins; the job here only read the stored expiry.",
    ),
    partial(
        "InstanceHealth:RecordFindings",
        14399,
        "Records what this release's checks of OneUptime Health find; Node also kept the answer for the Admin Dashboard to serve and wrote the upgrade reports, and its checks found more.",
    ),
    partial(
        "InstanceHealth:WeeklyHealthDigest",
        14399,
        "Emails the week's findings, scores and a newer release when there is something to say; Node also said what runs out within 30 days at its rate.",
    ),
    not_run(
        "InstanceUpdate:CheckForNewVersion",
        14399,
        "Fetched GitHub releases and security advisories, stored them for the update notice and emailed owners about advisories; the job here only stamped a time.",
    ),
    partial(
        "IoTFleetOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "Kubernetes:CleanupStaleResources",
        14440,
        "Archives stale resources, but does not mark the inventory changed, so compliance is not scored again.",
    ),
    not_run(
        "Kubernetes:RefreshComplianceSummaries",
        14503,
        "Worked out each due cluster's compliance summary; the job here stamped it refreshed without working anything out.",
    ),
    partial(
        "KubernetesClusterOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "Llm:EvaluateLlmCostBudgets",
        14466,
        "Worked out each LLM cost budget's daily spend from the LLM telemetry in its scope and posted budget metrics; the job here counted OneUptime's own AI calls instead.",
    ),
    partial(
        "LlmObservability:PullConnection",
        14466,
        "Reads no LLM provider: it records a failed read saying the provider cannot be read here, where Node pulled the connection's usage and conversations into telemetry.",
    ),
    partial(
        "LlmObservability:PullDueConnections",
        14466,
        "Reads no LLM provider: each due connection records a failed read saying the provider cannot be read here, where Node pulled its usage.",
    ),
    not_run(
        "Marketplace:ReportUsage",
        14512,
        "Reported each marketplace-billed project's usage to AWS, Azure or Google Cloud; no marketplace is connected here.",
    ),
    not_run(
        "Marketplace:SyncPurchases",
        14512,
        "Read each live marketplace purchase back and ended or resumed it; no marketplace is connected here.",
    ),
    not_run(
        "Marketplace:VercelBilling",
        14512,
        "Billed Vercel installations through Vercel's billing API; nothing here calls Vercel.",
    ),
    partial(
        "Measurement:Backfill",
        14513,
        "Computes measurement values, but stores statuses Node does not have, so the dashboard shows them as pending, and never marks a value invalid.",
    ),
    partial(
        "MessageQueue:CleanupStaleResources",
        14440,
        "Archives quiet queues without Node's guards for untouched and restored rows or its 500-row cap.",
    ),
    partial(
        "MessageQueueOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "MicrosoftTeams:CheckApp",
        14510,
        "Checked the Microsoft Teams app's sign-in when due and recorded its health; the job here always failed and overwrote that health.",
    ),
    partial(
        "MicrosoftTeams:SyncReactionNotes",
        14510,
        "Saves reactions on the 50 latest incidents' top-level messages as unsigned internal notes; Node covered alerts, episodes, maintenance, replies and public notes by the linked user.",
    ),
    not_run(
        "Monitor:ClearStoredLogScreenshots",
        14514,
        "Stripped Synthetic monitor screenshots from the stored check logs of timelines, incidents and alerts; the job here deleted old monitor tests instead.",
    ),
    partial(
        "Monitor:KeepCurrentStateConsistent",
        14514,
        "Syncs each monitor's current status with its latest timeline row only; Node also closed stale open timeline rows and restored missing timelines.",
    ),
    not_run(
        "Monitor:TrimAgedStoredChecks",
        14514,
        "Trimmed stored check logs past their retention to a summary; the job here only counted rows.",
    ),
    not_run(
        "Monitor:TrimOversizedStoredChecks",
        14514,
        "Trimmed stored checks of 256 KB or more to a summary and marked each table done; the job here only counted monitors.",
    ),
    partial(
        "MonitorGroupOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "MonitorOwner:SendCreatedResourceEmail",
        14567,
        OWNERS_TOLD_ON_A_MONITOR_FEED_NODE_DID_NOT_WRITE,
    ),
    partial(
        "MonitorOwner:SendOwnerAddedEmail",
        14567,
        NEW_OWNERS_TOLD_ON_A_FEED_NODE_DID_NOT_WRITE,
    ),
    partial(
        "MonitorOwner:SendStatusChangeEmail",
        14567,
        OWNERS_TOLD_ON_A_MONITOR_FEED_NODE_DID_NOT_WRITE,
    ),
    partial(
        "MonitorStatusTimeline:FollowUpStatusChanges",
        14514,
        "Bridges network sites and writes the feed item, under a type Node does not have, and posts to no Slack, Teams or Mattermost channel.",
    ),
    partial(
        "MonitorTemplate:SweepTemplateChanges",
        14514,
        "Re-queues waiting template changes, but fails running ones after 30 minutes where Node resumed them.",
    ),
    partial(
        "NetworkAlertPolicy:ReconcilePolicies",
        14515,
        "Creates, pauses and deletes device monitors, but without the plan's monitor limit, the unpaid check and the monitors' create hooks.",
    ),
    not_run(
        "NetworkControllerConnection:AddDevices",
        14515,
        "Added the chosen controller devices as network devices; the route adds them itself, and the job here only stamped a time.",
    ),
    partial(
        "NetworkControllerConnection:Read",
        14515,
        "Makes one Meraki call and records counts and status; Node read traffic, devices, topology and clients.",
    ),
    partial(
        "NetworkDeviceDiscovery:ProcessAutoImportRules",
        14515,
        "Imports discovered hosts, but a rule with no conditions imports every host where Node imported none, and exclusions are wrongly limited to ping.",
    ),
    partial(
        "NetworkDeviceDiscovery:RequeueRecurringScans",
        14515,
        "Requeues due recurring scans, but never rescues scans silent for two hours and does not say why pending scans were not taken.",
    ),
    partial(
        "NetworkDeviceDiscovery:SweepDiscoveryImports",
        14515,
        "Fails every import quiet for 30 minutes; Node resumed stalled imports up to a cap and said what was kept.",
    ),
    not_run(
        "NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory",
        14515,
        "Copied vendor, model and inventory from discovered devices onto monitored devices; the job here copied nothing.",
    ),
    partial(
        "NetworkDeviceOwner:SendOwnerAddedEmail",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "NetworkSite:RecomputeStaleRollups",
        14515,
        "Rolled up due and never-rolled-up sites: status, timeline and site alerts; the job here failed whenever a site was due.",
    ),
    not_run(
        "OnCallDutyPolicy:AddCustomChannelToEveryonesRules",
        14512,
        "Added six default notification rules per member for a new custom channel; the job here wrote one rule of a type nothing reads.",
    ),
    not_run(
        "OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities",
        14513,
        "Gave responders rules for severities created in the last hour; the job here copied rules onto every severity a person had none for, re-adding rules people removed.",
    ),
    partial(
        "OnCallDutyPolicy:WeeklyReadinessDigest",
        14513,
        "Tells owners only about responders with no verified contact method; Node also reported partly ready responders, non-members and undelivered methods.",
    ),
    partial(
        "OnCallDutyPolicyOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "OnCallDutyPolicyScheduleOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "OnCallDutySchedule:RefreshHandoffTime",
        14513,
        "Refreshes rosters and time logs, but sends a plain email whatever the person's on-call notification settings say.",
    ),
    partial(
        "OnCallDutySchedule:RefreshHolidayCalendars",
        14513,
        "Replaces imported holidays, then fails to refresh the rosters of the schedules that use the calendar.",
    ),
    partial(
        "OnCallDutySchedule:SendShiftReminders",
        14513,
        "Reminds only each schedule's next person, by plain email; Node worked out every upcoming shift across layers and used each person's notification settings.",
    ),
    partial(
        "OnCallDutySchedule:TellLayerChanges",
        14513,
        "Refreshes the roster only; Node also bumped the shift version, cleared the calendar feed cache and sent catch-up and reassigned-shift notices.",
    ),
    partial(
        "OpenStack:RefreshCapacity",
        14440,
        "Builds the capacity snapshot, but writes no capacity metrics and works out no forecasts.",
    ),
    not_run(
        "OpenStack:RefreshUsage",
        14440,
        "Worked out usage and spend from the price list Node saved and alerted on budgets; the job here read other price keys, so spend was always zero.",
    ),
    not_run(
        "OpenStack:SendProjectNotices",
        14440,
        "Sent per-project notices when an incident opened and closed; the job here matched none and marked status pages sent without posting.",
    ),
    partial(
        "OpenStackCloudOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "Podman:CleanupStaleResources",
        14440,
        "Archives stale containers, but does not refresh each host's running, stopped and paused counts as Node did.",
    ),
    partial(
        "PodmanHostOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "PostmortemDocument:Settle",
        14513,
        "Settles postmortem documents, but a postmortem first published from the editor does not queue the subscriber notification Node queued.",
    ),
    not_run(
        "Probe:NotifyMajorReleaseBehind",
        14514,
        "Told probe owners, or else project owners, about custom probes a major release behind; the job here only counted probes.",
    ),
    not_run(
        "Probe:UpdateBehind",
        14514,
        "Wrote how late each connected probe is and re-checked Probe Status monitors when one fell behind or caught up; the job here only cleared the columns.",
    ),
    partial(
        "ProbeOwner:SendOwnerAddedEmail",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "ProbeStatusMonitor:CheckProbeStatus",
        14514,
        "Judges the first criteria step only, never sees a probe behind, and judges a step naming no probes on all of them; Node judged each step on its own probes.",
    ),
    partial(
        "ProxmoxClusterOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "Rum:FinalizeEndedSessions",
        14517,
        "Seals ended sessions without their trace and exception links and without checking erasures, under a seal reason Node did not use.",
    ),
    partial(
        "Rum:FinalizeSessions",
        14517,
        "Seals idle sessions without their trace and exception links and without checking erasures.",
    ),
    partial(
        "Rum:ProcessSessionErasureRequests",
        14517,
        "Rejects every erasure request the dashboard makes, by session, user, date range or app, as unsupported.",
    ),
    partial(
        "Rum:PublishSessionReplayBudgetMetrics",
        14517,
        "Posts app monthly use under its own metric names; Node posted project daily and app monthly use and percent from the ingest counters.",
    ),
    partial(
        "Rum:SweepNeverFinalizedSessions",
        14517,
        "Seals abandoned sessions, but labels those with recordings with a seal reason Node did not use.",
    ),
    partial(
        "RumApplicationOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "RunbookOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "Runner:UpdateLiveStatus",
        14508,
        "Flips runners connected or offline, but tells no runner or project owner, and does not allow for OneUptime's own downtime as Node did.",
    ),
    partial(
        "RunnerOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "ScheduledMaintenance:RefreshExternalCalendars",
        14514,
        "Stores each calendar event once; Node expanded repeating events and exceptions from 90 days back to 365 ahead, keeping the 2000 nearest now.",
    ),
    partial(
        "ScheduledMaintenanceOwner:SendCreatedResourceEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "ScheduledMaintenanceOwner:SendOwnerAddedEmail",
        14567,
        NEW_OWNERS_TOLD_ON_A_FEED_NODE_DID_NOT_WRITE,
    ),
    partial(
        "ScheduledMaintenanceOwner:SendStateChangeEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    partial(
        "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification",
        14513,
        "Reminds the owners and the event's channels; the email names only the monitors among the resources affected, and moving a reminder on starts none of the workflows that watch it.",
    ),
    partial(
        "ScheduledMaintenanceOwner:SendsNotePostedEmail",
        14567,
        OWNERS_TOLD_COUNTED_NOT_NAMED,
    ),
    not_run(
        "SecurityAutomaticResponse:Decide",
        14511,
        "Decided whether to block an attacker automatically; nothing here decides it.",
    ),
    not_run(
        "SecurityAutomaticResponse:FinishTrials",
        14511,
        "Finished automatic-response trials whose time was up; nothing here does.",
    ),
    not_run(
        "SecurityAutomaticResponse:LiftOnDoubt",
        14511,
        "Lifted automatic blocks once doubt was raised about them; nothing here does.",
    ),
    partial(
        "SecurityAutomaticResponse:RecordBlocksTakingHold",
        14511,
        "Stamps when a case was blocked only; Node also marked the action rows, wrote a case line and failed blocks not applied within 30 minutes.",
    ),
    not_run(
        "SecurityBlocklist:CheckFeedsAreRead",
        14511,
        "Emailed project owners when a firewall stopped reading its blocklist feed; the job here marked them told without sending anything.",
    ),
    partial(
        "SecurityBlocklist:ReconcileProject",
        14511,
        "Applies blocks on Cloudflare only; Node also applied and removed them on AWS WAF, Azure WAF, Cloud Armor, Defender, CrowdStrike and CrowdSec.",
    ),
    partial(
        "SecurityBlocklist:ReconcileSecurityBlocklist",
        14511,
        "Reconciles up to 200 projects in place, ignoring retry times, with ReconcileProject's gaps; Node queued one reconcile per project due.",
    ),
    not_run(
        "SecurityCases:CheckResponseSteps",
        14511,
        "Checked whether each response step took hold and wrote step-check lines; nothing here checks a step.",
    ),
    not_run(
        "SecurityCases:CheckResponseStepsNow",
        14511,
        "Checked one case's response steps right away; nothing here checks a step.",
    ),
    partial(
        "SecurityCases:CheckResponseTargets",
        14511,
        "Stamps warned and missed response targets, but alerts nobody, and its case lines are not Node's event types.",
    ),
    not_run(
        "SecurityCases:CloseSourceAlerts",
        14511,
        "Closed a closed case's alerts in the connected product, such as Google SecOps, with the verdict and a note; nothing here does.",
    ),
    not_run(
        "SecurityCases:FollowLinkedPullRequests",
        14511,
        "Followed the state of the pull requests linked to a case on the code host; nothing here asks a code host.",
    ),
    partial(
        "SecurityCases:ReviewAiHolds",
        14511,
        "Ends timed-out AI holds, but pages nobody and leaves the playbook runs waiting on the AI as they were.",
    ),
    not_run(
        "SecurityCases:SendAiWeeklyDigest",
        14511,
        "Emailed each project a weekly digest of the AI's case work; nothing here sends it.",
    ),
    not_run(
        "SecurityCases:SendNotification",
        14511,
        "Sent a queued case notification, such as an AI hold ending, to the security team; nothing here sends it.",
    ),
    not_run(
        "SecurityCases:WorkCasesWithAi",
        14511,
        "Handed due cases to the AI agent; nothing here does.",
    ),
    partial(
        "SecurityEntityRisk:RecomputeProject",
        14511,
        "Nothing queues it when a project's entity criticality changes; when run it only does what SecurityEntityRisk:Refresh does.",
    ),
    partial(
        "SecurityEntityRisk:Refresh",
        14511,
        "Decays risk scores only; Node also kept the risk history, forgot entities quiet for 30 days and matched criticality by rule.",
    ),
    partial(
        "SecurityEvents:EraseUsers",
        14511,
        "Blanks a user in the security events only; Node also rewrote the vault token and the user's alerts, incidents, fingerprints and threat-intel stamps.",
    ),
    not_run(
        "SecurityEvents:ForwardSecurityEvents",
        14511,
        "Sent security events to Splunk HEC, Elastic, Sentinel and Google SecOps, each with its own sign-in; the job here posted a shape none of them takes.",
    ),
    not_run(
        "SecurityEvents:PollSecurityEventConnections",
        14511,
        "Pulled events with cursors from 13 products such as Okta, CrowdStrike and Sentinel; the job here read settings Node's connections do not have.",
    ),
    not_run(
        "SecurityEvents:RunSecurityEventConnection",
        14511,
        "Ran one queued test, preview, backfill or poll of a security event connection; nothing here runs it.",
    ),
    partial(
        "SecurityEvents:ScanLogsForSecurityEvents",
        14511,
        "Takes at most 200 log rows by keyword and then moves its cursor to now, skipping the rest; Node parsed the security formats with a cursor.",
    ),
    not_run(
        "SecurityEvents:ScanTelemetryForSecurityEvents",
        14511,
        "Read traces, network flows, audit logs, RUM and cloud audit by each source's kind; the job here scanned spans once per source and marked kinds it never read.",
    ),
    not_run(
        "SecurityHunts:RunScheduledHunts",
        14511,
        "Ran each hunt's query and filters on its schedule and told people about findings; the job here matched the query as plain text.",
    ),
    not_run(
        "SecurityHunts:SendNotification",
        14511,
        "Told a hunt's users and teams about new findings; nothing here sends it.",
    ),
    partial(
        "SecurityPlaybooks:RecoverRuns",
        14511,
        "Re-runs queued and running playbook runs in place, so a crashed run's steps can repeat; Node re-queued queued runs and failed stale running ones.",
    ),
    not_run(
        "SecurityPlaybooks:RunPlaybook",
        14511,
        "Ran about 40 playbook actions with approvals, conditions and continue-on-failure; the runner here loops on approved steps and fails most actions.",
    ),
    partial(
        "SecurityWatchlists:ReadListsFromUrls",
        14511,
        "Only adds fetched values, to every list, once a day; Node replaced the values of URL-sourced lists on their own schedule.",
    ),
    partial(
        "ServerAlerts:Standby",
        14399,
        "Runs Tell master admins in place when it has not run for seven minutes, which tells only of OneUptime Health's findings here.",
    ),
    partial(
        "ServerAlerts:TellMasterAdmins",
        14399,
        "Tells master admins what OneUptime Health finds to fix and when it clears; Node also alerted them of sending, background work, Valkey, PostgreSQL, ClickHouse, probes, runners and backups, and through alert destinations.",
    ),
    partial(
        "ServerSending:CheckServerCredentials",
        14399,
        "Checks the Twilio, Telegram and WhatsApp credentials only, every run; Node also checked each email provider, when due, and kept the results apart from sends.",
    ),
    partial(
        "ServerlessFunctionOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "ServiceOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    not_run(
        "ShownImages:RecordMissedDuringUpgrade",
        14508,
        "Recorded the images shown by every record updated during the upgrade, page by page; the job here read 500 rows per table and then marked the work done.",
    ),
    not_run(
        "SignInSettingsCleared:SendEmail",
        14508,
        "Emailed each person when their sign-in settings were cleared; nothing here queues it, and its email is not Node's.",
    ),
    partial(
        "Slo:EvaluateSlos",
        14514,
        "Evaluates SLOs and raises alerts, but writes history under names nothing reads, and sends no feed, workspace, owner or metric output.",
    ),
    not_run(
        "StatusPageCerts:CheckOrderStatus",
        14509,
        "Re-ordered the missing certificates of status page domains already ordered, with a cap and back-off; the job here only reset flags.",
    ),
    partial(
        "StatusPageCerts:CheckSslProvisioningStatus",
        14509,
        "Sets provisioned from the stored certificate only; Node probed the domain over HTTPS and un-verified domains whose CNAME was gone.",
    ),
    partial(
        "StatusPageCerts:OrderSSL",
        14509,
        "Orders certificates, but cannot save why an order failed, so failing domains stay first in line; it reissues Node-era requests.",
    ),
    partial(
        "StatusPageCerts:RenewCerts",
        14509,
        "Renews the 50 domains updated longest ago rather than those expiring first, so with more domains some can lapse; no CNAME check.",
    ),
    not_run(
        "StatusPageCerts:VerifyCnameWhoseCnameisNotVerified",
        14509,
        "Checked unverified status page domains' CNAME and verification URL on a back-off and ordered their certificate; until ported, a domain is verified with Check now on its page.",
    ),
    partial(
        "StatusPageOwner:SendAnnouncementCreatedEmail",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "StatusPageOwner:SendCreatedResourceEmail",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "StatusPageOwner:SendOwnerAddedEmail",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "StorageArrayOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "TeamMember:SyncSubscriptionSeats",
        14512,
        "Syncs seats to Stripe, but reads the project from the wrong place in the job, so each change syncs every project and errors are not retried.",
    ),
    partial(
        "Telegram:PollUpdates",
        14510,
        "Links a chat to any row with the code; Node checked the person was a member, used the code once, added default rules and replied.",
    ),
    partial(
        "TelemetryEntity:ComputeServiceDependencies",
        14440,
        "Builds service-to-service edges only; Node also found the database servers and message queues services use, with their edges.",
    ),
    not_run(
        "TelemetryException:MergeBackExceptionsSplitByFailedLookups",
        14436,
        "Merged back exceptions that failed lookups had split, resuming where it stopped; the job here only marked the sweep done.",
    ),
    partial(
        "TelemetryIngestionBudget:PublishTelemetryIngestionBudgetMetrics",
        14517,
        "Posts the total budget from ClickHouse size guesses under its own metric names; Node posted every budget scope from the ingest gate's counters and told owners.",
    ),
    partial(
        "TelemetryUsage:MeterTelemetryUsage",
        14517,
        "Meters yesterday only, with fixed row sizes and no exceptions, even with billing on; Node metered each day of the past week not yet metered, under a lock.",
    ),
    partial(
        "TelemetryUsage:PublishTelemetryUsageMetrics",
        14517,
        "Posts per-project estimates for logs, traces and metrics; Node posted usage per resource from the ingest counters.",
    ),
    partial(
        "ThreatIntel:MatchThreatIntelIndicators",
        14511,
        "Creates cases and detections only, ignoring the feed's flags; Node also created alerts, incidents, findings and risk as each feed asked.",
    ),
    not_run(
        "ThreatIntel:PollThreatIntelFeeds",
        14511,
        "Polled TAXII with sign-in, cursor and pages, plain lists, Google SecOps and CrowdSec; the job here wrote indicator types Node never reads and duplicated indicators.",
    ),
    partial(
        "ToolImport:RunToolImport",
        14473,
        "Reads and imports PagerDuty and Opsgenie people, teams, schedules, policies and services only; Node also read the other eight tools and Uptime Kuma files and made monitors, status pages, subscribers and incidents.",
    ),
    partial(
        "UserOnCallLogTimeline:SettleStuckNotifications",
        14513,
        "Marks stuck notifications as errors only; Node also wrote the feed entry, refreshed the run's message and escalated early when a whole level went undelivered.",
    ),
    partial(
        "VMwareVCenterOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "VideoCall:DeleteTranscriptsOfRemovedSignIns",
        14510,
        "Clears the transcript and summary only; Node also removed the AI posts from the feed and Slack or Teams, cleared the mark and noted it.",
    ),
    partial(
        "VideoCall:GetIncidentCallTranscripts",
        14510,
        "Stores the raw transcript only; Node started the AI summary and feed post, stopped after 72 hours or final errors and drafted waiting postmortems.",
    ),
    partial(
        "WorkflowOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
    partial(
        "WorkspaceNotificationSummary:SendSummary",
        14510,
        "Posts a count of incidents and alerts; Node built the summary its type, items and filters asked for, on its schedule, to Slack and Teams channels.",
    ),
    partial(
        "WorkspaceUserGroup:SyncUserGroups",
        14510,
        "Syncs Slack user groups only; Teams tags are not synced, empty groups are not deleted, and its sync state is not in Node's shape.",
    ),
    partial(
        "XcpNg:WarnExpiringApiTokens",
        14440,
        "Warns on the pool feed and by email only, ignoring opt-outs; Node also sent SMS, calls and push under the person's settings.",
    ),
    partial(
        "XcpNgPoolOwner:SendOwnerAddedNotification",
        14567,
        OWNERS_TOLD_IN_WORDS_OF_ITS_OWN,
    ),
];

/// `job`'s entry in [`NOT_PORTED_JOBS`], if it has one.
pub fn not_ported_job(job: &str) -> Option<&'static NotPortedJob> {
    NOT_PORTED_JOBS
        .binary_search_by(|entry| entry.job.cmp(job))
        .ok()
        .and_then(|index| NOT_PORTED_JOBS.get(index))
}

/// Whether `job`'s work is not done here at all ([`Gap::NotRun`]).
pub fn is_not_run(job: &str) -> bool {
    not_ported_job(job).is_some_and(|entry| entry.gap == Gap::NotRun)
}

/// The register's entries of `gap`, in name order.
pub fn jobs_of(gap: Gap) -> impl Iterator<Item = &'static NotPortedJob> {
    NOT_PORTED_JOBS.iter().filter(move |entry| entry.gap == gap)
}

#[cfg(test)]
mod tests {
    use super::{issue_url, not_run, partial, Gap};

    #[test]
    fn an_entry_says_its_gap_and_its_issue() {
        let entry = not_run("A:B", 1, "Node did it.");
        assert_eq!(entry.gap, Gap::NotRun);
        assert_eq!(
            entry.issue_url(),
            "https://github.com/OneUptime/oneuptime/issues/1"
        );
        assert_eq!(partial("A:B", 2, "Some.").gap, Gap::Partial);
        assert_eq!(
            issue_url(14403),
            "https://github.com/OneUptime/oneuptime/issues/14403"
        );
    }
}

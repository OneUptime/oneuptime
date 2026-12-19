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

/// The jobs this server does less of than Node did, sorted by name.
pub const NOT_PORTED_JOBS: &[NotPortedJob] = &[
    not_run(
        "AIAgent:FindPullRequestsToReviewInProduction",
        14464,
        "Polled GitLab, Forgejo and Gitea for pull requests and queued production reviews; nothing here asks a code host.",
    ),
    not_run(
        "AIAgent:ReviewPullRequestsInProduction",
        14464,
        "Ran the due AI reviews of pull requests against production and posted them; nothing here runs them.",
    ),
    partial(
        "AIAgent:SyncPullRequestStates",
        14464,
        "Reads each open AI pull request's state and CI from GitHub, GitLab, Forgejo or Gitea, repairs failing CI, keeps the repository's lessons from a merged or closed one, and starts the production watch of a merged fix of an exception, a slow operation, an incident's or an alert's root cause, a slow function in a profile, a telemetry improvement, a log problem, a metric problem, or a right-sizing; Node also started the watch of the fixes whose production checks are not ported here.",
    ),
    partial(
        "AIAgent:VerifyFixesInProduction",
        14464,
        "Checks merged exception fixes (an exception, a failing operation, missing stack traces), slow operations' fixes, fixes of incidents' and alerts' root causes (their monitors' recurrence, noted on the incident's or alert's feed), profile fixes (the function's own-code share), telemetry improvements (whether what they add arrives), log fixes (their lines' rate, share or trace context), metric fixes (an attribute's values, a pattern's names, a histogram's buckets, missing metrics or a drift), right-sizing pull requests (their cost, against their workload's OOMKills, CPU throttling and p99) and outside pull requests registered for their deploy's health, and after a verdict comments on the pull request (only a link on a public repository), lowers the lane's autonomy in its repository when it regressed, and queues a second-round fix where the project opted in; Node also checked the fixes of frontend UX, LLM quality, telemetry leaks and stores' configuration, and the pull requests linked to Data Security issues.",
    ),
    partial(
        "AIInsight:ScanForInsights",
        14466,
        "Files new and rising exceptions, exceptions without a stack trace, trace latency regressions, error log spikes, regressions right after a deploy, AI calls' bad answers, tool loops and cost regressions, spikes of user frustration, Core Web Vitals regressions and product funnel drops in RUM apps, metric and data drift, slow code in profiles, slow, failing and untraced operations in traces, error, missing and noisy logs, and high-cardinality metrics, histograms whose buckets do not fit and services missing metrics or request metrics, and opens on its own the pull requests the telemetry products' AI rules and AI Insights' fix switch let it open; Node also ran 1 other detector over feature flags, answered a regression right after a deploy with a revert pull request, a rollback proposal or a comment on the offending pull request, and ranked and correlated what it filed.",
    ),
    partial(
        "AutoRemediation:VerifyRemediations",
        14507,
        "Starts no follow-up round on a cluster or a resource after a fix of commands that did not help; opens no lasting pull request for a kubectl change a GitOps controller put back.",
    ),
    partial(
        "CloudConnection:Read",
        14927,
        "Signs in to AWS, Azure or Google Cloud, records the connection's status and reads what its accounts, and on AWS its resources, cost (Cost Explorer, Cost Management, the BigQuery billing export), and an AWS account's - or every account of an AWS Organization's - resources, key metrics and the metrics people added to them from CloudWatch, and an Azure connection's resources from Resource Manager and their key metrics and the metrics people added to them from Azure Monitor - in regional batches, asked again while Azure is busy, and leaving out for a day the metrics Azure said it does not serve - and a Google Cloud connection's projects' resources, key metrics and the metrics people added to them from Cloud Monitoring - split by a label for each resource's busiest values, learned by PromQL - and every resource of an Azure connection's subscriptions with its tags, properties, relationships and endpoints from Resource Graph, and of a Google Cloud connection's projects from Cloud Asset Inventory, and of an AWS account's from Cloud Control and its services' own lists, ties the project's apps to the resources they run as, keeps on each resource the readings that say whether it is well, keeps what changed in the accounts - CloudTrail and AWS Health, the Azure Activity Log, Google Cloud's audit log and Service Health - as change events, each written once and filed under the resource it names, reads, of the resources they read, the metrics their clouds deprecate that a monitor or a chart still reads, and once a day keeps the ways to spend less their cloud recommends - AWS Cost Optimization Hub, Azure Advisor, Google Cloud's Recommender - in step, with each account's summary of them and of what its commitments cover; Node also left out of what a read writes the metrics an AWS or Azure stream, or a collector reading a Service Bus or Event Hubs namespace's queues, delivers in its place, so none was written twice, marked the changes OneUptime AI or OneUptime's own AWS session made (#15657), kept the accounts' audit records as security events while the project's Cloud audit logs were on (#15658), listed the accounts' commitments themselves, as the rows their alerts are judged on (#15767), worked out OneUptime's own right-sizing from the resources' metrics (#15768), and had OneUptime AI propose the ways to spend less a project lets it make (#15769).",
    ),
    not_run(
        "DataObservability:CheckBiRefreshes",
        14516,
        "Wrote a failed-refresh metric per Power BI dataset from what reading the BI dashboards saved; it is not run while that read is not ported.",
    ),
    partial(
        "DataObservability:CollectDueStores",
        14516,
        "Collects PostgreSQL, MySQL and MariaDB databases with their checks, but records the other engines Node read (SQL Server, Redshift, Snowflake, BigQuery, ClickHouse, Databricks, Athena, Oracle, MongoDB, Dataverse) and buckets' watched paths as not collected.",
    ),
    partial(
        "DataObservability:CountWatchedTables",
        14516,
        "Counts each project's watched tables with billing on, and keeps the count where no price is named; where the watched tables' price is named, it tells the payment provider nothing of their cost, which Node reported, and keeps no count.",
    ),
    partial(
        "DataObservability:DiscoverTableUsage",
        14516,
        "Reads which services read and write each table from their database spans; Node also read the jobs that ran - Kubernetes Jobs and functions on a timer - from their traces, with the tables each touched.",
    ),
    partial(
        "DataObservability:SyncBiDashboards",
        14516,
        "Reads Metabase, Superset, Tableau, Looker, Hightouch and Census dashboards and the watched tables behind them every hour, but not Power BI's - its datasets, views and refresh history - which Node read: a Power BI tool's read fails saying so, and keeps what the last read left.",
    ),
    partial(
        "DataSecurity:AiEvaluateIssue",
        14516,
        "Analyzes each new or reopened issue, proposes owners for a store with none and records what each kind of work did, but proposes no scrub rules for a telemetry issue, weighs no code owners of the file that declares a store when it proposes its owners, and the analysis names no code that declares the store, all of which Node did.",
    ),
    partial(
        "DataSecurity:AssessExposure",
        14516,
        "Starts a Critical exposure's assessment on its security case, which plain code works out each time it is read, but reads none of the store's own access logs for the window and has OneUptime AI write none of it up, both of which Node did.",
    ),
    not_run(
        "DataSecurity:DecideDataTypes",
        14516,
        "Queued custom data type discovery for projects with types to prove; nothing here discovers them.",
    ),
    not_run(
        "DataSecurity:DiscoverDataTypes",
        14516,
        "Had OneUptime AI discover a project's custom data types; nothing here does.",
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
        "DataSecurity:GroupIssues",
        14516,
        "Groups a project's issues by what made their stores and has OneUptime AI name each open group; Node also looked for the code that declares them, and proposed each group's fix with OneUptime AI.",
    ),
    not_run(
        "DataSecurity:JudgeFindings",
        14516,
        "Had OneUptime AI judge a store's findings; nothing here does.",
    ),
    partial(
        "DataSecurity:ProposeProjectStoreOwners",
        14516,
        "Has OneUptime AI propose owners for a project's stores that have none from their cloud tags, the services that use them, who changed them and who added them; Node also weighed the code owners of the file that declares each store, in a repository connected to Code.",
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
        "Samples the PostgreSQL, MySQL, MariaDB and SQL Server databases that are due with Node's classifiers; Node also read buckets and BigQuery datasets through their cloud connection and Elasticsearch and OpenSearch, and ran its names-and-addresses model on free text.",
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
        "DetectionRules:EvaluateDetectionRules",
        14511,
        "Its alerts and incidents are not linked to the records their entities name, and its new cases are neither screened by automatic response policies nor triaged by OneUptime AI.",
    ),
    partial(
        "DetectionRules:EvaluateRealTime",
        14511,
        "Has EvaluateDetectionRules's gaps: the records its alerts and incidents name, automatic response policies and AI triage.",
    ),
    partial(
        "OpenStack:RefreshUsage",
        15514,
        "Works out each project's usage, the Spend page and what could be reclaimed, and raises budget alerts, as Node did; the labels and owners the rules on an OpenStack project or domain add to a project budget's alert are not added.",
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
        "SecurityCases:FollowLinkedPullRequests",
        14511,
        "Follows the pull requests linked to a security case to their merge or close and to the deploy that shipped them, but not a Data Security issue's linked fixes.",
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
    partial(
        "SecurityCases:SendNotification",
        14511,
        "Tells people of a case at their priority, an assignment, a playbook step awaiting approval, a response target about to be missed or missed, a task and an AI hand-off, but not of a Response Plan step that stopped holding or the end of OneUptime AI's hold; an approval's Slack and Microsoft Teams messages to a person carry no Approve or Reject buttons and its email no evidence, and its browser pushes neither stay on screen for a critical case nor replace the case's earlier one.",
    ),
    not_run(
        "SecurityCases:WorkCasesWithAi",
        14511,
        "Handed due cases to the AI agent; nothing here does.",
    ),
    partial(
        "SecurityEntityRisk:RecomputeProject",
        14511,
        "Only does what SecurityEntityRisk:Refresh does, for the project whose list of what matters changed.",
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
    partial(
        "SecurityEvents:ForwardSecurityEvents",
        14511,
        "Sends security events to Splunk, Microsoft Sentinel and Elastic Security as Node did, but not to Google SecOps: a destination of it says so and keeps its place.",
    ),
    partial(
        "SecurityEvents:PollSecurityEventConnections",
        14511,
        "Of the alerts CrowdSec and NeuVector send through their connection (never polled, as in Node), a ban CrowdSec took on one of the project's own addresses is not told, and none is stamped with threat intel.",
    ),
    partial(
        "SecurityEvents:RunSecurityEventConnection",
        14511,
        "What an import or a poll stores is not stamped with threat intel.",
    ),
    partial(
        "SecurityEvents:ScanLogsForSecurityEvents",
        14511,
        "Reads SSH, sudo, Kubernetes audit, CloudTrail, CEF, LEEF, Palo Alto, FortiGate, Cisco ASA and web attack lines with Node's cursor, but not Windows, Google Cloud, Azure or OpenStack lines, and does not follow a line into its traced request, name what a scrub rule hid, trust the project's own load balancers, stamp threat intel, or store once what another way reads.",
    ),
    partial(
        "SecurityEvents:ScanTelemetryForSecurityEvents",
        14511,
        "Reads traces, network flows, the audit log and session replay with Node's cursors, but not traffic with addresses a threat intel feed knows, and does not stamp threat intel, follow a request into its trace, name what a scrub rule hid or trust the project's own load balancers; cloud audit logs are not read for security events.",
    ),
    partial(
        "SecurityPlaybooks:RunPlaybook",
        14511,
        "Takes the steps that change the case (assign, priority, status, note, labels, tasks), check threat intel, look up entity activity, page on-call and declare an incident (the alert or incident not yet linked to the hosts, clusters and services the case names), post a status page announcement, email people, post to Slack or Microsoft Teams, send a webhook, run a workflow, and Stop, with approvals, conditions and continue-on-failure, but not OneUptime AI's hold of a page, and fails every other step saying it does not take it yet: containment and its undo in Okta, CrowdStrike, Defender, NeuVector, Entra ID, Google Workspace and cloud data stores, address blocks, data store owners, runbooks, evidence and Fix with AI.",
    ),
    partial(
        "SecurityWatchlists:ReadListsFromUrls",
        14511,
        "Only adds fetched values, to every list, once a day; Node replaced the values of URL-sourced lists on their own schedule.",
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

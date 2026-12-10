// Announcements.
import "./Jobs/Announcement/SendNotificationToSubscribers";
// Hard Delete
import "./Jobs/HardDelete/HardDeleteItemsInDatabase";
// The keys presented to OneUptime that were stored as written: protected in place (#9012).
import "./Jobs/PresentedKeys/ProtectAtRest";
// The credentials the upgrade left as written: encrypted in place a day later (#9266).
import "./Jobs/CredentialsAtRest/EncryptInPlace";
// The images shown by records a server of the release before saved while the upgrade rolled out: recorded a day later (#11554).
import "./Jobs/ShownImages/RecordMissedDuringUpgrade";
// Incidents
import "./Jobs/Incident/SendNotificationToSubscribers";
import "./Jobs/Incident/SendPostmortemNotificationToSubscribers";
import "./Jobs/Incident/SettlePostmortemDocuments";
import "./Jobs/Incident/SendPostmortemMentionNotifications";
import "./Jobs/Incident/DeleteResolvedIncidents";

/*
 * The owner notification jobs - of incidents, alerts, episodes, monitors and
 * every other record - have no schedules of their own: this job looks for
 * their work every minute and runs those that have some
 * (Utils/OwnerNotificationJobs, #12153).
 */
import "./Jobs/OwnerNotifications/Dispatch";

// Incident Owners
import "./Jobs/IncidentOwners/SendCreatedResourceNotification";
import "./Jobs/IncidentOwners/SendNotePostedNotification";
import "./Jobs/IncidentOwners/SendOwnerAddedNotification";
import "./Jobs/IncidentOwners/SendStateChangeNotification";
import "./Jobs/IncidentOwners/SendUnresolvedReminderNotification";

// Incident Members
import "./Jobs/IncidentMembers/SendMemberAddedNotification";

// Incident SLA
import "./Jobs/Measurement/BackfillMeasurements";
import "./Jobs/IncidentSla/CheckSlaBreaches";
import "./Jobs/IncidentSla/SendNoteReminders";
import "./Jobs/Slo/EvaluateSlos";
import "./Jobs/SloOwners/SendOwnerAddedNotification";

// Exceptions assigned to a person or a team: told to them.
import "./Jobs/TelemetryException/SendAssignedNotification";

// An exception's former fingerprint, once no occurrence carries it: deleted.
import "./Jobs/TelemetryException/RetireFormerFingerprints";

// The duplicates a failed lookup made before #11027: merged back, once.
import "./Jobs/TelemetryException/MergeBackExceptionsSplitByFailedLookups";

// Monitor Jobs.
import "./Jobs/Monitor/KeepCurrentStateConsistent";
import "./Jobs/Monitor/FollowUpStatusChanges";
import "./Jobs/Monitor/ClearStoredLogScreenshots";
import "./Jobs/Monitor/TrimOversizedStoredChecks";
import "./Jobs/Monitor/TrimAgedStoredChecks";

// Alert Owners
import "./Jobs/AlertOwners/SendCreatedResourceNotification";
import "./Jobs/AlertOwners/SendNotePostedNotification";
import "./Jobs/AlertOwners/SendOwnerAddedNotification";
import "./Jobs/AlertOwners/SendStateChangeNotification";
import "./Jobs/AlertOwners/SendUnresolvedReminderNotification";
import "./Jobs/Alert/DeleteResolvedAlerts";

// Alert Incident Rules
import "./Jobs/AlertIncidentRules/DeclareIncidentsWhenWaitIsUp";

// Alert Episodes
import "./Jobs/AlertEpisode/AutoResolve";
import "./Jobs/AlertEpisode/ResolveInactiveEpisodes";

// Alert Episode Owners
import "./Jobs/AlertEpisodeOwners/SendAlertAddedNotification";
import "./Jobs/AlertEpisodeOwners/SendCreatedResourceNotification";
import "./Jobs/AlertEpisodeOwners/SendNotePostedNotification";
import "./Jobs/AlertEpisodeOwners/SendOwnerAddedNotification";
import "./Jobs/AlertEpisodeOwners/SendStateChangeNotification";

// Incident Episodes
import "./Jobs/IncidentEpisode/AutoResolve";
import "./Jobs/IncidentEpisode/ResolveInactiveEpisodes";
import "./Jobs/IncidentEpisode/SendNotificationToSubscribers";

// Incident Episode State Timeline
import "./Jobs/IncidentEpisodeStateTimeline/SendNotificationToSubscribers";

// Incident Episode Public Notes
import "./Jobs/IncidentEpisodePublicNote/SendNotificationToSubscribers";

// Incident Episode Owners
import "./Jobs/IncidentEpisodeOwners/SendCreatedResourceNotification";
import "./Jobs/IncidentEpisodeOwners/SendIncidentAddedNotification";
import "./Jobs/IncidentEpisodeOwners/SendNotePostedNotification";
import "./Jobs/IncidentEpisodeOwners/SendOwnerAddedNotification";
import "./Jobs/IncidentEpisodeOwners/SendStateChangeNotification";

// Incident Notes
import "./Jobs/IncidentPublicNote/SendNotificationToSubscribers";
import "./Jobs/IncidentStateTimeline/SendNotificationToSubscribers";
import "./Jobs/IncomingRequestMonitor/CheckHeartbeat";
import "./Jobs/IncomingEmailMonitor/CheckOnlineStatus";

/*
 * OneUptime Cloud's billing jobs - the cloud marketplace and Vercel
 * Marketplace jobs (hourly usage, daily status sync, Vercel invoices), the
 * metered plan usage report and the subscription jobs (subscription status,
 * plan names, seat counts, overdue reminders) - belong to the enterprise
 * module and are registered by EnterpriseLoader.registerWorkerJobs() in
 * init() below.
 */

// Monitor Owners
import "./Jobs/MonitorOwners/SendCreatedResourceNotification";
import "./Jobs/MonitorOwners/SendOwnerAddedNotification";
import "./Jobs/MonitorOwners/SendStatusChangeNotification";

// Network Device Owners
import "./Jobs/NetworkDeviceOwners/SendOwnerAddedNotification";

// Network Device Discovery
import "./Jobs/NetworkDeviceDiscovery/RequeueRecurringScans";
import "./Jobs/NetworkDeviceDiscovery/ProcessAutoImportRules";
import "./Jobs/NetworkDeviceDiscovery/RunDiscoveryImports";
import "./Jobs/NetworkDeviceDiscovery/SweepDiscoveryImports";
import "./Jobs/MonitorTemplate/RunTemplateChanges";
import "./Jobs/MonitorTemplate/SweepTemplateChanges";
import "./Jobs/NetworkDeviceDiscovery/AgeOutDiscoveredDevices";
import "./Jobs/NetworkDeviceDiscovery/SyncDiscoveredDeviceInventory";

// Network Sites
import "./Jobs/NetworkSite/RecomputeStaleRollups";
import "./Jobs/NetworkSite/RecomputeDueRollups";

// Network Alert Policies
import "./Jobs/NetworkAlertPolicy/ReconcilePolicies";

// On-Call Duty Policy Executions.
import "./Jobs/OnCallDutyPolicyExecutionLog/ExecutePendingExecutions";
import "./Jobs/OnCallDutyPolicyExecutionLog/ReviewAiFirstResponderHolds";
import "./Jobs/OnCallDutyPolicyExecutionLog/TimeoutStuckExecutions";
import "./Jobs/OnCallDutyPolicyExecutionLog/PageAgainAfterAcknowledgementTimeout";

/*
 * On-Call Duty Policy notification rules.
 *
 * Every import in this file is load-bearing, not documentation: RunCron
 * registers a job purely as a module side effect (it calls
 * JobDictionary.setJobFunction and Queue.addJob at import time), so a job file
 * nothing imports is never scheduled AND cannot be enqueued by name either —
 * the Worker queue looks the function up in JobDictionary and silently does
 * nothing when it is absent. The severity backfill is enqueued by name from
 * IncidentSeverityService / AlertSeverityService, so without this line both
 * that enqueue and the five-minute sweep are no-ops and severities created
 * after a user joined stay uncovered.
 */
import "./Jobs/OnCallDutyPolicy/BackfillNotificationRulesForNewSeverities";

/*
 * On-Call Duty Policy weekly readiness digest — the same load-bearing import as
 * the line above, for the same reason: RunCron registers by module side effect,
 * so a digest nobody imports is a digest that never sends. This one is the only
 * thing in the system that tells a project owner about an unreachable responder
 * WITHOUT being asked, so its silence is indistinguishable from good news.
 */
import "./Jobs/OnCallDutyPolicy/WeeklyReadinessDigest";
import "./Jobs/ScheduledMaintenance/ChangeStateToEnded";

// Scheduled Event
import "./Jobs/ScheduledMaintenance/ChangeStateToOngoing";
import "./Jobs/ScheduledMaintenance/SendNotificationToSubscribers";
import "./Jobs/ScheduledMaintenance/ScheduleRecurringEvents";
import "./Jobs/ScheduledMaintenance/SendSubscriberRemindersOnEventScheduled";
import "./Jobs/ScheduledMaintenance/RefreshExternalCalendars";

// Scheduled Event Owners
import "./Jobs/ScheduledMaintenanceOwners/SendCreatedResourceNotification";
import "./Jobs/ScheduledMaintenanceOwners/SendNotePostedNotification";
import "./Jobs/ScheduledMaintenanceOwners/SendOwnerAddedNotification";
import "./Jobs/ScheduledMaintenanceOwners/SendStateChangeNotification";
import "./Jobs/ScheduledMaintenanceOwners/SendUnresolvedReminderNotification";

// Scheduled Event Notes
import "./Jobs/ScheduledMaintenancePublicNote/SendNotificationToSubscribers";
import "./Jobs/ScheduledMaintenanceStateTimeline/SendNotificationToSubscribers";

import "./Jobs/ServerMonitor/CheckOnlineStatus";
import "./Jobs/NetworkDeviceMonitor/CheckStalePolls";

// // Certs Routers
import "./Jobs/StatusPageCerts/StatusPageCerts";
/*
 * Dashboard custom domain certificates. Load-bearing like every import here:
 * without it dashboard domains are never verified, ordered or renewed by the
 * workers.
 */
import "./Jobs/DashboardCerts/DashboardCerts";
/*
 * Certificates of a form's own domains, the same way: without it form
 * domains are never verified, ordered or renewed by the workers.
 */
import "./Jobs/FormCerts/FormCerts";
import "./Jobs/CoreSsl/ProvisionPrimaryDomain";
/*
 * Removes certificates that expired long ago and that nobody owns, which the
 * renewal runs above leave alone.
 */
import "./Jobs/Certificates/RemoveExpiredUnownedCertificates";
// Tells each project's owners of its custom domains' certificates (#12983).
import "./Jobs/Certificates/NotifyCustomDomainOwners";

// Status Page Announcements
import "./Jobs/StatusPageOwners/SendAnnouncementCreatedNotification";

// Status Page Owners
import "./Jobs/StatusPageOwners/SendCreatedResourceNotification";
import "./Jobs/StatusPageOwners/SendOwnerAddedNotification";

// Status Page Reports
import "./Jobs/StatusPage/SendReportsToSubscribers";

// Workspace Notification Summaries
import "./Jobs/WorkspaceNotificationSummary/SendSummary";

// Microsoft Teams: save pinned / megaphoned channel messages as notes
import "./Jobs/MicrosoftTeams/SyncReactionNotes";
// Microsoft Teams: check once a day that the server's Teams app can still sign in
import "./Jobs/MicrosoftTeams/CheckApp";
import "./Jobs/WorkspaceUserGroup/SyncUserGroups";

// Video calls: keep the sign-ins of connections made by signing in from expiring
import "./Jobs/VideoCall/KeepVideoCallSignInsAlive";
import "./Jobs/VideoCall/GetIncidentCallTranscripts";
import "./Jobs/VideoCall/DeleteTranscriptsOfRemovedSignIns";

// Owner Email Burst Rollups
import "./Jobs/EmailRollup/FlushDueRollups";

/*
 * The emails to people whose sign-in settings were cleared (#9991): each a
 * job a clear queues and a worker sends. Without this import they wait in
 * the queue, and nobody is told.
 */
import "./Jobs/SignInSettings/SendClearedEmail";

// User Notifications Log
import "./Jobs/UserOnCallLog/ExecutePendingExecutions";
import "./Jobs/UserOnCallLog/TimeoutStuckExecutions";
import "./Jobs/UserOnCallLog/SettleStuckNotifications";

/*
 * Mobile push receipts. Load-bearing like every import here: without it the
 * receipts of pushes Expo accepted are never read, so a phone whose app was
 * removed keeps being paged until a later push's ticket is refused, and the
 * page that first went to it says it was sent.
 */
import "./Jobs/PushNotification/CheckExpoPushReceipts";

/*
 * Telegram messages, fetched by a server Telegram cannot reach. Without it,
 * "Poll Telegram for Messages" fetches nothing, and nobody on such a server
 * can link a Telegram account.
 */
import "./Jobs/Telegram/PollUpdates";

/*
 * The server's own credentials - its Twilio account, mail provider,
 * WhatsApp and Telegram - checked once a day without sending (#12949).
 * Without it, a revoked token reads "Working" until a page fails.
 */
import "./Jobs/ServerSending/CheckServerCredentials";
import "./Jobs/Workflow/TimeoutJobs";

/*
 * Runbook executions live inside a single queue job, so a Worker that dies
 * mid-run takes the execution's only keeper with it. This fails the ones that
 * were never redelivered, so an execution can never hang in Running.
 */
import "./Jobs/Runbook/TimeoutStuckExecutions";

/*
 * Starts the runs runbooks' schedules are due for, once a minute. Each due
 * time is claimed before its run starts, so no time starts two runs however
 * many Workers run it.
 */
import "./Jobs/Runbook/StartScheduledRuns";

/*
 * Queues again, every five minutes, a run left Scheduled whose job in the
 * Runbook queue was lost - Valkey restarted and kept nothing - and fails one
 * lost too often or for a day, so no run holds its runbook's schedule up for
 * good. A run whose job still waits is left alone.
 */
import "./Jobs/Runbook/RequeueLostScheduledRuns";

/*
 * Status page subscriber notifications are sent inside a single queue job
 * too. This fails the ones a dead Worker left In progress, so a notification
 * can never hang in "being sent" and can always be retried.
 */
import "./Jobs/StatusPageSubscriber/TimeoutStuckNotifications";

/*
 * Imports from another tool (Project Settings > Advanced > Import from
 * another tool).
 * Load-bearing like every import here: the first registers the job a read
 * or an import is queued as - without it the run waits in Reading or
 * Importing until the sweep fails it - and the second is that sweep, which
 * also clears the API key of a read a dead worker left behind.
 */
import "./Jobs/ToolImport/RunToolImport";
import "./Jobs/ToolImport/SweepStaleToolImports";

// Probes
import "./Jobs/Probe/SendOwnerAddedNotification";
import "./Jobs/Probe/UpdateConnectionStatus";
import "./Jobs/Probe/UpdateBehind";
import "./Jobs/Probe/NotifyMajorReleaseBehind";

/*
 * Runners: connectionStatus aged out, and their owners told once when one
 * goes offline and once when it is back (#12963).
 */
import "./Jobs/Runner/UpdateLiveStatus";

// Probe Status monitors: one incident when a probe a project watches goes offline.
import "./Jobs/ProbeStatusMonitor/CheckProbeStatus";

/*
 * Packet captures: fail the ones no probe will finish, and delete them with
 * their files after the retention period.
 */
import "./Jobs/PacketCapture/SweepPacketCaptures";

// AI Agents
import "./Jobs/AIAgent/SendOwnerAddedNotification";
import "./Jobs/AIAgent/UpdateConnectionStatus";
import "./Jobs/AIAgent/FailOrphanedQueuedCodeFixRuns";
import "./Jobs/AIAgent/RevokeMintedRepositoryTokens";
import "./Jobs/AIAgent/SyncPullRequestStates";
import "./Jobs/AIAgent/VerifyFixesInProduction";
import "./Jobs/AIAgent/ReportGitHubRunOutcomes";
import "./Jobs/AIAgent/ReviewPullRequestsInProduction";
import "./Jobs/AIAgent/FindPullRequestsToReviewInProduction";
import "./Jobs/AIChat/TimeoutStuckRuns";
import "./Jobs/AIChat/ProcessQueuedInvestigations";
import "./Jobs/AIChat/InvestigateAfterDailyLimitReset";
import "./Jobs/AIChat/InvestigateAfterRuleWait";

// Auto-remediation — settle Planning suggestions whose plan run died.
import "./Jobs/AutoRemediation/SettleStrandedSuggestions";
// Auto-remediation — verify started remediations actually restored service.
import "./Jobs/AutoRemediation/VerifyRemediations";

// AI Insights — preventive telemetry scan (deterministic, no LLM).
import "./Jobs/AIInsight/ScanForInsights";

// AI Adaptive Autonomy — eval-to-policy rule demotion, promotion readiness, and detector noise tuning.
import "./Jobs/AI/EvaluateAdaptiveAutonomy";

// LLM observability — daily cost budget evaluation over LLM spans.
import "./Jobs/Llm/EvaluateLlmCostBudgets";

// LLM observability — reads of connected AI provider accounts and AI tools.
import "./Jobs/LlmObservability/PullLlmConnections";

// Telemetry Monitors.
import "./Jobs/TelemetryMonitor/ScheduleTelemetryMonitorEvaluations";
import "./Jobs/DetectionRules/EvaluateDetectionRules";
import "./Jobs/DetectionRules/EvaluateRealTimeDetections";
import "./Jobs/SecurityEvents/PollSecurityEventConnections";
import "./Jobs/SecurityEvents/RunSecurityEventConnection";
import "./Jobs/SecurityEvents/ScanLogsForSecurityEvents";
import "./Jobs/SecurityEvents/ScanTelemetryForSecurityEvents";
import "./Jobs/SecurityEvents/ForwardSecurityEvents";
import "./Jobs/SecurityEvents/EntityRisk";
import "./Jobs/SecurityEvents/RunScheduledHunts";
import "./Jobs/SecurityEvents/SendSecurityHuntNotification";
import "./Jobs/SecurityEvents/SecurityWatchlists";
import "./Jobs/SecurityEvents/EraseSecurityUsers";
import "./Jobs/ThreatIntel/PollThreatIntelFeeds";
import "./Jobs/ThreatIntel/MatchThreatIntelIndicators";
import "./Jobs/SecurityPlaybooks/RunSecurityPlaybook";
import "./Jobs/SecurityPlaybooks/RecoverSecurityPlaybookRuns";
import "./Jobs/SecurityCases/SendSecurityCaseNotification";
import "./Jobs/SecurityCases/CloseSecurityCaseSourceAlerts";
import "./Jobs/SecurityCases/CheckResponseTargets";
import "./Jobs/SecurityCases/CheckResponseSteps";
import "./Jobs/SecurityCases/FollowLinkedPullRequests";
import "./Jobs/SecurityCases/WorkCasesWithAi";
import "./Jobs/SecurityCases/ReviewAiHolds";
import "./Jobs/SecurityCases/SendAiWeeklyDigest";
import "./Jobs/SecurityBlocklist/ExpireSecurityBlocks";
import "./Jobs/SecurityBlocklist/ReconcileSecurityBlocklist";
import "./Jobs/SecurityBlocklist/RunSecurityBlocklistReconcile";
import "./Jobs/SecurityBlocklist/CheckFeedsAreRead";
import "./Jobs/SecurityBlocklist/PurgeFeedFetches";
import "./Jobs/SecurityAutomaticResponse/DecideAutomaticResponse";
import "./Jobs/SecurityAutomaticResponse/AutomaticResponseSweeps";

/*
 * Instance capacity management (Community Edition): ClickHouse's disks, and
 * what else the server is about to run out of - Valkey memory, background
 * jobs, PostgreSQL connections and the global probes (OneUptime Health >
 * Capacity). The Postgres and Redis health evaluations are Enterprise jobs:
 * the enterprise module registers them through
 * EnterpriseLoader.registerWorkerJobs() in init() below.
 */
import "./Jobs/InstanceHealth/EvaluateClickhouseCapacity";
import "./Jobs/InstanceHealth/EvaluateInstanceCapacity";
// The certificate people get at HOST, whoever ends TLS (#12970).
import "./Jobs/InstanceHealth/EvaluateServedCertificate";

/*
 * What needs attention, checked every five minutes on every edition and
 * kept: the answer OneUptime Health serves, and the history of each
 * finding (#12786).
 */
import "./Jobs/InstanceHealth/RecordFindings";

/*
 * The week of OneUptime Health, emailed to the master admins on Monday
 * mornings when there is something to say (#12801).
 */
import "./Jobs/InstanceHealth/WeeklyHealthDigest";

/*
 * The heartbeat someone outside OneUptime watches (#12784): every minute,
 * to SELF_HEARTBEAT_URL, while the datastores answer and the queues move.
 */
import "./Jobs/InstanceHealth/SendSelfHeartbeat";

// Derived / recording-rule metrics.
import "./Jobs/Metrics/ComputeRecordingRules";

// Derived metrics from spans.
import "./Jobs/Traces/ComputeTraceRecordingRules";

// Derived metrics from logs.
import "./Jobs/Logs/ComputeLogRecordingRules";

// Kubernetes inventory cleanup.
import "./Jobs/Kubernetes/CleanupStaleResources";

// Kubernetes clusters' compliance summaries, for the fleet's Compliance page.
import "./Jobs/Kubernetes/RefreshComplianceSummaries";

// Docker inventory cleanup + cached count refresh.
import "./Jobs/Docker/CleanupStaleResources";

// Podman inventory cleanup + cached count refresh.
import "./Jobs/Podman/CleanupStaleResources";

// Host disconnection sweeper.
import "./Jobs/Host/CleanupStaleHosts";

// Proxmox cluster disconnection sweeper + inventory cleanup.
import "./Jobs/Proxmox/CleanupStaleResources";
import "./Jobs/OpenStack/CleanupStaleResources";
import "./Jobs/OpenStack/RefreshCapacity";
import "./Jobs/OpenStack/RefreshUsage";
import "./Jobs/OpenStack/SendProjectNotices";
// Cloud connection tests no probe will answer: failed, secret wiped.
import "./Jobs/OpenStack/ExpireConnectionTests";

// VMware vCenter disconnection sweeper + inventory cleanup.
import "./Jobs/VMware/CleanupStaleResources";
// vCenter connection tests no probe will answer: failed, password wiped.
import "./Jobs/VMware/ExpireConnectionTests";
import "./Jobs/StorageArray/ExpireConnectionTests";

// Ceph cluster disconnection sweeper + inventory cleanup.
import "./Jobs/Ceph/CleanupStaleResources";

// Storage array disconnection sweeper + inventory cleanup.
import "./Jobs/StorageArray/CleanupStaleResources";

// XCP-ng pool disconnection sweeper + inventory cleanup.
import "./Jobs/XcpNg/CleanupStaleResources";

// XCP-ng connections read from a probe: connection tests no probe answers.
import "./Jobs/XcpNg/ExpireConnectionTests";

// Agentless host monitoring: connection tests no probe answers in time.
import "./Jobs/Host/ExpireConnectionTests";

// XCP-ng connections read from a probe: API tokens about to expire.
import "./Jobs/XcpNg/WarnExpiringApiTokens";

// Docker Swarm cluster disconnection sweeper + inventory cleanup.
import "./Jobs/DockerSwarm/CleanupStaleResources";

// IoT fleet disconnection sweeper + inventory cleanup.
import "./Jobs/IoT/CleanupStaleResources";

// Cloud environment disconnection sweeper + instance inventory cleanup.
import "./Jobs/Cloud/CleanupStaleResources";
import "./Jobs/Cloud/ReadCloudConnections";
// Azure connections' streams: their event hubs read every minute.
import "./Jobs/Cloud/ReadCloudStreams";
import "./Jobs/Cloud/EvaluateCloudBudgets";
import "./Jobs/Cloud/EvaluateCloudCommitments";
import "./Jobs/Cloud/MakeCloudCostGroups";
// Scheduled cloud cost reports, sent when they are due (#11009).
import "./Jobs/Cloud/SendCloudCostReports";
// Changes for savings stepped, and off-hours schedules run (#11010).
import "./Jobs/Cloud/CloudSavingsJobs";
import "./Jobs/Cloud/WatchCloudTags";
// What still reads a metric its cloud deprecates, moved again every hour.
import "./Jobs/Cloud/MoveOffRetiredCloudMetrics";
import "./Jobs/DataSecurity/DataSecurityJobs";
import "./Jobs/DataObservability/DataObservabilityJobs";
/*
 * The new owners of Data Observability's tables and pipelines, and of the
 * data stores it shares with Data Security, told (#9681).
 */
import "./Jobs/DataAssetOwners/SendOwnerAddedNotification";
import "./Jobs/DataPipelineOwners/SendOwnerAddedNotification";
import "./Jobs/DataStoreOwners/SendOwnerAddedNotification";
/*
 * The new owners of services, apps and infrastructure, of dashboards,
 * workflows and runbooks, and of on-call policies, schedules and incoming
 * call policies, told (#9700; Utils/ResourceOwnersAdded).
 */
import "./Jobs/ServiceOwners/SendOwnerAddedNotification";
import "./Jobs/DatabaseServerOwners/SendOwnerAddedNotification";
import "./Jobs/MessageQueueOwners/SendOwnerAddedNotification";
import "./Jobs/RumApplicationOwners/SendOwnerAddedNotification";
import "./Jobs/HostOwners/SendOwnerAddedNotification";
import "./Jobs/KubernetesClusterOwners/SendOwnerAddedNotification";
import "./Jobs/DockerHostOwners/SendOwnerAddedNotification";
import "./Jobs/DockerSwarmClusterOwners/SendOwnerAddedNotification";
import "./Jobs/PodmanHostOwners/SendOwnerAddedNotification";
import "./Jobs/ProxmoxClusterOwners/SendOwnerAddedNotification";
import "./Jobs/OpenStackCloudOwners/SendOwnerAddedNotification";
import "./Jobs/VMwareVCenterOwners/SendOwnerAddedNotification";
import "./Jobs/CephClusterOwners/SendOwnerAddedNotification";
import "./Jobs/StorageArrayOwners/SendOwnerAddedNotification";
import "./Jobs/XcpNgPoolOwners/SendOwnerAddedNotification";
import "./Jobs/IoTFleetOwners/SendOwnerAddedNotification";
import "./Jobs/CloudResourceOwners/SendOwnerAddedNotification";
import "./Jobs/ServerlessFunctionOwners/SendOwnerAddedNotification";
import "./Jobs/DashboardOwners/SendOwnerAddedNotification";
import "./Jobs/WorkflowOwners/SendOwnerAddedNotification";
import "./Jobs/RunbookOwners/SendOwnerAddedNotification";
import "./Jobs/OnCallDutyPolicyOwners/SendOwnerAddedNotification";
import "./Jobs/OnCallDutyPolicyScheduleOwners/SendOwnerAddedNotification";
import "./Jobs/IncomingCallPolicyOwners/SendOwnerAddedNotification";
// And of monitor groups and runners, added on their Owners pages (#9758).
import "./Jobs/MonitorGroupOwners/SendOwnerAddedNotification";
import "./Jobs/RunnerOwners/SendOwnerAddedNotification";
// Network controller connections (Meraki): traffic read on a schedule.
import "./Jobs/Network/ReadNetworkControllerConnections";
// ...and their devices added as network devices, when someone asks.
import "./Jobs/Network/AddNetworkControllerDevices";
// Device management connections (Esper): the fleet imported on a schedule.
import "./Jobs/DeviceManagement/ReadDeviceManagementConnections";

// Serverless function disconnection sweeper + instance inventory cleanup.
import "./Jobs/Serverless/CleanupStaleResources";

// Database collector disconnection sweeper + auto-archive of stale discovered databases.
import "./Jobs/DatabaseServer/CleanupStaleResources";

// Database workload discovery on connected Kubernetes clusters and Docker / Podman hosts.
import "./Jobs/DatabaseServer/DiscoverContainerDatabases";

// Auto-archive of stale discovered queues.
import "./Jobs/MessageQueue/CleanupStaleResources";

// Telemetry entity registry: TTL prune + span-derived service map edges.
import "./Jobs/TelemetryEntity/PruneStaleEntities";
import "./Jobs/TelemetryEntity/ComputeServiceDependencies";
import "./Jobs/TelemetryEntity/SyncInventoryEntities";

/*
 * Session replay. FinalizeSessions is not optional bookkeeping: both replay
 * tables are ReplacingMergeTree (last-write-wins, no accumulation), so the
 * ingest path writes only chunk-invariant identity and EVERY session
 * aggregate is derived by this job. Without it every session stays
 * provisional with zeroed counters and nothing is metered.
 */
import "./Jobs/Rum/FinalizeSessions";
// RUM application disconnect sweeper + abandoned replay activity prune.
import "./Jobs/Rum/CleanupStaleResources";

/*
 * The pin materializer is what makes "Pin this recording" true: until it
 * copies the session under a far-future retentionDate and stamps
 * materializedAt, a pin protects nothing and ClickHouse TTL deletes the
 * recording on schedule.
 */
import "./Jobs/Rum/MaterializePinnedSessions";
// GDPR / CCPA erasure of recordings and their correlated telemetry.
import "./Jobs/Rum/ProcessSessionErasureRequests";
/*
 * Each application's product analytics retention (3, 6, 13 or 25 months):
 * the tables' TTL keeps the longest, this deletes what is past a shorter one.
 */
import "./Jobs/Rum/EnforceProductAnalyticsRetention";
/*
 * The storage budgets as oneuptime.rum.session.replay.budget.* metrics, so a
 * budget about to run out can alert instead of recordings silently stopping.
 */
import "./Jobs/Rum/PublishSessionReplayBudgetMetrics";

/*
 * Telemetry usage on every install: counted where billing is off (billing
 * counts it where it is on), and deleted past the instance's usage
 * retention either way.
 */
import "./Jobs/TelemetryUsage/MeterTelemetryUsage";
import "./Jobs/TelemetryUsage/DeleteOldTelemetryUsage";
// Telemetry usage as metrics, every five minutes, where a project asks (#6355).
import "./Jobs/TelemetryUsage/PublishTelemetryUsageMetrics";
// Telemetry ingestion budgets as metrics, and the owners' warning emails.
import "./Jobs/TelemetryIngestionBudget/PublishTelemetryIngestionBudgetMetrics";

/*
 * NOTE: there is deliberately no in-app V2 -> V3 historical telemetry
 * copy. The V3 cut is forward-only (decision 2026-06-11): V3 tables start
 * fresh, history ages in over the retention window, and operators who
 * want to carry history forward run the documented clickhouse-client
 * queries instead — see App/FeatureSet/Docs/Content/en/installation/upgrading.md ('Upgrading from OneUptime 10 → 11').
 */

/*
 * Metric retention is handled by ClickHouse TTL on Metric.retentionDate
 * (set at ingest from GlobalConfig), so no cleanup cron is needed here.
 */

import "./Jobs/OnCallDutySchedule/RefreshHandoffTime";
import "./Jobs/OnCallDutySchedule/TellLayerChanges";
import "./Jobs/OnCallDutySchedule/RefreshHolidayCalendars";

/*
 * On-call shift reminders ("your shift starts in 1 hour") and the ledger
 * retention behind them. Load-bearing imports, same as every job above: a
 * reminder cron nobody imports is a reminder that never sends. The change
 * pass (catch-up / reassigned notices fired from the on-call configuration
 * hooks) is registered by the Common listener module, imported here AND in
 * App/Index.ts so the API role — where the hooks actually run — has it too.
 */
import "./Jobs/OnCallDutySchedule/SendShiftReminders";
import "./Jobs/OnCallDutySchedule/DeleteOldShiftReminderLogs";
import "Common/Server/Utils/OnCall/OnCallShiftReminderListener";

/*
 * DeleteMonitorLogOlderThan24Hours cron job removed — TTL via retentionDate column
 * now handles automatic MonitorLog retention in ClickHouse. Retention days are read
 * from GlobalConfig.monitorLogRetentionInDays at ingestion time in MonitorLogUtil.
 */

import "./Jobs/OnCallPolicy/DeleteOldTimeLogs";

/*
 * Enterprise license jobs (usage reporting, license notification emails,
 * hosted instance usage) belong to the enterprise module and are registered
 * by EnterpriseLoader.registerWorkerJobs() in init() below.
 */

// Checks GitHub for a newer OneUptime release so admins can be told to upgrade.
import "./Jobs/InstanceUpdate/CheckForNewVersion";

/*
 * Tells master admins, through another channel, when something on the
 * server stops working - its email, its probes, its backups and the rest
 * of Types/ServerSending/ServerAlerts - and when it works again (#6879).
 */
import "./Jobs/ServerAlerts/TellMasterAdmins";
import { startServerAlertsStandby } from "./Jobs/ServerAlerts/ServerAlertsStandby";

// Tells oneuptime.com once a day which URL and version this install runs.
import "./Jobs/InstanceCheckIn/CheckIn";

import ClickhouseSchemaSync from "./Utils/AnalyticsDatabase/ClickhouseSchemaSync";
import RunDatabaseMigrations from "./Utils/DataMigration";
import RunStartupMigrations from "./Utils/StartupMigration";
import runWorkerJob from "./Utils/RunWorkerJob";
import Queue, { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import MarketingEventWebhook from "Common/Server/Utils/Marketing/MarketingEventWebhook";
import AIInvestigationQueue from "Common/Server/Utils/AI/SRE/InvestigationQueue";
import RecordCreatedFollowUpRun from "Common/Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import AuditLogWriteQueue from "Common/Server/Utils/AuditLog/AuditLogWriteQueue";
import { MarketingEvent } from "Common/Types/Marketing/MarketingEvent";
import FeatureSet from "Common/Server/Types/FeatureSet";
import logger from "Common/Server/Utils/Logger";
import {
  DisableQueueWorkers,
  EnableQueueDashboard,
  QueueDashboardSecret,
  RunDatabaseMigrationsOnBoot,
} from "Common/Server/EnvironmentConfig";
import {
  AI_INVESTIGATION_CONCURRENCY,
  AUDIT_LOG_WRITE_CONCURRENCY,
  RECORD_CREATED_FOLLOW_UP_CONCURRENCY,
  WORKER_CONCURRENCY,
  WORKER_CRITICAL_CONCURRENCY,
  WORKER_NOTIFICATIONS_CONCURRENCY,
} from "./Config";
import MetricsAPI from "./API/Metrics";
import EnterpriseLoader from "../../Utils/EnterpriseLoader";

import Express, { ExpressApplication } from "Common/Server/Utils/Express";

const app: ExpressApplication = Express.getExpressApp();

const WorkersFeatureSet: FeatureSet = {
  init: async (): Promise<void> => {
    try {
      /*
       * Enterprise cron jobs. The enterprise module (loaded by App/Index.ts
       * before any feature set) registers its jobs here, before the queue
       * consumers below start; then every ee-owned job name still missing
       * gets a no-op handler, so repeatable definitions an earlier release
       * left in Redis never fail with "No job found" on the Community
       * Edition. Like core's cron imports above, this runs in every role.
       */
      await EnterpriseLoader.registerWorkerJobs();

      /*
       * Master admins' alerts, run by this server itself when no server has
       * run them from the queues for minutes (#12784): the app's servers
       * keep telling master admins while no worker takes jobs, under the
       * job's own lease, so each change is told once.
       */
      startServerAlertsStandby();

      // attach bull board to the app, gated behind ENABLE_QUEUE_DASHBOARD
      if (EnableQueueDashboard) {
        if (!QueueDashboardSecret) {
          logger.warn(
            "ENABLE_QUEUE_DASHBOARD is true but QUEUE_DASHBOARD_SECRET is empty. Queue dashboard will not be mounted.",
          );
        } else {
          app.use(Queue.getInspectorRoute(), Queue.getQueueInspectorRouter());
        }
      }

      // expose metrics endpoint used by KEDA
      app.use(["/worker", "/"], MetricsAPI);

      /*
       * Schema sync (ClickHouse createTables + createMaterializedViews) AND the
       * Postgres/ClickHouse data migrations are all owned by the dedicated
       * migrate Job whenever one is deployed. Helm sets
       * RUN_DATABASE_MIGRATIONS_ON_BOOT=false on runtime (app/worker) pods so the
       * Job — not every replica — runs them; where every replica does
       * (migrate.enabled: false, docker compose), the replicas take turns at
       * the data migrations through the runner's advisory lock (see
       * Utils/DataMigration.ts). So gate ALL of it behind the same flag.
       *
       * Why schema sync is gated too (not just data migrations): every analytics
       * DDL statement is `ON CLUSTER`. If each booting replica re-issues it, a
       * degraded / unreachable ClickHouse cluster makes the awaited DDL time out
       * and (because init re-throws) crash-loops the ENTIRE app + worker tier —
       * turning a ClickHouse problem into a full outage. With it gated off,
       * runtime pods issue no boot DDL: only the migrate Job does, and it fails
       * loudly where it belongs while the runtime tier stays up.
       *
       * Trade-off (accepted): the migrate Job is non-blocking by default
       * (migrate.hook=false), so on a fresh install / schema-adding upgrade there
       * is a window where pods are up but the tables/MVs don't exist yet —
       * telemetry inserts transiently fail with UNKNOWN_TABLE and retry until the
       * Job finishes. The Postgres schema has no such window any more: a pod
       * waits at boot for the Postgres migrations its code needs
       * (PostgresDatabase.connect()), and the Job applies those before it syncs
       * these tables. It then waits for that sync too, while the Job's run of
       * its release says it has not got past it (ClickhouseSchemaSyncWait,
       * #12891), within what is left of the same timeout and never failing the
       * start: the window is left where no run says so, as on a pod that starts
       * before the Job has written one. The boot self-heal of a wiped
       * ClickHouse volume also becomes "re-run the migrate Job".
       *
       * Deployments WITHOUT a dedicated migrate Job leave the flag at its default
       * (true) and keep the original behavior: every boot reconciles the schema
       * (idempotent CREATE ... IF NOT EXISTS + drift checks) and runs migrations.
       * A boot of an unchanged schema sends no ON CLUSTER DDL: the CREATE goes
       * out only for a table some host lacks, and the drift checks only read
       * until they find something to add (#12138).
       *
       * createTables() + createMaterializedViews() are awaited BEFORE the
       * fire-and-forget data migrations so migration ALTERs against model-owned
       * tables never race table creation (UNKNOWN_TABLE). The data migration run
       * stays fire-and-forget so a long migration never blocks the listener,
       * probes, queues, or cron scheduling.
       */
      if (RunDatabaseMigrationsOnBoot) {
        /*
         * create tables + materialized views in the analytics database, with
         * what the sync could not do kept for the Migrations page (#12891)
         */
        await ClickhouseSchemaSync.run();

        RunDatabaseMigrations().catch((err: Error) => {
          logger.error("Error running database migrations", {
            service: "workers",
          });
          logger.error(err, { service: "workers" });
        });
      } else {
        /*
         * RUN_DATABASE_MIGRATIONS_ON_BOOT=false: a dedicated migrate Job owns
         * ClickHouse schema sync + data migrations. Log it so a transient
         * UNKNOWN_TABLE right after a fresh install/upgrade (pod Ready before the
         * non-blocking Job has created the tables) is recognizable as expected,
         * not a bug. Steady-state pods are unaffected — the tables already exist.
         */
        logger.info(
          "RUN_DATABASE_MIGRATIONS_ON_BOOT=false: skipping boot ClickHouse schema sync + data migrations; the migrate Job owns them. This pod becomes Ready without issuing ON CLUSTER DDL.",
        );
      }

      /*
       * Startup migrations run on EVERY boot (unlike data migrations, which
       * are tracked and run once) — they declaratively sync env-driven state
       * such as the GLOBAL_LLM_PROVIDER_* seeded provider. Deliberately NOT
       * gated on RUN_DATABASE_MIGRATIONS_ON_BOOT: pods that skip data
       * migrations must still apply env-driven state on boot. Fire-and-forget
       * so a slow seed (or lock contention) never blocks the listener.
       */
      RunStartupMigrations().catch((err: Error) => {
        logger.error("Error running startup migrations", {
          service: "workers",
        });
        logger.error(err, { service: "workers" });
      });

      /*
       * Job process. Skipped in the "api" role (DISABLE_QUEUE_WORKERS=true) —
       * the dedicated worker deployment drains the Worker queue (cron jobs,
       * notifications, incident/alert state reconciliation, etc.). Cron
       * scheduling above still runs in both roles; it only writes idempotent
       * repeatable-job definitions to Redis and populates JobDictionary.
       */
      if (DisableQueueWorkers) {
        logger.info(
          "DISABLE_QUEUE_WORKERS=true — Worker queue consumers not registered (api role).",
          { service: "workers" },
        );
      } else {
        QueueWorker.getWorker(
          QueueName.Worker,
          async (job: QueueJob, token?: string) => {
            const name: string = job.name;

            logger.debug("Running Job: " + name, { service: "workers" });

            await runWorkerJob(job, token, QueueName.Worker);
          },
          {
            concurrency: WORKER_CONCURRENCY,
            lockDuration: 5 * 60 * 1000,
          },
        );

        /*
         * Isolated worker for life-critical crons (on-call paging, escalations,
         * heartbeats, SLA checks) so slow batch jobs or fan-out bursts never
         * head-of-line block alerting (#11749).
         */
        QueueWorker.getWorker(
          QueueName.WorkerCritical,
          async (job: QueueJob, token?: string) => {
            const name: string = job.name;

            logger.debug("Running Critical Job: " + name, {
              service: "workers",
            });

            await runWorkerJob(job, token, QueueName.WorkerCritical);
          },
          {
            concurrency: WORKER_CRITICAL_CONCURRENCY,
            lockDuration: 2 * 60 * 1000,
            drainDelay: 5,
          },
        );

        /*
         * Isolated worker for StatusPage subscriber fan-outs, reports, and
         * notification rollups so 100k+ fan-out chunks never stall crons or
         * paging (#11749).
         */
        QueueWorker.getWorker(
          QueueName.WorkerNotifications,
          async (job: QueueJob, token?: string) => {
            const name: string = job.name;

            logger.debug("Running Notification Job: " + name, {
              service: "workers",
            });

            await runWorkerJob(job, token, QueueName.WorkerNotifications);
          },
          {
            concurrency: WORKER_NOTIFICATIONS_CONCURRENCY,
            lockDuration: 5 * 60 * 1000,
            drainDelay: 10,
          },
        );

        /*
         * Outbound marketing conversion webhooks.
         *
         * Registered alongside the Worker consumer and skipped in the same
         * "api" role, so the dedicated worker deployment drains it. The job
         * carries the whole event: nothing in OneUptime stores one, so a job
         * lost here is a conversion nobody can reconstruct. Throwing out of
         * the handler is what makes BullMQ retry.
         */
        QueueWorker.getWorker(
          QueueName.MarketingEvent,
          async (job: QueueJob) => {
            await MarketingEventWebhook.deliver(
              job.data as unknown as MarketingEvent,
            );
          },
          { concurrency: 10, drainDelay: 15 },
        );

        /*
         * AI investigations. Worker-role servers run them, a few at a time
         * each, and hand the ones still running back to the queue when they
         * shut down — so an API server never runs one, and a storm queues
         * instead of piling onto one server.
         */
        AIInvestigationQueue.startWorker({
          concurrency: AI_INVESTIGATION_CONCURRENCY,
        });

        /*
         * New incidents' and alerts' follow-up jobs (RecordCreatedFollowUp,
         * #12323): the rest of their create's steps - their channels,
         * "Created" messages, SLAs, reminders, AI and remediation - a
         * bounded number at a time on each worker. And every step of a
         * record whose server stopped before handing them over, its pages
         * among them: so these run on their own queue, never behind the
         * Worker queue's batch jobs.
         */
        QueueWorker.getWorker(
          QueueName.RecordCreatedFollowUp,
          async (job: QueueJob): Promise<void> => {
            await RecordCreatedFollowUpRun.run(job);
          },
          {
            concurrency: RECORD_CREATED_FOLLOW_UP_CONCURRENCY,
            lockDuration: 2 * 60 * 1000,
            drainDelay: 5,
          },
        );

        /*
         * Audit log entries (AuditLogWrite, #12230): an audited change queues
         * its entries and returns, and these store them in ClickHouse. A job
         * whose insert ClickHouse refuses throws, and BullMQ tries it again.
         */
        QueueWorker.getWorker(
          QueueName.AuditLogWrite,
          async (job: QueueJob): Promise<void> => {
            await AuditLogWriteQueue.run(job);
          },
          {
            concurrency: AUDIT_LOG_WRITE_CONCURRENCY,
            drainDelay: 5,
          },
        );
      }
    } catch (err) {
      logger.error("App Init Failed:", { service: "workers" });
      logger.error(err, { service: "workers" });
      throw err;
    }
  },
};

export default WorkersFeatureSet;

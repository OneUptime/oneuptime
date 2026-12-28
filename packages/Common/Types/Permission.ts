// Have "Project" string in the permission to make sure this permission is by Project.
import PermissionScope from "./Database/AccessControl/PermissionScope";
import { JSONObject } from "./JSON";
import ObjectID from "./ObjectID";
import ProductKey from "./Product/ProductKey";

export enum PermissionGroup {
  Project = "Project",
  Incident = "Incident",
  Alert = "Alert",
  Monitor = "Monitor",
  SLO = "SLO",
  StatusPage = "Status Page",
  ScheduledMaintenance = "Scheduled Maintenance",
  OnCallDutyPolicy = "On-Call",
  Telemetry = "Telemetry",
  Workflow = "Workflow",
  Runbook = "Runbook",
  Form = "Form",
  // The AI rules of incidents and alerts (they were auto remediation rules).
  AutoRemediation = "AI Rules",
  Team = "Team",
  Billing = "Billing",
  ServiceCatalog = "Services",
  Settings = "Settings",
  AIAgent = "AI Agent",
  Probe = "Probe",
  NotificationLog = "Notification Log",
  AuditLog = "Audit Log",
  Security = "Security",
  // One product at a level: Cloud Admin, Network Viewer (#10289).
  ProductAccess = "Product Access",
}

/*
 * A permission's row in PermissionHelper's table (Types/PermissionHelper,
 * #12645). What the permission lets its holder do, in words, is in
 * Types/PermissionDescriptions: only the permission pickers, the role cards
 * and the docs show it, and every page loads this file with the models,
 * whose access control names permissions (#12424).
 */
export interface PermissionProps {
  permission: Permission;
  isAssignableToTenant: boolean;
  title: string;
  isAccessControlPermission: boolean;
  isRolePermission: boolean;
  group: PermissionGroup;
}

enum Permission {
  /*
   * Held by every user who is a member of the project, in addition to whatever
   * roles their teams grant. It is not something an administrator hands out to
   * make something work - AccessTokenService adds it to the tenant permission
   * set of anyone who has accepted an invitation to the project.
   *
   * Its purpose is the shared plumbing of the dashboard: saved table views,
   * labels, teams, member profiles. Those are not "settings" in the sense of a
   * capability somebody is trusted with; they are the furniture every page is
   * built out of, and a user scoped to a single domain (Monitor Viewer, say)
   * needs to read them or the page they *are* allowed to see cannot render.
   *
   * Only models that are shared in that sense may list it. Anything holding
   * data one role should be able to keep from another - billing, credentials,
   * a domain's own records - must not, because every principal in the project
   * has it. See ProjectSharedResources.test.ts, which enforces both halves.
   */
  ProjectUser = "ProjectUser",

  AuthenticatedRequest = "AuthenticatedRequest", // Authenticated request - could be API, User, MCP server or any other authenticated request.

  /*
   * WHAT A SESSION READS OF A PROJECT BEFORE IT SIGNS IN WITH THE SSO THE
   * PROJECT REQUIRES (#11653).
   *
   * Every caller's set in a project starts with it (UserPermissionUtil
   * .getDefaultUserTenantAccessPermission): each member, API key and step
   * of a workflow holds it. A session that has not signed in with the SSO
   * its project requires holds it alone. A request in that one project is
   * refused it outright (SsoAuthorizationException); a request across
   * projects answers that project with this permission and nothing else, not
   * even what every signed-in user holds
   * (UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission).
   *
   * So whatever lists it is read before that sign-in, and only what such a
   * session needs to be sent to sign in with SSO may: the project in the
   * project list - its id, name and slug - and its sign-in rules.
   * UnAuthorizedSsoUserReadsGuard holds every list that names it to that,
   * with the reason for each. Everything else a member reads is read through
   * Project User, which every member who may open the project holds, and
   * what an API key reads through Project API Key.
   */
  UnAuthorizedSsoUser = "UnAuthorizedSsoUser",

  /*
   * Held by every API key of a project, in that project, whatever
   * permissions the key was given (APIKeyAccessPermission): the API key's
   * counterpart of Project User. A key reads through it what every member
   * reads through Project User, where a list names both - the project's
   * settings, its SSO providers' names. SSO does not apply to a key, so it
   * reads them as it did when the SSO marker above opened them to every
   * caller. No team, custom role or key can be given it, and it never stands
   * on a read list without Project User (UnAuthorizedSsoUserReadsGuard).
   * Like the SSO marker it has no PermissionProps: no picker offers it, and
   * no refusal asks anyone to give it.
   */
  ProjectApiKey = "ProjectApiKey",

  // Owner of a Project
  ProjectOwner = "ProjectOwner",

  // Project Admin
  ProjectAdmin = "ProjectAdmin",

  ProjectMember = "ProjectMember", // member of a project

  // Role-based permissions (per-domain Admin / Member / Viewer tiers)
  IncidentAdmin = "IncidentAdmin",
  IncidentMember = "IncidentMember",
  IncidentViewer = "IncidentViewer",

  AlertAdmin = "AlertAdmin",
  AlertMember = "AlertMember",
  AlertViewer = "AlertViewer",

  MonitorAdmin = "MonitorAdmin",
  MonitorMember = "MonitorMember",
  MonitorViewer = "MonitorViewer",

  StatusPageAdmin = "StatusPageAdmin",
  StatusPageMember = "StatusPageMember",
  StatusPageViewer = "StatusPageViewer",

  OnCallAdmin = "OnCallAdmin",
  OnCallMember = "OnCallMember",
  OnCallViewer = "OnCallViewer",

  ScheduledMaintenanceAdmin = "ScheduledMaintenanceAdmin",
  ScheduledMaintenanceMember = "ScheduledMaintenanceMember",
  ScheduledMaintenanceViewer = "ScheduledMaintenanceViewer",

  TelemetryAdmin = "TelemetryAdmin",
  TelemetryMember = "TelemetryMember",
  TelemetryViewer = "TelemetryViewer",

  /*
   * SIEM data is its own domain, not a fourth telemetry signal. Security
   * events, the Sigma detection rules over them, the threat-intel feeds and
   * their indicators, and the SecOps connector credentials all read through
   * these three tiers and through nothing else that is handed out broadly -
   * not ProjectMember, not the project-wide Viewer, not the Telemetry tiers.
   *
   * That exclusion is the whole point of the family. A SIEM holds authentication
   * failures, privilege escalations and the analyst's own investigation trail;
   * "everyone who can open a dashboard can read it" is not an access policy an
   * organisation deploying one can accept. Whoever should see it is given a
   * Security tier deliberately, the same way BillingViewer is given
   * deliberately, and everybody else - including a Telemetry Admin with the run
   * of every log, metric and trace in the project - sees nothing.
   */
  SecurityAdmin = "SecurityAdmin",
  SecurityMember = "SecurityMember",
  SecurityViewer = "SecurityViewer",

  SettingsAdmin = "SettingsAdmin",
  SettingsMember = "SettingsMember",
  SettingsViewer = "SettingsViewer",

  BillingAdmin = "BillingAdmin",
  BillingMember = "BillingMember",
  BillingViewer = "BillingViewer",

  // Project-wide read-only role
  Viewer = "Viewer",

  WorkflowAdmin = "WorkflowAdmin",
  WorkflowMember = "WorkflowMember",
  WorkflowViewer = "WorkflowViewer",

  RunbookAdmin = "RunbookAdmin",
  RunbookMember = "RunbookMember",
  RunbookViewer = "RunbookViewer",

  /*
   * PRODUCT LEVELS (#10289): ONE PRODUCT, AT A LEVEL, AND NOTHING ELSE.
   *
   * Cloud Admin, Network Viewer, Host Member. Each does on its product's
   * own records what a project-wide role does on every record of the
   * project: a product's Viewer reads what Viewer reads, its Member does
   * what Project Member does and its Admin what Project Admin does - the
   * product's settings, connections and rules among them. Nowhere else:
   * not another product, nor the project's settings, teams, members, API
   * keys, SSO or billing, which are no product's records.
   *
   * No model names them. Types/Product/ProductLevels adds each to the lists
   * of its product's tables, wherever the role it follows is on them, as
   * the lists are read (Types/Database/AccessControl, AnalyticsBaseModel),
   * so every check - the API's, a custom route's, the Dashboard's - weighs
   * them as it weighs the role, and a product's table added later takes
   * its levels with it. Products with roles of their own (Monitors,
   * Incidents, Telemetry and the rest) have none here
   * (PRODUCTS_WITHOUT_LEVELS). Given to teams, custom roles and API keys
   * like any permission: labels, owned records and blocks narrow them.
   *
   * Stored by these names: never rename one.
   */
  SloAdmin = "SloAdmin",
  SloMember = "SloMember",
  SloViewer = "SloViewer",

  LlmObservabilityAdmin = "LlmObservabilityAdmin",
  LlmObservabilityViewer = "LlmObservabilityViewer",

  DataObservabilityAdmin = "DataObservabilityAdmin",
  DataObservabilityMember = "DataObservabilityMember",
  DataObservabilityViewer = "DataObservabilityViewer",

  CodeAdmin = "CodeAdmin",
  CodeMember = "CodeMember",
  CodeViewer = "CodeViewer",

  InventoryAdmin = "InventoryAdmin",
  InventoryViewer = "InventoryViewer",

  ServiceAdmin = "ServiceAdmin",
  ServiceMember = "ServiceMember",
  ServiceViewer = "ServiceViewer",

  DatabaseAdmin = "DatabaseAdmin",
  DatabaseMember = "DatabaseMember",
  DatabaseViewer = "DatabaseViewer",

  QueueAdmin = "QueueAdmin",
  QueueMember = "QueueMember",
  QueueViewer = "QueueViewer",

  RumAdmin = "RumAdmin",
  RumMember = "RumMember",
  RumViewer = "RumViewer",

  HostAdmin = "HostAdmin",
  HostMember = "HostMember",
  HostViewer = "HostViewer",

  KubernetesAdmin = "KubernetesAdmin",
  KubernetesMember = "KubernetesMember",
  KubernetesViewer = "KubernetesViewer",

  DockerAdmin = "DockerAdmin",
  DockerMember = "DockerMember",
  DockerViewer = "DockerViewer",

  DockerSwarmAdmin = "DockerSwarmAdmin",
  DockerSwarmMember = "DockerSwarmMember",
  DockerSwarmViewer = "DockerSwarmViewer",

  PodmanAdmin = "PodmanAdmin",
  PodmanMember = "PodmanMember",
  PodmanViewer = "PodmanViewer",

  ProxmoxAdmin = "ProxmoxAdmin",
  ProxmoxMember = "ProxmoxMember",
  ProxmoxViewer = "ProxmoxViewer",

  XcpNgAdmin = "XcpNgAdmin",
  XcpNgMember = "XcpNgMember",
  XcpNgViewer = "XcpNgViewer",

  OpenStackAdmin = "OpenStackAdmin",
  OpenStackMember = "OpenStackMember",
  OpenStackViewer = "OpenStackViewer",

  VMwareAdmin = "VMwareAdmin",
  VMwareMember = "VMwareMember",
  VMwareViewer = "VMwareViewer",

  CephAdmin = "CephAdmin",
  CephMember = "CephMember",
  CephViewer = "CephViewer",

  StorageArrayAdmin = "StorageArrayAdmin",
  StorageArrayMember = "StorageArrayMember",
  StorageArrayViewer = "StorageArrayViewer",

  NetworkAdmin = "NetworkAdmin",
  NetworkMember = "NetworkMember",
  NetworkViewer = "NetworkViewer",

  IoTAdmin = "IoTAdmin",
  IoTMember = "IoTMember",
  IoTViewer = "IoTViewer",

  CloudAdmin = "CloudAdmin",
  CloudMember = "CloudMember",
  CloudViewer = "CloudViewer",

  AppPlatformAdmin = "AppPlatformAdmin",
  AppPlatformMember = "AppPlatformMember",
  AppPlatformViewer = "AppPlatformViewer",

  ServerlessAdmin = "ServerlessAdmin",
  ServerlessMember = "ServerlessMember",
  ServerlessViewer = "ServerlessViewer",

  DashboardAdmin = "DashboardAdmin",
  DashboardMember = "DashboardMember",
  DashboardViewer = "DashboardViewer",

  FormAdmin = "FormAdmin",
  FormViewer = "FormViewer",

  User = "User", //registered user. Can or cannot belong to a project.

  CurrentUser = "CurrentUser", // Current logged in user.

  CustomerSupport = "CustomerSupport", // Customer Support for OneUptime.

  Public = "Public", // non-registered user. Everyone has this permission.

  // Billing Permissions (Owner Permission)
  CreateProjectApiKey = "CreateProjectApiKey",
  DeleteProjectApiKey = "DeleteProjectApiKey",
  ReadProjectApiKey = "ReadProjectApiKey",
  EditProjectApiKey = "EditProjectApiKey",
  EditProjectApiKeyPermissions = "EditProjectApiKeyPermissions",

  /*
   * MCP clients that sign in with OAuth (Settings -> MCP Server).
   *
   * AuthorizeMcpClient is unlike the others in this file: every member of a
   * project may connect an MCP client by signing in, so nobody has to be
   * granted it. It exists to be BLOCKED - a block row for it on a team stops
   * that team's members from authorizing clients for the project, and stops
   * the tokens they already issued. The other two let somebody other than the
   * member see, and revoke, what members have connected.
   */
  AuthorizeMcpClient = "AuthorizeMcpClient",
  ReadMcpClientAuthorization = "ReadMcpClientAuthorization",
  DeleteMcpClientAuthorization = "DeleteMcpClientAuthorization",

  CreateTelemetryIngestionKey = "CreateTelemetryIngestionKey",
  DeleteTelemetryIngestionKey = "DeleteTelemetryIngestionKey",
  ReadTelemetryIngestionKey = "ReadTelemetryIngestionKey",
  EditTelemetryIngestionKey = "EditTelemetryIngestionKey",

  // Dashboards

  CreateDashboard = "CreateDashboard",
  DeleteDashboard = "DeleteDashboard",
  ReadDashboard = "ReadDashboard",
  EditDashboard = "EditDashboard",

  // Data Sources (external systems dashboards can query)

  CreateDataSource = "CreateDataSource",
  DeleteDataSource = "DeleteDataSource",
  ReadDataSource = "ReadDataSource",
  EditDataSource = "EditDataSource",

  // Dashboard Domains
  CreateDashboardDomain = "CreateDashboardDomain",
  DeleteDashboardDomain = "DeleteDashboardDomain",
  EditDashboardDomain = "EditDashboardDomain",
  ReadDashboardDomain = "ReadDashboardDomain",

  /*
   * Dashboard Private Users and Single Sign-On: who signs in on the public
   * link of a dashboard that asks its visitors to sign in (#10250).
   */
  CreateDashboardPrivateUser = "CreateDashboardPrivateUser",
  DeleteDashboardPrivateUser = "DeleteDashboardPrivateUser",
  EditDashboardPrivateUser = "EditDashboardPrivateUser",
  ReadDashboardPrivateUser = "ReadDashboardPrivateUser",

  CreateDashboardSSO = "CreateDashboardSSO",
  DeleteDashboardSSO = "DeleteDashboardSSO",
  EditDashboardSSO = "EditDashboardSSO",
  ReadDashboardSSO = "ReadDashboardSSO",

  CreateDashboardOIDC = "CreateDashboardOIDC",
  DeleteDashboardOIDC = "DeleteDashboardOIDC",
  EditDashboardOIDC = "EditDashboardOIDC",
  ReadDashboardOIDC = "ReadDashboardOIDC",

  // Dashboard Playlists (dashboards shown one after another on a screen)
  CreateDashboardPlaylist = "CreateDashboardPlaylist",
  DeleteDashboardPlaylist = "DeleteDashboardPlaylist",
  EditDashboardPlaylist = "EditDashboardPlaylist",
  ReadDashboardPlaylist = "ReadDashboardPlaylist",

  // Logs
  CreateTelemetryServiceLog = "CreateTelemetryServiceLog",
  DeleteTelemetryServiceLog = "DeleteTelemetryServiceLog",
  EditTelemetryServiceLog = "EditTelemetryServiceLog",
  ReadTelemetryServiceLog = "ReadTelemetryServiceLog",

  // Security Events (SIEM signals stored in ClickHouse)
  CreateSecurityEvent = "CreateSecurityEvent",
  DeleteSecurityEvent = "DeleteSecurityEvent",
  EditSecurityEvent = "EditSecurityEvent",
  ReadSecurityEvent = "ReadSecurityEvent",

  // Detection Rules (Sigma detections-as-code over security events)
  CreateProjectDetectionRule = "CreateProjectDetectionRule",
  DeleteProjectDetectionRule = "DeleteProjectDetectionRule",
  EditProjectDetectionRule = "EditProjectDetectionRule",
  ReadProjectDetectionRule = "ReadProjectDetectionRule",

  // Threat Intel Feeds (STIX/TAXII indicator feeds over security events)
  CreateProjectThreatIntelFeed = "CreateProjectThreatIntelFeed",
  DeleteProjectThreatIntelFeed = "DeleteProjectThreatIntelFeed",
  EditProjectThreatIntelFeed = "EditProjectThreatIntelFeed",
  ReadProjectThreatIntelFeed = "ReadProjectThreatIntelFeed",

  // Security Cases (the SOC's queue: detections grouped into cases)
  CreateSecurityCase = "CreateSecurityCase",
  DeleteSecurityCase = "DeleteSecurityCase",
  EditSecurityCase = "EditSecurityCase",
  ReadSecurityCase = "ReadSecurityCase",

  // Security Case Notes (analyst notes on a case)
  CreateSecurityCaseNote = "CreateSecurityCaseNote",
  DeleteSecurityCaseNote = "DeleteSecurityCaseNote",
  EditSecurityCaseNote = "EditSecurityCaseNote",
  ReadSecurityCaseNote = "ReadSecurityCaseNote",

  // Security Case Feed (what happened on a case, written by OneUptime)
  ReadSecurityCaseFeed = "ReadSecurityCaseFeed",

  // Security Case Tasks (what has to be done on a case, and who does it)
  CreateSecurityCaseTask = "CreateSecurityCaseTask",
  DeleteSecurityCaseTask = "DeleteSecurityCaseTask",
  EditSecurityCaseTask = "EditSecurityCaseTask",
  ReadSecurityCaseTask = "ReadSecurityCaseTask",

  // Security Case Step Checks (what OneUptime found of a Response Plan step, written by OneUptime)
  ReadSecurityCaseStepCheck = "ReadSecurityCaseStepCheck",

  // Security Case Pull Requests (a person's own fix, linked to a case's Fix step, #10604)
  CreateSecurityCasePullRequest = "CreateSecurityCasePullRequest",
  DeleteSecurityCasePullRequest = "DeleteSecurityCasePullRequest",
  ReadSecurityCasePullRequest = "ReadSecurityCasePullRequest",

  // Security Case AI Actions (what OneUptime AI did, asked or left on a case it works, written by OneUptime)
  ReadSecurityCaseAiAction = "ReadSecurityCaseAiAction",

  // Security Case Evidence (files and links kept on a case)
  CreateSecurityCaseEvidence = "CreateSecurityCaseEvidence",
  DeleteSecurityCaseEvidence = "DeleteSecurityCaseEvidence",
  EditSecurityCaseEvidence = "EditSecurityCaseEvidence",
  ReadSecurityCaseEvidence = "ReadSecurityCaseEvidence",

  // Security Case Statuses (the statuses a project's cases move through)
  CreateSecurityCaseStatus = "CreateSecurityCaseStatus",
  DeleteSecurityCaseStatus = "DeleteSecurityCaseStatus",
  EditSecurityCaseStatus = "EditSecurityCaseStatus",
  ReadSecurityCaseStatus = "ReadSecurityCaseStatus",

  // Security Case Priorities (how urgent a project's cases are, ranked)
  CreateSecurityCasePriority = "CreateSecurityCasePriority",
  DeleteSecurityCasePriority = "DeleteSecurityCasePriority",
  EditSecurityCasePriority = "EditSecurityCasePriority",
  ReadSecurityCasePriority = "ReadSecurityCasePriority",

  // Security Case Note Templates (ready-made text for a case's notes)
  CreateSecurityCaseNoteTemplate = "CreateSecurityCaseNoteTemplate",
  DeleteSecurityCaseNoteTemplate = "DeleteSecurityCaseNoteTemplate",
  EditSecurityCaseNoteTemplate = "EditSecurityCaseNoteTemplate",
  ReadSecurityCaseNoteTemplate = "ReadSecurityCaseNoteTemplate",

  // Security Case Custom Fields (fields a project adds to its cases)
  CreateSecurityCaseCustomField = "CreateSecurityCaseCustomField",
  DeleteSecurityCaseCustomField = "DeleteSecurityCaseCustomField",
  EditSecurityCaseCustomField = "EditSecurityCaseCustomField",
  ReadSecurityCaseCustomField = "ReadSecurityCaseCustomField",

  // Security Detections (the signals a case is made of)
  DeleteSecurityDetection = "DeleteSecurityDetection",
  ReadSecurityDetection = "ReadSecurityDetection",

  // Security Playbooks (automated response to cases)
  CreateSecurityPlaybook = "CreateSecurityPlaybook",
  DeleteSecurityPlaybook = "DeleteSecurityPlaybook",
  EditSecurityPlaybook = "EditSecurityPlaybook",
  ReadSecurityPlaybook = "ReadSecurityPlaybook",

  // Security Playbook Runs (starting a playbook on a case, approving its steps)
  CreateSecurityPlaybookRun = "CreateSecurityPlaybookRun",
  EditSecurityPlaybookRun = "EditSecurityPlaybookRun",
  ReadSecurityPlaybookRun = "ReadSecurityPlaybookRun",

  // The Blocklist (the addresses the project blocks, and where each is enforced)
  CreateSecurityBlock = "CreateSecurityBlock",
  EditSecurityBlock = "EditSecurityBlock",
  ReadSecurityBlock = "ReadSecurityBlock",

  // Blocklist Feeds (the secret URLs firewalls and proxies read the blocklist from)
  CreateSecurityBlocklistFeed = "CreateSecurityBlocklistFeed",
  DeleteSecurityBlocklistFeed = "DeleteSecurityBlocklistFeed",
  EditSecurityBlocklistFeed = "EditSecurityBlocklistFeed",
  ReadSecurityBlocklistFeed = "ReadSecurityBlocklistFeed",

  // Erasure Requests (erasing one person from Security Events' user vault, #10908)
  CreateSecurityUserErasureRequest = "CreateSecurityUserErasureRequest",
  ReadSecurityUserErasureRequest = "ReadSecurityUserErasureRequest",

  // Data Stores: the buckets, databases, warehouses and telemetry Data Security watches
  CreateDataStore = "CreateDataStore",
  DeleteDataStore = "DeleteDataStore",
  EditDataStore = "EditDataStore",
  ReadDataStore = "ReadDataStore",

  // Data Store Findings: what was found in each store, with masked samples
  DeleteDataStoreFinding = "DeleteDataStoreFinding",
  EditDataStoreFinding = "EditDataStoreFinding",
  ReadDataStoreFinding = "ReadDataStoreFinding",

  // Data Store Access: who and what can reach each store
  DeleteDataStoreAccess = "DeleteDataStoreAccess",
  ReadDataStoreAccess = "ReadDataStoreAccess",

  // Data Security Identities: each identity that can reach the stores, and what it reaches
  ReadDataSecurityIdentity = "ReadDataSecurityIdentity",

  // Data Flows: where sensitive data goes, read from traces and scans
  DeleteDataSecurityFlow = "DeleteDataSecurityFlow",
  ReadDataSecurityFlow = "ReadDataSecurityFlow",

  // Data Security Issues: failing checks on stores, ranked by risk
  DeleteDataSecurityIssue = "DeleteDataSecurityIssue",
  EditDataSecurityIssue = "EditDataSecurityIssue",
  ReadDataSecurityIssue = "ReadDataSecurityIssue",

  // Data Security Issue Feed: what happened on an issue, written by OneUptime
  ReadDataSecurityIssueFeed = "ReadDataSecurityIssueFeed",

  // Data Security AI: what OneUptime AI proposes for an issue, and why it did or did not act
  ReadDataSecurityAiProposal = "ReadDataSecurityAiProposal",
  ReadDataSecurityAiDecision = "ReadDataSecurityAiDecision",

  // Data Security Scans: what each scan read and found
  DeleteDataSecurityScan = "DeleteDataSecurityScan",
  ReadDataSecurityScan = "ReadDataSecurityScan",

  // Custom Data Types: a project's own kinds of sensitive data
  CreateDataSecurityCustomDataType = "CreateDataSecurityCustomDataType",
  DeleteDataSecurityCustomDataType = "DeleteDataSecurityCustomDataType",
  EditDataSecurityCustomDataType = "EditDataSecurityCustomDataType",
  ReadDataSecurityCustomDataType = "ReadDataSecurityCustomDataType",

  // Data Security Check Settings: built-in checks turned off or re-rated
  CreateDataSecurityCheckSetting = "CreateDataSecurityCheckSetting",
  DeleteDataSecurityCheckSetting = "DeleteDataSecurityCheckSetting",
  EditDataSecurityCheckSetting = "EditDataSecurityCheckSetting",
  ReadDataSecurityCheckSetting = "ReadDataSecurityCheckSetting",

  // Residency Rules: the regions data may live in
  CreateDataSecurityResidencyRule = "CreateDataSecurityResidencyRule",
  DeleteDataSecurityResidencyRule = "DeleteDataSecurityResidencyRule",
  EditDataSecurityResidencyRule = "EditDataSecurityResidencyRule",
  ReadDataSecurityResidencyRule = "ReadDataSecurityResidencyRule",

  // Data Security Settings: what Data Security scans and how much it reads
  CreateDataSecuritySetting = "CreateDataSecuritySetting",
  DeleteDataSecuritySetting = "DeleteDataSecuritySetting",
  EditDataSecuritySetting = "EditDataSecuritySetting",
  ReadDataSecuritySetting = "ReadDataSecuritySetting",

  // Data Store User Owners
  CreateDataStoreOwnerUser = "CreateDataStoreOwnerUser",
  DeleteDataStoreOwnerUser = "DeleteDataStoreOwnerUser",
  EditDataStoreOwnerUser = "EditDataStoreOwnerUser",
  ReadDataStoreOwnerUser = "ReadDataStoreOwnerUser",

  // Data Store Team Owners
  CreateDataStoreOwnerTeam = "CreateDataStoreOwnerTeam",
  DeleteDataStoreOwnerTeam = "DeleteDataStoreOwnerTeam",
  EditDataStoreOwnerTeam = "EditDataStoreOwnerTeam",
  ReadDataStoreOwnerTeam = "ReadDataStoreOwnerTeam",

  // Data Store Owner Rules: owners assigned to matching stores
  CreateDataStoreOwnerRule = "CreateDataStoreOwnerRule",
  DeleteDataStoreOwnerRule = "DeleteDataStoreOwnerRule",
  EditDataStoreOwnerRule = "EditDataStoreOwnerRule",
  ReadDataStoreOwnerRule = "ReadDataStoreOwnerRule",

  // Data Store Label Rules: labels added to matching stores
  CreateDataStoreLabelRule = "CreateDataStoreLabelRule",
  DeleteDataStoreLabelRule = "DeleteDataStoreLabelRule",
  EditDataStoreLabelRule = "EditDataStoreLabelRule",
  ReadDataStoreLabelRule = "ReadDataStoreLabelRule",

  // Table User Owners
  CreateDataAssetOwnerUser = "CreateDataAssetOwnerUser",
  DeleteDataAssetOwnerUser = "DeleteDataAssetOwnerUser",
  EditDataAssetOwnerUser = "EditDataAssetOwnerUser",
  ReadDataAssetOwnerUser = "ReadDataAssetOwnerUser",

  // Table Team Owners
  CreateDataAssetOwnerTeam = "CreateDataAssetOwnerTeam",
  DeleteDataAssetOwnerTeam = "DeleteDataAssetOwnerTeam",
  EditDataAssetOwnerTeam = "EditDataAssetOwnerTeam",
  ReadDataAssetOwnerTeam = "ReadDataAssetOwnerTeam",

  // Pipeline User Owners
  CreateDataPipelineOwnerUser = "CreateDataPipelineOwnerUser",
  DeleteDataPipelineOwnerUser = "DeleteDataPipelineOwnerUser",
  EditDataPipelineOwnerUser = "EditDataPipelineOwnerUser",
  ReadDataPipelineOwnerUser = "ReadDataPipelineOwnerUser",

  // Pipeline Team Owners
  CreateDataPipelineOwnerTeam = "CreateDataPipelineOwnerTeam",
  DeleteDataPipelineOwnerTeam = "DeleteDataPipelineOwnerTeam",
  EditDataPipelineOwnerTeam = "EditDataPipelineOwnerTeam",
  ReadDataPipelineOwnerTeam = "ReadDataPipelineOwnerTeam",

  // Table Owner Rules: owners assigned to matching stores
  CreateDataAssetOwnerRule = "CreateDataAssetOwnerRule",
  DeleteDataAssetOwnerRule = "DeleteDataAssetOwnerRule",
  EditDataAssetOwnerRule = "EditDataAssetOwnerRule",
  ReadDataAssetOwnerRule = "ReadDataAssetOwnerRule",

  // Pipeline Owner Rules: owners assigned to matching pipelines (#9527)
  CreateDataPipelineOwnerRule = "CreateDataPipelineOwnerRule",
  DeleteDataPipelineOwnerRule = "DeleteDataPipelineOwnerRule",
  EditDataPipelineOwnerRule = "EditDataPipelineOwnerRule",
  ReadDataPipelineOwnerRule = "ReadDataPipelineOwnerRule",

  // Table Label Rules: labels added to matching stores
  CreateDataAssetLabelRule = "CreateDataAssetLabelRule",
  DeleteDataAssetLabelRule = "DeleteDataAssetLabelRule",
  EditDataAssetLabelRule = "EditDataAssetLabelRule",
  ReadDataAssetLabelRule = "ReadDataAssetLabelRule",

  // Data Store Feed: what happened to a store, written by OneUptime
  CreateDataStoreFeed = "CreateDataStoreFeed",
  ReadDataStoreFeed = "ReadDataStoreFeed",

  // Log Pipelines
  CreateProjectLogPipeline = "CreateProjectLogPipeline",
  DeleteProjectLogPipeline = "DeleteProjectLogPipeline",
  EditProjectLogPipeline = "EditProjectLogPipeline",
  ReadProjectLogPipeline = "ReadProjectLogPipeline",

  // Log Pipeline Processors
  CreateProjectLogPipelineProcessor = "CreateProjectLogPipelineProcessor",
  DeleteProjectLogPipelineProcessor = "DeleteProjectLogPipelineProcessor",
  EditProjectLogPipelineProcessor = "EditProjectLogPipelineProcessor",
  ReadProjectLogPipelineProcessor = "ReadProjectLogPipelineProcessor",

  // Log Drop Filters
  CreateProjectLogDropFilter = "CreateProjectLogDropFilter",
  DeleteProjectLogDropFilter = "DeleteProjectLogDropFilter",
  EditProjectLogDropFilter = "EditProjectLogDropFilter",
  ReadProjectLogDropFilter = "ReadProjectLogDropFilter",

  // Log Scrub Rules
  CreateProjectLogScrubRule = "CreateProjectLogScrubRule",
  DeleteProjectLogScrubRule = "DeleteProjectLogScrubRule",
  EditProjectLogScrubRule = "EditProjectLogScrubRule",
  ReadProjectLogScrubRule = "ReadProjectLogScrubRule",

  // Log Recording Rules (derived metrics from logs)
  CreateProjectLogRecordingRule = "CreateProjectLogRecordingRule",
  DeleteProjectLogRecordingRule = "DeleteProjectLogRecordingRule",
  EditProjectLogRecordingRule = "EditProjectLogRecordingRule",
  ReadProjectLogRecordingRule = "ReadProjectLogRecordingRule",

  // Metric Pipeline Rules
  CreateProjectMetricPipelineRule = "CreateProjectMetricPipelineRule",
  DeleteProjectMetricPipelineRule = "DeleteProjectMetricPipelineRule",
  EditProjectMetricPipelineRule = "EditProjectMetricPipelineRule",
  ReadProjectMetricPipelineRule = "ReadProjectMetricPipelineRule",

  CreateProjectLlmCostBudget = "CreateProjectLlmCostBudget",
  DeleteProjectLlmCostBudget = "DeleteProjectLlmCostBudget",
  EditProjectLlmCostBudget = "EditProjectLlmCostBudget",
  ReadProjectLlmCostBudget = "ReadProjectLlmCostBudget",

  CreateProjectLlmModelPrice = "CreateProjectLlmModelPrice",
  DeleteProjectLlmModelPrice = "DeleteProjectLlmModelPrice",
  EditProjectLlmModelPrice = "EditProjectLlmModelPrice",
  ReadProjectLlmModelPrice = "ReadProjectLlmModelPrice",

  // Metric Recording Rules (derived metrics)
  CreateProjectMetricRecordingRule = "CreateProjectMetricRecordingRule",
  DeleteProjectMetricRecordingRule = "DeleteProjectMetricRecordingRule",
  EditProjectMetricRecordingRule = "EditProjectMetricRecordingRule",
  ReadProjectMetricRecordingRule = "ReadProjectMetricRecordingRule",

  // Trace Pipelines
  CreateProjectTracePipeline = "CreateProjectTracePipeline",
  DeleteProjectTracePipeline = "DeleteProjectTracePipeline",
  EditProjectTracePipeline = "EditProjectTracePipeline",
  ReadProjectTracePipeline = "ReadProjectTracePipeline",

  // Trace Pipeline Processors
  CreateProjectTracePipelineProcessor = "CreateProjectTracePipelineProcessor",
  DeleteProjectTracePipelineProcessor = "DeleteProjectTracePipelineProcessor",
  EditProjectTracePipelineProcessor = "EditProjectTracePipelineProcessor",
  ReadProjectTracePipelineProcessor = "ReadProjectTracePipelineProcessor",

  // Trace Drop Filters
  CreateProjectTraceDropFilter = "CreateProjectTraceDropFilter",
  DeleteProjectTraceDropFilter = "DeleteProjectTraceDropFilter",
  EditProjectTraceDropFilter = "EditProjectTraceDropFilter",
  ReadProjectTraceDropFilter = "ReadProjectTraceDropFilter",

  // Trace Scrub Rules
  CreateProjectTraceScrubRule = "CreateProjectTraceScrubRule",
  DeleteProjectTraceScrubRule = "DeleteProjectTraceScrubRule",
  EditProjectTraceScrubRule = "EditProjectTraceScrubRule",
  ReadProjectTraceScrubRule = "ReadProjectTraceScrubRule",

  // Trace Recording Rules (derived metrics from spans)
  CreateProjectTraceRecordingRule = "CreateProjectTraceRecordingRule",
  DeleteProjectTraceRecordingRule = "DeleteProjectTraceRecordingRule",
  EditProjectTraceRecordingRule = "EditProjectTraceRecordingRule",
  ReadProjectTraceRecordingRule = "ReadProjectTraceRecordingRule",

  // Exceptions
  CreateTelemetryException = "CreateTelemetryException",
  DeleteTelemetryException = "DeleteTelemetryException",
  EditTelemetryException = "EditTelemetryException",
  ReadTelemetryException = "ReadTelemetryException",

  // Source Maps (unminify browser exception stack traces)
  CreateTelemetrySourceMap = "CreateTelemetrySourceMap",
  DeleteTelemetrySourceMap = "DeleteTelemetrySourceMap",
  EditTelemetrySourceMap = "EditTelemetrySourceMap",
  ReadTelemetrySourceMap = "ReadTelemetrySourceMap",

  // dSYMs (symbolicate an iOS app's crash and hang stacks)
  CreateTelemetryDsym = "CreateTelemetryDsym",
  DeleteTelemetryDsym = "DeleteTelemetryDsym",
  EditTelemetryDsym = "EditTelemetryDsym",
  ReadTelemetryDsym = "ReadTelemetryDsym",

  // Spans
  CreateTelemetryServiceTraces = "CreateTelemetryServiceTraces",
  DeleteTelemetryServiceTraces = "DeleteTelemetryServiceTraces",
  EditTelemetryServiceTraces = "EditTelemetryServiceTraces",
  ReadTelemetryServiceTraces = "ReadTelemetryServiceTraces",

  // Metrics
  CreateTelemetryServiceMetrics = "CreateTelemetryServiceMetrics",
  DeleteTelemetryServiceMetrics = "DeleteTelemetryServiceMetrics",
  EditTelemetryServiceMetrics = "EditTelemetryServiceMetrics",
  ReadTelemetryServiceMetrics = "ReadTelemetryServiceMetrics",

  // Profiles
  CreateTelemetryServiceProfiles = "CreateTelemetryServiceProfiles",
  DeleteTelemetryServiceProfiles = "DeleteTelemetryServiceProfiles",
  EditTelemetryServiceProfiles = "EditTelemetryServiceProfiles",
  ReadTelemetryServiceProfiles = "ReadTelemetryServiceProfiles",

  // Billing Permissions (Owner Permission)
  ManageProjectBilling = "ManageProjectBilling",

  // Billing Permissions (Owner Permission)
  CreateProjectTeam = "CreateProjectTeam",
  DeleteProjectTeam = "DeleteProjectTeam",
  ReadProjectTeam = "ReadProjectTeam",
  EditProjectTeam = "EditProjectTeam",
  InviteProjectTeamMembers = "InviteProjectTeamMembers",
  RemoveProjectTeamMembers = "RemoveProjectTeamMembers",
  EditProjectTeamPermissions = "EditProjectTeamPermissions",

  CreateProjectProbe = "CreateProjectProbe",
  DeleteProjectProbe = "DeleteProjectProbe",
  EditProjectProbe = "EditProjectProbe",
  ReadProjectProbe = "ReadProjectProbe",

  CreateProjectAIAgent = "CreateProjectAIAgent",
  DeleteProjectAIAgent = "DeleteProjectAIAgent",
  EditProjectAIAgent = "EditProjectAIAgent",
  ReadProjectAIAgent = "ReadProjectAIAgent",

  /*
   * The AIAgentTask model these were named for is removed (fix runs live
   * on AIRun, which is server-written only); the permissions remain
   * because they govern AIAgentTaskPullRequest — the record of pull
   * requests AI fix runs opened.
   */
  CreateProjectAIAgentTask = "CreateProjectAIAgentTask",
  DeleteProjectAIAgentTask = "DeleteProjectAIAgentTask",
  EditProjectAIAgentTask = "EditProjectAIAgentTask",
  ReadProjectAIAgentTask = "ReadProjectAIAgentTask",

  CreateProjectLlm = "CreateProjectLlm",
  DeleteProjectLlm = "DeleteProjectLlm",
  EditProjectLlm = "EditProjectLlm",
  ReadProjectLlm = "ReadProjectLlm",

  CreateTelemetryService = "CreateTelemetryService",
  DeleteTelemetryService = "DeleteTelemetryService",
  EditTelemetryService = "EditTelemetryService",
  ReadTelemetryService = "ReadTelemetryService",

  CreateMonitorGroupResource = "CreateMonitorGroupResource",
  DeleteMonitorGroupResource = "DeleteMonitorGroupResource",
  EditMonitorGroupResource = "EditMonitorGroupResource",
  ReadMonitorGroupResource = "ReadMonitorGroupResource",

  CreateMonitorCustomField = "CreateMonitorCustomField",
  DeleteMonitorCustomField = "DeleteMonitorCustomField",
  EditMonitorCustomField = "EditMonitorCustomField",
  ReadMonitorCustomField = "ReadMonitorCustomField",

  CreateTeamCustomField = "CreateTeamCustomField",
  DeleteTeamCustomField = "DeleteTeamCustomField",
  EditTeamCustomField = "EditTeamCustomField",
  ReadTeamCustomField = "ReadTeamCustomField",

  CreateOnCallDutyPolicyCustomField = "CreateOnCallDutyPolicyCustomField",
  DeleteOnCallDutyPolicyCustomField = "DeleteOnCallDutyPolicyCustomField",
  EditOnCallDutyPolicyCustomField = "EditOnCallDutyPolicyCustomField",
  ReadOnCallDutyPolicyCustomField = "ReadOnCallDutyPolicyCustomField",

  CreateOnCallDutyPolicyScheduleLayer = "CreateOnCallDutyPolicyScheduleLayer",
  DeleteOnCallDutyPolicyScheduleLayer = "DeleteOnCallDutyPolicyScheduleLayer",
  EditOnCallDutyPolicyScheduleLayer = "EditOnCallDutyPolicyScheduleLayer",
  ReadOnCallDutyPolicyScheduleLayer = "ReadOnCallDutyPolicyScheduleLayer",

  /*
   * Retired: the people in a layer of an on-call schedule have been added,
   * moved, taken out and read with the layer's own permissions (above)
   * since the layers were made, so nothing checks these four. They grant
   * nothing, are offered to no team, API key or custom role, and the
   * migration RemovePermissionsThatGrantNothing took them from every one
   * that held them. The values stay, so a stored or sent value still parses.
   */
  CreateOnCallDutyPolicyScheduleLayerUser = "CreateOnCallDutyPolicyScheduleLayerUser",
  DeleteOnCallDutyPolicyScheduleLayerUser = "DeleteOnCallDutyPolicyScheduleLayerUser",
  EditOnCallDutyPolicyScheduleLayerUser = "EditOnCallDutyPolicyScheduleLayerUser",
  ReadOnCallDutyPolicyScheduleLayerUser = "ReadOnCallDutyPolicyScheduleLayerUser",

  CreateScheduledMaintenanceCustomField = "CreateScheduledMaintenanceCustomField",
  DeleteScheduledMaintenanceCustomField = "DeleteScheduledMaintenanceCustomField",
  EditScheduledMaintenanceCustomField = "EditScheduledMaintenanceCustomField",
  ReadScheduledMaintenanceCustomField = "ReadScheduledMaintenanceCustomField",

  CreateMonitorProbe = "CreateMonitorProbe",
  DeleteMonitorProbe = "DeleteMonitorProbe",
  EditMonitorProbe = "EditMonitorProbe",
  ReadMonitorProbe = "ReadMonitorProbe",

  ReadSmsLog = "ReadSmsLog",
  ReadWhatsAppLog = "ReadWhatsAppLog",
  ReadTelegramLog = "ReadTelegramLog",
  ReadEmailLog = "ReadEmailLog",
  ReadCallLog = "ReadCallLog",
  ReadPushLog = "ReadPushLog",
  ReadWebhookLog = "ReadWebhookLog",
  ReadWorkspaceNotificationLog = "ReadWorkspaceNotificationLog",
  ReadLlmLog = "ReadLlmLog",

  ReadProjectSCIMLog = "ReadProjectSCIMLog",
  ReadStatusPageSCIMLog = "ReadStatusPageSCIMLog",

  CreateIncidentOwnerTeam = "CreateIncidentOwnerTeam",
  DeleteIncidentOwnerTeam = "DeleteIncidentOwnerTeam",
  EditIncidentOwnerTeam = "EditIncidentOwnerTeam",
  ReadIncidentOwnerTeam = "ReadIncidentOwnerTeam",

  CreateAlertOwnerTeam = "CreateAlertOwnerTeam",
  DeleteAlertOwnerTeam = "DeleteAlertOwnerTeam",
  EditAlertOwnerTeam = "EditAlertOwnerTeam",
  ReadAlertOwnerTeam = "ReadAlertOwnerTeam",

  CreateAlertOwnerUser = "CreateAlertOwnerUser",
  DeleteAlertOwnerUser = "DeleteAlertOwnerUser",
  EditAlertOwnerUser = "EditAlertOwnerUser",
  ReadAlertOwnerUser = "ReadAlertOwnerUser",

  CreateIncidentOwnerUser = "CreateIncidentOwnerUser",
  DeleteIncidentOwnerUser = "DeleteIncidentOwnerUser",
  EditIncidentOwnerUser = "EditIncidentOwnerUser",
  ReadIncidentOwnerUser = "ReadIncidentOwnerUser",

  CreateIncidentRole = "CreateIncidentRole",
  DeleteIncidentRole = "DeleteIncidentRole",
  EditIncidentRole = "EditIncidentRole",
  ReadIncidentRole = "ReadIncidentRole",

  CreateIncidentMember = "CreateIncidentMember",
  DeleteIncidentMember = "DeleteIncidentMember",
  EditIncidentMember = "EditIncidentMember",
  ReadIncidentMember = "ReadIncidentMember",

  CreateIncidentEpisodeRoleMember = "CreateIncidentEpisodeRoleMember",
  DeleteIncidentEpisodeRoleMember = "DeleteIncidentEpisodeRoleMember",
  EditIncidentEpisodeRoleMember = "EditIncidentEpisodeRoleMember",
  ReadIncidentEpisodeRoleMember = "ReadIncidentEpisodeRoleMember",

  CreateIncidentTemplate = "CreateIncidentTemplate",
  DeleteIncidentTemplate = "DeleteIncidentTemplate",
  EditIncidentTemplate = "EditIncidentTemplate",
  ReadIncidentTemplate = "ReadIncidentTemplate",

  CreateIncidentNoteTemplate = "CreateIncidentNoteTemplate",
  DeleteIncidentNoteTemplate = "DeleteIncidentNoteTemplate",
  EditIncidentNoteTemplate = "EditIncidentNoteTemplate",
  ReadIncidentNoteTemplate = "ReadIncidentNoteTemplate",

  CreateAlertNoteTemplate = "CreateAlertNoteTemplate",
  DeleteAlertNoteTemplate = "DeleteAlertNoteTemplate",
  EditAlertNoteTemplate = "EditAlertNoteTemplate",
  ReadAlertNoteTemplate = "ReadAlertNoteTemplate",

  CreateScheduledMaintenanceNoteTemplate = "CreateScheduledMaintenanceNoteTemplate",
  DeleteScheduledMaintenanceNoteTemplate = "DeleteScheduledMaintenanceNoteTemplate",
  EditScheduledMaintenanceNoteTemplate = "EditScheduledMaintenanceNoteTemplate",
  ReadScheduledMaintenanceNoteTemplate = "ReadScheduledMaintenanceNoteTemplate",

  CreateIncidentTemplateOwnerTeam = "CreateIncidentTemplateOwnerTeam",
  DeleteIncidentTemplateOwnerTeam = "DeleteIncidentTemplateOwnerTeam",
  EditIncidentTemplateOwnerTeam = "EditIncidentTemplateOwnerTeam",
  ReadIncidentTemplateOwnerTeam = "ReadIncidentTemplateOwnerTeam",

  CreateIncidentTemplateOwnerUser = "CreateIncidentTemplateOwner",
  DeleteIncidentTemplateOwnerUser = "DeleteIncidentTemplateOwnerUser",
  EditIncidentTemplateOwnerUser = "EditIncidentTemplateOwnerUser",
  ReadIncidentTemplateOwnerUser = "ReadIncidentTemplateOwnerUser",

  CreateScheduledMaintenanceOwnerTeam = "CreateScheduledMaintenanceOwnerTeam",
  DeleteScheduledMaintenanceOwnerTeam = "DeleteScheduledMaintenanceOwnerTeam",
  EditScheduledMaintenanceOwnerTeam = "EditScheduledMaintenanceOwnerTeam",
  ReadScheduledMaintenanceOwnerTeam = "ReadScheduledMaintenanceOwnerTeam",

  CreateScheduledMaintenanceOwnerUser = "CreateScheduledMaintenanceOwnerUser",
  DeleteScheduledMaintenanceOwnerUser = "DeleteScheduledMaintenanceOwnerUser",
  EditScheduledMaintenanceOwnerUser = "EditScheduledMaintenanceOwnerUser",
  ReadScheduledMaintenanceOwnerUser = "ReadScheduledMaintenanceOwnerUser",

  /*
   * The two Create members below shipped with the value of their non-template
   * counterparts (2024-09-09, "Add new migration for ScheduledMaintenanceTemplate"),
   * so `CreateScheduledMaintenanceTemplateOwnerUser === CreateScheduledMaintenanceOwnerUser`
   * at runtime and the two capabilities were one permission wearing two names.
   * Granting either conferred create on BOTH the template owner table and the
   * real scheduled-maintenance owner table — and since owner rows drive the
   * Owned permission scope, that widened access to events the holder did not
   * own. Their Delete/Edit/Read siblings were always correct; only Create was
   * mis-keyed. AddScheduledMaintenanceTemplateOwnerPermissions backfills the
   * stored grants so no install loses access when these values changed.
   */
  CreateScheduledMaintenanceTemplateOwnerUser = "CreateScheduledMaintenanceTemplateOwnerUser",
  DeleteScheduledMaintenanceTemplateOwnerUser = "DeleteScheduledMaintenanceTemplateOwnerUser",
  EditScheduledMaintenanceTemplateOwnerUser = "EditScheduledMaintenanceTemplateOwnerUser",
  ReadScheduledMaintenanceTemplateOwnerUser = "ReadScheduledMaintenanceTemplateOwnerUser",

  CreateScheduledMaintenanceTemplateOwnerTeam = "CreateScheduledMaintenanceTemplateOwnerTeam",
  DeleteScheduledMaintenanceTemplateOwnerTeam = "DeleteScheduledMaintenanceTemplateOwnerTeam",
  EditScheduledMaintenanceTemplateOwnerTeam = "EditScheduledMaintenanceTemplateOwnerTeam",
  ReadScheduledMaintenanceTemplateOwnerTeam = "ReadScheduledMaintenanceTemplateOwnerTeam",

  // Scheduled Maintenance Owner Rule Permissions
  CreateScheduledMaintenanceOwnerRule = "CreateScheduledMaintenanceOwnerRule",
  DeleteScheduledMaintenanceOwnerRule = "DeleteScheduledMaintenanceOwnerRule",
  EditScheduledMaintenanceOwnerRule = "EditScheduledMaintenanceOwnerRule",
  ReadScheduledMaintenanceOwnerRule = "ReadScheduledMaintenanceOwnerRule",

  // Scheduled Maintenance Label Rule Permissions
  CreateScheduledMaintenanceLabelRule = "CreateScheduledMaintenanceLabelRule",
  DeleteScheduledMaintenanceLabelRule = "DeleteScheduledMaintenanceLabelRule",
  EditScheduledMaintenanceLabelRule = "EditScheduledMaintenanceLabelRule",
  ReadScheduledMaintenanceLabelRule = "ReadScheduledMaintenanceLabelRule",

  // Scheduled Maintenance Reminder Rule Permissions
  CreateScheduledMaintenanceReminderRule = "CreateScheduledMaintenanceReminderRule",
  DeleteScheduledMaintenanceReminderRule = "DeleteScheduledMaintenanceReminderRule",
  EditScheduledMaintenanceReminderRule = "EditScheduledMaintenanceReminderRule",
  ReadScheduledMaintenanceReminderRule = "ReadScheduledMaintenanceReminderRule",

  CreateStatusPageOwnerTeam = "CreateStatusPageOwnerTeam",
  DeleteStatusPageOwnerTeam = "DeleteStatusPageOwnerTeam",
  EditStatusPageOwnerTeam = "EditStatusPageOwnerTeam",
  ReadStatusPageOwnerTeam = "ReadStatusPageOwnerTeam",

  CreateStatusPageOwnerUser = "CreateStatusPageOwner",
  DeleteStatusPageOwnerUser = "DeleteStatusPageOwnerUser",
  EditStatusPageOwnerUser = "EditStatusPageOwnerUser",
  ReadStatusPageOwnerUser = "ReadStatusPageOwnerUser",

  CreateServiceOwnerTeam = "CreateServiceOwnerTeam",
  DeleteServiceOwnerTeam = "DeleteServiceOwnerTeam",
  EditServiceOwnerTeam = "EditServiceOwnerTeam",
  ReadServiceOwnerTeam = "ReadServiceOwnerTeam",

  CreateServiceOwnerUser = "CreateServiceOwnerUser",
  DeleteServiceOwnerUser = "DeleteServiceOwnerUser",
  EditServiceOwnerUser = "EditServiceOwnerUser",
  ReadServiceOwnerUser = "ReadServiceOwnerUser",

  CreateMonitorOwnerTeam = "CreateMonitorOwnerTeam",
  DeleteMonitorOwnerTeam = "DeleteMonitorOwnerTeam",
  EditMonitorOwnerTeam = "EditMonitorOwnerTeam",
  ReadMonitorOwnerTeam = "ReadMonitorOwnerTeam",

  CreateMonitorOwnerUser = "CreateMonitorOwner",
  DeleteMonitorOwnerUser = "DeleteMonitorOwnerUser",
  EditMonitorOwnerUser = "EditMonitorOwnerUser",
  ReadMonitorOwnerUser = "ReadMonitorOwnerUser",

  // Monitor Owner Rule Permissions
  CreateMonitorOwnerRule = "CreateMonitorOwnerRule",
  DeleteMonitorOwnerRule = "DeleteMonitorOwnerRule",
  EditMonitorOwnerRule = "EditMonitorOwnerRule",
  ReadMonitorOwnerRule = "ReadMonitorOwnerRule",

  // Monitor Label Rule Permissions
  CreateMonitorLabelRule = "CreateMonitorLabelRule",
  DeleteMonitorLabelRule = "DeleteMonitorLabelRule",
  EditMonitorLabelRule = "EditMonitorLabelRule",
  ReadMonitorLabelRule = "ReadMonitorLabelRule",

  // Status Page Owner Rule Permissions
  CreateStatusPageOwnerRule = "CreateStatusPageOwnerRule",
  DeleteStatusPageOwnerRule = "DeleteStatusPageOwnerRule",
  EditStatusPageOwnerRule = "EditStatusPageOwnerRule",
  ReadStatusPageOwnerRule = "ReadStatusPageOwnerRule",

  // Status Page Label Rule Permissions
  CreateStatusPageLabelRule = "CreateStatusPageLabelRule",
  DeleteStatusPageLabelRule = "DeleteStatusPageLabelRule",
  EditStatusPageLabelRule = "EditStatusPageLabelRule",
  ReadStatusPageLabelRule = "ReadStatusPageLabelRule",

  // Status Page Monitor Rule Permissions
  CreateStatusPageMonitorRule = "CreateStatusPageMonitorRule",
  DeleteStatusPageMonitorRule = "DeleteStatusPageMonitorRule",
  EditStatusPageMonitorRule = "EditStatusPageMonitorRule",
  ReadStatusPageMonitorRule = "ReadStatusPageMonitorRule",

  // Status Page Monitor Group Rule Permissions
  CreateStatusPageMonitorGroupRule = "CreateStatusPageMonitorGroupRule",
  DeleteStatusPageMonitorGroupRule = "DeleteStatusPageMonitorGroupRule",
  EditStatusPageMonitorGroupRule = "EditStatusPageMonitorGroupRule",
  ReadStatusPageMonitorGroupRule = "ReadStatusPageMonitorGroupRule",

  // Host Owner Rule Permissions
  CreateHostOwnerRule = "CreateHostOwnerRule",
  DeleteHostOwnerRule = "DeleteHostOwnerRule",
  EditHostOwnerRule = "EditHostOwnerRule",
  ReadHostOwnerRule = "ReadHostOwnerRule",

  // Host Label Rule Permissions
  CreateHostLabelRule = "CreateHostLabelRule",
  DeleteHostLabelRule = "DeleteHostLabelRule",
  EditHostLabelRule = "EditHostLabelRule",
  ReadHostLabelRule = "ReadHostLabelRule",

  // Service Owner Rule Permissions
  CreateServiceOwnerRule = "CreateServiceOwnerRule",
  DeleteServiceOwnerRule = "DeleteServiceOwnerRule",
  EditServiceOwnerRule = "EditServiceOwnerRule",
  ReadServiceOwnerRule = "ReadServiceOwnerRule",

  // Service Label Rule Permissions
  CreateServiceLabelRule = "CreateServiceLabelRule",
  DeleteServiceLabelRule = "DeleteServiceLabelRule",
  EditServiceLabelRule = "EditServiceLabelRule",
  ReadServiceLabelRule = "ReadServiceLabelRule",

  // Docker Host Owner Rule Permissions
  CreateDockerHostOwnerRule = "CreateDockerHostOwnerRule",
  DeleteDockerHostOwnerRule = "DeleteDockerHostOwnerRule",
  EditDockerHostOwnerRule = "EditDockerHostOwnerRule",
  ReadDockerHostOwnerRule = "ReadDockerHostOwnerRule",

  CreateNetworkDeviceOwnerRule = "CreateNetworkDeviceOwnerRule",
  DeleteNetworkDeviceOwnerRule = "DeleteNetworkDeviceOwnerRule",
  EditNetworkDeviceOwnerRule = "EditNetworkDeviceOwnerRule",
  ReadNetworkDeviceOwnerRule = "ReadNetworkDeviceOwnerRule",

  // Podman Host Owner Rule Permissions
  CreatePodmanHostOwnerRule = "CreatePodmanHostOwnerRule",
  DeletePodmanHostOwnerRule = "DeletePodmanHostOwnerRule",
  EditPodmanHostOwnerRule = "EditPodmanHostOwnerRule",
  ReadPodmanHostOwnerRule = "ReadPodmanHostOwnerRule",

  // Docker Host Label Rule Permissions
  CreateDockerHostLabelRule = "CreateDockerHostLabelRule",
  DeleteDockerHostLabelRule = "DeleteDockerHostLabelRule",
  EditDockerHostLabelRule = "EditDockerHostLabelRule",
  ReadDockerHostLabelRule = "ReadDockerHostLabelRule",

  CreateNetworkDeviceLabelRule = "CreateNetworkDeviceLabelRule",
  DeleteNetworkDeviceLabelRule = "DeleteNetworkDeviceLabelRule",
  EditNetworkDeviceLabelRule = "EditNetworkDeviceLabelRule",
  ReadNetworkDeviceLabelRule = "ReadNetworkDeviceLabelRule",

  CreateNetworkDeviceAutoImportRule = "CreateNetworkDeviceAutoImportRule",
  DeleteNetworkDeviceAutoImportRule = "DeleteNetworkDeviceAutoImportRule",
  EditNetworkDeviceAutoImportRule = "EditNetworkDeviceAutoImportRule",
  ReadNetworkDeviceAutoImportRule = "ReadNetworkDeviceAutoImportRule",

  CreateNetworkDeviceOidTemplate = "CreateNetworkDeviceOidTemplate",
  DeleteNetworkDeviceOidTemplate = "DeleteNetworkDeviceOidTemplate",
  EditNetworkDeviceOidTemplate = "EditNetworkDeviceOidTemplate",
  ReadNetworkDeviceOidTemplate = "ReadNetworkDeviceOidTemplate",

  // Podman Host Label Rule Permissions
  CreatePodmanHostLabelRule = "CreatePodmanHostLabelRule",
  DeletePodmanHostLabelRule = "DeletePodmanHostLabelRule",
  EditPodmanHostLabelRule = "EditPodmanHostLabelRule",
  ReadPodmanHostLabelRule = "ReadPodmanHostLabelRule",

  // Kubernetes Cluster Owner Rule Permissions
  CreateKubernetesClusterOwnerRule = "CreateKubernetesClusterOwnerRule",
  DeleteKubernetesClusterOwnerRule = "DeleteKubernetesClusterOwnerRule",
  EditKubernetesClusterOwnerRule = "EditKubernetesClusterOwnerRule",
  ReadKubernetesClusterOwnerRule = "ReadKubernetesClusterOwnerRule",

  // Kubernetes Cluster Label Rule Permissions
  CreateKubernetesClusterLabelRule = "CreateKubernetesClusterLabelRule",
  DeleteKubernetesClusterLabelRule = "DeleteKubernetesClusterLabelRule",
  EditKubernetesClusterLabelRule = "EditKubernetesClusterLabelRule",
  ReadKubernetesClusterLabelRule = "ReadKubernetesClusterLabelRule",

  /*
   * Proxmox Cluster Owner Rule Permissions
   * Docker Swarm Cluster Owner Rule Permissions
   */
  CreateProxmoxClusterOwnerRule = "CreateProxmoxClusterOwnerRule",
  CreateXcpNgPoolOwnerRule = "CreateXcpNgPoolOwnerRule",
  CreateOpenStackCloudOwnerRule = "CreateOpenStackCloudOwnerRule",
  CreateDockerSwarmClusterOwnerRule = "CreateDockerSwarmClusterOwnerRule",
  DeleteProxmoxClusterOwnerRule = "DeleteProxmoxClusterOwnerRule",
  DeleteXcpNgPoolOwnerRule = "DeleteXcpNgPoolOwnerRule",
  DeleteOpenStackCloudOwnerRule = "DeleteOpenStackCloudOwnerRule",
  DeleteDockerSwarmClusterOwnerRule = "DeleteDockerSwarmClusterOwnerRule",
  EditProxmoxClusterOwnerRule = "EditProxmoxClusterOwnerRule",
  EditXcpNgPoolOwnerRule = "EditXcpNgPoolOwnerRule",
  EditOpenStackCloudOwnerRule = "EditOpenStackCloudOwnerRule",
  EditDockerSwarmClusterOwnerRule = "EditDockerSwarmClusterOwnerRule",
  ReadProxmoxClusterOwnerRule = "ReadProxmoxClusterOwnerRule",
  ReadXcpNgPoolOwnerRule = "ReadXcpNgPoolOwnerRule",
  ReadOpenStackCloudOwnerRule = "ReadOpenStackCloudOwnerRule",
  ReadDockerSwarmClusterOwnerRule = "ReadDockerSwarmClusterOwnerRule",

  // IoT Fleet Owner Rule Permissions
  CreateIoTFleetOwnerRule = "CreateIoTFleetOwnerRule",
  DeleteIoTFleetOwnerRule = "DeleteIoTFleetOwnerRule",
  EditIoTFleetOwnerRule = "EditIoTFleetOwnerRule",
  ReadIoTFleetOwnerRule = "ReadIoTFleetOwnerRule",

  /*
   * Proxmox Cluster Label Rule Permissions
   * Docker Swarm Cluster Label Rule Permissions
   */
  CreateProxmoxClusterLabelRule = "CreateProxmoxClusterLabelRule",
  CreateXcpNgPoolLabelRule = "CreateXcpNgPoolLabelRule",
  CreateOpenStackCloudLabelRule = "CreateOpenStackCloudLabelRule",
  CreateDockerSwarmClusterLabelRule = "CreateDockerSwarmClusterLabelRule",
  DeleteProxmoxClusterLabelRule = "DeleteProxmoxClusterLabelRule",
  DeleteXcpNgPoolLabelRule = "DeleteXcpNgPoolLabelRule",
  DeleteOpenStackCloudLabelRule = "DeleteOpenStackCloudLabelRule",
  DeleteDockerSwarmClusterLabelRule = "DeleteDockerSwarmClusterLabelRule",
  EditProxmoxClusterLabelRule = "EditProxmoxClusterLabelRule",
  EditXcpNgPoolLabelRule = "EditXcpNgPoolLabelRule",
  EditOpenStackCloudLabelRule = "EditOpenStackCloudLabelRule",
  EditDockerSwarmClusterLabelRule = "EditDockerSwarmClusterLabelRule",
  ReadProxmoxClusterLabelRule = "ReadProxmoxClusterLabelRule",
  ReadXcpNgPoolLabelRule = "ReadXcpNgPoolLabelRule",
  ReadOpenStackCloudLabelRule = "ReadOpenStackCloudLabelRule",
  ReadDockerSwarmClusterLabelRule = "ReadDockerSwarmClusterLabelRule",

  // IoT Fleet Label Rule Permissions
  CreateIoTFleetLabelRule = "CreateIoTFleetLabelRule",
  DeleteIoTFleetLabelRule = "DeleteIoTFleetLabelRule",
  EditIoTFleetLabelRule = "EditIoTFleetLabelRule",
  ReadIoTFleetLabelRule = "ReadIoTFleetLabelRule",

  // Ceph Cluster Owner Rule Permissions
  CreateCephClusterOwnerRule = "CreateCephClusterOwnerRule",
  DeleteCephClusterOwnerRule = "DeleteCephClusterOwnerRule",
  EditCephClusterOwnerRule = "EditCephClusterOwnerRule",
  ReadCephClusterOwnerRule = "ReadCephClusterOwnerRule",
  // Storage Array Owner Rule Permissions
  CreateStorageArrayOwnerRule = "CreateStorageArrayOwnerRule",
  DeleteStorageArrayOwnerRule = "DeleteStorageArrayOwnerRule",
  EditStorageArrayOwnerRule = "EditStorageArrayOwnerRule",
  ReadStorageArrayOwnerRule = "ReadStorageArrayOwnerRule",

  // vCenter (VMware) Owner Rule Permissions
  CreateVMwareVCenterOwnerRule = "CreateVMwareVCenterOwnerRule",
  DeleteVMwareVCenterOwnerRule = "DeleteVMwareVCenterOwnerRule",
  EditVMwareVCenterOwnerRule = "EditVMwareVCenterOwnerRule",
  ReadVMwareVCenterOwnerRule = "ReadVMwareVCenterOwnerRule",

  // Database Owner Rule Permissions
  CreateDatabaseServerOwnerRule = "CreateDatabaseServerOwnerRule",
  DeleteDatabaseServerOwnerRule = "DeleteDatabaseServerOwnerRule",
  EditDatabaseServerOwnerRule = "EditDatabaseServerOwnerRule",
  ReadDatabaseServerOwnerRule = "ReadDatabaseServerOwnerRule",

  // Ceph Cluster Label Rule Permissions
  CreateCephClusterLabelRule = "CreateCephClusterLabelRule",
  DeleteCephClusterLabelRule = "DeleteCephClusterLabelRule",
  EditCephClusterLabelRule = "EditCephClusterLabelRule",
  ReadCephClusterLabelRule = "ReadCephClusterLabelRule",
  // Storage Array Label Rule Permissions
  CreateStorageArrayLabelRule = "CreateStorageArrayLabelRule",
  DeleteStorageArrayLabelRule = "DeleteStorageArrayLabelRule",
  EditStorageArrayLabelRule = "EditStorageArrayLabelRule",
  ReadStorageArrayLabelRule = "ReadStorageArrayLabelRule",

  // vCenter (VMware) Label Rule Permissions
  CreateVMwareVCenterLabelRule = "CreateVMwareVCenterLabelRule",
  DeleteVMwareVCenterLabelRule = "DeleteVMwareVCenterLabelRule",
  EditVMwareVCenterLabelRule = "EditVMwareVCenterLabelRule",
  ReadVMwareVCenterLabelRule = "ReadVMwareVCenterLabelRule",

  // Database Label Rule Permissions
  CreateDatabaseServerLabelRule = "CreateDatabaseServerLabelRule",
  DeleteDatabaseServerLabelRule = "DeleteDatabaseServerLabelRule",
  EditDatabaseServerLabelRule = "EditDatabaseServerLabelRule",
  ReadDatabaseServerLabelRule = "ReadDatabaseServerLabelRule",

  // Runbook Owner Rule Permissions
  CreateRunbookOwnerRule = "CreateRunbookOwnerRule",
  DeleteRunbookOwnerRule = "DeleteRunbookOwnerRule",
  EditRunbookOwnerRule = "EditRunbookOwnerRule",
  ReadRunbookOwnerRule = "ReadRunbookOwnerRule",

  // Runbook Label Rule Permissions
  CreateRunbookLabelRule = "CreateRunbookLabelRule",
  DeleteRunbookLabelRule = "DeleteRunbookLabelRule",
  EditRunbookLabelRule = "EditRunbookLabelRule",
  ReadRunbookLabelRule = "ReadRunbookLabelRule",

  // Dashboard Owner Permissions
  CreateDashboardOwnerTeam = "CreateDashboardOwnerTeam",
  DeleteDashboardOwnerTeam = "DeleteDashboardOwnerTeam",
  EditDashboardOwnerTeam = "EditDashboardOwnerTeam",
  ReadDashboardOwnerTeam = "ReadDashboardOwnerTeam",

  CreateDashboardOwnerUser = "CreateDashboardOwnerUser",
  DeleteDashboardOwnerUser = "DeleteDashboardOwnerUser",
  EditDashboardOwnerUser = "EditDashboardOwnerUser",
  ReadDashboardOwnerUser = "ReadDashboardOwnerUser",

  // Dashboard Owner Rule Permissions
  CreateDashboardOwnerRule = "CreateDashboardOwnerRule",
  DeleteDashboardOwnerRule = "DeleteDashboardOwnerRule",
  EditDashboardOwnerRule = "EditDashboardOwnerRule",
  ReadDashboardOwnerRule = "ReadDashboardOwnerRule",

  // Dashboard Label Rule Permissions
  CreateDashboardLabelRule = "CreateDashboardLabelRule",
  DeleteDashboardLabelRule = "DeleteDashboardLabelRule",
  EditDashboardLabelRule = "EditDashboardLabelRule",
  ReadDashboardLabelRule = "ReadDashboardLabelRule",

  // Workflow Owner Permissions
  CreateWorkflowOwnerTeam = "CreateWorkflowOwnerTeam",
  DeleteWorkflowOwnerTeam = "DeleteWorkflowOwnerTeam",
  EditWorkflowOwnerTeam = "EditWorkflowOwnerTeam",
  ReadWorkflowOwnerTeam = "ReadWorkflowOwnerTeam",

  CreateWorkflowOwnerUser = "CreateWorkflowOwnerUser",
  DeleteWorkflowOwnerUser = "DeleteWorkflowOwnerUser",
  EditWorkflowOwnerUser = "EditWorkflowOwnerUser",
  ReadWorkflowOwnerUser = "ReadWorkflowOwnerUser",

  // Workflow Owner Rule Permissions
  CreateWorkflowOwnerRule = "CreateWorkflowOwnerRule",
  DeleteWorkflowOwnerRule = "DeleteWorkflowOwnerRule",
  EditWorkflowOwnerRule = "EditWorkflowOwnerRule",
  ReadWorkflowOwnerRule = "ReadWorkflowOwnerRule",

  // Workflow Label Rule Permissions
  CreateWorkflowLabelRule = "CreateWorkflowLabelRule",
  DeleteWorkflowLabelRule = "DeleteWorkflowLabelRule",
  EditWorkflowLabelRule = "EditWorkflowLabelRule",
  ReadWorkflowLabelRule = "ReadWorkflowLabelRule",

  CreateOnCallDutyPolicyOwnerTeam = "CreateOnCallDutyPolicyOwnerTeam",
  DeleteOnCallDutyPolicyOwnerTeam = "DeleteOnCallDutyPolicyOwnerTeam",
  EditOnCallDutyPolicyOwnerTeam = "EditOnCallDutyPolicyOwnerTeam",
  ReadOnCallDutyPolicyOwnerTeam = "ReadOnCallDutyPolicyOwnerTeam",

  CreateOnCallDutyPolicyOwnerUser = "CreateOnCallDutyPolicyOwner",
  DeleteOnCallDutyPolicyOwnerUser = "DeleteOnCallDutyPolicyOwnerUser",
  EditOnCallDutyPolicyOwnerUser = "EditOnCallDutyPolicyOwnerUser",
  ReadOnCallDutyPolicyOwnerUser = "ReadOnCallDutyPolicyOwnerUser",

  CreateOnCallDutyPolicyScheduleOwnerTeam = "CreateOnCallDutyPolicyScheduleOwnerTeam",
  DeleteOnCallDutyPolicyScheduleOwnerTeam = "DeleteOnCallDutyPolicyScheduleOwnerTeam",
  EditOnCallDutyPolicyScheduleOwnerTeam = "EditOnCallDutyPolicyScheduleOwnerTeam",
  ReadOnCallDutyPolicyScheduleOwnerTeam = "ReadOnCallDutyPolicyScheduleOwnerTeam",

  CreateOnCallDutyPolicyScheduleOwnerUser = "CreateOnCallDutyPolicyScheduleOwnerUser",
  DeleteOnCallDutyPolicyScheduleOwnerUser = "DeleteOnCallDutyPolicyScheduleOwnerUser",
  EditOnCallDutyPolicyScheduleOwnerUser = "EditOnCallDutyPolicyScheduleOwnerUser",
  ReadOnCallDutyPolicyScheduleOwnerUser = "ReadOnCallDutyPolicyScheduleOwnerUser",

  CreateMonitorGroupOwnerTeam = "CreateMonitorGroupOwnerTeam",
  DeleteMonitorGroupOwnerTeam = "DeleteMonitorGroupOwnerTeam",
  EditMonitorGroupOwnerTeam = "EditMonitorGroupOwnerTeam",
  ReadMonitorGroupOwnerTeam = "ReadMonitorGroupOwnerTeam",

  CreateMonitorGroupOwnerUser = "CreateMonitorGroupOwner",
  DeleteMonitorGroupOwnerUser = "DeleteMonitorGroupOwnerUser",
  EditMonitorGroupOwnerUser = "EditMonitorGroupOwnerUser",
  ReadMonitorGroupOwnerUser = "ReadMonitorGroupOwnerUser",

  CreateStatusPageCustomField = "CreateStatusPageCustomField",
  DeleteStatusPageCustomField = "DeleteStatusPageCustomField",
  EditStatusPageCustomField = "EditStatusPageCustomField",
  ReadStatusPageCustomField = "ReadStatusPageCustomField",

  CreateIncidentCustomField = "CreateIncidentCustomField",
  DeleteIncidentCustomField = "DeleteIncidentCustomField",
  EditIncidentCustomField = "EditIncidentCustomField",
  ReadIncidentCustomField = "ReadIncidentCustomField",

  CreateAlertCustomField = "CreateAlertCustomField",
  DeleteAlertCustomField = "DeleteAlertCustomField",
  EditAlertCustomField = "EditAlertCustomField",
  ReadAlertCustomField = "ReadAlertCustomField",

  CreateTeamMemberCustomField = "CreateTeamMemberCustomField",
  DeleteTeamMemberCustomField = "DeleteTeamMemberCustomField",
  EditTeamMemberCustomField = "EditTeamMemberCustomField",
  ReadTeamMemberCustomField = "ReadTeamMemberCustomField",

  CreateProjectIncident = "CreateProjectIncident",
  DeleteProjectIncident = "DeleteProjectIncident",
  EditProjectIncident = "EditProjectIncident",
  ReadProjectIncident = "ReadProjectIncident",

  CreateAlert = "CreateAlert",
  DeleteAlert = "DeleteAlert",
  EditAlert = "EditAlert",
  ReadAlert = "ReadAlert",

  CreateScheduledMaintenanceTemplate = "CreateScheduledMaintenanceTemplate",
  DeleteScheduledMaintenanceTemplate = "DeleteScheduledMaintenanceTemplate",
  EditScheduledMaintenanceTemplate = "EditScheduledMaintenanceTemplate",
  ReadScheduledMaintenanceTemplate = "ReadScheduledMaintenanceTemplate",

  CreateStatusPageSubscriber = "CreateStatusPageSubscriber",
  DeleteStatusPageSubscriber = "DeleteStatusPageSubscriber",
  EditStatusPageSubscriber = "EditStatusPageSubscriber",
  ReadStatusPageSubscriber = "ReadStatusPageSubscriber",

  CreateStatusPagePrivateUser = "CreateStatusPagePrivateUser",
  DeleteStatusPagePrivateUser = "DeleteStatusPagePrivateUser",
  EditStatusPagePrivateUser = "EditStatusPagePrivateUser",
  ReadStatusPagePrivateUser = "ReadStatusPagePrivateUser",

  CreateProjectDomain = "CreateProjectDomain",
  DeleteProjectDomain = "DeleteProjectDomain",
  EditProjectDomain = "EditProjectDomain",
  ReadProjectDomain = "ReadProjectDomain",

  CreateStatusPageHeaderLink = "CreateStatusPageHeaderLink",
  DeleteStatusPageHeaderLink = "DeleteStatusPageHeaderLink",
  EditStatusPageHeaderLink = "EditStatusPageHeaderLink",
  ReadStatusPageHeaderLink = "ReadStatusPageHeaderLink",

  CreateStatusPageFooterLink = "CreateStatusPageFooterLink",
  DeleteStatusPageFooterLink = "DeleteStatusPageFooterLink",
  EditStatusPageFooterLink = "EditStatusPageFooterLink",
  ReadStatusPageFooterLink = "ReadStatusPageFooterLink",

  CreateStatusPageResource = "CreateStatusPageResource",
  DeleteStatusPageResource = "DeleteStatusPageResource",
  EditStatusPageResource = "EditStatusPageResource",
  ReadStatusPageResource = "ReadStatusPageResource",

  CreateStatusPageHistoryChartBarColorRule = "CreateStatusPageHistoryChartBarColorRule",
  DeleteStatusPageHistoryChartBarColorRule = "DeleteStatusPageHistoryChartBarColorRule",
  EditStatusPageHistoryChartBarColorRule = "EditStatusPageHistoryChartBarColorRule",
  ReadStatusPageHistoryChartBarColorRule = "ReadStatusPageHistoryChartBarColorRule",

  CreateWorkflow = "CreateWorkflow",
  DeleteWorkflow = "DeleteWorkflow",
  EditWorkflow = "EditWorkflow",
  ReadWorkflow = "ReadWorkflow",

  DeleteProject = "DeleteProject",
  EditProject = "EditProject",
  ReadProject = "ReadProject",

  CreateWorkflowLog = "CreateWorkflowLog",
  DeleteWorkflowLog = "DeleteWorkflowLog",
  EditWorkflowLog = "EditWorkflowLog",
  ReadWorkflowLog = "ReadWorkflowLog",

  ReadAuditLog = "ReadAuditLog",

  CreateWorkflowVariable = "CreateWorkflowVariable",
  DeleteWorkflowVariable = "DeleteWorkflowVariable",
  EditWorkflowVariable = "EditWorkflowVariable",
  ReadWorkflowVariable = "ReadWorkflowVariable",

  CreateRunbook = "CreateRunbook",
  DeleteRunbook = "DeleteRunbook",
  EditRunbook = "EditRunbook",
  ReadRunbook = "ReadRunbook",

  CreateRunbookExecution = "CreateRunbookExecution",
  DeleteRunbookExecution = "DeleteRunbookExecution",
  EditRunbookExecution = "EditRunbookExecution",
  ReadRunbookExecution = "ReadRunbookExecution",

  CreateRunbookRule = "CreateRunbookRule",
  DeleteRunbookRule = "DeleteRunbookRule",
  EditRunbookRule = "EditRunbookRule",
  ReadRunbookRule = "ReadRunbookRule",

  CreateAutoRemediationRule = "CreateAutoRemediationRule",
  DeleteAutoRemediationRule = "DeleteAutoRemediationRule",
  EditAutoRemediationRule = "EditAutoRemediationRule",
  ReadAutoRemediationRule = "ReadAutoRemediationRule",

  CreateRunbookOwnerTeam = "CreateRunbookOwnerTeam",
  DeleteRunbookOwnerTeam = "DeleteRunbookOwnerTeam",
  EditRunbookOwnerTeam = "EditRunbookOwnerTeam",
  ReadRunbookOwnerTeam = "ReadRunbookOwnerTeam",

  CreateRunbookOwnerUser = "CreateRunbookOwnerUser",
  DeleteRunbookOwnerUser = "DeleteRunbookOwnerUser",
  EditRunbookOwnerUser = "EditRunbookOwnerUser",
  ReadRunbookOwnerUser = "ReadRunbookOwnerUser",

  CreateRunner = "CreateRunner",
  DeleteRunner = "DeleteRunner",
  EditRunner = "EditRunner",
  ReadRunner = "ReadRunner",

  CreateRunnerOwnerTeam = "CreateRunnerOwnerTeam",
  DeleteRunnerOwnerTeam = "DeleteRunnerOwnerTeam",
  EditRunnerOwnerTeam = "EditRunnerOwnerTeam",
  ReadRunnerOwnerTeam = "ReadRunnerOwnerTeam",

  CreateRunnerOwnerUser = "CreateRunnerOwnerUser",
  DeleteRunnerOwnerUser = "DeleteRunnerOwnerUser",
  EditRunnerOwnerUser = "EditRunnerOwnerUser",
  ReadRunnerOwnerUser = "ReadRunnerOwnerUser",

  /*
   * The Runbook Variable permissions (Models/DatabaseModels/RunbookVariable).
   * They keep the names they had when they were the runbook secret
   * permissions - teams and custom roles store them by name - so everyone
   * who managed runbook secrets manages runbook variables, which secrets
   * became.
   */
  CreateRunbookSecret = "CreateRunbookSecret",
  EditRunbookSecret = "EditRunbookSecret",
  DeleteRunbookSecret = "DeleteRunbookSecret",
  ReadRunbookSecret = "ReadRunbookSecret",

  CreateStatusPageGroup = "CreateStatusPageGroup",
  DeleteStatusPageGroup = "DeleteStatusPageGroup",
  EditStatusPageGroup = "EditStatusPageGroup",
  ReadStatusPageGroup = "ReadStatusPageGroup",

  CreateStatusPageDomain = "CreateStatusPageDomain",
  DeleteStatusPageDomain = "DeleteStatusPageDomain",
  EditStatusPageDomain = "EditStatusPageDomain",
  ReadStatusPageDomain = "ReadStatusPageDomain",

  CreateMonitorGroup = "CreateMonitorGroup",
  DeleteMonitorGroup = "DeleteMonitorGroup",
  EditMonitorGroup = "EditMonitorGroup",
  ReadMonitorGroup = "ReadMonitorGroup",

  CreateProjectSSO = "CreateProjectSSO",
  DeleteProjectSSO = "DeleteProjectSSO",
  EditProjectSSO = "EditProjectSSO",
  ReadProjectSSO = "ReadProjectSSO",

  CreateProjectOIDC = "CreateProjectOIDC",
  DeleteProjectOIDC = "DeleteProjectOIDC",
  EditProjectOIDC = "EditProjectOIDC",
  ReadProjectOIDC = "ReadProjectOIDC",

  CreateStatusPageSSO = "CreateStatusPageSSO",
  DeleteStatusPageSSO = "DeleteStatusPageSSO",
  EditStatusPageSSO = "EditStatusPageSSO",
  ReadStatusPageSSO = "ReadStatusPageSSO",

  CreateStatusPageOIDC = "CreateStatusPageOIDC",
  DeleteStatusPageOIDC = "DeleteStatusPageOIDC",
  EditStatusPageOIDC = "EditStatusPageOIDC",
  ReadStatusPageOIDC = "ReadStatusPageOIDC",

  // Label Permissions (Owner + Admin Permission by default)
  CreateProjectLabel = "CreateProjectLabel",
  EditProjectLabel = "EditProjectLabel",
  ReadProjectLabel = "ReadProjectLabel",
  DeleteProjectLabel = "DeleteProjectLabel",
  /*
   * Retired: a label is put on a monitor, an incident or any other resource
   * with that resource's own Edit permission (its labels column's update
   * list), and a label also decides what a grant limited to labels reaches,
   * so labelling must not take less than editing. Nothing checks this. It
   * grants nothing, is offered to no team, API key or custom role, and the
   * migration RemovePermissionsThatGrantNothing took it from every one that
   * held it. The value stays, so a stored or sent value still parses.
   */
  AddLabelsToProjectResources = "AddLabelsToProjectResources",

  // Scheduled Maintenance

  // Scheduled Maintenance Status Permissions (Owner + Admin Permission by default)
  CreateScheduledMaintenanceState = "CreateScheduledMaintenanceState",
  EditScheduledMaintenanceState = "EditScheduledMaintenanceState",
  ReadScheduledMaintenanceState = "ReadScheduledMaintenanceState",
  DeleteScheduledMaintenanceState = "DeleteScheduledMaintenanceState",

  // Scheduled Maintenance Status Permissions (Owner + Admin Permission by default)
  CreateScheduledMaintenanceStateTimeline = "CreateScheduledMaintenanceStateTimeline",
  EditScheduledMaintenanceStateTimeline = "EditScheduledMaintenanceStateTimeline",
  ReadScheduledMaintenanceStateTimeline = "ReadScheduledMaintenanceStateTimeline",
  DeleteScheduledMaintenanceStateTimeline = "DeleteScheduledMaintenanceStateTimeline",

  // Resource Permissions (Team Permission)
  CreateScheduledMaintenanceInternalNote = "CreateScheduledMaintenanceInternalNote",
  EditScheduledMaintenanceInternalNote = "EditScheduledMaintenanceInternalNote",
  DeleteScheduledMaintenanceInternalNote = "DeleteScheduledMaintenanceInternalNote",
  ReadScheduledMaintenanceInternalNote = "ReadScheduledMaintenanceInternalNote",

  CreateScheduledMaintenancePublicNote = "CreateScheduledMaintenancePublicNote",
  EditScheduledMaintenancePublicNote = "EditScheduledMaintenancePublicNote",
  DeleteScheduledMaintenancePublicNote = "DeleteScheduledMaintenancePublicNote",
  ReadScheduledMaintenancePublicNote = "ReadScheduledMaintenancePublicNote",

  CreateProjectScheduledMaintenance = "CreateProjectScheduledMaintenance",
  DeleteProjectScheduledMaintenance = "DeleteProjectScheduledMaintenance",
  EditProjectScheduledMaintenance = "EditProjectScheduledMaintenance",
  ReadProjectScheduledMaintenance = "ReadProjectScheduledMaintenance",

  // Incident Status Permissions (Owner + Admin Permission by default)
  CreateIncidentState = "CreateIncidentState",
  EditIncidentState = "EditIncidentState",
  ReadIncidentState = "ReadIncidentState",
  DeleteIncidentState = "DeleteIncidentState",

  // Postmortem Status Permissions (Owner + Admin Permission by default)
  CreateIncidentPostmortemStatus = "CreateIncidentPostmortemStatus",
  EditIncidentPostmortemStatus = "EditIncidentPostmortemStatus",
  ReadIncidentPostmortemStatus = "ReadIncidentPostmortemStatus",
  DeleteIncidentPostmortemStatus = "DeleteIncidentPostmortemStatus",

  CreateAlertState = "CreateAlertState",
  EditAlertState = "EditAlertState",
  ReadAlertState = "ReadAlertState",
  DeleteAlertState = "DeleteAlertState",

  // Incident Status Permissions (Owner + Admin Permission by default)
  CreateAlertStateTimeline = "CreateAlertStateTimeline",
  EditAlertStateTimeline = "EditAlertStateTimeline",
  ReadAlertStateTimeline = "ReadAlertStateTimeline",
  DeleteAlertStateTimeline = "DeleteAlertStateTimeline",

  // Incident Status Permissions (Owner + Admin Permission by default)
  CreateIncidentStateTimeline = "CreateIncidentStateTimeline",
  EditIncidentStateTimeline = "EditIncidentStateTimeline",
  ReadIncidentStateTimeline = "ReadIncidentStateTimeline",
  DeleteIncidentStateTimeline = "DeleteIncidentStateTimeline",

  /*
   * A feed (an incident's, a monitor's, a cluster's and every other's below)
   * only records what happened: its entries are written by OneUptime and
   * are never edited (every feed model's update list is empty). So every
   * Edit ... Feed permission is retired: it grants nothing, is offered to no
   * team, API key or custom role (isAssignableToTenant: false), and the
   * migration RemovePermissionsThatGrantNothing took it from every one that
   * held it. The values stay, so a permission an API call still sends parses
   * and shows its title.
   */
  CreateIncidentFeed = "CreateIncidentFeed",
  EditIncidentFeed = "EditIncidentFeed",
  ReadIncidentFeed = "ReadIncidentFeed",

  CreateOnCallDutyPolicyFeed = "CreateOnCallDutyPolicyFeed",
  EditOnCallDutyPolicyFeed = "EditOnCallDutyPolicyFeed",
  ReadOnCallDutyPolicyFeed = "ReadOnCallDutyPolicyFeed",

  CreateMonitorFeed = "CreateMonitorFeed",
  EditMonitorFeed = "EditMonitorFeed",
  ReadMonitorFeed = "ReadMonitorFeed",

  CreateScheduledMaintenanceFeed = "CreateScheduledMaintenanceFeed",
  EditScheduledMaintenanceFeed = "EditScheduledMaintenanceFeed",
  ReadScheduledMaintenanceFeed = "ReadScheduledMaintenanceFeed",

  CreateAlertFeed = "CreateAlertFeed",
  EditAlertFeed = "EditAlertFeed",
  ReadAlertFeed = "ReadAlertFeed",

  // Feeds for infrastructure and catalog resources.
  CreateKubernetesClusterFeed = "CreateKubernetesClusterFeed",
  EditKubernetesClusterFeed = "EditKubernetesClusterFeed",
  ReadKubernetesClusterFeed = "ReadKubernetesClusterFeed",

  CreateDockerHostFeed = "CreateDockerHostFeed",
  EditDockerHostFeed = "EditDockerHostFeed",
  ReadDockerHostFeed = "ReadDockerHostFeed",

  CreateDockerSwarmClusterFeed = "CreateDockerSwarmClusterFeed",
  EditDockerSwarmClusterFeed = "EditDockerSwarmClusterFeed",
  ReadDockerSwarmClusterFeed = "ReadDockerSwarmClusterFeed",

  CreateCephClusterFeed = "CreateCephClusterFeed",
  EditCephClusterFeed = "EditCephClusterFeed",
  ReadCephClusterFeed = "ReadCephClusterFeed",
  CreateStorageArrayFeed = "CreateStorageArrayFeed",
  EditStorageArrayFeed = "EditStorageArrayFeed",
  ReadStorageArrayFeed = "ReadStorageArrayFeed",

  CreateVMwareVCenterFeed = "CreateVMwareVCenterFeed",
  EditVMwareVCenterFeed = "EditVMwareVCenterFeed",
  ReadVMwareVCenterFeed = "ReadVMwareVCenterFeed",

  CreateDatabaseServerFeed = "CreateDatabaseServerFeed",
  EditDatabaseServerFeed = "EditDatabaseServerFeed",
  ReadDatabaseServerFeed = "ReadDatabaseServerFeed",

  CreatePodmanHostFeed = "CreatePodmanHostFeed",
  EditPodmanHostFeed = "EditPodmanHostFeed",
  ReadPodmanHostFeed = "ReadPodmanHostFeed",

  CreateProxmoxClusterFeed = "CreateProxmoxClusterFeed",
  CreateXcpNgPoolFeed = "CreateXcpNgPoolFeed",
  CreateOpenStackCloudFeed = "CreateOpenStackCloudFeed",
  EditProxmoxClusterFeed = "EditProxmoxClusterFeed",
  EditOpenStackCloudFeed = "EditOpenStackCloudFeed",
  ReadProxmoxClusterFeed = "ReadProxmoxClusterFeed",
  ReadXcpNgPoolFeed = "ReadXcpNgPoolFeed",
  ReadOpenStackCloudFeed = "ReadOpenStackCloudFeed",

  CreateHostFeed = "CreateHostFeed",
  EditHostFeed = "EditHostFeed",
  ReadHostFeed = "ReadHostFeed",

  CreateCloudResourceFeed = "CreateCloudResourceFeed",
  EditCloudResourceFeed = "EditCloudResourceFeed",
  ReadCloudResourceFeed = "ReadCloudResourceFeed",

  CreateServiceFeed = "CreateServiceFeed",
  EditServiceFeed = "EditServiceFeed",
  ReadServiceFeed = "ReadServiceFeed",

  // What a service's team tells OneUptime AI about it (#7672).
  CreateServiceAINote = "CreateServiceAINote",
  EditServiceAINote = "EditServiceAINote",
  DeleteServiceAINote = "DeleteServiceAINote",
  ReadServiceAINote = "ReadServiceAINote",

  // Incident Status Permissions (Owner + Admin Permission by default)
  CreateMonitorStatusTimeline = "CreateMonitorStatusTimeline",
  EditMonitorStatusTimeline = "EditMonitorStatusTimeline",
  ReadMonitorStatusTimeline = "ReadMonitorStatusTimeline",
  DeleteMonitorStatusTimeline = "DeleteMonitorStatusTimeline",

  // MonitorStatus Permissions (Owner + Admin Permission by default)
  CreateProjectMonitorStatus = "CreateProjectMonitorStatus",
  EditProjectMonitorStatus = "EditProjectMonitorStatus",
  ReadProjectMonitorStatus = "ReadProjectMonitorStatus",
  DeleteProjectMonitorStatus = "DeleteProjectMonitorStatus",

  // MonitorStatus Permissions (Owner + Admin Permission by default)
  CreateStatusPageAnnouncement = "CreateStatusPageAnnouncement",
  EditStatusPageAnnouncement = "EditStatusPageAnnouncement",
  ReadStatusPageAnnouncement = "ReadStatusPageAnnouncement",
  DeleteStatusPageAnnouncement = "DeleteStatusPageAnnouncement",

  // Status Page Announcement Template Permissions (Owner + Admin Permission by default)
  CreateStatusPageAnnouncementTemplate = "CreateStatusPageAnnouncementTemplate",
  EditStatusPageAnnouncementTemplate = "EditStatusPageAnnouncementTemplate",
  ReadStatusPageAnnouncementTemplate = "ReadStatusPageAnnouncementTemplate",
  DeleteStatusPageAnnouncementTemplate = "DeleteStatusPageAnnouncementTemplate",

  // Status Page Subscriber Notification Template Permissions (Owner + Admin Permission by default)
  CreateStatusPageSubscriberNotificationTemplate = "CreateStatusPageSubscriberNotificationTemplate",
  EditStatusPageSubscriberNotificationTemplate = "EditStatusPageSubscriberNotificationTemplate",
  ReadStatusPageSubscriberNotificationTemplate = "ReadStatusPageSubscriberNotificationTemplate",
  DeleteStatusPageSubscriberNotificationTemplate = "DeleteStatusPageSubscriberNotificationTemplate",

  // Status Page Subscriber Notification Template Status Page Permissions (Owner + Admin Permission by default)
  CreateStatusPageSubscriberNotificationTemplateStatusPage = "CreateStatusPageSubscriberNotificationTemplateStatusPage",
  EditStatusPageSubscriberNotificationTemplateStatusPage = "EditStatusPageSubscriberNotificationTemplateStatusPage",
  ReadStatusPageSubscriberNotificationTemplateStatusPage = "ReadStatusPageSubscriberNotificationTemplateStatusPage",
  DeleteStatusPageSubscriberNotificationTemplateStatusPage = "DeleteStatusPageSubscriberNotificationTemplateStatusPage",

  // Resource Permissions (Team Permission)
  CreateIncidentInternalNote = "CreateIncidentInternalNote",
  EditIncidentInternalNote = "EditIncidentInternalNote",
  DeleteIncidentInternalNote = "DeleteIncidentInternalNote",
  ReadIncidentInternalNote = "ReadIncidentInternalNote",

  // Postmortem Action Items (what a postmortem says the team will do, and who does it)
  CreateIncidentPostmortemActionItem = "CreateIncidentPostmortemActionItem",
  EditIncidentPostmortemActionItem = "EditIncidentPostmortemActionItem",
  DeleteIncidentPostmortemActionItem = "DeleteIncidentPostmortemActionItem",
  ReadIncidentPostmortemActionItem = "ReadIncidentPostmortemActionItem",

  // Postmortem Comments (a discussion on a postmortem, or on its words)
  CreateIncidentPostmortemComment = "CreateIncidentPostmortemComment",
  EditIncidentPostmortemComment = "EditIncidentPostmortemComment",
  DeleteIncidentPostmortemComment = "DeleteIncidentPostmortemComment",
  ReadIncidentPostmortemComment = "ReadIncidentPostmortemComment",

  // Postmortem Versions (every earlier version of a postmortem)
  CreateIncidentPostmortemVersion = "CreateIncidentPostmortemVersion",
  ReadIncidentPostmortemVersion = "ReadIncidentPostmortemVersion",

  CreateAlertInternalNote = "CreateAlertInternalNote",
  EditAlertInternalNote = "EditAlertInternalNote",
  DeleteAlertInternalNote = "DeleteAlertInternalNote",
  ReadAlertInternalNote = "ReadAlertInternalNote",

  CreateIncidentVideoCall = "CreateIncidentVideoCall",
  DeleteIncidentVideoCall = "DeleteIncidentVideoCall",
  ReadIncidentVideoCall = "ReadIncidentVideoCall",

  CreateAlertVideoCall = "CreateAlertVideoCall",
  DeleteAlertVideoCall = "DeleteAlertVideoCall",
  ReadAlertVideoCall = "ReadAlertVideoCall",

  CreateIncidentPublicNote = "CreateIncidentPublicNote",
  EditIncidentPublicNote = "EditIncidentPublicNote",
  DeleteIncidentPublicNote = "DeleteIncidentPublicNote",
  ReadIncidentPublicNote = "ReadIncidentPublicNote",

  /*
   * Invoices come from the payment provider: OneUptime creates and deletes
   * none (BillingInvoice's create and delete lists are empty), so Create
   * Invoices and Delete Invoices are retired - they grant nothing, are
   * offered to no team, API key or custom role, and the migration
   * RemovePermissionsThatGrantNothing took them from every one that held
   * them. Read Invoices reads them, and Edit Invoices pays an open one
   * (PROJECT_INVOICE_PAY_PERMISSIONS).
   */
  CreateInvoices = "CreateInvoices",
  EditInvoices = "EditInvoices",
  DeleteInvoices = "DeleteInvoices",
  ReadInvoices = "ReadInvoices",

  CreateBillingPaymentMethod = "CreateBillingPaymentMethod",
  EditBillingPaymentMethod = "EditBillingPaymentMethod",
  DeleteBillingPaymentMethod = "DeleteBillingPaymentMethod",
  ReadBillingPaymentMethod = "ReadBillingPaymentMethod",

  CreateProjectMonitor = "CreateProjectMonitor",
  EditProjectMonitor = "EditProjectMonitor",
  DeleteProjectMonitor = "DeleteProjectMonitor",
  ReadProjectMonitor = "ReadProjectMonitor",

  CreateMonitorTemplate = "CreateMonitorTemplate",
  DeleteMonitorTemplate = "DeleteMonitorTemplate",
  EditMonitorTemplate = "EditMonitorTemplate",
  ReadMonitorTemplate = "ReadMonitorTemplate",

  // Resource Permissions (Team Permission)
  CreateProjectStatusPage = "CreateProjectStatusPage",
  EditProjectStatusPage = "EditProjectStatusPage",
  DeleteProjectStatusPage = "DeleteProjectStatusPage",
  ReadProjectStatusPage = "ReadProjectStatusPage",

  // Resource Permissions (Team Permission)
  CreateProjectOnCallDutyPolicy = "CreateProjectOnCallDutyPolicy",
  EditProjectOnCallDutyPolicy = "EditProjectOnCallDutyPolicy",
  DeleteProjectOnCallDutyPolicy = "DeleteProjectOnCallDutyPolicy",
  ReadProjectOnCallDutyPolicy = "ReadProjectOnCallDutyPolicy",

  /*
   * A project user's own on-call notification configuration - the rules that
   * decide which of their verified methods a page reaches, and after how long.
   *
   * Every other permission in this family gates a resource the project owns.
   * These two gate rows that belong to an individual member, which is why they
   * exist separately rather than being folded into
   * Read/EditProjectOnCallDutyPolicy: a policy says "page the on-call engineer",
   * but whether that page actually arrives is decided by rows only that engineer
   * could see or write. An unreachable teammate was therefore diagnosable by
   * nobody but themselves, and the person carrying the incident had no way to
   * find out before the page went unanswered.
   *
   * Read grants VISIBILITY of another member's rules and of the methods those
   * rules point at - never the delivery token behind a method (see the column
   * access control on UserWebhook and UserPush). Edit grants repair of the
   * rules themselves. Neither grants the ability to add a notification method to
   * somebody else's account; that asymmetry is deliberate and is explained on
   * UserNotificationRule.
   */
  ReadProjectUserNotificationRule = "ReadProjectUserNotificationRule",
  EditProjectUserNotificationRule = "EditProjectUserNotificationRule",

  /*
   * Adding and removing the notification METHODS a member's rules point at:
   * the email address, phone number or device a page is actually delivered to.
   *
   * Separate from EditProjectUserNotificationRule, and deliberately not implied
   * by it. Repairing somebody's rules re-points their pages between devices
   * they have already proved they hold; adding a method introduces a device
   * nobody has proved anything about, so the two have different blast radii and
   * an installation must be able to hand out the first without the second.
   *
   * What it does NOT grant, and cannot: making a method live. A method added
   * this way lands unverified and the verification code goes to the address
   * itself, and every verify endpoint refuses a caller who is not the row's
   * owner. So this permission lets an administrator do the typing for a
   * colleague; only that colleague can finish it.
   */
  ManageProjectUserNotificationMethod = "ManageProjectUserNotificationMethod",

  // Resource Permissions (Team Permission)
  CreateProjectOnCallDutyPolicySchedule = "CreateProjectOnCallDutyPolicySchedule",
  EditProjectOnCallDutyPolicySchedule = "EditProjectOnCallDutyPolicySchedule",
  DeleteProjectOnCallDutyPolicySchedule = "DeleteProjectOnCallDutyPolicySchedule",
  ReadProjectOnCallDutyPolicySchedule = "ReadProjectOnCallDutyPolicySchedule",

  ReadProjectOnCallDutyPolicyExecutionLogTimeline = "ReadProjectOnCallDutyPolicyExecutionLogTimeline",
  ReadProjectOnCallDutyPolicyExecutionLog = "ReadProjectOnCallDutyPolicyExecutionLog",
  CreateProjectOnCallDutyPolicyExecutionLog = "CreateProjectOnCallDutyPolicyExecutionLog",

  // Resource Permissions (Team Permission)
  CreateProjectOnCallDutyPolicyEscalationRule = "CreateProjectOnCallDutyPolicyEscalationRule",
  EditProjectOnCallDutyPolicyEscalationRule = "EditProjectOnCallDutyPolicyEscalationRule",
  DeleteProjectOnCallDutyPolicyEscalationRule = "DeleteProjectOnCallDutyPolicyEscalationRule",
  ReadProjectOnCallDutyPolicyEscalationRule = "ReadProjectOnCallDutyPolicyEscalationRule",

  CreateOnCallDutyPolicyUserOverride = "CreateOnCallDutyPolicyUserOverride",
  EditOnCallDutyPolicyUserOverride = "EditOnCallDutyPolicyUserOverride",
  DeleteOnCallDutyPolicyUserOverride = "DeleteOnCallDutyPolicyUserOverride",
  ReadOnCallDutyPolicyUserOverride = "ReadOnCallDutyPolicyUserOverride",
  /*
   * Adds, edits and deletes user overrides only for the people in the team
   * that gives it (issue #9733): the person who is away and the person who
   * covers both have to be in that team. See
   * Types/OnCallDutyPolicy/UserOverrideTeamAccess.
   */
  ManageTeamOnCallDutyPolicyUserOverride = "ManageTeamOnCallDutyPolicyUserOverride",

  ReadOnCallDutyPolicyTimeLog = "ReadOnCallDutyPolicyTimeLog",

  // Resource Permissions (Team Permission)
  CreateProjectOnCallDutyPolicyEscalationRuleUser = "CreateProjectOnCallDutyPolicyEscalationRuleUser",
  EditProjectOnCallDutyPolicyEscalationRuleUser = "EditProjectOnCallDutyPolicyEscalationRuleUser",
  DeleteProjectOnCallDutyPolicyEscalationRuleUser = "DeleteProjectOnCallDutyPolicyEscalationRuleUser",
  ReadProjectOnCallDutyPolicyEscalationRuleUser = "ReadProjectOnCallDutyPolicyEscalationRuleUser",

  // Resource Permissions (Team Permission)
  CreateProjectOnCallDutyPolicyEscalationRuleSchedule = "CreateProjectOnCallDutyPolicyEscalationRuleSchedule",
  EditProjectOnCallDutyPolicyEscalationRuleSchedule = "EditProjectOnCallDutyPolicyEscalationRuleSchedule",
  DeleteProjectOnCallDutyPolicyEscalationRuleSchedule = "DeleteProjectOnCallDutyPolicyEscalationRuleSchedule",
  ReadProjectOnCallDutyPolicyEscalationRuleSchedule = "ReadProjectOnCallDutyPolicyEscalationRuleSchedule",

  // Monitor Secret Permissions
  CreateMonitorSecret = "CreateMonitorSecret",
  EditMonitorSecret = "EditMonitorSecret",
  DeleteMonitorSecret = "DeleteMonitorSecret",
  ReadMonitorSecret = "ReadMonitorSecret",

  /*
   * Incoming Request Secret Permissions (issue #8502): the secrets a
   * project's Incoming Request monitors can require on every request, and
   * the switch that requires them (IncomingRequestSecret,
   * Project.requireIncomingRequestSecret). Owners and admins hold all four;
   * a custom role is given them to manage the secrets without being an
   * admin. No built-in role below the admins holds them.
   */
  CreateIncomingRequestSecret = "CreateIncomingRequestSecret",
  EditIncomingRequestSecret = "EditIncomingRequestSecret",
  DeleteIncomingRequestSecret = "DeleteIncomingRequestSecret",
  ReadIncomingRequestSecret = "ReadIncomingRequestSecret",

  CreateProjectOnCallDutyPolicyEscalationRuleTeam = "CreateProjectOnCallDutyPolicyEscalationRuleTeam",
  EditProjectOnCallDutyPolicyEscalationRuleTeam = "EditProjectOnCallDutyPolicyEscalationRuleTeam",
  DeleteProjectOnCallDutyPolicyEscalationRuleTeam = "DeleteProjectOnCallDutyPolicyEscalationRuleTeam",
  ReadProjectOnCallDutyPolicyEscalationRuleTeam = "ReadProjectOnCallDutyPolicyEscalationRuleTeam",

  // Incoming Call Policy Permissions
  CreateProjectIncomingCallPolicy = "CreateProjectIncomingCallPolicy",
  EditProjectIncomingCallPolicy = "EditProjectIncomingCallPolicy",
  DeleteProjectIncomingCallPolicy = "DeleteProjectIncomingCallPolicy",
  ReadProjectIncomingCallPolicy = "ReadProjectIncomingCallPolicy",

  // Incoming Call Policy Escalation Rule Permissions
  CreateProjectIncomingCallPolicyEscalationRule = "CreateProjectIncomingCallPolicyEscalationRule",
  EditProjectIncomingCallPolicyEscalationRule = "EditProjectIncomingCallPolicyEscalationRule",
  DeleteProjectIncomingCallPolicyEscalationRule = "DeleteProjectIncomingCallPolicyEscalationRule",
  ReadProjectIncomingCallPolicyEscalationRule = "ReadProjectIncomingCallPolicyEscalationRule",

  // Incoming Call Policy Owner Permissions
  CreateIncomingCallPolicyOwnerTeam = "CreateIncomingCallPolicyOwnerTeam",
  DeleteIncomingCallPolicyOwnerTeam = "DeleteIncomingCallPolicyOwnerTeam",
  EditIncomingCallPolicyOwnerTeam = "EditIncomingCallPolicyOwnerTeam",
  ReadIncomingCallPolicyOwnerTeam = "ReadIncomingCallPolicyOwnerTeam",

  CreateIncomingCallPolicyOwnerUser = "CreateIncomingCallPolicyOwnerUser",
  DeleteIncomingCallPolicyOwnerUser = "DeleteIncomingCallPolicyOwnerUser",
  EditIncomingCallPolicyOwnerUser = "EditIncomingCallPolicyOwnerUser",
  ReadIncomingCallPolicyOwnerUser = "ReadIncomingCallPolicyOwnerUser",

  // On-Call Policy Label Rule Permissions
  CreateOnCallDutyPolicyLabelRule = "CreateOnCallDutyPolicyLabelRule",
  DeleteOnCallDutyPolicyLabelRule = "DeleteOnCallDutyPolicyLabelRule",
  EditOnCallDutyPolicyLabelRule = "EditOnCallDutyPolicyLabelRule",
  ReadOnCallDutyPolicyLabelRule = "ReadOnCallDutyPolicyLabelRule",

  // On-Call Policy Owner Rule Permissions
  CreateOnCallDutyPolicyOwnerRule = "CreateOnCallDutyPolicyOwnerRule",
  DeleteOnCallDutyPolicyOwnerRule = "DeleteOnCallDutyPolicyOwnerRule",
  EditOnCallDutyPolicyOwnerRule = "EditOnCallDutyPolicyOwnerRule",
  ReadOnCallDutyPolicyOwnerRule = "ReadOnCallDutyPolicyOwnerRule",

  // On-Call Schedule Label Rule Permissions
  CreateOnCallDutyPolicyScheduleLabelRule = "CreateOnCallDutyPolicyScheduleLabelRule",
  DeleteOnCallDutyPolicyScheduleLabelRule = "DeleteOnCallDutyPolicyScheduleLabelRule",
  EditOnCallDutyPolicyScheduleLabelRule = "EditOnCallDutyPolicyScheduleLabelRule",
  ReadOnCallDutyPolicyScheduleLabelRule = "ReadOnCallDutyPolicyScheduleLabelRule",

  // On-Call Schedule Owner Rule Permissions
  CreateOnCallDutyPolicyScheduleOwnerRule = "CreateOnCallDutyPolicyScheduleOwnerRule",
  DeleteOnCallDutyPolicyScheduleOwnerRule = "DeleteOnCallDutyPolicyScheduleOwnerRule",
  EditOnCallDutyPolicyScheduleOwnerRule = "EditOnCallDutyPolicyScheduleOwnerRule",
  ReadOnCallDutyPolicyScheduleOwnerRule = "ReadOnCallDutyPolicyScheduleOwnerRule",

  // Incoming Call Policy Label Rule Permissions
  CreateIncomingCallPolicyLabelRule = "CreateIncomingCallPolicyLabelRule",
  DeleteIncomingCallPolicyLabelRule = "DeleteIncomingCallPolicyLabelRule",
  EditIncomingCallPolicyLabelRule = "EditIncomingCallPolicyLabelRule",
  ReadIncomingCallPolicyLabelRule = "ReadIncomingCallPolicyLabelRule",

  // Incoming Call Policy Owner Rule Permissions
  CreateIncomingCallPolicyOwnerRule = "CreateIncomingCallPolicyOwnerRule",
  DeleteIncomingCallPolicyOwnerRule = "DeleteIncomingCallPolicyOwnerRule",
  EditIncomingCallPolicyOwnerRule = "EditIncomingCallPolicyOwnerRule",
  ReadIncomingCallPolicyOwnerRule = "ReadIncomingCallPolicyOwnerRule",

  // Incoming Call Log Permissions
  ReadProjectIncomingCallLog = "ReadProjectIncomingCallLog",

  // Incoming Call Log Item Permissions
  ReadProjectIncomingCallLogItem = "ReadProjectIncomingCallLogItem",

  // Project SMTP Config (Team Permission)
  CreateProjectSMTPConfig = "CreateProjectSMTPConfig",
  EditProjectSMTPConfig = "EditProjectSMTPConfig",
  DeleteProjectSMTPConfig = "DeleteProjectSMTPConfig",
  ReadProjectSMTPConfig = "ReadProjectSMTPConfig",

  CreateProjectCallSMSConfig = "CreateProjectCallSMSConfig",
  EditProjectCallSMSConfig = "EditProjectCallSMSConfig",
  DeleteProjectCallSMSConfig = "DeleteProjectCallSMSConfig",
  ReadProjectCallSMSConfig = "ReadProjectCallSMSConfig",

  // Project SMTP Config (Team Permission)
  CreateIncidentSeverity = "CreateIncidentSeverity",
  EditIncidentSeverity = "EditIncidentSeverity",
  DeleteIncidentSeverity = "DeleteIncidentSeverity",
  ReadIncidentSeverity = "ReadIncidentSeverity",

  CreateAlertSeverity = "CreateAlertSeverity",
  EditAlertSeverity = "EditAlertSeverity",
  DeleteAlertSeverity = "DeleteAlertSeverity",
  ReadAlertSeverity = "ReadAlertSeverity",

  CreateKubernetesCluster = "CreateKubernetesCluster",
  DeleteKubernetesCluster = "DeleteKubernetesCluster",
  EditKubernetesCluster = "EditKubernetesCluster",
  ReadKubernetesCluster = "ReadKubernetesCluster",

  CreateKubernetesClusterOwnerTeam = "CreateKubernetesClusterOwnerTeam",
  DeleteKubernetesClusterOwnerTeam = "DeleteKubernetesClusterOwnerTeam",
  EditKubernetesClusterOwnerTeam = "EditKubernetesClusterOwnerTeam",
  ReadKubernetesClusterOwnerTeam = "ReadKubernetesClusterOwnerTeam",

  CreateKubernetesClusterOwnerUser = "CreateKubernetesClusterOwnerUser",
  DeleteKubernetesClusterOwnerUser = "DeleteKubernetesClusterOwnerUser",
  EditKubernetesClusterOwnerUser = "EditKubernetesClusterOwnerUser",
  ReadKubernetesClusterOwnerUser = "ReadKubernetesClusterOwnerUser",

  CreateDockerHost = "CreateDockerHost",
  DeleteDockerHost = "DeleteDockerHost",
  EditDockerHost = "EditDockerHost",
  ReadDockerHost = "ReadDockerHost",

  CreateNetworkDevice = "CreateNetworkDevice",
  DeleteNetworkDevice = "DeleteNetworkDevice",
  EditNetworkDevice = "EditNetworkDevice",
  ReadNetworkDevice = "ReadNetworkDevice",

  CreateNetworkDeviceDiscoveryScan = "CreateNetworkDeviceDiscoveryScan",
  DeleteNetworkDeviceDiscoveryScan = "DeleteNetworkDeviceDiscoveryScan",
  EditNetworkDeviceDiscoveryScan = "EditNetworkDeviceDiscoveryScan",
  ReadNetworkDeviceDiscoveryScan = "ReadNetworkDeviceDiscoveryScan",

  CreateNetworkDeviceDiagnostic = "CreateNetworkDeviceDiagnostic",
  DeleteNetworkDeviceDiagnostic = "DeleteNetworkDeviceDiagnostic",
  EditNetworkDeviceDiagnostic = "EditNetworkDeviceDiagnostic",
  ReadNetworkDeviceDiagnostic = "ReadNetworkDeviceDiagnostic",

  /*
   * Packet captures run on the project's probes (PacketCapture). Starting
   * one and downloading its file are separate permissions on purpose: the
   * file holds the traffic itself.
   */
  CreatePacketCapture = "CreatePacketCapture",
  DeletePacketCapture = "DeletePacketCapture",
  ReadPacketCapture = "ReadPacketCapture",
  DownloadPacketCapture = "DownloadPacketCapture",

  CreateNetworkSite = "CreateNetworkSite",
  DeleteNetworkSite = "DeleteNetworkSite",
  EditNetworkSite = "EditNetworkSite",
  ReadNetworkSite = "ReadNetworkSite",

  CreateNetworkSiteOwnerTeam = "CreateNetworkSiteOwnerTeam",
  DeleteNetworkSiteOwnerTeam = "DeleteNetworkSiteOwnerTeam",
  EditNetworkSiteOwnerTeam = "EditNetworkSiteOwnerTeam",
  ReadNetworkSiteOwnerTeam = "ReadNetworkSiteOwnerTeam",

  CreateNetworkSiteOwnerUser = "CreateNetworkSiteOwnerUser",
  DeleteNetworkSiteOwnerUser = "DeleteNetworkSiteOwnerUser",
  EditNetworkSiteOwnerUser = "EditNetworkSiteOwnerUser",
  ReadNetworkSiteOwnerUser = "ReadNetworkSiteOwnerUser",

  CreateNetworkSiteType = "CreateNetworkSiteType",
  DeleteNetworkSiteType = "DeleteNetworkSiteType",
  EditNetworkSiteType = "EditNetworkSiteType",
  ReadNetworkSiteType = "ReadNetworkSiteType",

  CreateNetworkDeviceRole = "CreateNetworkDeviceRole",
  DeleteNetworkDeviceRole = "DeleteNetworkDeviceRole",
  EditNetworkDeviceRole = "EditNetworkDeviceRole",
  ReadNetworkDeviceRole = "ReadNetworkDeviceRole",

  CreateNetworkAlertPolicy = "CreateNetworkAlertPolicy",
  DeleteNetworkAlertPolicy = "DeleteNetworkAlertPolicy",
  EditNetworkAlertPolicy = "EditNetworkAlertPolicy",
  ReadNetworkAlertPolicy = "ReadNetworkAlertPolicy",

  CreateNetworkSnmpCredentialProfile = "CreateNetworkSnmpCredentialProfile",
  DeleteNetworkSnmpCredentialProfile = "DeleteNetworkSnmpCredentialProfile",
  EditNetworkSnmpCredentialProfile = "EditNetworkSnmpCredentialProfile",
  ReadNetworkSnmpCredentialProfile = "ReadNetworkSnmpCredentialProfile",

  CreateRecommendationDismissal = "CreateRecommendationDismissal",
  DeleteRecommendationDismissal = "DeleteRecommendationDismissal",
  EditRecommendationDismissal = "EditRecommendationDismissal",
  ReadRecommendationDismissal = "ReadRecommendationDismissal",

  CreateNetworkEndpoint = "CreateNetworkEndpoint",
  DeleteNetworkEndpoint = "DeleteNetworkEndpoint",
  EditNetworkEndpoint = "EditNetworkEndpoint",
  ReadNetworkEndpoint = "ReadNetworkEndpoint",

  CreateNetworkSiteStatusTimeline = "CreateNetworkSiteStatusTimeline",
  DeleteNetworkSiteStatusTimeline = "DeleteNetworkSiteStatusTimeline",
  EditNetworkSiteStatusTimeline = "EditNetworkSiteStatusTimeline",
  ReadNetworkSiteStatusTimeline = "ReadNetworkSiteStatusTimeline",

  CreateNetworkSiteLink = "CreateNetworkSiteLink",
  DeleteNetworkSiteLink = "DeleteNetworkSiteLink",
  EditNetworkSiteLink = "EditNetworkSiteLink",
  ReadNetworkSiteLink = "ReadNetworkSiteLink",

  CreateNetworkDeviceLink = "CreateNetworkDeviceLink",
  DeleteNetworkDeviceLink = "DeleteNetworkDeviceLink",
  EditNetworkDeviceLink = "EditNetworkDeviceLink",
  ReadNetworkDeviceLink = "ReadNetworkDeviceLink",

  CreateNetworkDeviceLinkRule = "CreateNetworkDeviceLinkRule",
  DeleteNetworkDeviceLinkRule = "DeleteNetworkDeviceLinkRule",
  EditNetworkDeviceLinkRule = "EditNetworkDeviceLinkRule",
  ReadNetworkDeviceLinkRule = "ReadNetworkDeviceLinkRule",

  CreateNetworkTopologySuppression = "CreateNetworkTopologySuppression",
  DeleteNetworkTopologySuppression = "DeleteNetworkTopologySuppression",
  EditNetworkTopologySuppression = "EditNetworkTopologySuppression",
  ReadNetworkTopologySuppression = "ReadNetworkTopologySuppression",

  CreateNetworkSiteAssignmentRule = "CreateNetworkSiteAssignmentRule",
  DeleteNetworkSiteAssignmentRule = "DeleteNetworkSiteAssignmentRule",
  EditNetworkSiteAssignmentRule = "EditNetworkSiteAssignmentRule",
  ReadNetworkSiteAssignmentRule = "ReadNetworkSiteAssignmentRule",

  CreateNetworkDeviceNamingRule = "CreateNetworkDeviceNamingRule",
  DeleteNetworkDeviceNamingRule = "DeleteNetworkDeviceNamingRule",
  EditNetworkDeviceNamingRule = "EditNetworkDeviceNamingRule",
  ReadNetworkDeviceNamingRule = "ReadNetworkDeviceNamingRule",

  CreatePodmanHost = "CreatePodmanHost",
  DeletePodmanHost = "DeletePodmanHost",
  EditPodmanHost = "EditPodmanHost",
  ReadPodmanHost = "ReadPodmanHost",

  CreateDockerHostOwnerTeam = "CreateDockerHostOwnerTeam",
  DeleteDockerHostOwnerTeam = "DeleteDockerHostOwnerTeam",
  EditDockerHostOwnerTeam = "EditDockerHostOwnerTeam",
  ReadDockerHostOwnerTeam = "ReadDockerHostOwnerTeam",

  CreateNetworkDeviceOwnerTeam = "CreateNetworkDeviceOwnerTeam",
  DeleteNetworkDeviceOwnerTeam = "DeleteNetworkDeviceOwnerTeam",
  EditNetworkDeviceOwnerTeam = "EditNetworkDeviceOwnerTeam",
  ReadNetworkDeviceOwnerTeam = "ReadNetworkDeviceOwnerTeam",

  CreatePodmanHostOwnerTeam = "CreatePodmanHostOwnerTeam",
  DeletePodmanHostOwnerTeam = "DeletePodmanHostOwnerTeam",
  EditPodmanHostOwnerTeam = "EditPodmanHostOwnerTeam",
  ReadPodmanHostOwnerTeam = "ReadPodmanHostOwnerTeam",

  CreateDockerHostOwnerUser = "CreateDockerHostOwnerUser",
  DeleteDockerHostOwnerUser = "DeleteDockerHostOwnerUser",
  EditDockerHostOwnerUser = "EditDockerHostOwnerUser",
  ReadDockerHostOwnerUser = "ReadDockerHostOwnerUser",

  CreateNetworkDeviceOwnerUser = "CreateNetworkDeviceOwnerUser",
  DeleteNetworkDeviceOwnerUser = "DeleteNetworkDeviceOwnerUser",
  EditNetworkDeviceOwnerUser = "EditNetworkDeviceOwnerUser",
  ReadNetworkDeviceOwnerUser = "ReadNetworkDeviceOwnerUser",

  CreatePodmanHostOwnerUser = "CreatePodmanHostOwnerUser",
  DeletePodmanHostOwnerUser = "DeletePodmanHostOwnerUser",
  EditPodmanHostOwnerUser = "EditPodmanHostOwnerUser",
  ReadPodmanHostOwnerUser = "ReadPodmanHostOwnerUser",

  CreateProxmoxCluster = "CreateProxmoxCluster",
  CreateXcpNgPool = "CreateXcpNgPool",
  CreateOpenStackCloud = "CreateOpenStackCloud",
  CreateDockerSwarmCluster = "CreateDockerSwarmCluster",
  DeleteProxmoxCluster = "DeleteProxmoxCluster",
  DeleteXcpNgPool = "DeleteXcpNgPool",
  DeleteOpenStackCloud = "DeleteOpenStackCloud",
  DeleteDockerSwarmCluster = "DeleteDockerSwarmCluster",
  EditProxmoxCluster = "EditProxmoxCluster",
  EditXcpNgPool = "EditXcpNgPool",
  EditOpenStackCloud = "EditOpenStackCloud",
  EditDockerSwarmCluster = "EditDockerSwarmCluster",
  ReadProxmoxCluster = "ReadProxmoxCluster",
  ReadXcpNgPool = "ReadXcpNgPool",
  ReadOpenStackCloud = "ReadOpenStackCloud",
  ReadDockerSwarmCluster = "ReadDockerSwarmCluster",

  CreateIoTFleet = "CreateIoTFleet",
  DeleteIoTFleet = "DeleteIoTFleet",
  EditIoTFleet = "EditIoTFleet",
  ReadIoTFleet = "ReadIoTFleet",

  CreateIoTDeviceCredential = "CreateIoTDeviceCredential",
  DeleteIoTDeviceCredential = "DeleteIoTDeviceCredential",
  EditIoTDeviceCredential = "EditIoTDeviceCredential",
  ReadIoTDeviceCredential = "ReadIoTDeviceCredential",

  CreateCephCluster = "CreateCephCluster",
  DeleteCephCluster = "DeleteCephCluster",
  EditCephCluster = "EditCephCluster",
  ReadCephCluster = "ReadCephCluster",
  CreateStorageArray = "CreateStorageArray",
  DeleteStorageArray = "DeleteStorageArray",
  EditStorageArray = "EditStorageArray",
  ReadStorageArray = "ReadStorageArray",

  CreateVMwareVCenter = "CreateVMwareVCenter",
  DeleteVMwareVCenter = "DeleteVMwareVCenter",
  EditVMwareVCenter = "EditVMwareVCenter",
  ReadVMwareVCenter = "ReadVMwareVCenter",

  CreateDatabaseServer = "CreateDatabaseServer",
  DeleteDatabaseServer = "DeleteDatabaseServer",
  EditDatabaseServer = "EditDatabaseServer",
  ReadDatabaseServer = "ReadDatabaseServer",

  // Data Observability: the tables of connected data stores and their timelines.
  CreateDataAsset = "CreateDataAsset",
  DeleteDataAsset = "DeleteDataAsset",
  EditDataAsset = "EditDataAsset",
  ReadDataAsset = "ReadDataAsset",
  CreateDataAssetFeed = "CreateDataAssetFeed",
  ReadDataAssetFeed = "ReadDataAssetFeed",

  CreateProxmoxClusterOwnerTeam = "CreateProxmoxClusterOwnerTeam",
  CreateXcpNgPoolOwnerTeam = "CreateXcpNgPoolOwnerTeam",
  CreateOpenStackCloudOwnerTeam = "CreateOpenStackCloudOwnerTeam",
  CreateDockerSwarmClusterOwnerTeam = "CreateDockerSwarmClusterOwnerTeam",
  DeleteProxmoxClusterOwnerTeam = "DeleteProxmoxClusterOwnerTeam",
  DeleteXcpNgPoolOwnerTeam = "DeleteXcpNgPoolOwnerTeam",
  DeleteOpenStackCloudOwnerTeam = "DeleteOpenStackCloudOwnerTeam",
  DeleteDockerSwarmClusterOwnerTeam = "DeleteDockerSwarmClusterOwnerTeam",
  EditProxmoxClusterOwnerTeam = "EditProxmoxClusterOwnerTeam",
  EditXcpNgPoolOwnerTeam = "EditXcpNgPoolOwnerTeam",
  EditOpenStackCloudOwnerTeam = "EditOpenStackCloudOwnerTeam",
  EditDockerSwarmClusterOwnerTeam = "EditDockerSwarmClusterOwnerTeam",
  ReadProxmoxClusterOwnerTeam = "ReadProxmoxClusterOwnerTeam",
  ReadXcpNgPoolOwnerTeam = "ReadXcpNgPoolOwnerTeam",
  ReadOpenStackCloudOwnerTeam = "ReadOpenStackCloudOwnerTeam",
  ReadDockerSwarmClusterOwnerTeam = "ReadDockerSwarmClusterOwnerTeam",

  CreateIoTFleetOwnerTeam = "CreateIoTFleetOwnerTeam",
  DeleteIoTFleetOwnerTeam = "DeleteIoTFleetOwnerTeam",
  EditIoTFleetOwnerTeam = "EditIoTFleetOwnerTeam",
  ReadIoTFleetOwnerTeam = "ReadIoTFleetOwnerTeam",

  CreateProxmoxClusterOwnerUser = "CreateProxmoxClusterOwnerUser",
  CreateXcpNgPoolOwnerUser = "CreateXcpNgPoolOwnerUser",
  CreateOpenStackCloudOwnerUser = "CreateOpenStackCloudOwnerUser",
  CreateDockerSwarmClusterOwnerUser = "CreateDockerSwarmClusterOwnerUser",
  DeleteProxmoxClusterOwnerUser = "DeleteProxmoxClusterOwnerUser",
  DeleteXcpNgPoolOwnerUser = "DeleteXcpNgPoolOwnerUser",
  DeleteOpenStackCloudOwnerUser = "DeleteOpenStackCloudOwnerUser",
  DeleteDockerSwarmClusterOwnerUser = "DeleteDockerSwarmClusterOwnerUser",
  EditProxmoxClusterOwnerUser = "EditProxmoxClusterOwnerUser",
  EditXcpNgPoolOwnerUser = "EditXcpNgPoolOwnerUser",
  EditOpenStackCloudOwnerUser = "EditOpenStackCloudOwnerUser",
  EditDockerSwarmClusterOwnerUser = "EditDockerSwarmClusterOwnerUser",
  ReadProxmoxClusterOwnerUser = "ReadProxmoxClusterOwnerUser",
  ReadXcpNgPoolOwnerUser = "ReadXcpNgPoolOwnerUser",
  ReadOpenStackCloudOwnerUser = "ReadOpenStackCloudOwnerUser",
  ReadDockerSwarmClusterOwnerUser = "ReadDockerSwarmClusterOwnerUser",

  CreateIoTFleetOwnerUser = "CreateIoTFleetOwnerUser",
  DeleteIoTFleetOwnerUser = "DeleteIoTFleetOwnerUser",
  EditIoTFleetOwnerUser = "EditIoTFleetOwnerUser",
  ReadIoTFleetOwnerUser = "ReadIoTFleetOwnerUser",

  CreateCephClusterOwnerTeam = "CreateCephClusterOwnerTeam",
  DeleteCephClusterOwnerTeam = "DeleteCephClusterOwnerTeam",
  EditCephClusterOwnerTeam = "EditCephClusterOwnerTeam",
  ReadCephClusterOwnerTeam = "ReadCephClusterOwnerTeam",
  CreateStorageArrayOwnerTeam = "CreateStorageArrayOwnerTeam",
  DeleteStorageArrayOwnerTeam = "DeleteStorageArrayOwnerTeam",
  EditStorageArrayOwnerTeam = "EditStorageArrayOwnerTeam",
  ReadStorageArrayOwnerTeam = "ReadStorageArrayOwnerTeam",

  CreateVMwareVCenterOwnerTeam = "CreateVMwareVCenterOwnerTeam",
  DeleteVMwareVCenterOwnerTeam = "DeleteVMwareVCenterOwnerTeam",
  EditVMwareVCenterOwnerTeam = "EditVMwareVCenterOwnerTeam",
  ReadVMwareVCenterOwnerTeam = "ReadVMwareVCenterOwnerTeam",

  CreateDatabaseServerOwnerTeam = "CreateDatabaseServerOwnerTeam",
  DeleteDatabaseServerOwnerTeam = "DeleteDatabaseServerOwnerTeam",
  EditDatabaseServerOwnerTeam = "EditDatabaseServerOwnerTeam",
  ReadDatabaseServerOwnerTeam = "ReadDatabaseServerOwnerTeam",

  CreateCephClusterOwnerUser = "CreateCephClusterOwnerUser",
  DeleteCephClusterOwnerUser = "DeleteCephClusterOwnerUser",
  EditCephClusterOwnerUser = "EditCephClusterOwnerUser",
  ReadCephClusterOwnerUser = "ReadCephClusterOwnerUser",
  CreateStorageArrayOwnerUser = "CreateStorageArrayOwnerUser",
  DeleteStorageArrayOwnerUser = "DeleteStorageArrayOwnerUser",
  EditStorageArrayOwnerUser = "EditStorageArrayOwnerUser",
  ReadStorageArrayOwnerUser = "ReadStorageArrayOwnerUser",

  CreateVMwareVCenterOwnerUser = "CreateVMwareVCenterOwnerUser",
  DeleteVMwareVCenterOwnerUser = "DeleteVMwareVCenterOwnerUser",
  EditVMwareVCenterOwnerUser = "EditVMwareVCenterOwnerUser",
  ReadVMwareVCenterOwnerUser = "ReadVMwareVCenterOwnerUser",

  CreateDatabaseServerOwnerUser = "CreateDatabaseServerOwnerUser",
  DeleteDatabaseServerOwnerUser = "DeleteDatabaseServerOwnerUser",
  EditDatabaseServerOwnerUser = "EditDatabaseServerOwnerUser",
  ReadDatabaseServerOwnerUser = "ReadDatabaseServerOwnerUser",

  CreateHost = "CreateHost",
  DeleteHost = "DeleteHost",
  EditHost = "EditHost",
  ReadHost = "ReadHost",

  CreateHostOwnerTeam = "CreateHostOwnerTeam",
  DeleteHostOwnerTeam = "DeleteHostOwnerTeam",
  EditHostOwnerTeam = "EditHostOwnerTeam",
  ReadHostOwnerTeam = "ReadHostOwnerTeam",

  CreateHostOwnerUser = "CreateHostOwnerUser",
  DeleteHostOwnerUser = "DeleteHostOwnerUser",
  EditHostOwnerUser = "EditHostOwnerUser",
  ReadHostOwnerUser = "ReadHostOwnerUser",

  // Collector Configs: the config OneUptime sends to the hosts it manages.
  CreateHostCollectorConfig = "CreateHostCollectorConfig",
  DeleteHostCollectorConfig = "DeleteHostCollectorConfig",
  EditHostCollectorConfig = "EditHostCollectorConfig",
  ReadHostCollectorConfig = "ReadHostCollectorConfig",

  CreateServerlessFunction = "CreateServerlessFunction",
  DeleteServerlessFunction = "DeleteServerlessFunction",
  EditServerlessFunction = "EditServerlessFunction",
  ReadServerlessFunction = "ReadServerlessFunction",

  CreateServerlessFunctionOwnerTeam = "CreateServerlessFunctionOwnerTeam",
  DeleteServerlessFunctionOwnerTeam = "DeleteServerlessFunctionOwnerTeam",
  EditServerlessFunctionOwnerTeam = "EditServerlessFunctionOwnerTeam",
  ReadServerlessFunctionOwnerTeam = "ReadServerlessFunctionOwnerTeam",

  CreateServerlessFunctionOwnerUser = "CreateServerlessFunctionOwnerUser",
  DeleteServerlessFunctionOwnerUser = "DeleteServerlessFunctionOwnerUser",
  EditServerlessFunctionOwnerUser = "EditServerlessFunctionOwnerUser",
  ReadServerlessFunctionOwnerUser = "ReadServerlessFunctionOwnerUser",

  CreateCloudResource = "CreateCloudResource",
  DeleteCloudResource = "DeleteCloudResource",
  EditCloudResource = "EditCloudResource",
  ReadCloudResource = "ReadCloudResource",

  CreateCloudResourceOwnerTeam = "CreateCloudResourceOwnerTeam",
  DeleteCloudResourceOwnerTeam = "DeleteCloudResourceOwnerTeam",
  EditCloudResourceOwnerTeam = "EditCloudResourceOwnerTeam",
  ReadCloudResourceOwnerTeam = "ReadCloudResourceOwnerTeam",

  CreateCloudResourceOwnerUser = "CreateCloudResourceOwnerUser",
  DeleteCloudResourceOwnerUser = "DeleteCloudResourceOwnerUser",
  EditCloudResourceOwnerUser = "EditCloudResourceOwnerUser",
  ReadCloudResourceOwnerUser = "ReadCloudResourceOwnerUser",

  CreateRumApplication = "CreateRumApplication",
  DeleteRumApplication = "DeleteRumApplication",
  EditRumApplication = "EditRumApplication",
  ReadRumApplication = "ReadRumApplication",

  /*
   * Session replay is deliberately NOT covered by ReadRumApplication.
   *
   * RumApplication's read ACL includes Permission.Viewer, the project-wide
   * read-only role — so reusing it would let every read-only member watch
   * recordings of real end users' screens. Listing sessions and *watching*
   * one are also split, so a support engineer can triage "which sessions
   * errored" without playing anyone's screen back.
   */
  CreateRumSessionReplay = "CreateRumSessionReplay",
  ReadRumSessionReplay = "ReadRumSessionReplay",
  DeleteRumSessionReplay = "DeleteRumSessionReplay",
  ReadRumSessionReplayPayload = "ReadRumSessionReplayPayload",
  ReadRumSessionReplayAudit = "ReadRumSessionReplayAudit",

  CreateRumSessionErasureRequest = "CreateRumSessionErasureRequest",
  ReadRumSessionErasureRequest = "ReadRumSessionErasureRequest",

  CreateRumApplicationOwnerTeam = "CreateRumApplicationOwnerTeam",
  DeleteRumApplicationOwnerTeam = "DeleteRumApplicationOwnerTeam",
  EditRumApplicationOwnerTeam = "EditRumApplicationOwnerTeam",
  ReadRumApplicationOwnerTeam = "ReadRumApplicationOwnerTeam",

  CreateRumApplicationOwnerUser = "CreateRumApplicationOwnerUser",
  DeleteRumApplicationOwnerUser = "DeleteRumApplicationOwnerUser",
  EditRumApplicationOwnerUser = "EditRumApplicationOwnerUser",
  ReadRumApplicationOwnerUser = "ReadRumApplicationOwnerUser",

  CreateServerlessFunctionLabelRule = "CreateServerlessFunctionLabelRule",
  DeleteServerlessFunctionLabelRule = "DeleteServerlessFunctionLabelRule",
  EditServerlessFunctionLabelRule = "EditServerlessFunctionLabelRule",
  ReadServerlessFunctionLabelRule = "ReadServerlessFunctionLabelRule",

  CreateServerlessFunctionOwnerRule = "CreateServerlessFunctionOwnerRule",
  DeleteServerlessFunctionOwnerRule = "DeleteServerlessFunctionOwnerRule",
  EditServerlessFunctionOwnerRule = "EditServerlessFunctionOwnerRule",
  ReadServerlessFunctionOwnerRule = "ReadServerlessFunctionOwnerRule",

  CreateCloudResourceLabelRule = "CreateCloudResourceLabelRule",
  DeleteCloudResourceLabelRule = "DeleteCloudResourceLabelRule",
  EditCloudResourceLabelRule = "EditCloudResourceLabelRule",
  ReadCloudResourceLabelRule = "ReadCloudResourceLabelRule",

  CreateCloudResourceOwnerRule = "CreateCloudResourceOwnerRule",
  DeleteCloudResourceOwnerRule = "DeleteCloudResourceOwnerRule",
  EditCloudResourceOwnerRule = "EditCloudResourceOwnerRule",
  ReadCloudResourceOwnerRule = "ReadCloudResourceOwnerRule",

  CreateRumApplicationLabelRule = "CreateRumApplicationLabelRule",
  DeleteRumApplicationLabelRule = "DeleteRumApplicationLabelRule",
  EditRumApplicationLabelRule = "EditRumApplicationLabelRule",
  ReadRumApplicationLabelRule = "ReadRumApplicationLabelRule",

  CreateRumApplicationOwnerRule = "CreateRumApplicationOwnerRule",
  DeleteRumApplicationOwnerRule = "DeleteRumApplicationOwnerRule",
  EditRumApplicationOwnerRule = "EditRumApplicationOwnerRule",
  ReadRumApplicationOwnerRule = "ReadRumApplicationOwnerRule",

  CreateService = "CreateService",
  DeleteService = "DeleteService",
  EditService = "EditService",
  ReadService = "ReadService",

  /*
   * Retired: they guarded the links between a service and its telemetry
   * services (the ServiceTelemetryService model), which went when telemetry
   * came to name its service directly. No model, API or page checks them, so
   * they are not offered (isAssignableToTenant: false), and the migration
   * RemoveServiceTelemetryLinkPermissions took them from every team, API key
   * and custom role. The values stay, so a permission an API call still
   * sends parses and shows its title.
   */
  CreateServiceTelemetryService = "CreateServiceTelemetryService",
  DeleteServiceTelemetryService = "DeleteServiceTelemetryService",
  EditServiceTelemetryService = "EditServiceTelemetryService",
  ReadServiceTelemetryService = "ReadServiceTelemetryService",

  // Code Repository
  CreateCodeRepository = "CreateCodeRepository",
  DeleteCodeRepository = "DeleteCodeRepository",
  EditCodeRepository = "EditCodeRepository",
  ReadCodeRepository = "ReadCodeRepository",

  CreateProbeOwnerTeam = "CreateProbeOwnerTeam",
  DeleteProbeOwnerTeam = "DeleteProbeOwnerTeam",
  EditProbeOwnerTeam = "EditProbeOwnerTeam",
  ReadProbeOwnerTeam = "ReadProbeOwnerTeam",

  CreateProbeOwnerUser = "CreateProbeOwnerUser",
  DeleteProbeOwnerUser = "DeleteProbeOwnerUser",
  EditProbeOwnerUser = "EditProbeOwnerUser",
  ReadProbeOwnerUser = "ReadProbeOwnerUser",

  CreateAIAgentOwnerTeam = "CreateAIAgentOwnerTeam",
  DeleteAIAgentOwnerTeam = "DeleteAIAgentOwnerTeam",
  EditAIAgentOwnerTeam = "EditAIAgentOwnerTeam",
  ReadAIAgentOwnerTeam = "ReadAIAgentOwnerTeam",

  CreateAIAgentOwnerUser = "CreateAIAgentOwnerUser",
  DeleteAIAgentOwnerUser = "DeleteAIAgentOwnerUser",
  EditAIAgentOwnerUser = "EditAIAgentOwnerUser",
  ReadAIAgentOwnerUser = "ReadAIAgentOwnerUser",

  CreateTableView = "CreateTableView",
  DeleteTableView = "DeleteTableView",
  EditTableView = "EditTableView",
  ReadTableView = "ReadTableView",

  CreateWorkspaceNotificationRule = "CreateWorkspaceNotificationRule",
  DeleteWorkspaceNotificationRule = "DeleteWorkspaceNotificationRule",
  EditWorkspaceNotificationRule = "EditWorkspaceNotificationRule",
  ReadWorkspaceNotificationRule = "ReadWorkspaceNotificationRule",

  // Workspace Notification Rule Owning Team Permissions
  CreateWorkspaceNotificationRuleOwningTeam = "CreateWorkspaceNotificationRuleOwningTeam",
  DeleteWorkspaceNotificationRuleOwningTeam = "DeleteWorkspaceNotificationRuleOwningTeam",
  EditWorkspaceNotificationRuleOwningTeam = "EditWorkspaceNotificationRuleOwningTeam",
  ReadWorkspaceNotificationRuleOwningTeam = "ReadWorkspaceNotificationRuleOwningTeam",

  CreateVideoCallConnection = "CreateVideoCallConnection",
  DeleteVideoCallConnection = "DeleteVideoCallConnection",
  EditVideoCallConnection = "EditVideoCallConnection",
  ReadVideoCallConnection = "ReadVideoCallConnection",

  CreateWorkspaceNotificationSummary = "CreateWorkspaceNotificationSummary",
  DeleteWorkspaceNotificationSummary = "DeleteWorkspaceNotificationSummary",
  EditWorkspaceNotificationSummary = "EditWorkspaceNotificationSummary",
  ReadWorkspaceNotificationSummary = "ReadWorkspaceNotificationSummary",

  // Alert Episode Permissions
  CreateAlertEpisode = "CreateAlertEpisode",
  DeleteAlertEpisode = "DeleteAlertEpisode",
  EditAlertEpisode = "EditAlertEpisode",
  ReadAlertEpisode = "ReadAlertEpisode",

  // Alert Episode Member Permissions
  CreateAlertEpisodeMember = "CreateAlertEpisodeMember",
  DeleteAlertEpisodeMember = "DeleteAlertEpisodeMember",
  EditAlertEpisodeMember = "EditAlertEpisodeMember",
  ReadAlertEpisodeMember = "ReadAlertEpisodeMember",

  // Alert Grouping Rule Permissions
  CreateAlertGroupingRule = "CreateAlertGroupingRule",
  DeleteAlertGroupingRule = "DeleteAlertGroupingRule",
  EditAlertGroupingRule = "EditAlertGroupingRule",
  ReadAlertGroupingRule = "ReadAlertGroupingRule",

  // Alert Reminder Rule Permissions
  CreateAlertReminderRule = "CreateAlertReminderRule",
  DeleteAlertReminderRule = "DeleteAlertReminderRule",
  EditAlertReminderRule = "EditAlertReminderRule",
  ReadAlertReminderRule = "ReadAlertReminderRule",

  // Alert On-Call Rule Permissions
  CreateAlertOnCallRule = "CreateAlertOnCallRule",
  DeleteAlertOnCallRule = "DeleteAlertOnCallRule",
  EditAlertOnCallRule = "EditAlertOnCallRule",
  ReadAlertOnCallRule = "ReadAlertOnCallRule",

  // Alert On-Call Rule Owning Team Permissions
  CreateAlertOnCallRuleOwningTeam = "CreateAlertOnCallRuleOwningTeam",
  DeleteAlertOnCallRuleOwningTeam = "DeleteAlertOnCallRuleOwningTeam",
  EditAlertOnCallRuleOwningTeam = "EditAlertOnCallRuleOwningTeam",
  ReadAlertOnCallRuleOwningTeam = "ReadAlertOnCallRuleOwningTeam",

  // Alert Incident Rule Permissions
  CreateAlertIncidentRule = "CreateAlertIncidentRule",
  DeleteAlertIncidentRule = "DeleteAlertIncidentRule",
  EditAlertIncidentRule = "EditAlertIncidentRule",
  ReadAlertIncidentRule = "ReadAlertIncidentRule",

  // Alert Owner Rule Permissions
  CreateAlertOwnerRule = "CreateAlertOwnerRule",
  DeleteAlertOwnerRule = "DeleteAlertOwnerRule",
  EditAlertOwnerRule = "EditAlertOwnerRule",
  ReadAlertOwnerRule = "ReadAlertOwnerRule",

  CreateAlertPrivacyRule = "CreateAlertPrivacyRule",
  DeleteAlertPrivacyRule = "DeleteAlertPrivacyRule",
  EditAlertPrivacyRule = "EditAlertPrivacyRule",
  ReadAlertPrivacyRule = "ReadAlertPrivacyRule",

  // Alert Episode On-Call Rule Permissions
  CreateAlertEpisodeOnCallRule = "CreateAlertEpisodeOnCallRule",
  DeleteAlertEpisodeOnCallRule = "DeleteAlertEpisodeOnCallRule",
  EditAlertEpisodeOnCallRule = "EditAlertEpisodeOnCallRule",
  ReadAlertEpisodeOnCallRule = "ReadAlertEpisodeOnCallRule",

  // Alert Episode On-Call Rule Owning Team Permissions
  CreateAlertEpisodeOnCallRuleOwningTeam = "CreateAlertEpisodeOnCallRuleOwningTeam",
  DeleteAlertEpisodeOnCallRuleOwningTeam = "DeleteAlertEpisodeOnCallRuleOwningTeam",
  EditAlertEpisodeOnCallRuleOwningTeam = "EditAlertEpisodeOnCallRuleOwningTeam",
  ReadAlertEpisodeOnCallRuleOwningTeam = "ReadAlertEpisodeOnCallRuleOwningTeam",

  // Alert Episode Owner Rule Permissions
  CreateAlertEpisodeOwnerRule = "CreateAlertEpisodeOwnerRule",
  DeleteAlertEpisodeOwnerRule = "DeleteAlertEpisodeOwnerRule",
  EditAlertEpisodeOwnerRule = "EditAlertEpisodeOwnerRule",
  ReadAlertEpisodeOwnerRule = "ReadAlertEpisodeOwnerRule",

  CreateAlertEpisodePrivacyRule = "CreateAlertEpisodePrivacyRule",
  DeleteAlertEpisodePrivacyRule = "DeleteAlertEpisodePrivacyRule",
  EditAlertEpisodePrivacyRule = "EditAlertEpisodePrivacyRule",
  ReadAlertEpisodePrivacyRule = "ReadAlertEpisodePrivacyRule",

  // Alert Label Rule Permissions
  CreateAlertLabelRule = "CreateAlertLabelRule",
  DeleteAlertLabelRule = "DeleteAlertLabelRule",
  EditAlertLabelRule = "EditAlertLabelRule",
  ReadAlertLabelRule = "ReadAlertLabelRule",

  // Alert Episode Label Rule Permissions
  CreateAlertEpisodeLabelRule = "CreateAlertEpisodeLabelRule",
  DeleteAlertEpisodeLabelRule = "DeleteAlertEpisodeLabelRule",
  EditAlertEpisodeLabelRule = "EditAlertEpisodeLabelRule",
  ReadAlertEpisodeLabelRule = "ReadAlertEpisodeLabelRule",

  // Alert Episode State Timeline Permissions
  CreateAlertEpisodeStateTimeline = "CreateAlertEpisodeStateTimeline",
  DeleteAlertEpisodeStateTimeline = "DeleteAlertEpisodeStateTimeline",
  EditAlertEpisodeStateTimeline = "EditAlertEpisodeStateTimeline",
  ReadAlertEpisodeStateTimeline = "ReadAlertEpisodeStateTimeline",

  // Alert Episode Owner User Permissions
  CreateAlertEpisodeOwnerUser = "CreateAlertEpisodeOwnerUser",
  DeleteAlertEpisodeOwnerUser = "DeleteAlertEpisodeOwnerUser",
  EditAlertEpisodeOwnerUser = "EditAlertEpisodeOwnerUser",
  ReadAlertEpisodeOwnerUser = "ReadAlertEpisodeOwnerUser",

  // Alert Episode Owner Team Permissions
  CreateAlertEpisodeOwnerTeam = "CreateAlertEpisodeOwnerTeam",
  DeleteAlertEpisodeOwnerTeam = "DeleteAlertEpisodeOwnerTeam",
  EditAlertEpisodeOwnerTeam = "EditAlertEpisodeOwnerTeam",
  ReadAlertEpisodeOwnerTeam = "ReadAlertEpisodeOwnerTeam",

  // Alert Episode Internal Note Permissions
  CreateAlertEpisodeInternalNote = "CreateAlertEpisodeInternalNote",
  DeleteAlertEpisodeInternalNote = "DeleteAlertEpisodeInternalNote",
  EditAlertEpisodeInternalNote = "EditAlertEpisodeInternalNote",
  ReadAlertEpisodeInternalNote = "ReadAlertEpisodeInternalNote",

  // Alert Episode Feed Permissions (Edit is retired, as every feed's is: see CreateIncidentFeed)
  CreateAlertEpisodeFeed = "CreateAlertEpisodeFeed",
  EditAlertEpisodeFeed = "EditAlertEpisodeFeed",
  ReadAlertEpisodeFeed = "ReadAlertEpisodeFeed",

  // Incident Episode Permissions
  CreateIncidentEpisode = "CreateIncidentEpisode",
  DeleteIncidentEpisode = "DeleteIncidentEpisode",
  EditIncidentEpisode = "EditIncidentEpisode",
  ReadIncidentEpisode = "ReadIncidentEpisode",

  // Incident Episode Member Permissions
  CreateIncidentEpisodeMember = "CreateIncidentEpisodeMember",
  DeleteIncidentEpisodeMember = "DeleteIncidentEpisodeMember",
  EditIncidentEpisodeMember = "EditIncidentEpisodeMember",
  ReadIncidentEpisodeMember = "ReadIncidentEpisodeMember",

  // Incident Alert (alerts linked to an incident) Permissions
  CreateIncidentAlert = "CreateIncidentAlert",
  DeleteIncidentAlert = "DeleteIncidentAlert",
  EditIncidentAlert = "EditIncidentAlert",
  ReadIncidentAlert = "ReadIncidentAlert",

  /*
   * Form (the Forms product: forms anyone with the link can fill in, whose
   * submissions create incidents or scheduled maintenance events)
   * Permissions. They replaced the incident form permissions, and the
   * migration that moved incident forms into Forms gave every team and API
   * key holding one of those the matching one of these.
   */
  CreateForm = "CreateForm",
  DeleteForm = "DeleteForm",
  EditForm = "EditForm",
  ReadForm = "ReadForm",

  // Form Submission Permissions
  DeleteFormSubmission = "DeleteFormSubmission",
  ReadFormSubmission = "ReadFormSubmission",

  /*
   * Form Domain Permissions: a form's own domains (FormDomain), such as
   * report.acmeinc.com. Edit Form manages them too, as it resets the form's
   * link.
   */
  CreateFormDomain = "CreateFormDomain",
  DeleteFormDomain = "DeleteFormDomain",
  EditFormDomain = "EditFormDomain",
  ReadFormDomain = "ReadFormDomain",

  /*
   * Form Private Users and Single Sign-On: who signs in on the public
   * link of a form that asks its visitors to sign in (#10249).
   */
  CreateFormPrivateUser = "CreateFormPrivateUser",
  DeleteFormPrivateUser = "DeleteFormPrivateUser",
  EditFormPrivateUser = "EditFormPrivateUser",
  ReadFormPrivateUser = "ReadFormPrivateUser",

  CreateFormSSO = "CreateFormSSO",
  DeleteFormSSO = "DeleteFormSSO",
  EditFormSSO = "EditFormSSO",
  ReadFormSSO = "ReadFormSSO",

  CreateFormOIDC = "CreateFormOIDC",
  DeleteFormOIDC = "DeleteFormOIDC",
  EditFormOIDC = "EditFormOIDC",
  ReadFormOIDC = "ReadFormOIDC",

  // Incident Episode State Timeline Permissions
  CreateIncidentEpisodeStateTimeline = "CreateIncidentEpisodeStateTimeline",
  DeleteIncidentEpisodeStateTimeline = "DeleteIncidentEpisodeStateTimeline",
  EditIncidentEpisodeStateTimeline = "EditIncidentEpisodeStateTimeline",
  ReadIncidentEpisodeStateTimeline = "ReadIncidentEpisodeStateTimeline",

  // Incident Episode Owner User Permissions
  CreateIncidentEpisodeOwnerUser = "CreateIncidentEpisodeOwnerUser",
  DeleteIncidentEpisodeOwnerUser = "DeleteIncidentEpisodeOwnerUser",
  EditIncidentEpisodeOwnerUser = "EditIncidentEpisodeOwnerUser",
  ReadIncidentEpisodeOwnerUser = "ReadIncidentEpisodeOwnerUser",

  // Incident Episode Owner Team Permissions
  CreateIncidentEpisodeOwnerTeam = "CreateIncidentEpisodeOwnerTeam",
  DeleteIncidentEpisodeOwnerTeam = "DeleteIncidentEpisodeOwnerTeam",
  EditIncidentEpisodeOwnerTeam = "EditIncidentEpisodeOwnerTeam",
  ReadIncidentEpisodeOwnerTeam = "ReadIncidentEpisodeOwnerTeam",

  // Incident Episode Internal Note Permissions
  CreateIncidentEpisodeInternalNote = "CreateIncidentEpisodeInternalNote",
  DeleteIncidentEpisodeInternalNote = "DeleteIncidentEpisodeInternalNote",
  EditIncidentEpisodeInternalNote = "EditIncidentEpisodeInternalNote",
  ReadIncidentEpisodeInternalNote = "ReadIncidentEpisodeInternalNote",

  // Incident Episode Feed Permissions (Edit is retired, as every feed's is: see CreateIncidentFeed)
  CreateIncidentEpisodeFeed = "CreateIncidentEpisodeFeed",
  EditIncidentEpisodeFeed = "EditIncidentEpisodeFeed",
  ReadIncidentEpisodeFeed = "ReadIncidentEpisodeFeed",

  // Incident Episode Public Note Permissions
  CreateIncidentEpisodePublicNote = "CreateIncidentEpisodePublicNote",
  DeleteIncidentEpisodePublicNote = "DeleteIncidentEpisodePublicNote",
  EditIncidentEpisodePublicNote = "EditIncidentEpisodePublicNote",
  ReadIncidentEpisodePublicNote = "ReadIncidentEpisodePublicNote",

  // Incident Grouping Rule Permissions
  CreateIncidentGroupingRule = "CreateIncidentGroupingRule",
  DeleteIncidentGroupingRule = "DeleteIncidentGroupingRule",
  EditIncidentGroupingRule = "EditIncidentGroupingRule",
  ReadIncidentGroupingRule = "ReadIncidentGroupingRule",

  // Incident On-Call Rule Permissions
  CreateIncidentOnCallRule = "CreateIncidentOnCallRule",
  DeleteIncidentOnCallRule = "DeleteIncidentOnCallRule",
  EditIncidentOnCallRule = "EditIncidentOnCallRule",
  ReadIncidentOnCallRule = "ReadIncidentOnCallRule",

  // Incident On-Call Rule Owning Team Permissions
  CreateIncidentOnCallRuleOwningTeam = "CreateIncidentOnCallRuleOwningTeam",
  DeleteIncidentOnCallRuleOwningTeam = "DeleteIncidentOnCallRuleOwningTeam",
  EditIncidentOnCallRuleOwningTeam = "EditIncidentOnCallRuleOwningTeam",
  ReadIncidentOnCallRuleOwningTeam = "ReadIncidentOnCallRuleOwningTeam",

  // Incident Owner Rule Permissions
  CreateIncidentOwnerRule = "CreateIncidentOwnerRule",
  DeleteIncidentOwnerRule = "DeleteIncidentOwnerRule",
  EditIncidentOwnerRule = "EditIncidentOwnerRule",
  ReadIncidentOwnerRule = "ReadIncidentOwnerRule",

  // Incident Owner Rule Owning Team Permissions
  CreateIncidentOwnerRuleOwningTeam = "CreateIncidentOwnerRuleOwningTeam",
  DeleteIncidentOwnerRuleOwningTeam = "DeleteIncidentOwnerRuleOwningTeam",
  EditIncidentOwnerRuleOwningTeam = "EditIncidentOwnerRuleOwningTeam",
  ReadIncidentOwnerRuleOwningTeam = "ReadIncidentOwnerRuleOwningTeam",

  CreateIncidentPrivacyRule = "CreateIncidentPrivacyRule",
  DeleteIncidentPrivacyRule = "DeleteIncidentPrivacyRule",
  EditIncidentPrivacyRule = "EditIncidentPrivacyRule",
  ReadIncidentPrivacyRule = "ReadIncidentPrivacyRule",

  // Incident Episode On-Call Rule Permissions
  CreateIncidentEpisodeOnCallRule = "CreateIncidentEpisodeOnCallRule",
  DeleteIncidentEpisodeOnCallRule = "DeleteIncidentEpisodeOnCallRule",
  EditIncidentEpisodeOnCallRule = "EditIncidentEpisodeOnCallRule",
  ReadIncidentEpisodeOnCallRule = "ReadIncidentEpisodeOnCallRule",

  // Incident Episode On-Call Rule Owning Team Permissions
  CreateIncidentEpisodeOnCallRuleOwningTeam = "CreateIncidentEpisodeOnCallRuleOwningTeam",
  DeleteIncidentEpisodeOnCallRuleOwningTeam = "DeleteIncidentEpisodeOnCallRuleOwningTeam",
  EditIncidentEpisodeOnCallRuleOwningTeam = "EditIncidentEpisodeOnCallRuleOwningTeam",
  ReadIncidentEpisodeOnCallRuleOwningTeam = "ReadIncidentEpisodeOnCallRuleOwningTeam",

  // Incident Episode Owner Rule Permissions
  CreateIncidentEpisodeOwnerRule = "CreateIncidentEpisodeOwnerRule",
  DeleteIncidentEpisodeOwnerRule = "DeleteIncidentEpisodeOwnerRule",
  EditIncidentEpisodeOwnerRule = "EditIncidentEpisodeOwnerRule",
  ReadIncidentEpisodeOwnerRule = "ReadIncidentEpisodeOwnerRule",

  CreateIncidentEpisodePrivacyRule = "CreateIncidentEpisodePrivacyRule",
  DeleteIncidentEpisodePrivacyRule = "DeleteIncidentEpisodePrivacyRule",
  EditIncidentEpisodePrivacyRule = "EditIncidentEpisodePrivacyRule",
  ReadIncidentEpisodePrivacyRule = "ReadIncidentEpisodePrivacyRule",

  // Incident Label Rule Permissions
  CreateIncidentLabelRule = "CreateIncidentLabelRule",
  DeleteIncidentLabelRule = "DeleteIncidentLabelRule",
  EditIncidentLabelRule = "EditIncidentLabelRule",
  ReadIncidentLabelRule = "ReadIncidentLabelRule",

  // Incident Episode Label Rule Permissions
  CreateIncidentEpisodeLabelRule = "CreateIncidentEpisodeLabelRule",
  DeleteIncidentEpisodeLabelRule = "DeleteIncidentEpisodeLabelRule",
  EditIncidentEpisodeLabelRule = "EditIncidentEpisodeLabelRule",
  ReadIncidentEpisodeLabelRule = "ReadIncidentEpisodeLabelRule",

  // Incident SLA Rule Permissions
  CreateIncidentSlaRule = "CreateIncidentSlaRule",
  DeleteIncidentSlaRule = "DeleteIncidentSlaRule",
  EditIncidentSlaRule = "EditIncidentSlaRule",
  ReadIncidentSlaRule = "ReadIncidentSlaRule",

  // Incident Measurement Permissions
  CreateIncidentMeasurement = "CreateIncidentMeasurement",
  DeleteIncidentMeasurement = "DeleteIncidentMeasurement",
  EditIncidentMeasurement = "EditIncidentMeasurement",
  ReadIncidentMeasurement = "ReadIncidentMeasurement",

  // Incident Measurement Value Permissions
  ReadIncidentMeasurementValue = "ReadIncidentMeasurementValue",

  // Alert Measurement Permissions
  CreateAlertMeasurement = "CreateAlertMeasurement",
  DeleteAlertMeasurement = "DeleteAlertMeasurement",
  EditAlertMeasurement = "EditAlertMeasurement",
  ReadAlertMeasurement = "ReadAlertMeasurement",

  // Alert Measurement Value Permissions
  ReadAlertMeasurementValue = "ReadAlertMeasurementValue",

  // Scheduled Maintenance Measurement Permissions
  CreateScheduledMaintenanceMeasurement = "CreateScheduledMaintenanceMeasurement",
  DeleteScheduledMaintenanceMeasurement = "DeleteScheduledMaintenanceMeasurement",
  EditScheduledMaintenanceMeasurement = "EditScheduledMaintenanceMeasurement",
  ReadScheduledMaintenanceMeasurement = "ReadScheduledMaintenanceMeasurement",

  // Scheduled Maintenance Measurement Value Permissions
  ReadScheduledMaintenanceMeasurementValue = "ReadScheduledMaintenanceMeasurementValue",

  // Incident Reminder Rule Permissions
  CreateIncidentReminderRule = "CreateIncidentReminderRule",
  DeleteIncidentReminderRule = "DeleteIncidentReminderRule",
  EditIncidentReminderRule = "EditIncidentReminderRule",
  ReadIncidentReminderRule = "ReadIncidentReminderRule",

  // Incident SLA Permissions
  CreateIncidentSla = "CreateIncidentSla",
  DeleteIncidentSla = "DeleteIncidentSla",
  EditIncidentSla = "EditIncidentSla",
  ReadIncidentSla = "ReadIncidentSla",

  // Service Level Objective Permissions
  CreateServiceLevelObjective = "CreateServiceLevelObjective",
  DeleteServiceLevelObjective = "DeleteServiceLevelObjective",
  EditServiceLevelObjective = "EditServiceLevelObjective",
  ReadServiceLevelObjective = "ReadServiceLevelObjective",

  // Service Level Objective Burn Rate Rule Permissions
  CreateServiceLevelObjectiveBurnRateRule = "CreateServiceLevelObjectiveBurnRateRule",
  DeleteServiceLevelObjectiveBurnRateRule = "DeleteServiceLevelObjectiveBurnRateRule",
  EditServiceLevelObjectiveBurnRateRule = "EditServiceLevelObjectiveBurnRateRule",
  ReadServiceLevelObjectiveBurnRateRule = "ReadServiceLevelObjectiveBurnRateRule",

  // Service Level Objective Error Budget Policy Tier Permissions
  CreateServiceLevelObjectiveErrorBudgetPolicyTier = "CreateServiceLevelObjectiveErrorBudgetPolicyTier",
  DeleteServiceLevelObjectiveErrorBudgetPolicyTier = "DeleteServiceLevelObjectiveErrorBudgetPolicyTier",
  EditServiceLevelObjectiveErrorBudgetPolicyTier = "EditServiceLevelObjectiveErrorBudgetPolicyTier",
  ReadServiceLevelObjectiveErrorBudgetPolicyTier = "ReadServiceLevelObjectiveErrorBudgetPolicyTier",

  // Service Level Objective Monitor Rule Permissions
  CreateServiceLevelObjectiveMonitorRule = "CreateServiceLevelObjectiveMonitorRule",
  DeleteServiceLevelObjectiveMonitorRule = "DeleteServiceLevelObjectiveMonitorRule",
  EditServiceLevelObjectiveMonitorRule = "EditServiceLevelObjectiveMonitorRule",
  ReadServiceLevelObjectiveMonitorRule = "ReadServiceLevelObjectiveMonitorRule",

  // Service Level Objective Feed Permissions (Edit is retired, as every feed's is: see CreateIncidentFeed)
  CreateServiceLevelObjectiveFeed = "CreateServiceLevelObjectiveFeed",
  EditServiceLevelObjectiveFeed = "EditServiceLevelObjectiveFeed",
  ReadServiceLevelObjectiveFeed = "ReadServiceLevelObjectiveFeed",

  // Service Level Objective Owner User Permissions
  CreateServiceLevelObjectiveOwnerUser = "CreateServiceLevelObjectiveOwnerUser",
  DeleteServiceLevelObjectiveOwnerUser = "DeleteServiceLevelObjectiveOwnerUser",
  EditServiceLevelObjectiveOwnerUser = "EditServiceLevelObjectiveOwnerUser",
  ReadServiceLevelObjectiveOwnerUser = "ReadServiceLevelObjectiveOwnerUser",

  // Service Level Objective Owner Team Permissions
  CreateServiceLevelObjectiveOwnerTeam = "CreateServiceLevelObjectiveOwnerTeam",
  DeleteServiceLevelObjectiveOwnerTeam = "DeleteServiceLevelObjectiveOwnerTeam",
  EditServiceLevelObjectiveOwnerTeam = "EditServiceLevelObjectiveOwnerTeam",
  ReadServiceLevelObjectiveOwnerTeam = "ReadServiceLevelObjectiveOwnerTeam",

  // Service Level Objective Owner Rule Permissions
  CreateServiceLevelObjectiveOwnerRule = "CreateServiceLevelObjectiveOwnerRule",
  DeleteServiceLevelObjectiveOwnerRule = "DeleteServiceLevelObjectiveOwnerRule",
  EditServiceLevelObjectiveOwnerRule = "EditServiceLevelObjectiveOwnerRule",
  ReadServiceLevelObjectiveOwnerRule = "ReadServiceLevelObjectiveOwnerRule",

  // Service Level Objective Label Rule Permissions
  CreateServiceLevelObjectiveLabelRule = "CreateServiceLevelObjectiveLabelRule",
  DeleteServiceLevelObjectiveLabelRule = "DeleteServiceLevelObjectiveLabelRule",
  EditServiceLevelObjectiveLabelRule = "EditServiceLevelObjectiveLabelRule",
  ReadServiceLevelObjectiveLabelRule = "ReadServiceLevelObjectiveLabelRule",

  // Queue (MessageQueue) Permissions
  CreateMessageQueue = "CreateMessageQueue",
  DeleteMessageQueue = "DeleteMessageQueue",
  EditMessageQueue = "EditMessageQueue",
  ReadMessageQueue = "ReadMessageQueue",

  // Queue Owner Team Permissions
  CreateMessageQueueOwnerTeam = "CreateMessageQueueOwnerTeam",
  DeleteMessageQueueOwnerTeam = "DeleteMessageQueueOwnerTeam",
  EditMessageQueueOwnerTeam = "EditMessageQueueOwnerTeam",
  ReadMessageQueueOwnerTeam = "ReadMessageQueueOwnerTeam",

  // Queue Owner User Permissions
  CreateMessageQueueOwnerUser = "CreateMessageQueueOwnerUser",
  DeleteMessageQueueOwnerUser = "DeleteMessageQueueOwnerUser",
  EditMessageQueueOwnerUser = "EditMessageQueueOwnerUser",
  ReadMessageQueueOwnerUser = "ReadMessageQueueOwnerUser",

  // Queue Label Rule Permissions
  CreateMessageQueueLabelRule = "CreateMessageQueueLabelRule",
  DeleteMessageQueueLabelRule = "DeleteMessageQueueLabelRule",
  EditMessageQueueLabelRule = "EditMessageQueueLabelRule",
  ReadMessageQueueLabelRule = "ReadMessageQueueLabelRule",

  // Queue Owner Rule Permissions
  CreateMessageQueueOwnerRule = "CreateMessageQueueOwnerRule",
  DeleteMessageQueueOwnerRule = "DeleteMessageQueueOwnerRule",
  EditMessageQueueOwnerRule = "EditMessageQueueOwnerRule",
  ReadMessageQueueOwnerRule = "ReadMessageQueueOwnerRule",

  /*
   * Wildcard permissions covering all models marked @OperationalResource().
   * These short-circuit table-level checks for that resource class. Scope on
   * the TeamPermission row still applies (All / Owned / Labels).
   */
  ReadAllOperationalResources = "ReadAllOperationalResources",
  EditAllOperationalResources = "EditAllOperationalResources",
  DeleteAllOperationalResources = "DeleteAllOperationalResources",
  CreateAllOperationalResources = "CreateAllOperationalResources",
}

/*
 * EVERY PRODUCT THAT HAS LEVELS OF ITS OWN, AND THE PERMISSION OF EACH
 * LEVEL (#10289).
 *
 * In the products menu's order. A product has a Member level only where
 * Project Member changes something of it: Project Member reads AI / LLM,
 * Inventory and Forms and changes nothing there, so their Member would be
 * their Viewer under another name. Types/Product/ProductLevels reads this
 * for the rule that adds the levels to the products' tables; the
 * permissions' rows (Types/PermissionHelper) and descriptions
 * (Types/PermissionDescriptions) are built from it.
 *
 * Here and not in Types/Product, which reads Permission: the catalog of
 * permissions is built from it.
 */
export interface ProductLevelPermissions {
  product: ProductKey;
  // What the product's roles are called: "Cloud" in Cloud Admin.
  roleName: string;
  admin: Permission;
  member?: Permission | undefined;
  viewer: Permission;
}

export const PRODUCT_LEVEL_PERMISSIONS: ReadonlyArray<ProductLevelPermissions> =
  [
    {
      product: ProductKey.Slos,
      roleName: "SLO",
      admin: Permission.SloAdmin,
      member: Permission.SloMember,
      viewer: Permission.SloViewer,
    },
    {
      product: ProductKey.Llm,
      roleName: "LLM Observability",
      admin: Permission.LlmObservabilityAdmin,
      viewer: Permission.LlmObservabilityViewer,
    },
    {
      product: ProductKey.DataObservability,
      roleName: "Data Observability",
      admin: Permission.DataObservabilityAdmin,
      member: Permission.DataObservabilityMember,
      viewer: Permission.DataObservabilityViewer,
    },
    {
      product: ProductKey.Code,
      roleName: "Code",
      admin: Permission.CodeAdmin,
      member: Permission.CodeMember,
      viewer: Permission.CodeViewer,
    },
    {
      product: ProductKey.Inventory,
      roleName: "Inventory",
      admin: Permission.InventoryAdmin,
      viewer: Permission.InventoryViewer,
    },
    {
      product: ProductKey.Services,
      roleName: "Service",
      admin: Permission.ServiceAdmin,
      member: Permission.ServiceMember,
      viewer: Permission.ServiceViewer,
    },
    {
      product: ProductKey.Databases,
      roleName: "Database",
      admin: Permission.DatabaseAdmin,
      member: Permission.DatabaseMember,
      viewer: Permission.DatabaseViewer,
    },
    {
      product: ProductKey.Queues,
      roleName: "Queue",
      admin: Permission.QueueAdmin,
      member: Permission.QueueMember,
      viewer: Permission.QueueViewer,
    },
    {
      product: ProductKey.Rum,
      roleName: "RUM",
      admin: Permission.RumAdmin,
      member: Permission.RumMember,
      viewer: Permission.RumViewer,
    },
    {
      product: ProductKey.Hosts,
      roleName: "Host",
      admin: Permission.HostAdmin,
      member: Permission.HostMember,
      viewer: Permission.HostViewer,
    },
    {
      product: ProductKey.Kubernetes,
      roleName: "Kubernetes",
      admin: Permission.KubernetesAdmin,
      member: Permission.KubernetesMember,
      viewer: Permission.KubernetesViewer,
    },
    {
      product: ProductKey.Docker,
      roleName: "Docker",
      admin: Permission.DockerAdmin,
      member: Permission.DockerMember,
      viewer: Permission.DockerViewer,
    },
    {
      product: ProductKey.DockerSwarm,
      roleName: "Docker Swarm",
      admin: Permission.DockerSwarmAdmin,
      member: Permission.DockerSwarmMember,
      viewer: Permission.DockerSwarmViewer,
    },
    {
      product: ProductKey.Podman,
      roleName: "Podman",
      admin: Permission.PodmanAdmin,
      member: Permission.PodmanMember,
      viewer: Permission.PodmanViewer,
    },
    {
      product: ProductKey.Proxmox,
      roleName: "Proxmox",
      admin: Permission.ProxmoxAdmin,
      member: Permission.ProxmoxMember,
      viewer: Permission.ProxmoxViewer,
    },
    {
      product: ProductKey.OpenStack,
      roleName: "OpenStack",
      admin: Permission.OpenStackAdmin,
      member: Permission.OpenStackMember,
      viewer: Permission.OpenStackViewer,
    },
    {
      product: ProductKey.VMware,
      roleName: "VMware",
      admin: Permission.VMwareAdmin,
      member: Permission.VMwareMember,
      viewer: Permission.VMwareViewer,
    },
    {
      product: ProductKey.XcpNg,
      roleName: "XCP-ng",
      admin: Permission.XcpNgAdmin,
      member: Permission.XcpNgMember,
      viewer: Permission.XcpNgViewer,
    },
    {
      product: ProductKey.Ceph,
      roleName: "Ceph",
      admin: Permission.CephAdmin,
      member: Permission.CephMember,
      viewer: Permission.CephViewer,
    },
    {
      product: ProductKey.StorageArrays,
      roleName: "Storage Array",
      admin: Permission.StorageArrayAdmin,
      member: Permission.StorageArrayMember,
      viewer: Permission.StorageArrayViewer,
    },
    {
      product: ProductKey.Network,
      roleName: "Network",
      admin: Permission.NetworkAdmin,
      member: Permission.NetworkMember,
      viewer: Permission.NetworkViewer,
    },
    {
      product: ProductKey.IoT,
      roleName: "IoT",
      admin: Permission.IoTAdmin,
      member: Permission.IoTMember,
      viewer: Permission.IoTViewer,
    },
    {
      product: ProductKey.Cloud,
      roleName: "Cloud",
      admin: Permission.CloudAdmin,
      member: Permission.CloudMember,
      viewer: Permission.CloudViewer,
    },
    {
      product: ProductKey.AppPlatforms,
      roleName: "App Platform",
      admin: Permission.AppPlatformAdmin,
      member: Permission.AppPlatformMember,
      viewer: Permission.AppPlatformViewer,
    },
    {
      product: ProductKey.Serverless,
      roleName: "Serverless",
      admin: Permission.ServerlessAdmin,
      member: Permission.ServerlessMember,
      viewer: Permission.ServerlessViewer,
    },
    {
      product: ProductKey.Dashboards,
      roleName: "Dashboard",
      admin: Permission.DashboardAdmin,
      member: Permission.DashboardMember,
      viewer: Permission.DashboardViewer,
    },
    {
      product: ProductKey.Forms,
      roleName: "Form",
      admin: Permission.FormAdmin,
      viewer: Permission.FormViewer,
    },
  ];

/*
 * THE RULES EVERY FIRST LOAD READS, WITHOUT THE TABLE (#12645): whether two
 * lists share a permission, whether a permission can be scoped, and whether
 * a row's labels narrow it. A model's permission check (BaseDatabase
 * /ModelPermission) and the one rule of what a caller holds (HeldPermissions)
 * read them on every page that reads a model, so they are here, with the
 * enum, and not only PermissionHelper's methods: a module that names
 * PermissionHelper loads its table, a title, a group and four flags for
 * each of some 1,850 rows, which these answers read none of.
 * PermissionHelper's methods of the same names answer with these.
 */

// Whether the two lists have a permission in common.
export function doesPermissionsIntersect(
  permissions1: ReadonlyArray<Permission> | null | undefined,
  permissions2: ReadonlyArray<Permission> | null | undefined,
): boolean {
  const second: ReadonlyArray<Permission> = permissions2 || [];

  return (permissions1 || []).some((value: Permission): boolean => {
    return second.includes(value);
  });
}

/*
 * Returns true when a permission can meaningfully be scoped by All / Owned /
 * Labels. Some roles are unconditional project-wide grants — scoping them
 * would create confusing semantics ("Settings Admin but only for owned
 * settings" doesn't compute since settings aren't @OperationalResource).
 * UI hides the scope picker for these; the runtime filter also treats a
 * stray Owned-scoped row of one of these as a broader grant so access
 * isn't accidentally narrowed.
 */
export function isScopeApplicable(permission: Permission): boolean {
  return (
    permission !== Permission.ProjectOwner &&
    permission !== Permission.ProjectAdmin &&
    permission !== Permission.SettingsAdmin &&
    permission !== Permission.SettingsMember &&
    permission !== Permission.SettingsViewer &&
    permission !== Permission.BillingAdmin &&
    permission !== Permission.BillingMember &&
    permission !== Permission.BillingViewer
  );
}

/*
 * WHETHER A ROW'S LABELS NARROW IT: a row that carries labels, whatever
 * scope it is stored with - except one scoped to Owned, which its owners
 * narrow instead, and an All row of a role that cannot be scoped
 * (isScopeApplicable), which reaches the whole project by definition.
 *
 * A row stored as All with labels is limited to its labels, as the
 * dashboard shows it ("Only resources with certain labels"): every
 * label-limited row of an install older than the scope column - which the
 * column's default made All - and a row an API or Terraform caller wrote
 * with labels and no scope are such rows. Read as All, each reached the
 * whole project: a team limited to one customer's incidents read every
 * incident, and an admin limited to some labels could hand their team the
 * permission for the whole project by leaving the scope out.
 */
export function isLimitedToLabels(row: {
  permission: Permission;
  labelIds?: ReadonlyArray<unknown> | null | undefined;
  scope?: PermissionScope | undefined;
}): boolean {
  if ((row.labelIds || []).length === 0) {
    return false;
  }

  if (row.scope === PermissionScope.Owned) {
    return false;
  }

  return !(
    row.scope === PermissionScope.All && !isScopeApplicable(row.permission)
  );
}

/*
 * EVERY PERMISSION'S ROW - its title, its group, and whether a team, an API
 * key or a custom role may be given it - is in Types/PermissionHelper.ts
 * (PermissionHelper's table) since #12645, not in this file. A new
 * permission is a value in the enum above and a row there. Every page loads
 * this file with the models; esbuild puts a module in one chunk whole, so
 * while the rows were here, a page that named PermissionHelper anywhere
 * loaded all of them on its first load.
 */

export interface UserGlobalAccessPermission extends JSONObject {
  projectIds: Array<ObjectID>;
  globalPermissions: Array<Permission>;
  _type: "UserGlobalAccessPermission";
}

export interface UserPermission extends JSONObject {
  _type: "UserPermission";
  permission: Permission;
  labelIds: Array<ObjectID>;
  isBlockPermission?: boolean | undefined;
  /*
   * Scope of this permission row. Absent means `Labels` (legacy default).
   * - `All`: applies project-wide.
   * - `Owned`: applies to resources owned by the user (in *OwnerUser) OR by
   *   this team (in *OwnerTeam) - the row's teamId, never the user's other
   *   teams: a team that may only view what it owns lends its resources to
   *   no other team's grant to change them.
   * - `Labels`: existing allow/block-list label semantics.
   */
  scope?: PermissionScope | undefined;
  /*
   * The team whose permission this row is (AccessTokenService builds one row
   * per TeamPermission). An `Owned` row reaches the resources this team owns
   * (OwnedScopePermission). Absent on rows no team grants - a global
   * permission, the defaults every member holds, an API key's rows - none of
   * which is Owned. An Owned row without it reaches only what the user owns.
   */
  teamId?: ObjectID | undefined;
  /*
   * The name of the team whose block permission this row carries, so block
   * refusals can name the blocking team instead of saying only "your team".
   * Populated for block rows when AccessTokenService builds the set.
   */
  teamName?: string | undefined;
}

export interface UserTenantAccessPermission extends JSONObject {
  _type: "UserTenantAccessPermission";
  projectId: ObjectID;
  permissions: Array<UserPermission>;
  /*
   * True on the set a request across projects gives a project whose SSO
   * requirement the session has not met
   * (UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission): that
   * project is weighed with this set's rows alone, never with the caller's
   * global permissions (DatabaseCommonInteractionPropsUtil
   * .getUserPermissions), so it answers only what Permission
   * .UnAuthorizedSsoUser reads. Absent on every other set.
   */
  isSsoSignInAwaited?: boolean | undefined;
}

export const PermissionsArray: Array<string> = [
  ...new Set(Object.keys(Permission)),
]; // Returns ["Owner", "Administrator"...]

export function instanceOfUserTenantAccessPermission(
  object: any,
): object is UserTenantAccessPermission {
  return object._type === "UserTenantAccessPermission";
}

export function instanceOfUserPermission(
  object: any,
): object is UserPermission {
  return object._type === "UserPermission";
}

export function instanceOfUserGlobalAccessPermission(
  object: any,
): object is UserGlobalAccessPermission {
  return object._type === "UserGlobalAccessPermission";
}

export default Permission;

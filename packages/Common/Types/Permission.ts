// Have "Project" string in the permission to make sure this permission is by Project.
import Dictionary from "./Dictionary";
import PermissionScope from "./Database/AccessControl/PermissionScope";
import BadDataException from "./Exception/BadDataException";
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
 * A permission's row in PermissionHelper's table. What the permission lets
 * its holder do, in words, is in Types/PermissionDescriptions: only the
 * permission pickers, the role cards and the docs show it, and every page
 * loads this file with the models, whose access control names permissions
 * (#12424).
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
 * permissions' names and descriptions below are built from it.
 *
 * Here and not in Types/Product, which reads Permission: the catalog of
 * permissions is built from it as this file loads.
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
 * Each product level's row, built from the table above so every product's
 * levels read alike. Their descriptions are built from it too, in
 * Types/PermissionDescriptions.
 */
const getProductLevelPermissionProps: () => Array<PermissionProps> =
  (): Array<PermissionProps> => {
    return PRODUCT_LEVEL_PERMISSIONS.flatMap(
      (levels: ProductLevelPermissions): Array<PermissionProps> => {
        const props: Array<PermissionProps> = [
          {
            permission: levels.admin,
            title: `${levels.roleName} Admin`,
            isAssignableToTenant: true,
            isAccessControlPermission: false,
            isRolePermission: false,
            group: PermissionGroup.ProductAccess,
          },
        ];

        if (levels.member) {
          props.push({
            permission: levels.member,
            title: `${levels.roleName} Member`,
            isAssignableToTenant: true,
            isAccessControlPermission: false,
            isRolePermission: false,
            group: PermissionGroup.ProductAccess,
          });
        }

        props.push({
          permission: levels.viewer,
          title: `${levels.roleName} Viewer`,
          isAssignableToTenant: true,
          isAccessControlPermission: false,
          isRolePermission: false,
          group: PermissionGroup.ProductAccess,
        });

        return props;
      },
    );
  };

/*
 * PermissionHelper's table, built the first time it is read and kept. It
 * was written out again on each call - some 1,850 rows - to answer one
 * lookup: the title of each permission a refusal names, the title of each
 * row of a permissions table on each render (#12424).
 */
interface PermissionTable {
  // Every row, in the table's order.
  all: ReadonlyArray<PermissionProps>;
  // Each permission's row: the first, were one listed twice.
  byPermission: ReadonlyMap<string, PermissionProps>;
  // The rows a team, an API key or a custom role may be given.
  tenant: ReadonlyArray<PermissionProps>;
  tenantValues: ReadonlySet<string>;
  // The tenant rows that are roles.
  role: ReadonlyArray<PermissionProps>;
  accessControl: ReadonlyArray<PermissionProps>;
  // The permissions with a row that is an access control permission.
  accessControlValues: ReadonlySet<string>;
}

let permissionTable: PermissionTable | null = null;

export class PermissionHelper {
  public static doesPermissionsIntersect(
    permissions1: Array<Permission>,
    permissions2: Array<Permission>,
  ): boolean {
    if (!permissions1) {
      permissions1 = [];
    }

    if (!permissions2) {
      permissions2 = [];
    }
    return (
      permissions1.filter((value: Permission) => {
        return permissions2.includes(value);
      }).length > 0
    );
  }

  public static getIntersectingPermissions(
    permissions1: Array<Permission>,
    permissions2: Array<Permission>,
  ): Array<Permission> {
    return permissions1.filter((value: Permission) => {
      return permissions2.includes(value);
    });
  }

  public static getTenantPermissionProps(): Array<PermissionProps> {
    return [...PermissionHelper.getTable().tenant];
  }

  /*
   * The values a team, an API key or a custom role may be given: the
   * tenant permissions, which every permission picker offers. The rest are
   * OneUptime's own (Logged in User, Customer Support, User, Public and the
   * markers with no props, which it gives where they apply), retired ones
   * that grant nothing, or no permission at all.
   */
  public static getTenantPermissionValues(): Set<string> {
    return new Set<string>(PermissionHelper.getTable().tenantValues);
  }

  // Whether `permission` is one a team, an API key or a custom role may be given.
  public static isAssignableToTenant(permission: unknown): boolean {
    return (
      typeof permission === "string" &&
      PermissionHelper.getTable().tenantValues.has(permission)
    );
  }

  public static getRolePermissionProps(): Array<PermissionProps> {
    return [...PermissionHelper.getTable().role];
  }

  public static getAccessControlPermissionProps(): Array<PermissionProps> {
    return [...PermissionHelper.getTable().accessControl];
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
  public static isScopeApplicable(permission: Permission): boolean {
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
  public static isLimitedToLabels(row: {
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
      row.scope === PermissionScope.All &&
      !this.isScopeApplicable(row.permission)
    );
  }

  public static isAccessControlPermission(permission: Permission): boolean {
    return PermissionHelper.getTable().accessControlValues.has(permission);
  }

  /*
   * Returns permissions that grant access WITHOUT a label restriction.
   * A permission row grants unrestricted access when it carries no labels
   * (whatever its scope: All, Labels, or unset - legacy: empty labels meant
   * no restriction regardless of the permission type), or it is an All row
   * of a role that cannot be scoped. Labels narrow every other row, an All
   * row's too (isLimitedToLabels).
   *
   * Owned-scoped rows are NOT unrestricted — they restrict to owned
   * resources via OwnedScopePermission — but they also don't contribute
   * a label filter, so they are excluded here. AccessControlPermission's
   * early return treats "any unrestricted row" as a broader grant; Owned
   * rows must not trigger that path. The one exception is a role that
   * cannot be scoped at all (isScopeApplicable): its Owned row reaches the
   * whole project, as every other check reads it.
   *
   * We intentionally do NOT consult `isAccessControlPermission` here.
   * The UI allows attaching labels to role permissions like
   * IncidentViewer via the role-based form (with scope=Labels); honoring
   * that requires the filter to look at `scope` + `labelIds`, not the
   * legacy per-permission flag.
   */
  public static getNonAccessControlPermissions(
    userPermissions: Array<UserPermission>,
  ): Array<Permission> {
    return userPermissions
      .filter((i: UserPermission) => {
        /*
         * A role that cannot be scoped (Project Owner, Project Admin, the
         * Settings and Billing roles) reaches the whole project whatever
         * scope a stray row of it carries - as OwnedScopePermission and
         * HeldPermissionsUtil.isProjectWideRow read it - so its Owned row
         * is a grant without a label restriction too.
         */
        if (i.scope === PermissionScope.Owned) {
          return !this.isScopeApplicable(i.permission);
        }
        // All, Labels or unset (legacy default): unless its labels narrow it.
        return !this.isLimitedToLabels(i);
      })
      .map((i: UserPermission) => {
        return i.permission;
      });
  }

  /*
   * Returns permission rows that apply a label-based restriction: the rows
   * whose labels narrow them (isLimitedToLabels) - a row with at least one
   * labelId at any scope but Owned, which OwnedScopePermission handles, and
   * but an All row of a role that cannot be scoped.
   */
  public static getAccessControlPermissions(
    userPermissions: Array<UserPermission>,
  ): Array<UserPermission> {
    return userPermissions.filter((i: UserPermission) => {
      return this.isLimitedToLabels(i);
    });
  }

  // What a permission is called. Its description: Types/PermissionDescriptions.
  public static getTitle(permission: Permission): string {
    const permissionProps: PermissionProps | undefined =
      PermissionHelper.getTable().byPermission.get(permission);

    if (!permissionProps) {
      throw new BadDataException(
        `${permission} does not have permission props`,
      );
    }

    return permissionProps.title;
  }

  public static getPermissionTitles(
    permissions: Array<Permission>,
  ): Array<string> {
    const byPermission: ReadonlyMap<string, PermissionProps> =
      PermissionHelper.getTable().byPermission;
    const titles: Array<string> = [];

    for (const permission of permissions) {
      const permissionProp: PermissionProps | undefined =
        byPermission.get(permission);

      if (permissionProp) {
        titles.push(permissionProp.title);
      }
    }

    return titles;
  }

  /*
   * Every permission's row, in the table's order: a new array each call,
   * which the caller may sort or filter, of rows every caller shares - not
   * to be changed.
   */
  public static getAllPermissionProps(): Array<PermissionProps> {
    return [...PermissionHelper.getTable().all];
  }

  // The table (PermissionTable), built the first time it is read.
  private static getTable(): PermissionTable {
    if (permissionTable) {
      return permissionTable;
    }

    const all: Array<PermissionProps> =
      PermissionHelper.buildAllPermissionProps();
    const byPermission: Map<string, PermissionProps> = new Map<
      string,
      PermissionProps
    >();
    const accessControlValues: Set<string> = new Set<string>();

    for (const props of all) {
      if (!byPermission.has(props.permission)) {
        byPermission.set(props.permission, props);
      }

      if (props.isAccessControlPermission) {
        accessControlValues.add(props.permission);
      }
    }

    const tenant: Array<PermissionProps> = all.filter(
      (props: PermissionProps): boolean => {
        return props.isAssignableToTenant;
      },
    );

    permissionTable = {
      all: all,
      byPermission: byPermission,
      tenant: tenant,
      tenantValues: new Set<string>(
        tenant.map((props: PermissionProps): string => {
          return props.permission;
        }),
      ),
      role: tenant.filter((props: PermissionProps): boolean => {
        return props.isRolePermission;
      }),
      accessControl: all.filter((props: PermissionProps): boolean => {
        return props.isAccessControlPermission;
      }),
      accessControlValues: accessControlValues,
    };

    return permissionTable;
  }

  // The rows as they are written, once for the table (getTable).
  private static buildAllPermissionProps(): Array<PermissionProps> {
    const permissions: Array<PermissionProps> = [
      {
        permission: Permission.ProjectOwner,
        title: "Project Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.ProjectMember,
        title: "Project Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.ProjectAdmin,
        title: "Project Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.IncidentAdmin,
        title: "Incident Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.IncidentMember,
        title: "Incident Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.IncidentViewer,
        title: "Incident Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.AlertAdmin,
        title: "Alert Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.AlertMember,
        title: "Alert Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.AlertViewer,
        title: "Alert Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.MonitorAdmin,
        title: "Monitor Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.MonitorMember,
        title: "Monitor Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.MonitorViewer,
        title: "Monitor Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.StatusPageAdmin,
        title: "Status Page Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.StatusPageMember,
        title: "Status Page Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.StatusPageViewer,
        title: "Status Page Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.OnCallAdmin,
        title: "On-Call Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.OnCallMember,
        title: "On-Call Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.OnCallViewer,
        title: "On-Call Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ScheduledMaintenanceAdmin,
        title: "Scheduled Maintenance Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ScheduledMaintenanceMember,
        title: "Scheduled Maintenance Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ScheduledMaintenanceViewer,
        title: "Scheduled Maintenance Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.TelemetryAdmin,
        title: "Telemetry Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.TelemetryMember,
        title: "Telemetry Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.TelemetryViewer,
        title: "Telemetry Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.SecurityAdmin,
        title: "Security Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.SecurityMember,
        title: "Security Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.SecurityViewer,
        title: "Security Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.SettingsAdmin,
        title: "Settings Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.SettingsMember,
        title: "Settings Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.SettingsViewer,
        title: "Settings Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.BillingAdmin,
        title: "Billing Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.BillingMember,
        title: "Billing Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.BillingViewer,
        title: "Billing Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.Viewer,
        title: "Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.WorkflowAdmin,
        title: "Workflow Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.WorkflowMember,
        title: "Workflow Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.WorkflowViewer,
        title: "Workflow Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.RunbookAdmin,
        title: "Runbook Admin",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.RunbookMember,
        title: "Runbook Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.RunbookViewer,
        title: "Runbook Viewer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ProjectUser,
        title: "Project User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.CurrentUser,
        title: "Logged in User",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.CustomerSupport,
        title: "Customer Support",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.User,
        title: "User",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.Public,
        title: "Public",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },

      {
        permission: Permission.ManageProjectBilling,
        title: "Manage Billing",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.CreateProjectApiKey,
        title: "Create API Key",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectApiKey,
        title: "Delete API Key",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectApiKeyPermissions,
        title: "Edit API Key Permissions",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectApiKey,
        title: "Edit API Key",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectApiKey,
        title: "Read API Key",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateTelemetryIngestionKey,
        title: "Create Ingestion Key",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryIngestionKey,
        title: "Delete Ingestion Key",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryIngestionKey,
        title: "Edit Ingestion Key",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryIngestionKey,
        title: "Read Ingestion Key",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Dashboards.

      {
        permission: Permission.CreateDashboard,
        title: "Create Dashboard",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboard,
        title: "Delete Dashboard",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboard,
        title: "Edit Dashboard",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboard,
        title: "Read Dashboard",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Data Sources.

      {
        permission: Permission.CreateDataSource,
        title: "Create Data Source",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDataSource,
        title: "Delete Data Source",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDataSource,
        title: "Edit Data Source",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDataSource,
        title: "Read Data Source",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Owner Team Permissions
      {
        permission: Permission.CreateDashboardOwnerTeam,
        title: "Create Dashboard Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardOwnerTeam,
        title: "Delete Dashboard Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardOwnerTeam,
        title: "Edit Dashboard Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardOwnerTeam,
        title: "Read Dashboard Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Owner User Permissions
      {
        permission: Permission.CreateDashboardOwnerUser,
        title: "Create Dashboard User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardOwnerUser,
        title: "Delete Dashboard User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardOwnerUser,
        title: "Edit Dashboard User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardOwnerUser,
        title: "Read Dashboard User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Owner Rule Permissions
      {
        permission: Permission.CreateDashboardOwnerRule,
        title: "Create Dashboard Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardOwnerRule,
        title: "Delete Dashboard Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardOwnerRule,
        title: "Edit Dashboard Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardOwnerRule,
        title: "Read Dashboard Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Label Rule Permissions
      {
        permission: Permission.CreateDashboardLabelRule,
        title: "Create Dashboard Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardLabelRule,
        title: "Delete Dashboard Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardLabelRule,
        title: "Edit Dashboard Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardLabelRule,
        title: "Read Dashboard Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Domain permissions.
      {
        permission: Permission.CreateDashboardDomain,
        title: "Create Dashboard Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardDomain,
        title: "Delete Dashboard Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardDomain,
        title: "Edit Dashboard Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardDomain,
        title: "Read Dashboard Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Private User permissions.
      {
        permission: Permission.CreateDashboardPrivateUser,
        title: "Create Dashboard Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardPrivateUser,
        title: "Delete Dashboard Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardPrivateUser,
        title: "Edit Dashboard Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardPrivateUser,
        title: "Read Dashboard Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard SSO (SAML) permissions.
      {
        permission: Permission.CreateDashboardSSO,
        title: "Create Dashboard SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardSSO,
        title: "Delete Dashboard SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardSSO,
        title: "Edit Dashboard SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardSSO,
        title: "Read Dashboard SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard OIDC permissions.
      {
        permission: Permission.CreateDashboardOIDC,
        title: "Create Dashboard OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardOIDC,
        title: "Delete Dashboard OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardOIDC,
        title: "Edit Dashboard OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardOIDC,
        title: "Read Dashboard OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      /*
       * Dashboard Playlist permissions. Playing a playlist takes Read
       * Dashboard Playlist; each of its dashboards is still shown only to
       * someone who may read that dashboard.
       */
      {
        permission: Permission.CreateDashboardPlaylist,
        title: "Create Dashboard Playlist",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardPlaylist,
        title: "Delete Dashboard Playlist",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardPlaylist,
        title: "Edit Dashboard Playlist",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardPlaylist,
        title: "Read Dashboard Playlist",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Table view permissions

      {
        permission: Permission.CreateTableView,
        title: "Create Table View",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteTableView,
        title: "Delete Table View",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditTableView,
        title: "Edit Table View",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadTableView,
        title: "Read Table View",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateProjectLabel,
        title: "Create Label",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectLabel,
        title: "Delete Label",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.AddLabelsToProjectResources,
        title: "Add Label to Resources",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectLabel,
        title: "Edit Label",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectLabel,
        title: "Read Label",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateIncidentState,
        title: "Create Incident State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentState,
        title: "Delete Incident State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentState,
        title: "Edit Incident State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentState,
        title: "Read Incident State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentPostmortemStatus,
        title: "Create Postmortem Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPostmortemStatus,
        title: "Delete Postmortem Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPostmortemStatus,
        title: "Edit Postmortem Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPostmortemStatus,
        title: "Read Postmortem Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertState,
        title: "Create Alert State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertState,
        title: "Delete Alert State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertState,
        title: "Edit Alert State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertState,
        title: "Read Alert State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateWorkspaceNotificationRule,
        title: "Create Workspace Notification Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteWorkspaceNotificationRule,
        title: "Delete Workspace Notification Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditWorkspaceNotificationRule,
        title: "Edit Workspace Notification Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadWorkspaceNotificationRule,
        title: "Read Workspace Notification Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.CreateWorkspaceNotificationRuleOwningTeam,
        title: "Create Workspace Notification Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteWorkspaceNotificationRuleOwningTeam,
        title: "Delete Workspace Notification Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditWorkspaceNotificationRuleOwningTeam,
        title: "Edit Workspace Notification Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadWorkspaceNotificationRuleOwningTeam,
        title: "Read Workspace Notification Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateVideoCallConnection,
        title: "Create Video Call Connection",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteVideoCallConnection,
        title: "Delete Video Call Connection",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditVideoCallConnection,
        title: "Edit Video Call Connection",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadVideoCallConnection,
        title: "Read Video Call Connection",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateWorkspaceNotificationSummary,
        title: "Create Workspace Notification Summary",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteWorkspaceNotificationSummary,
        title: "Delete Workspace Notification Summary",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditWorkspaceNotificationSummary,
        title: "Edit Workspace Notification Summary",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadWorkspaceNotificationSummary,
        title: "Read Workspace Notification Summary",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateIncidentStateTimeline,
        title: "Create Incident State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentStateTimeline,
        title: "Delete Incident State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentStateTimeline,
        title: "Edit Incident State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentStateTimeline,
        title: "Read Incident State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateMonitorFeed,
        title: "Create Monitor Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditMonitorFeed,
        title: "Edit Monitor Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorFeed,
        title: "Read Monitor Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateIncidentFeed,
        title: "Create Incident Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditIncidentFeed,
        title: "Edit Incident Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentFeed,
        title: "Read Incident Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyFeed,
        title: "Create On-Call Policy Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditOnCallDutyPolicyFeed,
        title: "Edit On-Call Policy Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyFeed,
        title: "Read On-Call Policy Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateKubernetesClusterFeed,
        title: "Create Kubernetes Cluster Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditKubernetesClusterFeed,
        title: "Edit Kubernetes Cluster Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterFeed,
        title: "Read Kubernetes Cluster Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerHostFeed,
        title: "Create Docker Host Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditDockerHostFeed,
        title: "Edit Docker Host Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostFeed,
        title: "Read Docker Host Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerSwarmClusterFeed,
        title: "Create Docker Swarm Cluster Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditDockerSwarmClusterFeed,
        title: "Edit Docker Swarm Cluster Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterFeed,
        title: "Read Docker Swarm Cluster Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCephClusterFeed,
        title: "Create Ceph Cluster Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditCephClusterFeed,
        title: "Edit Ceph Cluster Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterFeed,
        title: "Read Ceph Cluster Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayFeed,
        title: "Create Storage Array Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditStorageArrayFeed,
        title: "Edit Storage Array Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayFeed,
        title: "Read Storage Array Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateVMwareVCenterFeed,
        title: "Create vCenter Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditVMwareVCenterFeed,
        title: "Edit vCenter Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterFeed,
        title: "Read vCenter Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDatabaseServerFeed,
        title: "Create Database Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditDatabaseServerFeed,
        title: "Edit Database Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerFeed,
        title: "Read Database Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreatePodmanHostFeed,
        title: "Create Podman Host Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditPodmanHostFeed,
        title: "Edit Podman Host Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostFeed,
        title: "Read Podman Host Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProxmoxClusterFeed,
        title: "Create Proxmox Cluster Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolFeed,
        title: "Create XCP-ng Pool Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudFeed,
        title: "Create OpenStack Cloud Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditProxmoxClusterFeed,
        title: "Edit Proxmox Cluster Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditOpenStackCloudFeed,
        title: "Edit OpenStack Cloud Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterFeed,
        title: "Read Proxmox Cluster Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolFeed,
        title: "Read XCP-ng Pool Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudFeed,
        title: "Read OpenStack Cloud Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHostFeed,
        title: "Create Host Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditHostFeed,
        title: "Edit Host Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostFeed,
        title: "Read Host Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResourceFeed,
        title: "Create Cloud Resource Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditCloudResourceFeed,
        title: "Edit Cloud Resource Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceFeed,
        title: "Read Cloud Resource Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateServiceFeed,
        title: "Create Service Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditServiceFeed,
        title: "Edit Service Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceFeed,
        title: "Read Service Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateServiceAINote,
        title: "Create Service AI Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceAINote,
        title: "Edit Service AI Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceAINote,
        title: "Delete Service AI Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceAINote,
        title: "Read Service AI Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateAlertFeed,
        title: "Create Alert Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditAlertFeed,
        title: "Edit Alert Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertFeed,
        title: "Read Alert Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateScheduledMaintenanceFeed,
        title: "Create Scheduled Maintenance Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditScheduledMaintenanceFeed,
        title: "Edit Scheduled Maintenance Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceFeed,
        title: "Read Scheduled Maintenance Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateAlertStateTimeline,
        title: "Create Alert State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertStateTimeline,
        title: "Delete Alert State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertStateTimeline,
        title: "Edit  Alert State  Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertStateTimeline,
        title: "Read Alert State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateMonitorStatusTimeline,
        title: "Create Monitor Status Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorStatusTimeline,
        title: "Delete Monitor Status Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorStatusTimeline,
        title: "Edit Monitor Status Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorStatusTimeline,
        title: "Read Monitor Status Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.ReadEmailLog,
        title: "Read Email Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadProjectSCIMLog,
        title: "Read Project SCIM Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },
      {
        permission: Permission.ReadStatusPageSCIMLog,
        title: "Read Status Page SCIM Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateProjectMonitorStatus,
        title: "Create Monitor Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteProjectMonitorStatus,
        title: "Delete Monitor Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditProjectMonitorStatus,
        title: "Edit Monitor Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadProjectMonitorStatus,
        title: "Read Monitor Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateStatusPageAnnouncement,
        title: "Create Status Page Announcement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageAnnouncement,
        title: "Delete Status Page Announcement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageAnnouncement,
        title: "Edit Status Page Announcement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageAnnouncement,
        title: "Read Status Page Announcement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageAnnouncementTemplate,
        title: "Create Status Page Announcement Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageAnnouncementTemplate,
        title: "Delete Status Page Announcement Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageAnnouncementTemplate,
        title: "Edit Status Page Announcement Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageAnnouncementTemplate,
        title: "Read Status Page Announcement Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageSubscriberNotificationTemplate,
        title: "Create Subscriber Notification Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageSubscriberNotificationTemplate,
        title: "Delete Subscriber Notification Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageSubscriberNotificationTemplate,
        title: "Edit Subscriber Notification Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageSubscriberNotificationTemplate,
        title: "Read Subscriber Notification Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission:
          Permission.CreateStatusPageSubscriberNotificationTemplateStatusPage,
        title: "Create Status Page Subscriber Notification Template Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission:
          Permission.DeleteStatusPageSubscriberNotificationTemplateStatusPage,
        title: "Delete Status Page Subscriber Notification Template Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission:
          Permission.EditStatusPageSubscriberNotificationTemplateStatusPage,
        title: "Edit Status Page Subscriber Notification Template Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission:
          Permission.ReadStatusPageSubscriberNotificationTemplateStatusPage,
        title: "Read Status Page Subscriber Notification Template Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateProjectDomain,
        title: "Create Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectDomain,
        title: "Delete Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectDomain,
        title: "Edit Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectDomain,
        title: "Read Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateStatusPageHeaderLink,
        title: "Create Header Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageHeaderLink,
        title: "Delete Header Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageHeaderLink,
        title: "Edit Header Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageHeaderLink,
        title: "Read Header Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageFooterLink,
        title: "Create Footer Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageFooterLink,
        title: "Delete Footer Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageFooterLink,
        title: "Edit Footer Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageFooterLink,
        title: "Read Footer Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageResource,
        title: "Create Status Page Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageResource,
        title: "Delete Status Page Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageResource,
        title: "Edit Status Page Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageResource,
        title: "Read Status Page Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageHistoryChartBarColorRule,
        title: "Create Status Page History Chart Bar Color Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageHistoryChartBarColorRule,
        title: "Delete Status Page History Chart Bar Color Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageHistoryChartBarColorRule,
        title: "Edit Status Page History Chart Bar Color Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageHistoryChartBarColorRule,
        title: "Read Status Page History Chart Bar Color Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateWorkflow,
        title: "Create Workflow",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflow,
        title: "Delete Workflow",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflow,
        title: "Edit Workflow",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflow,
        title: "Read Workflow",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      // Workflow Owner Team Permissions
      {
        permission: Permission.CreateWorkflowOwnerTeam,
        title: "Create Workflow Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowOwnerTeam,
        title: "Delete Workflow Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowOwnerTeam,
        title: "Edit Workflow Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowOwnerTeam,
        title: "Read Workflow Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      // Workflow Owner User Permissions
      {
        permission: Permission.CreateWorkflowOwnerUser,
        title: "Create Workflow User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowOwnerUser,
        title: "Delete Workflow User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowOwnerUser,
        title: "Edit Workflow User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowOwnerUser,
        title: "Read Workflow User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      // Workflow Owner Rule Permissions
      {
        permission: Permission.CreateWorkflowOwnerRule,
        title: "Create Workflow Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowOwnerRule,
        title: "Delete Workflow Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowOwnerRule,
        title: "Edit Workflow Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowOwnerRule,
        title: "Read Workflow Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      // Workflow Label Rule Permissions
      {
        permission: Permission.CreateWorkflowLabelRule,
        title: "Create Workflow Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowLabelRule,
        title: "Delete Workflow Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowLabelRule,
        title: "Edit Workflow Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowLabelRule,
        title: "Read Workflow Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      {
        permission: Permission.DeleteProject,
        title: "Delete Project",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.EditProject,
        title: "Edit Project",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.ReadProject,
        title: "Read Project",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },

      {
        permission: Permission.CreateWorkflowVariable,
        title: "Create Workflow Variables",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowVariable,
        title: "Delete Workflow Variables",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowVariable,
        title: "Edit Workflow Variables",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowVariable,
        title: "Read Workflow Variables",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      {
        permission: Permission.CreateWorkflowLog,
        title: "Create Workflow Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowLog,
        title: "Delete Workflow Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowLog,
        title: "Edit Workflow Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowLog,
        title: "Read Workflow Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      {
        permission: Permission.CreateRunbook,
        title: "Create Runbook",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbook,
        title: "Delete Runbook",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbook,
        title: "Edit Runbook",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbook,
        title: "Read Runbook",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunbookExecution,
        title: "Create Runbook Execution",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookExecution,
        title: "Delete Runbook Execution",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookExecution,
        title: "Edit Runbook Execution",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookExecution,
        title: "Read Runbook Execution",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunbookRule,
        title: "Create Runbook Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookRule,
        title: "Delete Runbook Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookRule,
        title: "Edit Runbook Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookRule,
        title: "Read Runbook Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateAutoRemediationRule,
        title: "Create AI Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AutoRemediation,
      },
      {
        permission: Permission.DeleteAutoRemediationRule,
        title: "Delete AI Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AutoRemediation,
      },
      {
        permission: Permission.EditAutoRemediationRule,
        title: "Edit AI Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AutoRemediation,
      },
      {
        permission: Permission.ReadAutoRemediationRule,
        title: "Read AI Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AutoRemediation,
      },

      {
        permission: Permission.CreateRunbookOwnerTeam,
        title: "Create Runbook Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookOwnerTeam,
        title: "Delete Runbook Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookOwnerTeam,
        title: "Edit Runbook Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookOwnerTeam,
        title: "Read Runbook Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunbookOwnerUser,
        title: "Create Runbook User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookOwnerUser,
        title: "Delete Runbook User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookOwnerUser,
        title: "Edit Runbook User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookOwnerUser,
        title: "Read Runbook User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunner,
        title: "Create Runbook Agent",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunner,
        title: "Delete Runbook Agent",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunner,
        title: "Edit Runbook Agent",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunner,
        title: "Read Runbook Agent",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunnerOwnerTeam,
        title: "Create Runbook Agent Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunnerOwnerTeam,
        title: "Delete Runbook Agent Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunnerOwnerTeam,
        title: "Edit Runbook Agent Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunnerOwnerTeam,
        title: "Read Runbook Agent Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunnerOwnerUser,
        title: "Create Runbook Agent User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunnerOwnerUser,
        title: "Delete Runbook Agent User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunnerOwnerUser,
        title: "Edit Runbook Agent User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunnerOwnerUser,
        title: "Read Runbook Agent User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunbookSecret,
        title: "Create Runbook Variable",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookSecret,
        title: "Delete Runbook Variable",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookSecret,
        title: "Edit Runbook Variable",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookSecret,
        title: "Read Runbook Variable",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.ReadAuditLog,
        title: "Read Audit Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AuditLog,
      },

      {
        permission: Permission.CreateStatusPageGroup,
        title: "Create Status Page Group",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageGroup,
        title: "Delete Status Page Group",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageGroup,
        title: "Edit Status Page Group",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageGroup,
        title: "Read Status Page Group",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageDomain,
        title: "Create Status Page Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageDomain,
        title: "Delete Status Page Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageDomain,
        title: "Edit Status Page Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageDomain,
        title: "Read Status Page Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateMonitorGroup,
        title: "Create Monitor Group",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorGroup,
        title: "Delete Monitor Group",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorGroup,
        title: "Edit Monitor Group",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorGroup,
        title: "Read Monitor Group",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateProjectSSO,
        title: "Create Project SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectSSO,
        title: "Delete Project SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectSSO,
        title: "Edit Project SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectSSO,
        title: "Read Project SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateProjectOIDC,
        title: "Create Project OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectOIDC,
        title: "Delete Project OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectOIDC,
        title: "Edit Project OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectOIDC,
        title: "Read Project OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateStatusPageSSO,
        title: "Create Status Page SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageSSO,
        title: "Delete Status Page SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageSSO,
        title: "Edit Status Page SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageSSO,
        title: "Read Status Page SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageOIDC,
        title: "Create Status Page OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageOIDC,
        title: "Delete Status Page OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageOIDC,
        title: "Edit Status Page OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageOIDC,
        title: "Read Status Page OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateProjectSMTPConfig,
        title: "Create SMTP Config",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectSMTPConfig,
        title: "Delete SMTP Config",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectSMTPConfig,
        title: "Edit SMTP Config",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectSMTPConfig,
        title: "Read SMTP Config",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateProjectCallSMSConfig,
        title: "Create Call and SMS",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectCallSMSConfig,
        title: "Delete Call and SMS",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectCallSMSConfig,
        title: "Edit Call and SMS",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectCallSMSConfig,
        title: "Read Call and SMS",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateIncidentSeverity,
        title: "Create Incident Severity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentSeverity,
        title: "Delete Incident Severity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentSeverity,
        title: "Edit Incident Severity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentSeverity,
        title: "Read Incident Severity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertSeverity,
        title: "Create Alert Severity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertSeverity,
        title: "Delete Alert Severity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertSeverity,
        title: "Edit Alert Severity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertSeverity,
        title: "Read Alert Severity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateProjectTeam,
        title: "Create Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.DeleteProjectTeam,
        title: "Delete Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.InviteProjectTeamMembers,
        title: "Invite New Members",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        /*
         * Taking someone out of a team, without deleting it: with Invite New
         * Members, what a team's owners need to look after who is in it
         * when both are limited to the teams they own. Delete Team removes
         * people too, as it always has: deleting a team takes everyone out.
         */
        permission: Permission.RemoveProjectTeamMembers,
        title: "Remove Team Members",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.EditProjectTeamPermissions,
        title: "Edit Team Permissions",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.EditProjectTeam,
        title: "Edit Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.ReadProjectTeam,
        title: "Read Teams",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },

      {
        permission: Permission.CreateProjectMonitor,
        title: "Create Monitor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteProjectMonitor,
        title: "Delete Monitor",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditProjectMonitor,
        title: "Edit Monitor",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadProjectMonitor,
        title: "Read Monitor",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateMonitorTemplate,
        title: "Create Monitor Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorTemplate,
        title: "Delete Monitor Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorTemplate,
        title: "Edit Monitor Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorTemplate,
        title: "Read Monitor Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateIncidentInternalNote,
        title: "Create Incident Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentInternalNote,
        title: "Delete Incident Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentInternalNote,
        title: "Edit Incident Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentInternalNote,
        title: "Read Incident Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Postmortem Action Item Permissions
      {
        permission: Permission.CreateIncidentPostmortemActionItem,
        title: "Create Postmortem Action Item",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPostmortemActionItem,
        title: "Delete Postmortem Action Item",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPostmortemActionItem,
        title: "Edit Postmortem Action Item",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPostmortemActionItem,
        title: "Read Postmortem Action Item",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Postmortem Comment Permissions
      {
        permission: Permission.CreateIncidentPostmortemComment,
        title: "Create Postmortem Comment",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPostmortemComment,
        title: "Delete Postmortem Comment",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPostmortemComment,
        title: "Edit Postmortem Comment",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPostmortemComment,
        title: "Read Postmortem Comment",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Postmortem Version Permissions
      {
        permission: Permission.CreateIncidentPostmortemVersion,
        title: "Create Postmortem Version",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPostmortemVersion,
        title: "Read Postmortem Version",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertInternalNote,
        title: "Create Alert Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertInternalNote,
        title: "Delete Alert Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertInternalNote,
        title: "Edit Alert Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertInternalNote,
        title: "Read Alert Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateIncidentVideoCall,
        title: "Create Incident Video Call",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentVideoCall,
        title: "Delete Incident Video Call",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentVideoCall,
        title: "Read Incident Video Call",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertVideoCall,
        title: "Create Alert Video Call",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertVideoCall,
        title: "Delete Alert Video Call",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertVideoCall,
        title: "Read Alert Video Call",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateIncidentPublicNote,
        title: "Create Incident Status Page Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPublicNote,
        title: "Delete Incident Status Page Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPublicNote,
        title: "Edit Incident Status Page Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPublicNote,
        title: "Read Incident Status Page Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.CreateInvoices,
        title: "Create Invoices",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.DeleteInvoices,
        title: "Delete Invoices",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.EditInvoices,
        title: "Edit Invoices",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.ReadInvoices,
        title: "Read Invoices",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },

      {
        permission: Permission.CreateBillingPaymentMethod,
        title: "Create Payment Method",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.DeleteBillingPaymentMethod,
        title: "Delete Payment Method",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.EditBillingPaymentMethod,
        title: "Edit Payment Method",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.ReadBillingPaymentMethod,
        title: "Read Payment Method",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },

      {
        permission: Permission.ReadProjectOnCallDutyPolicyExecutionLogTimeline,
        title: "Read On-Call Policy Execution Log Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.ReadProjectOnCallDutyPolicyExecutionLog,
        title: "Read On-Call Policy Execution Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.CreateProjectOnCallDutyPolicyExecutionLog,
        /*
         * The permission a run of an on-call policy is created with: to page
         * a policy about an incident, an alert or an episode - a record's
         * Execute On-Call Policy, Page now on a page OneUptime AI holds, a
         * chat's /oneuptime page, the API. Named after what it allows, as
         * the lock on those buttons names it ("You need this permission:
         * Execute On-Call Policies."), not after the row it writes, and never
         * the record's button's own words ("Execute On-Call Policy"), which a
         * translated page draws in its language while it names permissions
         * in English. It was "Execute On-Call Duty Policy" until the product
         * became On-Call (#6817); the plural keeps it apart from the button.
         */
        title: "Execute On-Call Policies",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicyEscalationRuleTeam,
        title: "Create On-Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicyEscalationRuleTeam,
        title: "Delete On-Call Policy Escalation Rule Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicyEscalationRuleTeam,
        title: "Edit On-Call Policy Escalation Rule Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicyEscalationRuleTeam,
        title: "Read On-Call Policy Escalation Rule Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Permissions
      {
        permission: Permission.CreateProjectIncomingCallPolicy,
        title: "Create Incoming Call Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectIncomingCallPolicy,
        title: "Delete Incoming Call Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectIncomingCallPolicy,
        title: "Edit Incoming Call Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectIncomingCallPolicy,
        title: "Read Incoming Call Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Escalation Rule Permissions
      {
        permission: Permission.CreateProjectIncomingCallPolicyEscalationRule,
        title: "Create Incoming Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectIncomingCallPolicyEscalationRule,
        title: "Delete Incoming Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectIncomingCallPolicyEscalationRule,
        title: "Edit Incoming Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectIncomingCallPolicyEscalationRule,
        title: "Read Incoming Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Owner User Permissions
      {
        permission: Permission.CreateIncomingCallPolicyOwnerUser,
        title: "Create Incoming Call Policy User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteIncomingCallPolicyOwnerUser,
        title: "Delete Incoming Call Policy User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditIncomingCallPolicyOwnerUser,
        title: "Edit Incoming Call Policy User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadIncomingCallPolicyOwnerUser,
        title: "Read Incoming Call Policy User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Owner Team Permissions
      {
        permission: Permission.CreateIncomingCallPolicyOwnerTeam,
        title: "Create Incoming Call Policy Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteIncomingCallPolicyOwnerTeam,
        title: "Delete Incoming Call Policy Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditIncomingCallPolicyOwnerTeam,
        title: "Edit Incoming Call Policy Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadIncomingCallPolicyOwnerTeam,
        title: "Read Incoming Call Policy Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // On-Call Policy Label Rule Permissions
      {
        permission: Permission.CreateOnCallDutyPolicyLabelRule,
        title: "Create On-Call Policy Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyLabelRule,
        title: "Delete On-Call Policy Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyLabelRule,
        title: "Edit On-Call Policy Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyLabelRule,
        title: "Read On-Call Policy Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // On-Call Policy Owner Rule Permissions
      {
        permission: Permission.CreateOnCallDutyPolicyOwnerRule,
        title: "Create On-Call Policy Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyOwnerRule,
        title: "Delete On-Call Policy Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyOwnerRule,
        title: "Edit On-Call Policy Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyOwnerRule,
        title: "Read On-Call Policy Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // On-Call Schedule Label Rule Permissions
      {
        permission: Permission.CreateOnCallDutyPolicyScheduleLabelRule,
        title: "Create On-Call Schedule Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleLabelRule,
        title: "Delete On-Call Schedule Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleLabelRule,
        title: "Edit On-Call Schedule Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleLabelRule,
        title: "Read On-Call Schedule Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // On-Call Schedule Owner Rule Permissions
      {
        permission: Permission.CreateOnCallDutyPolicyScheduleOwnerRule,
        title: "Create On-Call Schedule Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleOwnerRule,
        title: "Delete On-Call Schedule Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleOwnerRule,
        title: "Edit On-Call Schedule Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleOwnerRule,
        title: "Read On-Call Schedule Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Label Rule Permissions
      {
        permission: Permission.CreateIncomingCallPolicyLabelRule,
        title: "Create Incoming Call Policy Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteIncomingCallPolicyLabelRule,
        title: "Delete Incoming Call Policy Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditIncomingCallPolicyLabelRule,
        title: "Edit Incoming Call Policy Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadIncomingCallPolicyLabelRule,
        title: "Read Incoming Call Policy Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Owner Rule Permissions
      {
        permission: Permission.CreateIncomingCallPolicyOwnerRule,
        title: "Create Incoming Call Policy Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteIncomingCallPolicyOwnerRule,
        title: "Delete Incoming Call Policy Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditIncomingCallPolicyOwnerRule,
        title: "Edit Incoming Call Policy Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadIncomingCallPolicyOwnerRule,
        title: "Read Incoming Call Policy Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Log Permissions
      {
        permission: Permission.ReadProjectIncomingCallLog,
        title: "Read Incoming Call Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Log Item Permissions
      {
        permission: Permission.ReadProjectIncomingCallLogItem,
        title: "Read Incoming Call Log Item",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission:
          Permission.CreateProjectOnCallDutyPolicyEscalationRuleSchedule,
        title: "Create On-Call Policy Escalation Rule Schedule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission:
          Permission.DeleteProjectOnCallDutyPolicyEscalationRuleSchedule,
        title: "Delete On-Call Policy Escalation Rule Schedule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission:
          Permission.EditProjectOnCallDutyPolicyEscalationRuleSchedule,
        title: "Edit On-Call Policy Escalation Rule Schedule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission:
          Permission.ReadProjectOnCallDutyPolicyEscalationRuleSchedule,
        title: "Read On-Call Policy Escalation Rule Schedule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateMonitorSecret,
        title: "Create Monitor Secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorSecret,
        title: "Delete Monitor Secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorSecret,
        title: "Edit Monitor Secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorSecret,
        title: "Read Monitor Secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateIncomingRequestSecret,
        title: "Create Incoming Request Secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteIncomingRequestSecret,
        title: "Delete Incoming Request Secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditIncomingRequestSecret,
        title: "Edit Incoming Request Secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadIncomingRequestSecret,
        title: "Read Incoming Request Secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicyEscalationRuleUser,
        title: "Create On-Call Policy Escalation Rule User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicyEscalationRuleUser,
        title: "Delete On-Call Policy Escalation Rule User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicyEscalationRuleUser,
        title: "Edit On-Call Policy Escalation Rule User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicyEscalationRuleUser,
        title: "Read On-Call Policy Escalation Rule User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicyEscalationRule,
        title: "Create On-Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicyEscalationRule,
        title: "Delete On-Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicyEscalationRule,
        title: "Edit On-Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicyEscalationRule,
        title: "Read On-Call Policy Escalation Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.ReadOnCallDutyPolicyTimeLog,
        title: "Create On-Call Policy Time Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyUserOverride,
        title: "Create On-Call Policy User Override",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyUserOverride,
        title: "Delete On-Call Policy User Override",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyUserOverride,
        title: "Edit On-Call Policy User Override",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyUserOverride,
        title: "Read On-Call Policy User Override",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      /*
       * Not a role (isRolePermission false), so no default role gains it:
       * the roles that manage overrides already manage everyone's, and
       * the people a team may cover for are given on purpose.
       */
      {
        permission: Permission.ManageTeamOnCallDutyPolicyUserOverride,
        title: "Manage On-Call Policy User Overrides for Own Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicy,
        title: "Create On-Call Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicy,
        title: "Delete On-Call Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicy,
        title: "Edit On-Call Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicy,
        title: "Read On-Call Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      /*
       * isRolePermission is false on both of these deliberately, and it is not a
       * stylistic choice. A true value would file them under
       * getRolePermissionProps(), which is the list every default project role
       * is built from - so the ability to read and rewrite a colleague's paging
       * configuration would arrive silently with an existing role rather than
       * being handed out on purpose. They are granular permissions an
       * administrator opts into, held by nobody until somebody grants them.
       *
       * isAccessControlPermission is false because the rows these gate carry no
       * label column; there is nothing for a label-scoped grant to narrow, and
       * claiming otherwise would offer an administrator a scoping control that
       * silently does nothing.
       */
      {
        permission: Permission.ReadProjectUserNotificationRule,
        title: "Read User Notification Rules",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectUserNotificationRule,
        title: "Edit User Notification Rules",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      /*
       * isRolePermission false for the same reason as the two above: a true
       * value would file it under getRolePermissionProps(), the list every
       * default project role is built from, and the ability to put a new phone
       * number on a colleague's account would then arrive silently with an
       * existing role rather than being handed out on purpose.
       */
      {
        permission: Permission.ManageProjectUserNotificationMethod,
        title: "Manage User Notification Methods",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicySchedule,
        title: "Create On-Call Schedule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicySchedule,
        title: "Delete On-Call Schedule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicySchedule,
        title: "Edit On-Call Schedule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicySchedule,
        title: "Read On-Call Schedule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectStatusPage,
        title: "Create Status Page",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteProjectStatusPage,
        title: "Delete Status Page",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditProjectStatusPage,
        title: "Edit Status Page",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadProjectStatusPage,
        title: "Read Status Page",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateProjectProbe,
        title: "Create Probe",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.DeleteProjectProbe,
        title: "Delete Probe",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.EditProjectProbe,
        title: "Edit Probe",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.ReadProjectProbe,
        title: "Read Probe",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },

      {
        permission: Permission.CreateProjectAIAgent,
        title: "Create AI Agent",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteProjectAIAgent,
        title: "Delete AI Agent",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditProjectAIAgent,
        title: "Edit AI Agent",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadProjectAIAgent,
        title: "Read AI Agent",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateProjectAIAgentTask,
        title: "Create AI Agent Task",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteProjectAIAgentTask,
        title: "Delete AI Agent Task",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditProjectAIAgentTask,
        title: "Edit AI Agent Task",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadProjectAIAgentTask,
        title: "Read AI Agent Task",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateProjectLlm,
        title: "Create LLM",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteProjectLlm,
        title: "Delete LLM",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditProjectLlm,
        title: "Edit LLM",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadProjectLlm,
        title: "Read LLM",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateTelemetryService,
        title: "Create Inventory Item",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryService,
        title: "Delete Inventory Item",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryService,
        title: "Edit Inventory Item",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryService,
        title: "Read Inventory Item",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateMonitorGroupResource,
        title: "Create Monitor Group Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorGroupResource,
        title: "Delete Monitor Group Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorGroupResource,
        title: "Edit Monitor Group Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorGroupResource,
        title: "Read Monitor Group Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyCustomField,
        title: "Create On-Call Policy Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyCustomField,
        title: "Delete On-Call Policy Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyCustomField,
        title: "Edit On-Call Policy Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyCustomField,
        title: "Read On-Call Policy Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyScheduleLayer,
        title: "Create On-Call Schedule Layer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleLayer,
        title: "Delete On-Call Schedule Layer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleLayer,
        title: "Edit On-Call Schedule Layer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleLayer,
        title: "Read On-Call Schedule Layer",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.CreateOnCallDutyPolicyScheduleLayerUser,
        title: "Create On-Call Schedule Layer User",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleLayerUser,
        title: "Delete On-Call Schedule Layer User",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditOnCallDutyPolicyScheduleLayerUser,
        title: "Edit On-Call Schedule Layer User",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleLayerUser,
        title: "Read On-Call Schedule Layer User",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateMonitorCustomField,
        title: "Create Monitor Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorCustomField,
        title: "Delete Monitor Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorCustomField,
        title: "Edit Monitor Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorCustomField,
        title: "Read Monitor Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateTeamCustomField,
        title: "Create Team Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.DeleteTeamCustomField,
        title: "Delete Team Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.EditTeamCustomField,
        title: "Edit Team Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.ReadTeamCustomField,
        title: "Read Team Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },

      {
        permission: Permission.CreateIncidentCustomField,
        title: "Create Incident Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentCustomField,
        title: "Delete Incident Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentCustomField,
        title: "Edit Incident Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentCustomField,
        title: "Read Incident Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertCustomField,
        title: "Create Alert Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertCustomField,
        title: "Delete Alert Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertCustomField,
        title: "Edit Alert Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertCustomField,
        title: "Read Alert Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateTeamMemberCustomField,
        title: "Create Team Member Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.DeleteTeamMemberCustomField,
        title: "Delete Team Member Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.EditTeamMemberCustomField,
        title: "Edit Team Member Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.ReadTeamMemberCustomField,
        title: "Read Team Member Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },

      {
        permission: Permission.CreateStatusPageCustomField,
        title: "Create Status Page Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageCustomField,
        title: "Delete Status Page Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageCustomField,
        title: "Edit Status Page Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageCustomField,
        title: "Read Status Page Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateScheduledMaintenanceCustomField,
        title: "Create Scheduled Maintenance Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceCustomField,
        title: "Delete Scheduled Maintenance Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceCustomField,
        title: "Edit Scheduled Maintenance Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceCustomField,
        title: "Read Scheduled Maintenance Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.ReadSmsLog,
        title: "Read SMS Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadWhatsAppLog,
        title: "Read WhatsApp Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadTelegramLog,
        title: "Read Telegram Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadCallLog,
        title: "Read Call Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadPushLog,
        title: "Read Push Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadWebhookLog,
        title: "Read Webhook Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadWorkspaceNotificationLog,
        title: "Read Workspace Notification Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadLlmLog,
        title: "Read LLM Log",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.CreateMonitorProbe,
        title: "Create Monitor Probe",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorProbe,
        title: "Delete Monitor Probe",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorProbe,
        title: "Edit Monitor Probe",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorProbe,
        title: "Read Monitor Probe",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateTelemetryServiceLog,
        title: "Create Logs",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryServiceLog,
        title: "Delete Logs",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryServiceLog,
        title: "Edit Logs",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryServiceLog,
        title: "Read Logs",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Security Event Permissions
      {
        permission: Permission.CreateSecurityEvent,
        title: "Create Security Event",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityEvent,
        title: "Delete Security Event",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityEvent,
        title: "Edit Security Event",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityEvent,
        title: "Read Security Event",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Detection Rule Permissions
      {
        permission: Permission.CreateProjectDetectionRule,
        title: "Create Detection Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteProjectDetectionRule,
        title: "Delete Detection Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditProjectDetectionRule,
        title: "Edit Detection Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadProjectDetectionRule,
        title: "Read Detection Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Threat Intel Feed Permissions
      {
        permission: Permission.CreateProjectThreatIntelFeed,
        title: "Create Threat Intel Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteProjectThreatIntelFeed,
        title: "Delete Threat Intel Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditProjectThreatIntelFeed,
        title: "Edit Threat Intel Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadProjectThreatIntelFeed,
        title: "Read Threat Intel Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Permissions
      {
        permission: Permission.CreateSecurityCase,
        title: "Create Security Case",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCase,
        title: "Delete Security Case",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCase,
        title: "Edit Security Case",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCase,
        title: "Read Security Case",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Note Permissions
      {
        permission: Permission.CreateSecurityCaseNote,
        title: "Create Security Case Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseNote,
        title: "Delete Security Case Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseNote,
        title: "Edit Security Case Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseNote,
        title: "Read Security Case Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Feed Permissions
      {
        permission: Permission.ReadSecurityCaseFeed,
        title: "Read Security Case Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Task Permissions
      {
        permission: Permission.CreateSecurityCaseTask,
        title: "Create Security Case Task",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseTask,
        title: "Delete Security Case Task",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseTask,
        title: "Edit Security Case Task",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseTask,
        title: "Read Security Case Task",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Step Check Permissions
      {
        permission: Permission.ReadSecurityCaseStepCheck,
        title: "Read Security Case Step Check",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Pull Request Permissions
      {
        permission: Permission.CreateSecurityCasePullRequest,
        title: "Create Security Case Pull Request",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCasePullRequest,
        title: "Delete Security Case Pull Request",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCasePullRequest,
        title: "Read Security Case Pull Request",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case AI Action Permissions
      {
        permission: Permission.ReadSecurityCaseAiAction,
        title: "Read Security Case AI Action",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Evidence Permissions
      {
        permission: Permission.CreateSecurityCaseEvidence,
        title: "Create Security Case Evidence",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseEvidence,
        title: "Delete Security Case Evidence",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseEvidence,
        title: "Edit Security Case Evidence",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseEvidence,
        title: "Read Security Case Evidence",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Status Permissions
      {
        permission: Permission.CreateSecurityCaseStatus,
        title: "Create Security Case Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseStatus,
        title: "Delete Security Case Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseStatus,
        title: "Edit Security Case Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseStatus,
        title: "Read Security Case Status",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Priority Permissions
      {
        permission: Permission.CreateSecurityCasePriority,
        title: "Create Security Case Priority",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCasePriority,
        title: "Delete Security Case Priority",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCasePriority,
        title: "Edit Security Case Priority",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCasePriority,
        title: "Read Security Case Priority",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Note Template Permissions
      {
        permission: Permission.CreateSecurityCaseNoteTemplate,
        title: "Create Security Case Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseNoteTemplate,
        title: "Delete Security Case Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseNoteTemplate,
        title: "Edit Security Case Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseNoteTemplate,
        title: "Read Security Case Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Custom Field Permissions
      {
        permission: Permission.CreateSecurityCaseCustomField,
        title: "Create Security Case Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseCustomField,
        title: "Delete Security Case Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseCustomField,
        title: "Edit Security Case Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseCustomField,
        title: "Read Security Case Custom Field",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Detection Permissions
      {
        permission: Permission.DeleteSecurityDetection,
        title: "Delete Security Detection",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityDetection,
        title: "Read Security Detection",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Playbook Permissions
      {
        permission: Permission.CreateSecurityPlaybook,
        title: "Create Security Playbook",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityPlaybook,
        title: "Delete Security Playbook",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityPlaybook,
        title: "Edit Security Playbook",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityPlaybook,
        title: "Read Security Playbook",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Playbook Run Permissions
      {
        permission: Permission.CreateSecurityPlaybookRun,
        title: "Run Security Playbook",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityPlaybookRun,
        title: "Approve Security Playbook Steps",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityPlaybookRun,
        title: "Read Security Playbook Run",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Blocklist Permissions
      {
        permission: Permission.CreateSecurityBlock,
        title: "Create Security Block",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityBlock,
        title: "Edit Security Block",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityBlock,
        title: "Read Security Block",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Blocklist Feed Permissions
      {
        permission: Permission.CreateSecurityBlocklistFeed,
        title: "Create Security Blocklist Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityBlocklistFeed,
        title: "Delete Security Blocklist Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityBlocklistFeed,
        title: "Edit Security Blocklist Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityBlocklistFeed,
        title: "Read Security Blocklist Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Erasure Request Permissions (#10908)
      {
        permission: Permission.CreateSecurityUserErasureRequest,
        title: "Create Security Erasure Request",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityUserErasureRequest,
        title: "Read Security Erasure Request",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Permissions
      {
        permission: Permission.CreateDataStore,
        title: "Create Data Store",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStore,
        title: "Delete Data Store",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStore,
        title: "Edit Data Store",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStore,
        title: "Read Data Store",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Finding Permissions
      {
        permission: Permission.DeleteDataStoreFinding,
        title: "Delete Data Store Finding",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreFinding,
        title: "Edit Data Store Finding",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreFinding,
        title: "Read Data Store Finding",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Access Permissions
      {
        permission: Permission.DeleteDataStoreAccess,
        title: "Delete Data Store Access",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreAccess,
        title: "Read Data Store Access",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Identity Permissions
      {
        permission: Permission.ReadDataSecurityIdentity,
        title: "Read Data Security Identity",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Flow Permissions
      {
        permission: Permission.DeleteDataSecurityFlow,
        title: "Delete Data Flow",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityFlow,
        title: "Read Data Flow",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Issue Permissions
      {
        permission: Permission.DeleteDataSecurityIssue,
        title: "Delete Data Security Issue",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecurityIssue,
        title: "Edit Data Security Issue",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityIssue,
        title: "Read Data Security Issue",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Issue Feed Permissions
      {
        permission: Permission.ReadDataSecurityIssueFeed,
        title: "Read Data Security Issue Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security AI Permissions
      {
        permission: Permission.ReadDataSecurityAiProposal,
        title: "Read Data Security AI Proposal",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityAiDecision,
        title: "Read Data Security AI Decision",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Scan Permissions
      {
        permission: Permission.DeleteDataSecurityScan,
        title: "Delete Data Security Scan",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityScan,
        title: "Read Data Security Scan",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Custom Data Type Permissions
      {
        permission: Permission.CreateDataSecurityCustomDataType,
        title: "Create Custom Data Type",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataSecurityCustomDataType,
        title: "Delete Custom Data Type",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecurityCustomDataType,
        title: "Edit Custom Data Type",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityCustomDataType,
        title: "Read Custom Data Type",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Check Setting Permissions
      {
        permission: Permission.CreateDataSecurityCheckSetting,
        title: "Create Data Security Check Setting",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataSecurityCheckSetting,
        title: "Delete Data Security Check Setting",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecurityCheckSetting,
        title: "Edit Data Security Check Setting",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityCheckSetting,
        title: "Read Data Security Check Setting",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Residency Rule Permissions
      {
        permission: Permission.CreateDataSecurityResidencyRule,
        title: "Create Residency Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataSecurityResidencyRule,
        title: "Delete Residency Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecurityResidencyRule,
        title: "Edit Residency Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityResidencyRule,
        title: "Read Residency Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Setting Permissions
      {
        permission: Permission.CreateDataSecuritySetting,
        title: "Create Data Security Setting",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataSecuritySetting,
        title: "Delete Data Security Setting",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecuritySetting,
        title: "Edit Data Security Setting",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecuritySetting,
        title: "Read Data Security Setting",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store User Owner Permissions
      {
        permission: Permission.CreateDataStoreOwnerUser,
        title: "Create Data Store User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStoreOwnerUser,
        title: "Delete Data Store User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreOwnerUser,
        title: "Edit Data Store User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreOwnerUser,
        title: "Read Data Store User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Team Owner Permissions
      {
        permission: Permission.CreateDataStoreOwnerTeam,
        title: "Create Data Store Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStoreOwnerTeam,
        title: "Delete Data Store Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreOwnerTeam,
        title: "Edit Data Store Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreOwnerTeam,
        title: "Read Data Store Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Owner Rule Permissions
      {
        permission: Permission.CreateDataStoreOwnerRule,
        title: "Create Data Store Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStoreOwnerRule,
        title: "Delete Data Store Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreOwnerRule,
        title: "Edit Data Store Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreOwnerRule,
        title: "Read Data Store Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Label Rule Permissions
      {
        permission: Permission.CreateDataStoreLabelRule,
        title: "Create Data Store Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStoreLabelRule,
        title: "Delete Data Store Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreLabelRule,
        title: "Edit Data Store Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreLabelRule,
        title: "Read Data Store Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Table User Owner Permissions
      {
        permission: Permission.CreateDataAssetOwnerUser,
        title: "Create Table User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAssetOwnerUser,
        title: "Delete Table User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAssetOwnerUser,
        title: "Edit Table User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetOwnerUser,
        title: "Read Table User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Table Team Owner Permissions
      {
        permission: Permission.CreateDataAssetOwnerTeam,
        title: "Create Table Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAssetOwnerTeam,
        title: "Delete Table Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAssetOwnerTeam,
        title: "Edit Table Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetOwnerTeam,
        title: "Read Table Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Pipeline User Owner Permissions
      {
        permission: Permission.CreateDataPipelineOwnerUser,
        title: "Create Pipeline User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataPipelineOwnerUser,
        title: "Delete Pipeline User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataPipelineOwnerUser,
        title: "Edit Pipeline User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataPipelineOwnerUser,
        title: "Read Pipeline User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Pipeline Team Owner Permissions
      {
        permission: Permission.CreateDataPipelineOwnerTeam,
        title: "Create Pipeline Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataPipelineOwnerTeam,
        title: "Delete Pipeline Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataPipelineOwnerTeam,
        title: "Edit Pipeline Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataPipelineOwnerTeam,
        title: "Read Pipeline Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Table Owner Rule Permissions
      {
        permission: Permission.CreateDataAssetOwnerRule,
        title: "Create Table Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAssetOwnerRule,
        title: "Delete Table Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAssetOwnerRule,
        title: "Edit Table Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetOwnerRule,
        title: "Read Table Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Pipeline Owner Rule Permissions
      {
        permission: Permission.CreateDataPipelineOwnerRule,
        title: "Create Pipeline Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataPipelineOwnerRule,
        title: "Delete Pipeline Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataPipelineOwnerRule,
        title: "Edit Pipeline Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataPipelineOwnerRule,
        title: "Read Pipeline Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Table Label Rule Permissions
      {
        permission: Permission.CreateDataAssetLabelRule,
        title: "Create Table Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAssetLabelRule,
        title: "Delete Table Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAssetLabelRule,
        title: "Edit Table Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetLabelRule,
        title: "Read Table Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Data Store Feed Permissions
      {
        permission: Permission.CreateDataStoreFeed,
        title: "Create Data Store Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreFeed,
        title: "Read Data Store Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Log Pipeline Permissions
      {
        permission: Permission.CreateProjectLogPipeline,
        title: "Create Log Pipeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogPipeline,
        title: "Delete Log Pipeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogPipeline,
        title: "Edit Log Pipeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogPipeline,
        title: "Read Log Pipeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Log Pipeline Processor Permissions
      {
        permission: Permission.CreateProjectLogPipelineProcessor,
        title: "Create Log Pipeline Processor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogPipelineProcessor,
        title: "Delete Log Pipeline Processor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogPipelineProcessor,
        title: "Edit Log Pipeline Processor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogPipelineProcessor,
        title: "Read Log Pipeline Processor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Log Drop Filter Permissions
      {
        permission: Permission.CreateProjectLogDropFilter,
        title: "Create Log Drop Filter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogDropFilter,
        title: "Delete Log Drop Filter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogDropFilter,
        title: "Edit Log Drop Filter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogDropFilter,
        title: "Read Log Drop Filter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Log Scrub Rule Permissions
      {
        permission: Permission.CreateProjectLogScrubRule,
        title: "Create Log Scrub Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogScrubRule,
        title: "Delete Log Scrub Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogScrubRule,
        title: "Edit Log Scrub Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogScrubRule,
        title: "Read Log Scrub Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Log Recording Rule Permissions (derived metrics from logs)
      {
        permission: Permission.CreateProjectLogRecordingRule,
        title: "Create Log Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogRecordingRule,
        title: "Delete Log Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogRecordingRule,
        title: "Edit Log Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogRecordingRule,
        title: "Read Log Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Metric Pipeline Rule Permissions
      {
        permission: Permission.CreateProjectMetricPipelineRule,
        title: "Create Metric Pipeline Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectMetricPipelineRule,
        title: "Delete Metric Pipeline Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectMetricPipelineRule,
        title: "Edit Metric Pipeline Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectMetricPipelineRule,
        title: "Read Metric Pipeline Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // LLM Cost Budget Permissions
      {
        permission: Permission.CreateProjectLlmCostBudget,
        title: "Create LLM Cost Budget",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLlmCostBudget,
        title: "Delete LLM Cost Budget",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLlmCostBudget,
        title: "Edit LLM Cost Budget",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLlmCostBudget,
        title: "Read LLM Cost Budget",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // LLM Model Price Permissions
      {
        permission: Permission.CreateProjectLlmModelPrice,
        title: "Create LLM Model Price",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLlmModelPrice,
        title: "Delete LLM Model Price",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLlmModelPrice,
        title: "Edit LLM Model Price",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLlmModelPrice,
        title: "Read LLM Model Price",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Metric Recording Rule Permissions (derived metrics)
      {
        permission: Permission.CreateProjectMetricRecordingRule,
        title: "Create Metric Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectMetricRecordingRule,
        title: "Delete Metric Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectMetricRecordingRule,
        title: "Edit Metric Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectMetricRecordingRule,
        title: "Read Metric Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Pipeline Permissions
      {
        permission: Permission.CreateProjectTracePipeline,
        title: "Create Trace Pipeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTracePipeline,
        title: "Delete Trace Pipeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTracePipeline,
        title: "Edit Trace Pipeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTracePipeline,
        title: "Read Trace Pipeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Pipeline Processor Permissions
      {
        permission: Permission.CreateProjectTracePipelineProcessor,
        title: "Create Trace Pipeline Processor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTracePipelineProcessor,
        title: "Delete Trace Pipeline Processor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTracePipelineProcessor,
        title: "Edit Trace Pipeline Processor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTracePipelineProcessor,
        title: "Read Trace Pipeline Processor",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Drop Filter Permissions
      {
        permission: Permission.CreateProjectTraceDropFilter,
        title: "Create Trace Drop Filter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTraceDropFilter,
        title: "Delete Trace Drop Filter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTraceDropFilter,
        title: "Edit Trace Drop Filter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTraceDropFilter,
        title: "Read Trace Drop Filter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Scrub Rule Permissions
      {
        permission: Permission.CreateProjectTraceScrubRule,
        title: "Create Trace Scrub Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTraceScrubRule,
        title: "Delete Trace Scrub Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTraceScrubRule,
        title: "Edit Trace Scrub Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTraceScrubRule,
        title: "Read Trace Scrub Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Recording Rule Permissions (derived metrics from spans)
      {
        permission: Permission.CreateProjectTraceRecordingRule,
        title: "Create Trace Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTraceRecordingRule,
        title: "Delete Trace Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTraceRecordingRule,
        title: "Edit Trace Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTraceRecordingRule,
        title: "Read Trace Recording Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetryException,
        title: "Create Exceptions",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryException,
        title: "Delete Exceptions",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryException,
        title: "Edit Exceptions",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryException,
        title: "Read Exceptions",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetrySourceMap,
        title: "Create Telemetry Source Map",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetrySourceMap,
        title: "Delete Telemetry Source Map",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetrySourceMap,
        title: "Edit Telemetry Source Map",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetrySourceMap,
        title: "Read Telemetry Source Map",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetryDsym,
        title: "Create Telemetry dSYM",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryDsym,
        title: "Delete Telemetry dSYM",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryDsym,
        title: "Edit Telemetry dSYM",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryDsym,
        title: "Read Telemetry dSYM",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProbeOwnerTeam,
        title: "Create Probe Owner Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.DeleteProbeOwnerTeam,
        title: "Delete Probe Owner Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.EditProbeOwnerTeam,
        title: "Edit Probe Owner Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.ReadProbeOwnerTeam,
        title: "Read Probe Owner Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },

      {
        permission: Permission.CreateProbeOwnerUser,
        title: "Create Probe Owner User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.DeleteProbeOwnerUser,
        title: "Delete Probe Owner User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.EditProbeOwnerUser,
        title: "Edit Probe Owner User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.ReadProbeOwnerUser,
        title: "Read Probe Owner User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },

      {
        permission: Permission.CreateAIAgentOwnerTeam,
        title: "Create AI Agent Owner Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteAIAgentOwnerTeam,
        title: "Delete AI Agent Owner Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditAIAgentOwnerTeam,
        title: "Edit AI Agent Owner Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadAIAgentOwnerTeam,
        title: "Read AI Agent Owner Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateAIAgentOwnerUser,
        title: "Create AI Agent Owner User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteAIAgentOwnerUser,
        title: "Delete AI Agent Owner User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditAIAgentOwnerUser,
        title: "Edit AI Agent Owner User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadAIAgentOwnerUser,
        title: "Read AI Agent Owner User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateKubernetesCluster,
        title: "Create Kubernetes Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesCluster,
        title: "Delete Kubernetes Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesCluster,
        title: "Edit Kubernetes Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesCluster,
        title: "Read Kubernetes Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerHost,
        title: "Create Docker Host",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHost,
        title: "Delete Docker Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHost,
        title: "Edit Docker Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHost,
        title: "Read Docker Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDevice,
        title: "Create Network Device",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDevice,
        title: "Delete Network Device",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDevice,
        title: "Edit Network Device",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDevice,
        title: "Read Network Device",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceDiscoveryScan,
        title: "Create Network Device Discovery Scan",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceDiscoveryScan,
        title: "Delete Network Device Discovery Scan",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceDiscoveryScan,
        title: "Edit Network Device Discovery Scan",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceDiscoveryScan,
        title: "Read Network Device Discovery Scan",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceDiagnostic,
        title: "Create Network Device Diagnostic",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceDiagnostic,
        title: "Delete Network Device Diagnostic",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceDiagnostic,
        title: "Edit Network Device Diagnostic",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceDiagnostic,
        title: "Read Network Device Diagnostic",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreatePacketCapture,
        title: "Start Packet Capture",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeletePacketCapture,
        title: "Delete Packet Capture",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadPacketCapture,
        title: "Read Packet Capture",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DownloadPacketCapture,
        title: "Download Packet Capture",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSite,
        title: "Create Network Site",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSite,
        title: "Delete Network Site",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSite,
        title: "Edit Network Site",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSite,
        title: "Read Network Site",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteOwnerTeam,
        title: "Create Network Site Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteOwnerTeam,
        title: "Delete Network Site Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteOwnerTeam,
        title: "Edit Network Site Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteOwnerTeam,
        title: "Read Network Site Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteOwnerUser,
        title: "Create Network Site User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteOwnerUser,
        title: "Delete Network Site User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteOwnerUser,
        title: "Edit Network Site User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteOwnerUser,
        title: "Read Network Site User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteType,
        title: "Create Network Site Type",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteType,
        title: "Delete Network Site Type",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteType,
        title: "Edit Network Site Type",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteType,
        title: "Read Network Site Type",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceRole,
        title: "Create Network Device Role",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceRole,
        title: "Delete Network Device Role",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceRole,
        title: "Edit Network Device Role",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceRole,
        title: "Read Network Device Role",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSnmpCredentialProfile,
        title: "Create SNMP Credential Profile",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSnmpCredentialProfile,
        title: "Delete SNMP Credential Profile",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSnmpCredentialProfile,
        title: "Edit SNMP Credential Profile",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSnmpCredentialProfile,
        title: "Read SNMP Credential Profile",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkAlertPolicy,
        title: "Create Network Alert Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkAlertPolicy,
        title: "Delete Network Alert Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkAlertPolicy,
        title: "Edit Network Alert Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkAlertPolicy,
        title: "Read Network Alert Policy",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateRecommendationDismissal,
        title: "Create Recommendation Dismissal",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteRecommendationDismissal,
        title: "Delete Recommendation Dismissal",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditRecommendationDismissal,
        title: "Edit Recommendation Dismissal",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadRecommendationDismissal,
        title: "Read Recommendation Dismissal",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkEndpoint,
        title: "Create Network Endpoint",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkEndpoint,
        title: "Delete Network Endpoint",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkEndpoint,
        title: "Edit Network Endpoint",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkEndpoint,
        title: "Read Network Endpoint",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteStatusTimeline,
        title: "Create Network Site Status Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteStatusTimeline,
        title: "Delete Network Site Status Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteStatusTimeline,
        title: "Edit Network Site Status Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteStatusTimeline,
        title: "Read Network Site Status Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteLink,
        title: "Create Network Site Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteLink,
        title: "Delete Network Site Link",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteLink,
        title: "Edit Network Site Link",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteLink,
        title: "Read Network Site Link",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceLink,
        title: "Create Network Device Link",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceLink,
        title: "Delete Network Device Link",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceLink,
        title: "Edit Network Device Link",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceLink,
        title: "Read Network Device Link",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceLinkRule,
        title: "Create Network Device Link Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceLinkRule,
        title: "Delete Network Device Link Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceLinkRule,
        title: "Edit Network Device Link Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceLinkRule,
        title: "Read Network Device Link Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkTopologySuppression,
        title: "Create Network Topology Suppression",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkTopologySuppression,
        title: "Delete Network Topology Suppression",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkTopologySuppression,
        title: "Edit Network Topology Suppression",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkTopologySuppression,
        title: "Read Network Topology Suppression",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteAssignmentRule,
        title: "Create Network Site Assignment Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteAssignmentRule,
        title: "Delete Network Site Assignment Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteAssignmentRule,
        title: "Edit Network Site Assignment Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteAssignmentRule,
        title: "Read Network Site Assignment Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceNamingRule,
        title: "Create Network Device Naming Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceNamingRule,
        title: "Delete Network Device Naming Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceNamingRule,
        title: "Edit Network Device Naming Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceNamingRule,
        title: "Read Network Device Naming Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreatePodmanHost,
        title: "Create Podman Host",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHost,
        title: "Delete Podman Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHost,
        title: "Edit Podman Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHost,
        title: "Read Podman Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProxmoxCluster,
        title: "Create Proxmox Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPool,
        title: "Create XCP-ng Pool",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloud,
        title: "Create OpenStack Cloud",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmCluster,
        title: "Create Docker Swarm Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxCluster,
        title: "Delete Proxmox Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPool,
        title: "Delete XCP-ng Pool",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloud,
        title: "Delete OpenStack Cloud",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmCluster,
        title: "Delete Docker Swarm Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxCluster,
        title: "Edit Proxmox Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPool,
        title: "Edit XCP-ng Pool",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloud,
        title: "Edit OpenStack Cloud",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmCluster,
        title: "Edit Docker Swarm Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxCluster,
        title: "Read Proxmox Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPool,
        title: "Read XCP-ng Pool",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloud,
        title: "Read OpenStack Cloud",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmCluster,
        title: "Read Docker Swarm Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateIoTFleet,
        title: "Create IoT Fleet",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleet,
        title: "Delete IoT Fleet",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleet,
        title: "Edit IoT Fleet",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleet,
        title: "Read IoT Fleet",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateIoTDeviceCredential,
        title: "Create IoT Device Credential",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTDeviceCredential,
        title: "Delete IoT Device Credential",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTDeviceCredential,
        title: "Edit IoT Device Credential",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTDeviceCredential,
        title: "Read IoT Device Credential",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCephCluster,
        title: "Create Ceph Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephCluster,
        title: "Delete Ceph Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephCluster,
        title: "Edit Ceph Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephCluster,
        title: "Read Ceph Cluster",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArray,
        title: "Create Storage Array",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArray,
        title: "Delete Storage Array",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArray,
        title: "Edit Storage Array",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArray,
        title: "Read Storage Array",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateVMwareVCenter,
        title: "Create vCenter",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenter,
        title: "Delete vCenter",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenter,
        title: "Edit vCenter",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenter,
        title: "Read vCenter",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDatabaseServer,
        title: "Create Database",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServer,
        title: "Delete Database",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServer,
        title: "Edit Database",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServer,
        title: "Read Database",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDataAsset,
        title: "Create Data Asset",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAsset,
        title: "Delete Data Asset",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAsset,
        title: "Edit Data Asset",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAsset,
        title: "Read Data Asset",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDataAssetFeed,
        title: "Create Data Asset Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetFeed,
        title: "Read Data Asset Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
    ];

    /*
     * Split into a second array (concatenated below) so the single array
     * literal stays under TypeScript's union-complexity ceiling (TS2590).
     * The full list had grown large enough that adding the FaaS / Cloud / RUM
     * telemetry-resource permissions tipped one giant literal over the limit.
     */
    const morePermissionProps: Array<PermissionProps> = [
      {
        permission: Permission.CreateServerlessFunction,
        title: "Create Serverless Function",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunction,
        title: "Delete Serverless Function",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunction,
        title: "Edit Serverless Function",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunction,
        title: "Read Serverless Function",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateServerlessFunctionOwnerTeam,
        title: "Create Serverless Function Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunctionOwnerTeam,
        title: "Delete Serverless Function Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunctionOwnerTeam,
        title: "Edit Serverless Function Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunctionOwnerTeam,
        title: "Read Serverless Function Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateServerlessFunctionOwnerUser,
        title: "Create Serverless Function User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunctionOwnerUser,
        title: "Delete Serverless Function User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunctionOwnerUser,
        title: "Edit Serverless Function User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunctionOwnerUser,
        title: "Read Serverless Function User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResource,
        title: "Create Cloud Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResource,
        title: "Delete Cloud Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResource,
        title: "Edit Cloud Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResource,
        title: "Read Cloud Resource",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResourceOwnerTeam,
        title: "Create Cloud Resource Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResourceOwnerTeam,
        title: "Delete Cloud Resource Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResourceOwnerTeam,
        title: "Edit Cloud Resource Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceOwnerTeam,
        title: "Read Cloud Resource Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResourceOwnerUser,
        title: "Create Cloud Resource User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResourceOwnerUser,
        title: "Delete Cloud Resource User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResourceOwnerUser,
        title: "Edit Cloud Resource User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceOwnerUser,
        title: "Read Cloud Resource User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumApplication,
        title: "Create RUM Application",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplication,
        title: "Delete RUM Application",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplication,
        title: "Edit RUM Application",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplication,
        title: "Read RUM Application",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumSessionReplay,
        title: "Create Session Replay",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumSessionReplay,
        title: "List Session Replays",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumSessionReplayPayload,
        title: "Watch Session Replays",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumSessionReplay,
        title: "Delete Session Replays",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumSessionReplayAudit,
        title: "Read Session Replay Audit",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateRumSessionErasureRequest,
        title: "Create Session Replay Erasure Request",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumSessionErasureRequest,
        title: "Read Session Replay Erasure Requests",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumApplicationOwnerTeam,
        title: "Create RUM Application Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplicationOwnerTeam,
        title: "Delete RUM Application Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplicationOwnerTeam,
        title: "Edit RUM Application Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplicationOwnerTeam,
        title: "Read RUM Application Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumApplicationOwnerUser,
        title: "Create RUM Application User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplicationOwnerUser,
        title: "Delete RUM Application User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplicationOwnerUser,
        title: "Edit RUM Application User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplicationOwnerUser,
        title: "Read RUM Application User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateServerlessFunctionLabelRule,
        title: "Create Serverless Function Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunctionLabelRule,
        title: "Delete Serverless Function Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunctionLabelRule,
        title: "Edit Serverless Function Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunctionLabelRule,
        title: "Read Serverless Function Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateServerlessFunctionOwnerRule,
        title: "Create Serverless Function Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunctionOwnerRule,
        title: "Delete Serverless Function Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunctionOwnerRule,
        title: "Edit Serverless Function Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunctionOwnerRule,
        title: "Read Serverless Function Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResourceLabelRule,
        title: "Create Cloud Resource Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResourceLabelRule,
        title: "Delete Cloud Resource Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResourceLabelRule,
        title: "Edit Cloud Resource Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceLabelRule,
        title: "Read Cloud Resource Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateCloudResourceOwnerRule,
        title: "Create Cloud Resource Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResourceOwnerRule,
        title: "Delete Cloud Resource Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResourceOwnerRule,
        title: "Edit Cloud Resource Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceOwnerRule,
        title: "Read Cloud Resource Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumApplicationLabelRule,
        title: "Create RUM Application Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplicationLabelRule,
        title: "Delete RUM Application Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplicationLabelRule,
        title: "Edit RUM Application Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplicationLabelRule,
        title: "Read RUM Application Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateRumApplicationOwnerRule,
        title: "Create RUM Application Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplicationOwnerRule,
        title: "Delete RUM Application Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplicationOwnerRule,
        title: "Edit RUM Application Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplicationOwnerRule,
        title: "Read RUM Application Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateKubernetesClusterOwnerTeam,
        title: "Create Kubernetes Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesClusterOwnerTeam,
        title: "Delete Kubernetes Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesClusterOwnerTeam,
        title: "Edit Kubernetes Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterOwnerTeam,
        title: "Read Kubernetes Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateKubernetesClusterOwnerUser,
        title: "Create Kubernetes Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesClusterOwnerUser,
        title: "Delete Kubernetes Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesClusterOwnerUser,
        title: "Edit Kubernetes Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterOwnerUser,
        title: "Read Kubernetes Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProxmoxClusterOwnerTeam,
        title: "Create Proxmox Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolOwnerTeam,
        title: "Create XCP-ng Pool Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudOwnerTeam,
        title: "Create OpenStack Cloud Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmClusterOwnerTeam,
        title: "Create Docker Swarm Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxClusterOwnerTeam,
        title: "Delete Proxmox Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPoolOwnerTeam,
        title: "Delete XCP-ng Pool Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloudOwnerTeam,
        title: "Delete OpenStack Cloud Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmClusterOwnerTeam,
        title: "Delete Docker Swarm Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxClusterOwnerTeam,
        title: "Edit Proxmox Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPoolOwnerTeam,
        title: "Edit XCP-ng Pool Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloudOwnerTeam,
        title: "Edit OpenStack Cloud Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmClusterOwnerTeam,
        title: "Edit Docker Swarm Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterOwnerTeam,
        title: "Read Proxmox Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolOwnerTeam,
        title: "Read XCP-ng Pool Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudOwnerTeam,
        title: "Read OpenStack Cloud Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterOwnerTeam,
        title: "Read Docker Swarm Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateIoTFleetOwnerTeam,
        title: "Create IoT Fleet Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleetOwnerTeam,
        title: "Delete IoT Fleet Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleetOwnerTeam,
        title: "Edit IoT Fleet Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleetOwnerTeam,
        title: "Read IoT Fleet Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProxmoxClusterOwnerUser,
        title: "Create Proxmox Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolOwnerUser,
        title: "Create XCP-ng Pool User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudOwnerUser,
        title: "Create OpenStack Cloud User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmClusterOwnerUser,
        title: "Create Docker Swarm Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxClusterOwnerUser,
        title: "Delete Proxmox Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPoolOwnerUser,
        title: "Delete XCP-ng Pool User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloudOwnerUser,
        title: "Delete OpenStack Cloud User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmClusterOwnerUser,
        title: "Delete Docker Swarm Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxClusterOwnerUser,
        title: "Edit Proxmox Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPoolOwnerUser,
        title: "Edit XCP-ng Pool User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloudOwnerUser,
        title: "Edit OpenStack Cloud User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmClusterOwnerUser,
        title: "Edit Docker Swarm Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterOwnerUser,
        title: "Read Proxmox Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolOwnerUser,
        title: "Read XCP-ng Pool User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudOwnerUser,
        title: "Read OpenStack Cloud User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterOwnerUser,
        title: "Read Docker Swarm Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateIoTFleetOwnerUser,
        title: "Create IoT Fleet User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleetOwnerUser,
        title: "Delete IoT Fleet User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleetOwnerUser,
        title: "Edit IoT Fleet User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleetOwnerUser,
        title: "Read IoT Fleet User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCephClusterOwnerTeam,
        title: "Create Ceph Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephClusterOwnerTeam,
        title: "Delete Ceph Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephClusterOwnerTeam,
        title: "Edit Ceph Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterOwnerTeam,
        title: "Read Ceph Cluster Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayOwnerTeam,
        title: "Create Storage Array Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArrayOwnerTeam,
        title: "Delete Storage Array Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArrayOwnerTeam,
        title: "Edit Storage Array Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayOwnerTeam,
        title: "Read Storage Array Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateVMwareVCenterOwnerTeam,
        title: "Create vCenter Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenterOwnerTeam,
        title: "Delete vCenter Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenterOwnerTeam,
        title: "Edit vCenter Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterOwnerTeam,
        title: "Read vCenter Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDatabaseServerOwnerTeam,
        title: "Create Database Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServerOwnerTeam,
        title: "Delete Database Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServerOwnerTeam,
        title: "Edit Database Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerOwnerTeam,
        title: "Read Database Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCephClusterOwnerUser,
        title: "Create Ceph Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephClusterOwnerUser,
        title: "Delete Ceph Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephClusterOwnerUser,
        title: "Edit Ceph Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterOwnerUser,
        title: "Read Ceph Cluster User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayOwnerUser,
        title: "Create Storage Array User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArrayOwnerUser,
        title: "Delete Storage Array User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArrayOwnerUser,
        title: "Edit Storage Array User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayOwnerUser,
        title: "Read Storage Array User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateVMwareVCenterOwnerUser,
        title: "Create vCenter User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenterOwnerUser,
        title: "Delete vCenter User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenterOwnerUser,
        title: "Edit vCenter User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterOwnerUser,
        title: "Read vCenter User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDatabaseServerOwnerUser,
        title: "Create Database User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServerOwnerUser,
        title: "Delete Database User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServerOwnerUser,
        title: "Edit Database User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerOwnerUser,
        title: "Read Database User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerHostOwnerTeam,
        title: "Create Docker Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDeviceOwnerTeam,
        title: "Create Network Device Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHostOwnerTeam,
        title: "Delete Docker Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceOwnerTeam,
        title: "Delete Network Device Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHostOwnerTeam,
        title: "Edit Docker Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceOwnerTeam,
        title: "Edit Network Device Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostOwnerTeam,
        title: "Read Docker Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceOwnerTeam,
        title: "Read Network Device Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreatePodmanHostOwnerTeam,
        title: "Create Podman Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHostOwnerTeam,
        title: "Delete Podman Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHostOwnerTeam,
        title: "Edit Podman Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostOwnerTeam,
        title: "Read Podman Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerHostOwnerUser,
        title: "Create Docker Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDeviceOwnerUser,
        title: "Create Network Device User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHostOwnerUser,
        title: "Delete Docker Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceOwnerUser,
        title: "Delete Network Device User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHostOwnerUser,
        title: "Edit Docker Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceOwnerUser,
        title: "Edit Network Device User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostOwnerUser,
        title: "Read Docker Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceOwnerUser,
        title: "Read Network Device User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreatePodmanHostOwnerUser,
        title: "Create Podman Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHostOwnerUser,
        title: "Delete Podman Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHostOwnerUser,
        title: "Edit Podman Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostOwnerUser,
        title: "Read Podman Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHost,
        title: "Create Host",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHost,
        title: "Delete Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHost,
        title: "Edit Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHost,
        title: "Read Host",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHostOwnerTeam,
        title: "Create Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostOwnerTeam,
        title: "Delete Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostOwnerTeam,
        title: "Edit Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostOwnerTeam,
        title: "Read Host Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHostOwnerUser,
        title: "Create Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostOwnerUser,
        title: "Delete Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostOwnerUser,
        title: "Edit Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostOwnerUser,
        title: "Read Host User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHostCollectorConfig,
        title: "Create Collector Config",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostCollectorConfig,
        title: "Delete Collector Config",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostCollectorConfig,
        title: "Edit Collector Config",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostCollectorConfig,
        title: "Read Collector Config",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateService,
        title: "Create Service",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteService,
        title: "Delete Service",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditService,
        title: "Edit Service",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadService,
        title: "Read Service",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      /*
       * Retired (see the enum): nothing checks them, so a team, an API key
       * or a custom role is never offered them. Their props stay so a stored
       * or sent value still has a title.
       */
      {
        permission: Permission.CreateServiceTelemetryService,
        title: "Create Service Telemetry Link",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceTelemetryService,
        title: "Delete Service Telemetry Link",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceTelemetryService,
        title: "Edit Service Telemetry Link",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceTelemetryService,
        title: "Read Service Telemetry Link",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      // Code Repository Permissions
      {
        permission: Permission.CreateCodeRepository,
        title: "Create Code Repository",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteCodeRepository,
        title: "Delete Code Repository",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditCodeRepository,
        title: "Edit Code Repository",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadCodeRepository,
        title: "Read Code Repository",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateTelemetryServiceTraces,
        title: "Create Traces",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryServiceTraces,
        title: "Delete Traces",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryServiceTraces,
        title: "Edit Traces",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryServiceTraces,
        title: "Read Traces",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetryServiceMetrics,
        title: "Create Metrics",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryServiceMetrics,
        title: "Delete Metrics",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryServiceMetrics,
        title: "Edit Metrics",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryServiceMetrics,
        title: "Read Metrics",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetryServiceProfiles,
        title: "Create Profiles",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryServiceProfiles,
        title: "Delete Profiles",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryServiceProfiles,
        title: "Edit Profiles",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryServiceProfiles,
        title: "Read Profiles",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateScheduledMaintenanceOwnerTeam,
        title: "Create Scheduled Maintenance Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceOwnerTeam,
        title: "Delete Scheduled Maintenance Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceOwnerTeam,
        title: "Edit Scheduled Maintenance Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceOwnerTeam,
        title: "Read Scheduled Maintenance Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceOwnerUser,
        title: "Create Scheduled Maintenance User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceOwnerUser,
        title: "Delete Scheduled Maintenance User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceOwnerUser,
        title: "Edit Scheduled Maintenance User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceOwnerUser,
        title: "Read Scheduled Maintenance User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceTemplateOwnerUser,
        title: "Create Scheduled Maintenance Template User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceTemplateOwnerUser,
        title: "Delete Scheduled Maintenance Template User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceTemplateOwnerUser,
        title: "Edit Scheduled Maintenance Template User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceTemplateOwnerUser,
        title: "Read Scheduled Maintenance Template User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceTemplateOwnerTeam,
        title: "Create Scheduled Maintenance Template Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceTemplateOwnerTeam,
        title: "Delete Scheduled Maintenance Template Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceTemplateOwnerTeam,
        title: "Edit Scheduled Maintenance Template Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceTemplateOwnerTeam,
        title: "Read Scheduled Maintenance Template Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateIncidentOwnerTeam,
        title: "Create Incident Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOwnerTeam,
        title: "Delete Incident Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOwnerTeam,
        title: "Edit Incident Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOwnerTeam,
        title: "Read Incident Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertOwnerTeam,
        title: "Create Alert Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOwnerTeam,
        title: "Delete Alert Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOwnerTeam,
        title: "Edit Alert Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOwnerTeam,
        title: "Read Alert Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateIncidentNoteTemplate,
        title: "Create Incident Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentNoteTemplate,
        title: "Delete Incident Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentNoteTemplate,
        title: "Edit Incident Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentNoteTemplate,
        title: "Read Incident Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertNoteTemplate,
        title: "Create Alert Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertNoteTemplate,
        title: "Delete Alert Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertNoteTemplate,
        title: "Edit Alert Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertNoteTemplate,
        title: "Read Alert Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateScheduledMaintenanceNoteTemplate,
        title: "Create Scheduled Maintenance Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceNoteTemplate,
        title: "Delete Scheduled Maintenance Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceNoteTemplate,
        title: "Edit Scheduled Maintenance Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceNoteTemplate,
        title: "Read Scheduled Maintenance Note Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateIncidentTemplate,
        title: "Create Incident Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentTemplate,
        title: "Delete Incident Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentTemplate,
        title: "Edit Incident Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentTemplate,
        title: "Read Incident Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentOwnerUser,
        title: "Create Incident User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOwnerUser,
        title: "Delete Incident User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOwnerUser,
        title: "Edit Incident User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOwnerUser,
        title: "Read Incident User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentRole,
        title: "Create Incident Role",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentRole,
        title: "Delete Incident Role",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentRole,
        title: "Edit Incident Role",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentRole,
        title: "Read Incident Role",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentMember,
        title: "Create Incident Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentMember,
        title: "Delete Incident Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentMember,
        title: "Edit Incident Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentMember,
        title: "Read Incident Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentEpisodeRoleMember,
        title: "Create Incident Episode Role Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeRoleMember,
        title: "Delete Incident Episode Role Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeRoleMember,
        title: "Edit Incident Episode Role Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeRoleMember,
        title: "Read Incident Episode Role Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertOwnerUser,
        title: "Create Alert User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOwnerUser,
        title: "Delete Alert User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOwnerUser,
        title: "Edit Alert User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOwnerUser,
        title: "Read Alert User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateStatusPageOwnerTeam,
        title: "Create Status Page Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageOwnerTeam,
        title: "Delete Status Page Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageOwnerTeam,
        title: "Edit Status Page Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageOwnerTeam,
        title: "Read Status Page Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateIncidentTemplateOwnerTeam,
        title: "Create IncidentTemplate Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentTemplateOwnerTeam,
        title: "Delete IncidentTemplate Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentTemplateOwnerTeam,
        title: "Edit IncidentTemplate Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentTemplateOwnerTeam,
        title: "Read IncidentTemplate Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateServiceOwnerTeam,
        title: "Create Service Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceOwnerTeam,
        title: "Delete Service Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceOwnerTeam,
        title: "Edit Service Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceOwnerTeam,
        title: "Read Service Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateServiceOwnerUser,
        title: "Create Service User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceOwnerUser,
        title: "Delete Service User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceOwnerUser,
        title: "Edit Service User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceOwnerUser,
        title: "Read Service User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateIncidentTemplateOwnerUser,
        title: "Create IncidentTemplate User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentTemplateOwnerUser,
        title: "Delete IncidentTemplate User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentTemplateOwnerUser,
        title: "Edit IncidentTemplate User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentTemplateOwnerUser,
        title: "Read IncidentTemplate User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateStatusPageOwnerUser,
        title: "Create Status Page User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageOwnerUser,
        title: "Delete Status Page User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageOwnerUser,
        title: "Edit Status Page User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageOwnerUser,
        title: "Read Status Page User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateMonitorOwnerTeam,
        title: "Create Monitor Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorOwnerTeam,
        title: "Delete Monitor Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorOwnerTeam,
        title: "Edit Monitor Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorOwnerTeam,
        title: "Read Monitor Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateMonitorOwnerUser,
        title: "Create Monitor User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorOwnerUser,
        title: "Delete Monitor User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorOwnerUser,
        title: "Edit Monitor User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorOwnerUser,
        title: "Read Monitor User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      // Monitor Owner Rule Permissions
      {
        permission: Permission.CreateMonitorOwnerRule,
        title: "Create Monitor Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorOwnerRule,
        title: "Delete Monitor Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorOwnerRule,
        title: "Edit Monitor Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorOwnerRule,
        title: "Read Monitor Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      // Monitor Label Rule Permissions
      {
        permission: Permission.CreateMonitorLabelRule,
        title: "Create Monitor Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorLabelRule,
        title: "Delete Monitor Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorLabelRule,
        title: "Edit Monitor Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorLabelRule,
        title: "Read Monitor Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      // Status Page Owner Rule Permissions
      {
        permission: Permission.CreateStatusPageOwnerRule,
        title: "Create Status Page Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageOwnerRule,
        title: "Delete Status Page Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageOwnerRule,
        title: "Edit Status Page Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageOwnerRule,
        title: "Read Status Page Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      // Status Page Label Rule Permissions
      {
        permission: Permission.CreateStatusPageLabelRule,
        title: "Create Status Page Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageLabelRule,
        title: "Delete Status Page Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageLabelRule,
        title: "Edit Status Page Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageLabelRule,
        title: "Read Status Page Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      // Status Page Monitor Rule Permissions
      {
        permission: Permission.CreateStatusPageMonitorRule,
        title: "Create Status Page Monitor Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageMonitorRule,
        title: "Delete Status Page Monitor Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageMonitorRule,
        title: "Edit Status Page Monitor Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageMonitorRule,
        title: "Read Status Page Monitor Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      // Host Owner Rule Permissions
      {
        permission: Permission.CreateHostOwnerRule,
        title: "Create Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostOwnerRule,
        title: "Delete Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostOwnerRule,
        title: "Edit Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostOwnerRule,
        title: "Read Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Host Label Rule Permissions
      {
        permission: Permission.CreateHostLabelRule,
        title: "Create Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostLabelRule,
        title: "Delete Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostLabelRule,
        title: "Edit Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostLabelRule,
        title: "Read Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Service Owner Rule Permissions
      {
        permission: Permission.CreateServiceOwnerRule,
        title: "Create Service Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceOwnerRule,
        title: "Delete Service Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceOwnerRule,
        title: "Edit Service Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceOwnerRule,
        title: "Read Service Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      // Service Label Rule Permissions
      {
        permission: Permission.CreateServiceLabelRule,
        title: "Create Service Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceLabelRule,
        title: "Delete Service Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceLabelRule,
        title: "Edit Service Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceLabelRule,
        title: "Read Service Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      // Docker Host Owner Rule Permissions
      {
        permission: Permission.CreateDockerHostOwnerRule,
        title: "Create Docker Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDeviceOwnerRule,
        title: "Create Network Device Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHostOwnerRule,
        title: "Delete Docker Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceOwnerRule,
        title: "Delete Network Device Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHostOwnerRule,
        title: "Edit Docker Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceOwnerRule,
        title: "Edit Network Device Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostOwnerRule,
        title: "Read Docker Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceOwnerRule,
        title: "Read Network Device Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Podman Host Owner Rule Permissions
      {
        permission: Permission.CreatePodmanHostOwnerRule,
        title: "Create Podman Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHostOwnerRule,
        title: "Delete Podman Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHostOwnerRule,
        title: "Edit Podman Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostOwnerRule,
        title: "Read Podman Host Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Docker Host Label Rule Permissions
      {
        permission: Permission.CreateDockerHostLabelRule,
        title: "Create Docker Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDeviceLabelRule,
        title: "Create Network Device Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHostLabelRule,
        title: "Delete Docker Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceLabelRule,
        title: "Delete Network Device Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHostLabelRule,
        title: "Edit Docker Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceLabelRule,
        title: "Edit Network Device Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostLabelRule,
        title: "Read Docker Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceLabelRule,
        title: "Read Network Device Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Network Device Auto Import Rule Permissions
      {
        permission: Permission.CreateNetworkDeviceAutoImportRule,
        title: "Create Network Device Auto Import Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceAutoImportRule,
        title: "Delete Network Device Auto Import Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceAutoImportRule,
        title: "Edit Network Device Auto Import Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceAutoImportRule,
        title: "Read Network Device Auto Import Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // OID Collection Template Permissions
      {
        permission: Permission.CreateNetworkDeviceOidTemplate,
        title: "Create OID Collection Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceOidTemplate,
        title: "Delete OID Collection Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceOidTemplate,
        title: "Edit OID Collection Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceOidTemplate,
        title: "Read OID Collection Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Podman Host Label Rule Permissions
      {
        permission: Permission.CreatePodmanHostLabelRule,
        title: "Create Podman Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHostLabelRule,
        title: "Delete Podman Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHostLabelRule,
        title: "Edit Podman Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostLabelRule,
        title: "Read Podman Host Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Kubernetes Cluster Owner Rule Permissions
      {
        permission: Permission.CreateKubernetesClusterOwnerRule,
        title: "Create Kubernetes Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesClusterOwnerRule,
        title: "Delete Kubernetes Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesClusterOwnerRule,
        title: "Edit Kubernetes Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterOwnerRule,
        title: "Read Kubernetes Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Kubernetes Cluster Label Rule Permissions
      {
        permission: Permission.CreateKubernetesClusterLabelRule,
        title: "Create Kubernetes Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesClusterLabelRule,
        title: "Delete Kubernetes Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesClusterLabelRule,
        title: "Edit Kubernetes Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterLabelRule,
        title: "Read Kubernetes Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      /*
       * Proxmox Cluster Owner Rule Permissions
       * Docker Swarm Cluster Owner Rule Permissions
       */
      {
        permission: Permission.CreateProxmoxClusterOwnerRule,
        title: "Create Proxmox Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolOwnerRule,
        title: "Create XCP-ng Pool Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudOwnerRule,
        title: "Create OpenStack Cloud Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmClusterOwnerRule,
        title: "Create Docker Swarm Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxClusterOwnerRule,
        title: "Delete Proxmox Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPoolOwnerRule,
        title: "Delete XCP-ng Pool Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloudOwnerRule,
        title: "Delete OpenStack Cloud Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmClusterOwnerRule,
        title: "Delete Docker Swarm Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxClusterOwnerRule,
        title: "Edit Proxmox Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPoolOwnerRule,
        title: "Edit XCP-ng Pool Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloudOwnerRule,
        title: "Edit OpenStack Cloud Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmClusterOwnerRule,
        title: "Edit Docker Swarm Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterOwnerRule,
        title: "Read Proxmox Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolOwnerRule,
        title: "Read XCP-ng Pool Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudOwnerRule,
        title: "Read OpenStack Cloud Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterOwnerRule,
        title: "Read Docker Swarm Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // IoT Fleet Owner Rule Permissions
      {
        permission: Permission.CreateIoTFleetOwnerRule,
        title: "Create IoT Fleet Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleetOwnerRule,
        title: "Delete IoT Fleet Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleetOwnerRule,
        title: "Edit IoT Fleet Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleetOwnerRule,
        title: "Read IoT Fleet Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      /*
       * Proxmox Cluster Label Rule Permissions
       * Docker Swarm Cluster Label Rule Permissions
       */
      {
        permission: Permission.CreateProxmoxClusterLabelRule,
        title: "Create Proxmox Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolLabelRule,
        title: "Create XCP-ng Pool Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudLabelRule,
        title: "Create OpenStack Cloud Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmClusterLabelRule,
        title: "Create Docker Swarm Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxClusterLabelRule,
        title: "Delete Proxmox Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPoolLabelRule,
        title: "Delete XCP-ng Pool Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloudLabelRule,
        title: "Delete OpenStack Cloud Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmClusterLabelRule,
        title: "Delete Docker Swarm Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxClusterLabelRule,
        title: "Edit Proxmox Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPoolLabelRule,
        title: "Edit XCP-ng Pool Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloudLabelRule,
        title: "Edit OpenStack Cloud Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmClusterLabelRule,
        title: "Edit Docker Swarm Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterLabelRule,
        title: "Read Proxmox Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolLabelRule,
        title: "Read XCP-ng Pool Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudLabelRule,
        title: "Read OpenStack Cloud Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterLabelRule,
        title: "Read Docker Swarm Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // IoT Fleet Label Rule Permissions
      {
        permission: Permission.CreateIoTFleetLabelRule,
        title: "Create IoT Fleet Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleetLabelRule,
        title: "Delete IoT Fleet Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleetLabelRule,
        title: "Edit IoT Fleet Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleetLabelRule,
        title: "Read IoT Fleet Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      /*
       * Ceph Cluster Owner Rule Permissions
       * Storage Array Owner Rule Permissions
       */
      {
        permission: Permission.CreateCephClusterOwnerRule,
        title: "Create Ceph Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephClusterOwnerRule,
        title: "Delete Ceph Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephClusterOwnerRule,
        title: "Edit Ceph Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterOwnerRule,
        title: "Read Ceph Cluster Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayOwnerRule,
        title: "Create Storage Array Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArrayOwnerRule,
        title: "Delete Storage Array Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArrayOwnerRule,
        title: "Edit Storage Array Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayOwnerRule,
        title: "Read Storage Array Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // vCenter (VMware) Owner Rule Permissions
      {
        permission: Permission.CreateVMwareVCenterOwnerRule,
        title: "Create vCenter Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenterOwnerRule,
        title: "Delete vCenter Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenterOwnerRule,
        title: "Edit vCenter Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterOwnerRule,
        title: "Read vCenter Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Database Owner Rule Permissions
      {
        permission: Permission.CreateDatabaseServerOwnerRule,
        title: "Create Database Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServerOwnerRule,
        title: "Delete Database Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServerOwnerRule,
        title: "Edit Database Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerOwnerRule,
        title: "Read Database Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      /*
       * Ceph Cluster Label Rule Permissions
       * Storage Array Label Rule Permissions
       */
      {
        permission: Permission.CreateCephClusterLabelRule,
        title: "Create Ceph Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephClusterLabelRule,
        title: "Delete Ceph Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephClusterLabelRule,
        title: "Edit Ceph Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterLabelRule,
        title: "Read Ceph Cluster Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayLabelRule,
        title: "Create Storage Array Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArrayLabelRule,
        title: "Delete Storage Array Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArrayLabelRule,
        title: "Edit Storage Array Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayLabelRule,
        title: "Read Storage Array Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // vCenter (VMware) Label Rule Permissions
      {
        permission: Permission.CreateVMwareVCenterLabelRule,
        title: "Create vCenter Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenterLabelRule,
        title: "Delete vCenter Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenterLabelRule,
        title: "Edit vCenter Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterLabelRule,
        title: "Read vCenter Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Database Label Rule Permissions
      {
        permission: Permission.CreateDatabaseServerLabelRule,
        title: "Create Database Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServerLabelRule,
        title: "Delete Database Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServerLabelRule,
        title: "Edit Database Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerLabelRule,
        title: "Read Database Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue (MessageQueue) Permissions
      {
        permission: Permission.CreateMessageQueue,
        title: "Create Queue",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueue,
        title: "Delete Queue",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueue,
        title: "Edit Queue",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueue,
        title: "Read Queue",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue Team Owner Permissions
      {
        permission: Permission.CreateMessageQueueOwnerTeam,
        title: "Create Queue Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueueOwnerTeam,
        title: "Delete Queue Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueueOwnerTeam,
        title: "Edit Queue Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueueOwnerTeam,
        title: "Read Queue Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue User Owner Permissions
      {
        permission: Permission.CreateMessageQueueOwnerUser,
        title: "Create Queue User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueueOwnerUser,
        title: "Delete Queue User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueueOwnerUser,
        title: "Edit Queue User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueueOwnerUser,
        title: "Read Queue User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue Label Rule Permissions
      {
        permission: Permission.CreateMessageQueueLabelRule,
        title: "Create Queue Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueueLabelRule,
        title: "Delete Queue Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueueLabelRule,
        title: "Edit Queue Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueueLabelRule,
        title: "Read Queue Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue Owner Rule Permissions
      {
        permission: Permission.CreateMessageQueueOwnerRule,
        title: "Create Queue Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueueOwnerRule,
        title: "Delete Queue Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueueOwnerRule,
        title: "Edit Queue Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueueOwnerRule,
        title: "Read Queue Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Runbook Owner Rule Permissions
      {
        permission: Permission.CreateRunbookOwnerRule,
        title: "Create Runbook Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookOwnerRule,
        title: "Delete Runbook Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookOwnerRule,
        title: "Edit Runbook Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookOwnerRule,
        title: "Read Runbook Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      // Runbook Label Rule Permissions
      {
        permission: Permission.CreateRunbookLabelRule,
        title: "Create Runbook Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookLabelRule,
        title: "Delete Runbook Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookLabelRule,
        title: "Edit Runbook Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookLabelRule,
        title: "Read Runbook Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateMonitorGroupOwnerTeam,
        title: "Create Monitor Group Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorGroupOwnerTeam,
        title: "Delete Monitor Group Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorGroupOwnerTeam,
        title: "Edit Monitor Group Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorGroupOwnerTeam,
        title: "Read Monitor Group Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyOwnerUser,
        title: "Create On-Call Policy User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyOwnerUser,
        title: "Delete On-Call Policy User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyOwnerUser,
        title: "Edit On-Call Policy User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyOwnerUser,
        title: "Read On-Call Policy User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyOwnerTeam,
        title: "Create On-Call Policy Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyOwnerTeam,
        title: "Delete On-Call Policy Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyOwnerTeam,
        title: "Edit On-Call Policy Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyOwnerTeam,
        title: "Read On-Call Policy Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyScheduleOwnerUser,
        title: "Create On-Call Schedule User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleOwnerUser,
        title: "Delete On-Call Schedule User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleOwnerUser,
        title: "Edit On-Call Schedule User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleOwnerUser,
        title: "Read On-Call Schedule User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyScheduleOwnerTeam,
        title: "Create On-Call Schedule Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleOwnerTeam,
        title: "Delete On-Call Schedule Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleOwnerTeam,
        title: "Edit On-Call Schedule Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleOwnerTeam,
        title: "Read On-Call Schedule Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateMonitorGroupOwnerUser,
        title: "Create Monitor Group User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorGroupOwnerUser,
        title: "Delete Monitor Group User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorGroupOwnerUser,
        title: "Edit Monitor Group User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorGroupOwnerUser,
        title: "Read Monitor Group User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateProjectIncident,
        title: "Create Incident",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteProjectIncident,
        title: "Delete Incident",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditProjectIncident,
        title: "Edit Incident",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadProjectIncident,
        title: "Read Incident",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlert,
        title: "Create Alert",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlert,
        title: "Delete Alert",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlert,
        title: "Edit Alert",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlert,
        title: "Read Alert",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateScheduledMaintenanceTemplate,
        title: "Create Scheduled Maintenance Template",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceTemplate,
        title: "Delete Scheduled Maintenance Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceTemplate,
        title: "Edit Scheduled Maintenance Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceTemplate,
        title: "Read Scheduled Maintenance Template",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateStatusPageSubscriber,
        title: "Create Status Page Subscriber",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageSubscriber,
        title: "Delete Status Page Subscriber",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageSubscriber,
        title: "Edit Status Page Subscriber",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageSubscriber,
        title: "Read Status Page Subscriber",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPagePrivateUser,
        title: "Create Status Page Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPagePrivateUser,
        title: "Delete Status Page PrivateUser",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPagePrivateUser,
        title: "Edit Status Page PrivateUser",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPagePrivateUser,
        title: "Read Status Page Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      // Scheduled Maintenance Permissions.

      {
        permission: Permission.CreateScheduledMaintenanceState,
        title: "Create Scheduled Maintenance State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceState,
        title: "Delete Scheduled Maintenance State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceState,
        title: "Edit Scheduled Maintenance State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceState,
        title: "Read Scheduled Maintenance State",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateProjectScheduledMaintenance,
        title: "Create Scheduled Maintenance",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteProjectScheduledMaintenance,
        title: "Delete Scheduled Maintenance",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditProjectScheduledMaintenance,
        title: "Edit Scheduled Maintenance",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadProjectScheduledMaintenance,
        title: "Read Scheduled Maintenance",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceStateTimeline,
        title: "Create Scheduled Maintenance State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceStateTimeline,
        title: "Delete Scheduled Maintenance State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceStateTimeline,
        title: "Edit Scheduled Maintenance State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceStateTimeline,
        title: "Read Scheduled Maintenance State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceInternalNote,
        title: "Create Scheduled Maintenance Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceInternalNote,
        title: "Delete Scheduled Maintenance Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceInternalNote,
        title: "Edit Scheduled Maintenance Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceInternalNote,
        title: "Read Scheduled Maintenance Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenancePublicNote,
        title: "Create Scheduled Maintenance Status Page Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenancePublicNote,
        title: "Delete Scheduled Maintenance Status Page Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenancePublicNote,
        title: "Edit Scheduled Maintenance Status Page Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenancePublicNote,
        title: "Read Scheduled Maintenance Status Page Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Scheduled Maintenance Owner Rule Permissions
      {
        permission: Permission.CreateScheduledMaintenanceOwnerRule,
        title: "Create Scheduled Maintenance Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceOwnerRule,
        title: "Delete Scheduled Maintenance Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceOwnerRule,
        title: "Edit Scheduled Maintenance Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceOwnerRule,
        title: "Read Scheduled Maintenance Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Scheduled Maintenance Label Rule Permissions
      {
        permission: Permission.CreateScheduledMaintenanceLabelRule,
        title: "Create Scheduled Maintenance Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceLabelRule,
        title: "Delete Scheduled Maintenance Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceLabelRule,
        title: "Edit Scheduled Maintenance Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceLabelRule,
        title: "Read Scheduled Maintenance Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Scheduled Maintenance Reminder Rule Permissions
      {
        permission: Permission.CreateScheduledMaintenanceReminderRule,
        title: "Create Scheduled Maintenance Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceReminderRule,
        title: "Delete Scheduled Maintenance Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceReminderRule,
        title: "Edit Scheduled Maintenance Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceReminderRule,
        title: "Read Scheduled Maintenance Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Alert Episode Permissions
      {
        permission: Permission.CreateAlertEpisode,
        title: "Create Alert Episode",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisode,
        title: "Delete Alert Episode",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisode,
        title: "Edit Alert Episode",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisode,
        title: "Read Alert Episode",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Member Permissions
      {
        permission: Permission.CreateAlertEpisodeMember,
        title: "Create Alert Episode Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeMember,
        title: "Delete Alert Episode Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeMember,
        title: "Edit Alert Episode Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeMember,
        title: "Read Alert Episode Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Grouping Rule Permissions
      {
        permission: Permission.CreateAlertGroupingRule,
        title: "Create Alert Grouping Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertGroupingRule,
        title: "Delete Alert Grouping Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertGroupingRule,
        title: "Edit Alert Grouping Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertGroupingRule,
        title: "Read Alert Grouping Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Reminder Rule Permissions
      {
        permission: Permission.CreateAlertReminderRule,
        title: "Create Alert Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertReminderRule,
        title: "Delete Alert Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertReminderRule,
        title: "Edit Alert Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertReminderRule,
        title: "Read Alert Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert On-Call Rule Permissions
      {
        permission: Permission.CreateAlertOnCallRule,
        title: "Create Alert On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOnCallRule,
        title: "Delete Alert On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOnCallRule,
        title: "Edit Alert On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOnCallRule,
        title: "Read Alert On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.CreateAlertOnCallRuleOwningTeam,
        title: "Create Alert On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOnCallRuleOwningTeam,
        title: "Delete Alert On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOnCallRuleOwningTeam,
        title: "Edit Alert On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOnCallRuleOwningTeam,
        title: "Read Alert On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Incident Rule Permissions
      {
        permission: Permission.CreateAlertIncidentRule,
        title: "Create Alert Incident Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertIncidentRule,
        title: "Delete Alert Incident Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertIncidentRule,
        title: "Edit Alert Incident Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertIncidentRule,
        title: "Read Alert Incident Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Owner Rule Permissions
      {
        permission: Permission.CreateAlertOwnerRule,
        title: "Create Alert Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOwnerRule,
        title: "Delete Alert Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOwnerRule,
        title: "Edit Alert Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOwnerRule,
        title: "Read Alert Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Privacy Rule Permissions
      {
        permission: Permission.CreateAlertPrivacyRule,
        title: "Create Alert Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertPrivacyRule,
        title: "Delete Alert Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertPrivacyRule,
        title: "Edit Alert Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertPrivacyRule,
        title: "Read Alert Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode On-Call Rule Permissions
      {
        permission: Permission.CreateAlertEpisodeOnCallRule,
        title: "Create Alert Episode On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOnCallRule,
        title: "Delete Alert Episode On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOnCallRule,
        title: "Edit Alert Episode On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOnCallRule,
        title: "Read Alert Episode On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.CreateAlertEpisodeOnCallRuleOwningTeam,
        title: "Create Alert Episode On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOnCallRuleOwningTeam,
        title: "Delete Alert Episode On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOnCallRuleOwningTeam,
        title: "Edit Alert Episode On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOnCallRuleOwningTeam,
        title: "Read Alert Episode On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Owner Rule Permissions
      {
        permission: Permission.CreateAlertEpisodeOwnerRule,
        title: "Create Alert Episode Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOwnerRule,
        title: "Delete Alert Episode Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOwnerRule,
        title: "Edit Alert Episode Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOwnerRule,
        title: "Read Alert Episode Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Privacy Rule Permissions
      {
        permission: Permission.CreateAlertEpisodePrivacyRule,
        title: "Create Alert Episode Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodePrivacyRule,
        title: "Delete Alert Episode Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodePrivacyRule,
        title: "Edit Alert Episode Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodePrivacyRule,
        title: "Read Alert Episode Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Label Rule Permissions
      {
        permission: Permission.CreateAlertLabelRule,
        title: "Create Alert Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertLabelRule,
        title: "Delete Alert Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertLabelRule,
        title: "Edit Alert Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertLabelRule,
        title: "Read Alert Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Label Rule Permissions
      {
        permission: Permission.CreateAlertEpisodeLabelRule,
        title: "Create Alert Episode Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeLabelRule,
        title: "Delete Alert Episode Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeLabelRule,
        title: "Edit Alert Episode Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeLabelRule,
        title: "Read Alert Episode Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode State Timeline Permissions
      {
        permission: Permission.CreateAlertEpisodeStateTimeline,
        title: "Create Alert Episode State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeStateTimeline,
        title: "Delete Alert Episode State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeStateTimeline,
        title: "Edit Alert Episode State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeStateTimeline,
        title: "Read Alert Episode State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Owner User Permissions
      {
        permission: Permission.CreateAlertEpisodeOwnerUser,
        title: "Create Alert Episode User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOwnerUser,
        title: "Delete Alert Episode User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOwnerUser,
        title: "Edit Alert Episode User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOwnerUser,
        title: "Read Alert Episode User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Owner Team Permissions
      {
        permission: Permission.CreateAlertEpisodeOwnerTeam,
        title: "Create Alert Episode Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOwnerTeam,
        title: "Delete Alert Episode Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOwnerTeam,
        title: "Edit Alert Episode Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOwnerTeam,
        title: "Read Alert Episode Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Internal Note Permissions
      {
        permission: Permission.CreateAlertEpisodeInternalNote,
        title: "Create Alert Episode Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeInternalNote,
        title: "Delete Alert Episode Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeInternalNote,
        title: "Edit Alert Episode Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeInternalNote,
        title: "Read Alert Episode Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Feed Permissions
      {
        permission: Permission.CreateAlertEpisodeFeed,
        title: "Create Alert Episode Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditAlertEpisodeFeed,
        title: "Edit Alert Episode Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeFeed,
        title: "Read Alert Episode Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Incident Episode Permissions
      {
        permission: Permission.CreateIncidentEpisode,
        title: "Create Incident Episode",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisode,
        title: "Delete Incident Episode",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisode,
        title: "Edit Incident Episode",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisode,
        title: "Read Incident Episode",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Member Permissions
      {
        permission: Permission.CreateIncidentEpisodeMember,
        title: "Create Incident Episode Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeMember,
        title: "Delete Incident Episode Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeMember,
        title: "Edit Incident Episode Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeMember,
        title: "Read Incident Episode Member",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Alert (alerts linked to an incident) Permissions
      {
        permission: Permission.CreateIncidentAlert,
        title: "Create Incident Alert",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentAlert,
        title: "Delete Incident Alert",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentAlert,
        title: "Edit Incident Alert",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentAlert,
        title: "Read Incident Alert",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Form Permissions
      {
        permission: Permission.CreateForm,
        title: "Create Form",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteForm,
        title: "Delete Form",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditForm,
        title: "Edit Form",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadForm,
        title: "Read Form",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form Submission Permissions
      {
        permission: Permission.DeleteFormSubmission,
        title: "Delete Form Submission",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormSubmission,
        title: "Read Form Submission",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form Domain Permissions
      {
        permission: Permission.CreateFormDomain,
        title: "Create Form Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteFormDomain,
        title: "Delete Form Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditFormDomain,
        title: "Edit Form Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormDomain,
        title: "Read Form Domain",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form Private User permissions.
      {
        permission: Permission.CreateFormPrivateUser,
        title: "Create Form Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteFormPrivateUser,
        title: "Delete Form Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditFormPrivateUser,
        title: "Edit Form Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormPrivateUser,
        title: "Read Form Private User",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form SSO (SAML) permissions.
      {
        permission: Permission.CreateFormSSO,
        title: "Create Form SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteFormSSO,
        title: "Delete Form SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditFormSSO,
        title: "Edit Form SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormSSO,
        title: "Read Form SSO",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form OIDC permissions.
      {
        permission: Permission.CreateFormOIDC,
        title: "Create Form OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteFormOIDC,
        title: "Delete Form OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditFormOIDC,
        title: "Edit Form OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormOIDC,
        title: "Read Form OIDC",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Incident Episode State Timeline Permissions
      {
        permission: Permission.CreateIncidentEpisodeStateTimeline,
        title: "Create Incident Episode State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeStateTimeline,
        title: "Delete Incident Episode State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeStateTimeline,
        title: "Edit Incident Episode State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeStateTimeline,
        title: "Read Incident Episode State Timeline",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Owner User Permissions
      {
        permission: Permission.CreateIncidentEpisodeOwnerUser,
        title: "Create Incident Episode User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOwnerUser,
        title: "Delete Incident Episode User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOwnerUser,
        title: "Edit Incident Episode User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOwnerUser,
        title: "Read Incident Episode User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Owner Team Permissions
      {
        permission: Permission.CreateIncidentEpisodeOwnerTeam,
        title: "Create Incident Episode Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOwnerTeam,
        title: "Delete Incident Episode Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOwnerTeam,
        title: "Edit Incident Episode Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOwnerTeam,
        title: "Read Incident Episode Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Internal Note Permissions
      {
        permission: Permission.CreateIncidentEpisodeInternalNote,
        title: "Create Incident Episode Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeInternalNote,
        title: "Delete Incident Episode Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeInternalNote,
        title: "Edit Incident Episode Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeInternalNote,
        title: "Read Incident Episode Internal Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Feed Permissions
      {
        permission: Permission.CreateIncidentEpisodeFeed,
        title: "Create Incident Episode Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditIncidentEpisodeFeed,
        title: "Edit Incident Episode Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeFeed,
        title: "Read Incident Episode Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Public Note Permissions
      {
        permission: Permission.CreateIncidentEpisodePublicNote,
        title: "Create Incident Episode Public Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodePublicNote,
        title: "Delete Incident Episode Public Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodePublicNote,
        title: "Edit Incident Episode Public Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodePublicNote,
        title: "Read Incident Episode Public Note",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Grouping Rule Permissions
      {
        permission: Permission.CreateIncidentGroupingRule,
        title: "Create Incident Grouping Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentGroupingRule,
        title: "Delete Incident Grouping Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentGroupingRule,
        title: "Edit Incident Grouping Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentGroupingRule,
        title: "Read Incident Grouping Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident On-Call Rule Permissions
      {
        permission: Permission.CreateIncidentOnCallRule,
        title: "Create Incident On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOnCallRule,
        title: "Delete Incident On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOnCallRule,
        title: "Edit Incident On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOnCallRule,
        title: "Read Incident On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.CreateIncidentOnCallRuleOwningTeam,
        title: "Create Incident On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOnCallRuleOwningTeam,
        title: "Delete Incident On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOnCallRuleOwningTeam,
        title: "Edit Incident On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOnCallRuleOwningTeam,
        title: "Read Incident On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Owner Rule Permissions
      {
        permission: Permission.CreateIncidentOwnerRule,
        title: "Create Incident Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOwnerRule,
        title: "Delete Incident Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOwnerRule,
        title: "Edit Incident Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOwnerRule,
        title: "Read Incident Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.CreateIncidentOwnerRuleOwningTeam,
        title: "Create Incident Owner Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOwnerRuleOwningTeam,
        title: "Delete Incident Owner Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOwnerRuleOwningTeam,
        title: "Edit Incident Owner Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOwnerRuleOwningTeam,
        title: "Read Incident Owner Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Privacy Rule Permissions
      {
        permission: Permission.CreateIncidentPrivacyRule,
        title: "Create Incident Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPrivacyRule,
        title: "Delete Incident Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPrivacyRule,
        title: "Edit Incident Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPrivacyRule,
        title: "Read Incident Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode On-Call Rule Permissions
      {
        permission: Permission.CreateIncidentEpisodeOnCallRule,
        title: "Create Incident Episode On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOnCallRule,
        title: "Delete Incident Episode On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOnCallRule,
        title: "Edit Incident Episode On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOnCallRule,
        title: "Read Incident Episode On-Call Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.CreateIncidentEpisodeOnCallRuleOwningTeam,
        title: "Create Incident Episode On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOnCallRuleOwningTeam,
        title: "Delete Incident Episode On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOnCallRuleOwningTeam,
        title: "Edit Incident Episode On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOnCallRuleOwningTeam,
        title: "Read Incident Episode On-Call Rule Owning Team",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Owner Rule Permissions
      {
        permission: Permission.CreateIncidentEpisodeOwnerRule,
        title: "Create Incident Episode Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOwnerRule,
        title: "Delete Incident Episode Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOwnerRule,
        title: "Edit Incident Episode Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOwnerRule,
        title: "Read Incident Episode Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Privacy Rule Permissions
      {
        permission: Permission.CreateIncidentEpisodePrivacyRule,
        title: "Create Incident Episode Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodePrivacyRule,
        title: "Delete Incident Episode Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodePrivacyRule,
        title: "Edit Incident Episode Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodePrivacyRule,
        title: "Read Incident Episode Privacy Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Label Rule Permissions
      {
        permission: Permission.CreateIncidentLabelRule,
        title: "Create Incident Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentLabelRule,
        title: "Delete Incident Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentLabelRule,
        title: "Edit Incident Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentLabelRule,
        title: "Read Incident Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Label Rule Permissions
      {
        permission: Permission.CreateIncidentEpisodeLabelRule,
        title: "Create Incident Episode Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeLabelRule,
        title: "Delete Incident Episode Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeLabelRule,
        title: "Edit Incident Episode Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeLabelRule,
        title: "Read Incident Episode Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident SLA Rule Permissions
      {
        permission: Permission.CreateIncidentSlaRule,
        title: "Create Incident SLA Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentSlaRule,
        title: "Delete Incident SLA Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentSlaRule,
        title: "Edit Incident SLA Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentSlaRule,
        title: "Read Incident SLA Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Measurement Permissions
      {
        permission: Permission.CreateIncidentMeasurement,
        title: "Create Incident Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentMeasurement,
        title: "Delete Incident Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentMeasurement,
        title: "Edit Incident Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentMeasurement,
        title: "Read Incident Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Measurement Value Permissions
      {
        permission: Permission.ReadIncidentMeasurementValue,
        title: "Read Incident Measurement Value",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Alert Measurement Permissions
      {
        permission: Permission.CreateAlertMeasurement,
        title: "Create Alert Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertMeasurement,
        title: "Delete Alert Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertMeasurement,
        title: "Edit Alert Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertMeasurement,
        title: "Read Alert Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Measurement Value Permissions
      {
        permission: Permission.ReadAlertMeasurementValue,
        title: "Read Alert Measurement Value",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Scheduled Maintenance Measurement Permissions
      {
        permission: Permission.CreateScheduledMaintenanceMeasurement,
        title: "Create Scheduled Maintenance Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceMeasurement,
        title: "Delete Scheduled Maintenance Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceMeasurement,
        title: "Edit Scheduled Maintenance Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceMeasurement,
        title: "Read Scheduled Maintenance Measurement",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Scheduled Maintenance Measurement Value Permissions
      {
        permission: Permission.ReadScheduledMaintenanceMeasurementValue,
        title: "Read Scheduled Maintenance Measurement Value",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Incident Reminder Rule Permissions
      {
        permission: Permission.CreateIncidentReminderRule,
        title: "Create Incident Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentReminderRule,
        title: "Delete Incident Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentReminderRule,
        title: "Edit Incident Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentReminderRule,
        title: "Read Incident Reminder Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident SLA Permissions
      {
        permission: Permission.CreateIncidentSla,
        title: "Create Incident SLA",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentSla,
        title: "Delete Incident SLA",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentSla,
        title: "Edit Incident SLA",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentSla,
        title: "Read Incident SLA",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Service Level Objective Permissions
      {
        permission: Permission.CreateServiceLevelObjective,
        title: "Create Service Level Objective",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjective,
        title: "Delete Service Level Objective",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjective,
        title: "Edit Service Level Objective",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjective,
        title: "Read Service Level Objective",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Burn Rate Rule Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveBurnRateRule,
        title: "Create SLO Burn Rate Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveBurnRateRule,
        title: "Delete SLO Burn Rate Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveBurnRateRule,
        title: "Edit SLO Burn Rate Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveBurnRateRule,
        title: "Read SLO Burn Rate Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Error Budget Policy Tier Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveErrorBudgetPolicyTier,
        title: "Create SLO Error Budget Policy Tier",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveErrorBudgetPolicyTier,
        title: "Delete SLO Error Budget Policy Tier",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveErrorBudgetPolicyTier,
        title: "Edit SLO Error Budget Policy Tier",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveErrorBudgetPolicyTier,
        title: "Read SLO Error Budget Policy Tier",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Monitor Rule Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveMonitorRule,
        title: "Create SLO Monitor Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveMonitorRule,
        title: "Delete SLO Monitor Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveMonitorRule,
        title: "Edit SLO Monitor Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveMonitorRule,
        title: "Read SLO Monitor Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Feed Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveFeed,
        title: "Create SLO Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditServiceLevelObjectiveFeed,
        title: "Edit SLO Feed",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveFeed,
        title: "Read SLO Feed",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Owner User Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveOwnerUser,
        title: "Create SLO User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveOwnerUser,
        title: "Delete SLO User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveOwnerUser,
        title: "Edit SLO User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveOwnerUser,
        title: "Read SLO User Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Owner Team Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveOwnerTeam,
        title: "Create SLO Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveOwnerTeam,
        title: "Delete SLO Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveOwnerTeam,
        title: "Edit SLO Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveOwnerTeam,
        title: "Read SLO Team Owner",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Owner Rule Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveOwnerRule,
        title: "Create SLO Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveOwnerRule,
        title: "Delete SLO Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveOwnerRule,
        title: "Edit SLO Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveOwnerRule,
        title: "Read SLO Owner Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Label Rule Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveLabelRule,
        title: "Create SLO Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveLabelRule,
        title: "Delete SLO Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveLabelRule,
        title: "Edit SLO Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveLabelRule,
        title: "Read SLO Label Rule",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Operational Resource Wildcard Permissions
      {
        permission: Permission.ReadAllOperationalResources,
        title: "Read All Operational Resources",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.EditAllOperationalResources,
        title: "Edit All Operational Resources",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.DeleteAllOperationalResources,
        title: "Delete All Operational Resources",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.CreateAllOperationalResources,
        title: "Create All Operational Resources",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.AuthorizeMcpClient,
        title: "Authorize MCP Client",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadMcpClientAuthorization,
        title: "Read MCP Client Authorization",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteMcpClientAuthorization,
        title: "Revoke MCP Client Authorization",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
    ];

    return [
      ...permissions,
      ...morePermissionProps,
      ...getProductLevelPermissionProps(),
    ];
  }

  public static getPermissionsByGroup(
    group: PermissionGroup,
  ): Array<PermissionProps> {
    return PermissionHelper.getTable().all.filter((item: PermissionProps) => {
      return item.group === group;
    });
  }

  public static getAllPermissionPropsAsDictionary(): Dictionary<PermissionProps> {
    const dict: Dictionary<PermissionProps> = {};

    for (const permission of PermissionHelper.getTable().all) {
      dict[permission.permission] = permission;
    }

    return dict;
  }
}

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

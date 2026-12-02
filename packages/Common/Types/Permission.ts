// Have "Project" string in the permission to make sure this permission is by Project.
import Dictionary from "./Dictionary";
import PermissionScope from "./Database/AccessControl/PermissionScope";
import BadDataException from "./Exception/BadDataException";
import { JSONObject } from "./JSON";
import ObjectID from "./ObjectID";
import ProductKey from "./Product/ProductKey";
import { PRODUCT_TITLES } from "./Product/ProductCatalog";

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

export interface PermissionProps {
  permission: Permission;
  description: string;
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

// What no product level reaches, as each level's description says it.
const OUTSIDE_A_PRODUCT: string =
  "Nothing outside it: no other product, and none of the project's settings, teams, members, API keys, SSO or billing.";

/*
 * Each product level's title and description, built from the table above
 * so every product's levels read alike: what the project-wide role it
 * follows does, on the product's records alone.
 */
const PRODUCT_LEVEL_PERMISSION_PROPS: Array<PermissionProps> =
  PRODUCT_LEVEL_PERMISSIONS.flatMap(
    (levels: ProductLevelPermissions): Array<PermissionProps> => {
      const product: string = PRODUCT_TITLES[levels.product];
      const below: string = levels.member
        ? `${levels.roleName} Member`
        : `${levels.roleName} Viewer`;

      const props: Array<PermissionProps> = [
        {
          permission: levels.admin,
          title: `${levels.roleName} Admin`,
          description: `Does everything ${below} does, and also does what Project Admin does on ${product}'s records, ${product}'s settings, connections and rules among them. ${OUTSIDE_A_PRODUCT}`,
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
          description: `Does everything ${levels.roleName} Viewer does, and also creates, changes and deletes ${product}'s records as Project Member does. ${product}'s settings, connections and rules take ${levels.roleName} Admin. ${OUTSIDE_A_PRODUCT}`,
          isAssignableToTenant: true,
          isAccessControlPermission: false,
          isRolePermission: false,
          group: PermissionGroup.ProductAccess,
        });
      }

      props.push({
        permission: levels.viewer,
        title: `${levels.roleName} Viewer`,
        description: `Reads ${product}'s records as Viewer reads them, and changes nothing. ${OUTSIDE_A_PRODUCT}`,
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ProductAccess,
      });

      return props;
    },
  );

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
    return this.getAllPermissionProps().filter((item: PermissionProps) => {
      return item.isAssignableToTenant;
    });
  }

  /*
   * The values a team, an API key or a custom role may be given: the
   * tenant permissions, which every permission picker offers. The rest are
   * OneUptime's own (Logged in User, Customer Support, User, Public and the
   * markers with no props, which it gives where they apply), retired ones
   * that grant nothing, or no permission at all.
   */
  public static getTenantPermissionValues(): Set<string> {
    return new Set<string>(
      this.getTenantPermissionProps().map((item: PermissionProps): string => {
        return item.permission;
      }),
    );
  }

  // Whether `permission` is one a team, an API key or a custom role may be given.
  public static isAssignableToTenant(permission: unknown): boolean {
    return (
      typeof permission === "string" &&
      this.getTenantPermissionValues().has(permission)
    );
  }

  public static getRolePermissionProps(): Array<PermissionProps> {
    return this.getTenantPermissionProps().filter((item: PermissionProps) => {
      return item.isRolePermission;
    });
  }

  public static getAccessControlPermissionProps(): Array<PermissionProps> {
    return this.getAllPermissionProps().filter((item: PermissionProps) => {
      return item.isAccessControlPermission;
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
    return (
      this.getAllPermissionProps()
        .filter((item: PermissionProps) => {
          return item.permission === permission;
        })
        .filter((prop: PermissionProps) => {
          return prop.isAccessControlPermission;
        }).length > 0
    );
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

  public static getDescription(permission: Permission): string {
    const permissionProps: Array<PermissionProps> =
      this.getAllPermissionProps().filter((item: PermissionProps) => {
        return item.permission === permission;
      });

    if (!permissionProps[0]) {
      throw new BadDataException(
        `${permission} does not have permission props`,
      );
    }

    return permissionProps[0].description;
  }

  public static getTitle(permission: Permission): string {
    const permissionProps: Array<PermissionProps> =
      this.getAllPermissionProps().filter((item: PermissionProps) => {
        return item.permission === permission;
      });

    if (!permissionProps[0]) {
      throw new BadDataException(
        `${permission} does not have permission props`,
      );
    }

    return permissionProps[0].title;
  }

  public static getPermissionTitles(
    permissions: Array<Permission>,
  ): Array<string> {
    const props: Array<PermissionProps> = this.getAllPermissionProps();
    const titles: Array<string> = [];

    for (const permission of permissions) {
      const permissionProp: PermissionProps | undefined = props.find(
        (item: PermissionProps) => {
          return item.permission === permission;
        },
      );

      if (permissionProp) {
        titles.push(permissionProp.title);
      }
    }

    return titles;
  }

  public static getAllPermissionProps(): Array<PermissionProps> {
    const permissions: Array<PermissionProps> = [
      {
        permission: Permission.ProjectOwner,
        title: "Project Owner",
        description:
          "Owner of this project. Does everything Project Admin does, and also manages billing and payment methods, sets up SCIM, and can delete the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.ProjectMember,
        title: "Project Member",
        description:
          "Member of this project. Creates, changes and deletes monitors, incidents, alerts, status pages, on-call policies, scheduled maintenance, services and infrastructure, and runs runbooks. Project settings take Project Admin: team members and permissions, API keys, labels, SSO, rules, custom fields, states, secrets, dashboards, SLOs, and changing workflows and runbooks. Does not see API keys, the audit log, invoices, secrets, session replays or security data.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.ProjectAdmin,
        title: "Project Admin",
        description:
          "Admin of this project. Creates, changes and deletes everything in it, including team members and their permissions, API keys, labels, SSO, rules and custom fields, and reads the audit log. Cannot manage billing, set up SCIM or delete the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.IncidentAdmin,
        title: "Incident Admin",
        description:
          "Does everything Incident Member does, and also creates, changes and deletes incident severities and states. Incident rules, custom fields, measurements and SLAs take Project Admin.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.IncidentMember,
        title: "Incident Member",
        description:
          "Creates, changes and deletes incidents and incident episodes, with their notes, state timelines, owners, roles and linked alerts, and incident, note and postmortem templates. Cannot change incident severities or states.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.IncidentViewer,
        title: "Incident Viewer",
        description: "Read-only access to incidents and incident resources.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.AlertAdmin,
        title: "Alert Admin",
        description:
          "Does everything Alert Member does, and also creates, changes and deletes alert severities and states. Alert rules, custom fields and measurements take Project Admin.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.AlertMember,
        title: "Alert Member",
        description:
          "Creates, changes and deletes alerts and alert episodes, with their notes, state timelines and owners, links alerts to incidents, and manages alert note templates. Cannot change alert severities or states.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.AlertViewer,
        title: "Alert Viewer",
        description: "Read-only access to alerts and alert resources.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.MonitorAdmin,
        title: "Monitor Admin",
        description:
          "Does everything Monitor Member does, and also creates, changes and deletes monitor statuses. Monitor secrets, rules and custom fields take Project Admin. Probes are not part of it.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.MonitorMember,
        title: "Monitor Member",
        description:
          "Creates, changes and deletes monitors, monitor groups and monitor templates, with their owners, tests and status timelines. Cannot change monitor statuses or manage monitor secrets.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.MonitorViewer,
        title: "Monitor Viewer",
        description: "Read-only access to monitors and monitor resources.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.StatusPageAdmin,
        title: "Status Page Admin",
        description:
          "Creates, changes and deletes status pages and what they show: announcements, subscribers, resources, groups, links, domains, private users and templates. Status page SSO, SCIM, rules and custom fields take Project Admin.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.StatusPageMember,
        title: "Status Page Member",
        description:
          "Same as Status Page Admin: creates, changes and deletes status pages and what they show, including announcements, subscribers, resources, groups, links, domains, private users and templates.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.StatusPageViewer,
        title: "Status Page Viewer",
        description:
          "Read-only access to status pages and status page resources.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.OnCallAdmin,
        title: "On-Call Admin",
        description:
          "Creates, changes and deletes on-call policies with their escalation rules, on-call schedules with their layers, and user overrides. On-call rules and custom fields take Project Admin. Incoming call policies are not part of it.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.OnCallMember,
        title: "On-Call Member",
        description:
          "Same as On-Call Admin: creates, changes and deletes on-call policies with their escalation rules, on-call schedules with their layers, and user overrides.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.OnCallViewer,
        title: "On-Call Viewer",
        description: "Read-only access to on-call policies and schedules.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ScheduledMaintenanceAdmin,
        title: "Scheduled Maintenance Admin",
        description:
          "Does everything Scheduled Maintenance Member does, and also creates, changes and deletes maintenance states. Scheduled maintenance rules, custom fields and measurements take Project Admin.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ScheduledMaintenanceMember,
        title: "Scheduled Maintenance Member",
        description:
          "Creates, changes and deletes maintenance events with their notes, state timelines and owners, and scheduled maintenance and note templates. Cannot change maintenance states.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ScheduledMaintenanceViewer,
        title: "Scheduled Maintenance Viewer",
        description:
          "Read-only access to scheduled maintenances and maintenance resources.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.TelemetryAdmin,
        title: "Telemetry Admin",
        description:
          "Does everything Telemetry Member does, and also reads and deletes session replays, deletes change events and edits inventory items. Telemetry pipelines, ingestion keys, source maps, services and RUM applications are not part of it.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.TelemetryMember,
        title: "Telemetry Member",
        description:
          "Reads logs, traces, metrics, profiles and exceptions, sends and deletes them, manages saved views, and creates and changes metric types. Does not see session replays. Cannot resolve or archive exceptions, or manage telemetry pipelines, ingestion keys, source maps or services.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.TelemetryViewer,
        title: "Telemetry Viewer",
        description:
          "Reads logs, traces, metrics, profiles, exceptions and saved views, and changes nothing. Does not see session replays.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.SecurityAdmin,
        title: "Security Admin",
        description:
          "Full control over security operations: security events, cases with their detections, notes, tasks and evidence, the cases' custom fields and note templates, response playbooks and their runs, the blocklist and its protected addresses, Sigma detection rules, threat intelligence feeds and their indicators, and security event connections (Google SecOps, Microsoft Sentinel, CrowdStrike Falcon and other sources). Outside the Security roles, only Project Owner and Project Admin read security data.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.SecurityMember,
        title: "Security Member",
        description:
          "Reads security events and threat intelligence, sends security events, works security cases (opens, assigns, changes and closes them, fills in their custom fields, writes their notes, works their tasks and adds evidence), runs playbooks and approves their steps, blocks addresses on the blocklist and lifts their blocks, and creates, changes and deletes detection rules and threat intel feeds. Cannot configure playbooks, security event connections or the cases' settings, or delete security data.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.SecurityViewer,
        title: "Security Viewer",
        description:
          "Read-only access to security events, cases with their detections, notes, tasks and evidence, the cases' custom fields and note templates, playbooks and their runs, the blocklist, detection rules, threat intelligence feeds and indicators, and security event connections.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.SettingsAdmin,
        title: "Settings Admin",
        description:
          "Does everything Settings Member does, and also connects video call providers and reads the audit log. API keys, teams and their permissions, labels, SSO, SMTP, call and SMS settings and domains take Project Admin.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.SettingsMember,
        title: "Settings Member",
        description:
          "Creates, changes and deletes the project's services, probes, hosts, clusters and other infrastructure, AI agents, LLM providers, incoming call policies, dashboard domains and Slack and Microsoft Teams notification rules, and connects code repositories. Cannot manage API keys, teams, labels, SSO or video call connections.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.SettingsViewer,
        title: "Settings Viewer",
        description:
          "Reads the project's settings, including teams and their permissions, labels, SSO, domains, probes, services and infrastructure, and changes nothing. Does not see API keys or the audit log.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.BillingAdmin,
        title: "Billing Admin",
        /*
         * What the role grants, and no more (Utils/Project/ProjectBilling):
         * Billing Member's reads and contact details, and the four
         * notification channel switches (Project's enableSmsNotifications and
         * the three beside it). The plan, payment methods, balances and
         * paying invoices are checked against Project Owner and Manage
         * Billing.
         */
        description:
          "Does what Billing Member does, and turns the project's SMS, phone call, WhatsApp and Telegram notifications on and off. Changing the plan, payment methods or balances, and paying invoices, takes Project Owner or Manage Billing.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.BillingMember,
        title: "Billing Member",
        // Billing Viewer's reads, invoice downloads and the contact details.
        description:
          "Reads the project's billing as Billing Viewer does, downloads invoices, and changes the billing contact details: the billing address, the finance email and whether invoices are emailed to it. Changing the plan, payment methods or balances, and paying invoices, takes Project Owner or Manage Billing.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.BillingViewer,
        title: "Billing Viewer",
        // Every billing page and record, read only (Utils/Project/ProjectBilling).
        description:
          "Reads the project's billing: the plan and subscription, invoices, usage, balances, AI credits, payment methods and billing contact details. Changes nothing.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.Viewer,
        title: "Viewer",
        description:
          "Reads the project's resources and changes nothing. Does not see API keys, the audit log, invoices, secrets, session replays, security data, or AI conversations, insights and remediation suggestions.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.WorkflowAdmin,
        title: "Workflow Admin",
        description:
          "Builds workflows: creates, edits, runs and deletes them, manages workflow variables, and reads every run.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.WorkflowMember,
        title: "Workflow Member",
        description:
          "Opens workflows and their runs, and runs workflows by hand. Cannot create, change or delete them.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.WorkflowViewer,
        title: "Workflow Viewer",
        description: "Read-only access to workflows and workflow logs.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.RunbookAdmin,
        title: "Runbook Admin",
        description:
          "Creates, changes, runs and deletes runbooks with their rules and owners, and the Runners they run on, and manages their runs. Reads runbook variables to use them in steps. Runbook credentials, variables, label rules and owner rules take Project Admin to change.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.RunbookMember,
        title: "Runbook Member",
        description:
          "Opens runbooks and their runs, and runs runbooks by hand: starts a run, completes or skips its steps, and cancels it. Cannot create, change or delete runbooks or Runners.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.RunbookViewer,
        title: "Runbook Viewer",
        description:
          "Read-only access to runbooks and their runs. Cannot run them.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: true,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ProjectUser,
        title: "Project User",
        description:
          "Member of this project. Every user in the project holds this permission; it grants read access to shared workspace resources such as saved table views, labels, teams and member profiles.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.CurrentUser,
        title: "Logged in User",
        description: "This permission is assigned to any registered user.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.CustomerSupport,
        title: "Customer Support",
        description: "Customer Support Resource of OneUptime.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.User,
        title: "User",
        description:
          "Owner of this project, manages billing, inviting other admins to this project, and can delete this project.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.Public,
        title: "Public",
        description:
          "Non registered user. Typically used for sign up or log in.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },

      {
        permission: Permission.ManageProjectBilling,
        title: "Manage Billing",
        description: "This permission can update project billing.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.CreateProjectApiKey,
        title: "Create API Key",
        description: "This permission can create api keys of this project",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectApiKey,
        title: "Delete API Key",
        description: "This permission can delete api keys of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectApiKeyPermissions,
        title: "Edit API Key Permissions",
        description:
          "This permission can edit api key permissions of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectApiKey,
        title: "Edit API Key",
        description: "This permission can edit api keys of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectApiKey,
        title: "Read API Key",
        description: "This permission can read api keys of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateTelemetryIngestionKey,
        title: "Create Ingestion Key",
        description:
          "This permission can create ingestion keys of this project",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryIngestionKey,
        title: "Delete Ingestion Key",
        description:
          "This permission can delete ingestion keys of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryIngestionKey,
        title: "Edit Ingestion Key",
        description: "This permission can edit ingestion keys of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryIngestionKey,
        title: "Read Ingestion Key",
        description: "This permission can read ingestion keys of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Dashboards.

      {
        permission: Permission.CreateDashboard,
        title: "Create Dashboard",
        description: "This permission can create Dashboards of this project",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboard,
        title: "Delete Dashboard",
        description: "This permission can delete Dashboard of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboard,
        title: "Edit Dashboard",
        description: "This permission can edit Dashboards of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboard,
        title: "Read Dashboard",
        description: "This permission can read Dashboards of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Data Sources.

      {
        permission: Permission.CreateDataSource,
        title: "Create Data Source",
        description: "This permission can create Data Sources of this project",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDataSource,
        title: "Delete Data Source",
        description: "This permission can delete Data Sources of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDataSource,
        title: "Edit Data Source",
        description: "This permission can edit Data Sources of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDataSource,
        title: "Read Data Source",
        description: "This permission can read Data Sources of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Owner Team Permissions
      {
        permission: Permission.CreateDashboardOwnerTeam,
        title: "Create Dashboard Team Owner",
        description:
          "This permission can create Dashboard Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardOwnerTeam,
        title: "Delete Dashboard Team Owner",
        description:
          "This permission can delete Dashboard Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardOwnerTeam,
        title: "Edit Dashboard Team Owner",
        description:
          "This permission can edit Dashboard Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardOwnerTeam,
        title: "Read Dashboard Team Owner",
        description:
          "This permission can read Dashboard Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Owner User Permissions
      {
        permission: Permission.CreateDashboardOwnerUser,
        title: "Create Dashboard User Owner",
        description:
          "This permission can create Dashboard User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardOwnerUser,
        title: "Delete Dashboard User Owner",
        description:
          "This permission can delete Dashboard User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardOwnerUser,
        title: "Edit Dashboard User Owner",
        description:
          "This permission can edit Dashboard User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardOwnerUser,
        title: "Read Dashboard User Owner",
        description:
          "This permission can read Dashboard User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Owner Rule Permissions
      {
        permission: Permission.CreateDashboardOwnerRule,
        title: "Create Dashboard Owner Rule",
        description:
          "This permission can create Dashboard Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardOwnerRule,
        title: "Delete Dashboard Owner Rule",
        description:
          "This permission can delete Dashboard Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardOwnerRule,
        title: "Edit Dashboard Owner Rule",
        description:
          "This permission can edit Dashboard Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardOwnerRule,
        title: "Read Dashboard Owner Rule",
        description:
          "This permission can read Dashboard Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Label Rule Permissions
      {
        permission: Permission.CreateDashboardLabelRule,
        title: "Create Dashboard Label Rule",
        description:
          "This permission can create Dashboard Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardLabelRule,
        title: "Delete Dashboard Label Rule",
        description:
          "This permission can delete Dashboard Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardLabelRule,
        title: "Edit Dashboard Label Rule",
        description:
          "This permission can edit Dashboard Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardLabelRule,
        title: "Read Dashboard Label Rule",
        description:
          "This permission can read Dashboard Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Domain permissions.
      {
        permission: Permission.CreateDashboardDomain,
        title: "Create Dashboard Domain",
        description:
          "This permission can create Dashboard Domains of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardDomain,
        title: "Delete Dashboard Domain",
        description:
          "This permission can delete Dashboard Domains of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardDomain,
        title: "Edit Dashboard Domain",
        description:
          "This permission can edit Dashboard Domains of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardDomain,
        title: "Read Dashboard Domain",
        description:
          "This permission can read Dashboard Domains of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard Private User permissions.
      {
        permission: Permission.CreateDashboardPrivateUser,
        title: "Create Dashboard Private User",
        description:
          "This permission can invite private users to dashboards of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardPrivateUser,
        title: "Delete Dashboard Private User",
        description:
          "This permission can remove private users from dashboards of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardPrivateUser,
        title: "Edit Dashboard Private User",
        description:
          "This permission can edit private users of dashboards of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardPrivateUser,
        title: "Read Dashboard Private User",
        description:
          "This permission can read private users of dashboards of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard SSO (SAML) permissions.
      {
        permission: Permission.CreateDashboardSSO,
        title: "Create Dashboard SSO",
        description:
          "This permission can create Dashboard SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardSSO,
        title: "Delete Dashboard SSO",
        description:
          "This permission can delete Dashboard SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardSSO,
        title: "Edit Dashboard SSO",
        description: "This permission can edit Dashboard SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardSSO,
        title: "Read Dashboard SSO",
        description: "This permission can read Dashboard SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Dashboard OIDC permissions.
      {
        permission: Permission.CreateDashboardOIDC,
        title: "Create Dashboard OIDC",
        description:
          "This permission can create Dashboard OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardOIDC,
        title: "Delete Dashboard OIDC",
        description:
          "This permission can delete Dashboard OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardOIDC,
        title: "Edit Dashboard OIDC",
        description: "This permission can edit Dashboard OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardOIDC,
        title: "Read Dashboard OIDC",
        description: "This permission can read Dashboard OIDC in this project.",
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
        description:
          "This permission can create Dashboard Playlists of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteDashboardPlaylist,
        title: "Delete Dashboard Playlist",
        description:
          "This permission can delete Dashboard Playlists of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditDashboardPlaylist,
        title: "Edit Dashboard Playlist",
        description:
          "This permission can edit Dashboard Playlists of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadDashboardPlaylist,
        title: "Read Dashboard Playlist",
        description:
          "This permission can read and play Dashboard Playlists of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      // Table view permissions

      {
        permission: Permission.CreateTableView,
        title: "Create Table View",
        description: "This permission can create table views of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteTableView,
        title: "Delete Table View",
        description: "This permission can delete table views of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditTableView,
        title: "Edit Table View",
        description: "This permission can edit table views of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadTableView,
        title: "Read Table View",
        description: "This permission can read table views of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateProjectLabel,
        title: "Create Label",
        description: "This permission can create labels this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectLabel,
        title: "Delete Label",
        description: "This permission can delete labels of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.AddLabelsToProjectResources,
        title: "Add Label to Resources",
        description:
          "Grants nothing: a label is added to a resource with that resource's own Edit permission, such as Edit Monitor, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectLabel,
        title: "Edit Label",
        description: "This permission can edit labels of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectLabel,
        title: "Read Label",
        description: "This permission can read labels of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateIncidentState,
        title: "Create Incident State",
        description: "This permission can create incident states this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentState,
        title: "Delete Incident State",
        description:
          "This permission can delete incident states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentState,
        title: "Edit Incident State",
        description:
          "This permission can edit incident states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentState,
        title: "Read Incident State",
        description:
          "This permission can read incident states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentPostmortemStatus,
        title: "Create Postmortem Status",
        description:
          "This permission can create postmortem statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPostmortemStatus,
        title: "Delete Postmortem Status",
        description:
          "This permission can delete postmortem statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPostmortemStatus,
        title: "Edit Postmortem Status",
        description:
          "This permission can edit postmortem statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPostmortemStatus,
        title: "Read Postmortem Status",
        description:
          "This permission can read postmortem statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertState,
        title: "Create Alert State",
        description: "This permission can create alert states this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertState,
        title: "Delete Alert State",
        description: "This permission can delete alert states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertState,
        title: "Edit Alert State",
        description: "This permission can edit alert states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertState,
        title: "Read Alert State",
        description: "This permission can read alert states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateWorkspaceNotificationRule,
        title: "Create Workspace Notification Rule",
        description: "This permission can create alert states this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteWorkspaceNotificationRule,
        title: "Delete Workspace Notification Rule",
        description: "This permission can delete alert states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditWorkspaceNotificationRule,
        title: "Edit Workspace Notification Rule",
        description: "This permission can edit alert states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadWorkspaceNotificationRule,
        title: "Read Workspace Notification Rule",
        description: "This permission can read alert states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.CreateWorkspaceNotificationRuleOwningTeam,
        title: "Create Workspace Notification Rule Owning Team",
        description:
          "This permission can make teams owners of Workspace Notification Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteWorkspaceNotificationRuleOwningTeam,
        title: "Delete Workspace Notification Rule Owning Team",
        description:
          "This permission can remove owning teams from Workspace Notification Rules of this project. A rule with no owning teams can be changed by everyone who may change Workspace Notification Rules.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditWorkspaceNotificationRuleOwningTeam,
        title: "Edit Workspace Notification Rule Owning Team",
        description:
          "This permission can edit the owning teams of Workspace Notification Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadWorkspaceNotificationRuleOwningTeam,
        title: "Read Workspace Notification Rule Owning Team",
        description:
          "This permission can read which teams own Workspace Notification Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateVideoCallConnection,
        title: "Create Video Call Connection",
        description:
          "This permission can connect Zoom, Google Meet, Microsoft Teams or a meeting link to this project for incident and alert video calls.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteVideoCallConnection,
        title: "Delete Video Call Connection",
        description:
          "This permission can delete video call connections of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditVideoCallConnection,
        title: "Edit Video Call Connection",
        description:
          "This permission can edit video call connections of this project, including their credentials.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadVideoCallConnection,
        title: "Read Video Call Connection",
        description:
          "This permission can read the video call connections of this project. Their credentials are never readable.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateWorkspaceNotificationSummary,
        title: "Create Workspace Notification Summary",
        description:
          "This permission can create workspace notification summaries for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteWorkspaceNotificationSummary,
        title: "Delete Workspace Notification Summary",
        description:
          "This permission can delete workspace notification summaries of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditWorkspaceNotificationSummary,
        title: "Edit Workspace Notification Summary",
        description:
          "This permission can edit workspace notification summaries of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadWorkspaceNotificationSummary,
        title: "Read Workspace Notification Summary",
        description:
          "This permission can read workspace notification summaries of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateIncidentStateTimeline,
        title: "Create Incident State Timeline",
        description:
          "This permission can create incident state history of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentStateTimeline,
        title: "Delete Incident State Timeline",
        description:
          "This permission can delete incident state history of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentStateTimeline,
        title: "Edit Incident State Timeline",
        description:
          "This permission can edit incident state history of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentStateTimeline,
        title: "Read Incident State Timeline",
        description:
          "This permission can read incident state history of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateMonitorFeed,
        title: "Create Monitor Feed",
        description:
          "This permission can create log of an monitor in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditMonitorFeed,
        title: "Edit Monitor Feed",
        description:
          "Grants nothing: the feed of a monitor only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorFeed,
        title: "Read Monitor Feed",
        description:
          "This permission can read log of an monitor in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateIncidentFeed,
        title: "Create Incident Feed",
        description:
          "This permission can create log of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditIncidentFeed,
        title: "Edit Incident Feed",
        description:
          "Grants nothing: the feed of an incident only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentFeed,
        title: "Read Incident Feed",
        description:
          "This permission can read log of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyFeed,
        title: "Create On-Call Policy Feed",
        description:
          "This permission can create log of an on-call policy in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditOnCallDutyPolicyFeed,
        title: "Edit On-Call Policy Feed",
        description:
          "Grants nothing: the feed of an on-call policy only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyFeed,
        title: "Read On-Call Policy Feed",
        description:
          "This permission can read log of an on-call policy in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateKubernetesClusterFeed,
        title: "Create Kubernetes Cluster Feed",
        description:
          "This permission can create the activity feed of a Kubernetes cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditKubernetesClusterFeed,
        title: "Edit Kubernetes Cluster Feed",
        description:
          "Grants nothing: the feed of a Kubernetes cluster only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterFeed,
        title: "Read Kubernetes Cluster Feed",
        description:
          "This permission can read the activity feed of a Kubernetes cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerHostFeed,
        title: "Create Docker Host Feed",
        description:
          "This permission can create the activity feed of a Docker host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditDockerHostFeed,
        title: "Edit Docker Host Feed",
        description:
          "Grants nothing: the feed of a Docker host only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostFeed,
        title: "Read Docker Host Feed",
        description:
          "This permission can read the activity feed of a Docker host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerSwarmClusterFeed,
        title: "Create Docker Swarm Cluster Feed",
        description:
          "This permission can create the activity feed of a Docker Swarm cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditDockerSwarmClusterFeed,
        title: "Edit Docker Swarm Cluster Feed",
        description:
          "Grants nothing: the feed of a Docker Swarm cluster only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterFeed,
        title: "Read Docker Swarm Cluster Feed",
        description:
          "This permission can read the activity feed of a Docker Swarm cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCephClusterFeed,
        title: "Create Ceph Cluster Feed",
        description:
          "This permission can create the activity feed of a Ceph cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditCephClusterFeed,
        title: "Edit Ceph Cluster Feed",
        description:
          "Grants nothing: the feed of a Ceph cluster only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterFeed,
        title: "Read Ceph Cluster Feed",
        description:
          "This permission can read the activity feed of a Ceph cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayFeed,
        title: "Create Storage Array Feed",
        description:
          "This permission can create the activity feed of a storage array in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditStorageArrayFeed,
        title: "Edit Storage Array Feed",
        description:
          "Grants nothing: the feed of a storage array only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayFeed,
        title: "Read Storage Array Feed",
        description:
          "This permission can read the activity feed of a storage array in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateVMwareVCenterFeed,
        title: "Create vCenter Feed",
        description:
          "This permission can create the activity feed of a vCenter in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditVMwareVCenterFeed,
        title: "Edit vCenter Feed",
        description:
          "Grants nothing: the feed of a vCenter only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterFeed,
        title: "Read vCenter Feed",
        description:
          "This permission can read the activity feed of a vCenter in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDatabaseServerFeed,
        title: "Create Database Feed",
        description:
          "This permission can create the activity feed of a database in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditDatabaseServerFeed,
        title: "Edit Database Feed",
        description:
          "Grants nothing: the feed of a database only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerFeed,
        title: "Read Database Feed",
        description:
          "This permission can read the activity feed of a database in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreatePodmanHostFeed,
        title: "Create Podman Host Feed",
        description:
          "This permission can create the activity feed of a Podman host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditPodmanHostFeed,
        title: "Edit Podman Host Feed",
        description:
          "Grants nothing: the feed of a Podman host only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostFeed,
        title: "Read Podman Host Feed",
        description:
          "This permission can read the activity feed of a Podman host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProxmoxClusterFeed,
        title: "Create Proxmox Cluster Feed",
        description:
          "This permission can create the activity feed of a Proxmox cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolFeed,
        title: "Create XCP-ng Pool Feed",
        description:
          "This permission can create the activity feed of an XCP-ng pool in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudFeed,
        title: "Create OpenStack Cloud Feed",
        description:
          "This permission can create the activity feed of a OpenStack cloud in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditProxmoxClusterFeed,
        title: "Edit Proxmox Cluster Feed",
        description:
          "Grants nothing: the feed of a Proxmox cluster only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditOpenStackCloudFeed,
        title: "Edit OpenStack Cloud Feed",
        description:
          "Grants nothing: the feed of an OpenStack cloud only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterFeed,
        title: "Read Proxmox Cluster Feed",
        description:
          "This permission can read the activity feed of a Proxmox cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolFeed,
        title: "Read XCP-ng Pool Feed",
        description:
          "This permission can read the activity feed of an XCP-ng pool in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudFeed,
        title: "Read OpenStack Cloud Feed",
        description:
          "This permission can read the activity feed of a OpenStack cloud in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHostFeed,
        title: "Create Host Feed",
        description:
          "This permission can create the activity feed of a host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditHostFeed,
        title: "Edit Host Feed",
        description:
          "Grants nothing: the feed of a host only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostFeed,
        title: "Read Host Feed",
        description:
          "This permission can read the activity feed of a host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResourceFeed,
        title: "Create Cloud Resource Feed",
        description:
          "This permission can create the activity feed of a cloud resource in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditCloudResourceFeed,
        title: "Edit Cloud Resource Feed",
        description:
          "Grants nothing: the feed of a cloud resource only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceFeed,
        title: "Read Cloud Resource Feed",
        description:
          "This permission can read the activity feed of a cloud resource in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateServiceFeed,
        title: "Create Service Feed",
        description:
          "This permission can create the activity feed of a service in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditServiceFeed,
        title: "Edit Service Feed",
        description:
          "Grants nothing: the feed of a service only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceFeed,
        title: "Read Service Feed",
        description:
          "This permission can read the activity feed of a service in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateServiceAINote,
        title: "Create Service AI Note",
        description:
          "This permission can write notes for OneUptime AI on a service in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceAINote,
        title: "Edit Service AI Note",
        description:
          "This permission can edit the notes for OneUptime AI on a service in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceAINote,
        title: "Delete Service AI Note",
        description:
          "This permission can delete the notes for OneUptime AI on a service in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceAINote,
        title: "Read Service AI Note",
        description:
          "This permission can read the notes for OneUptime AI on a service in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateAlertFeed,
        title: "Create Alert Feed",
        description:
          "This permission can create log of an alert in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditAlertFeed,
        title: "Edit Alert Feed",
        description:
          "Grants nothing: the feed of an alert only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertFeed,
        title: "Read Alert Feed",
        description:
          "This permission can read log of an alert in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateScheduledMaintenanceFeed,
        title: "Create Scheduled Maintenance Feed",
        description:
          "This permission can add entries to the feed of a maintenance event in this project: the log of what happened to it (once called Scheduled Maintenance Log).",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditScheduledMaintenanceFeed,
        title: "Edit Scheduled Maintenance Feed",
        description:
          "Grants nothing: the feed of a maintenance event only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceFeed,
        title: "Read Scheduled Maintenance Feed",
        description:
          "This permission can read the feed of a maintenance event in this project: the log of what happened to it (once called Scheduled Maintenance Log).",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateAlertStateTimeline,
        title: "Create Alert State Timeline",
        description:
          "This permission can create alert state history of an alert in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertStateTimeline,
        title: "Delete Alert State Timeline",
        description:
          "This permission can delete alert state history of an alert in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertStateTimeline,
        title: "Edit  Alert State  Timeline",
        description:
          "This permission can edit incident alert history of an alert in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertStateTimeline,
        title: "Read Alert State Timeline",
        description:
          "This permission can read alert state history of an alert in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateMonitorStatusTimeline,
        title: "Create Monitor Status Timeline",
        description:
          "This permission can create Monitor Status history of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorStatusTimeline,
        title: "Delete Monitor Status Timeline",
        description:
          "This permission can delete Monitor Status history of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorStatusTimeline,
        title: "Edit Monitor Status Timeline",
        description:
          "This permission can edit Monitor Status history of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorStatusTimeline,
        title: "Read Monitor Status Timeline",
        description:
          "This permission can read Monitor Status history of an incident in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.ReadEmailLog,
        title: "Read Email Log",
        description: "This permission can read email logs of the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadProjectSCIMLog,
        title: "Read Project SCIM Log",
        description:
          "This permission can read SCIM provisioning logs of the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },
      {
        permission: Permission.ReadStatusPageSCIMLog,
        title: "Read Status Page SCIM Log",
        description:
          "This permission can read SCIM provisioning logs of status pages in the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateProjectMonitorStatus,
        title: "Create Monitor Status",
        description:
          "This permission can create monitor statuses this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteProjectMonitorStatus,
        title: "Delete Monitor Status",
        description:
          "This permission can delete monitor statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditProjectMonitorStatus,
        title: "Edit Monitor Status",
        description:
          "This permission can edit monitor statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadProjectMonitorStatus,
        title: "Read Monitor Status",
        description:
          "This permission can read monitor statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateStatusPageAnnouncement,
        title: "Create Status Page Announcement",
        description:
          "This permission can create Status Page Announcements in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageAnnouncement,
        title: "Delete Status Page Announcement",
        description:
          "This permission can delete Status Page Announcements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageAnnouncement,
        title: "Edit Status Page Announcement",
        description:
          "This permission can edit Status Page Announcements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageAnnouncement,
        title: "Read Status Page Announcement",
        description:
          "This permission can read Status Page Announcements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageAnnouncementTemplate,
        title: "Create Status Page Announcement Template",
        description:
          "This permission can create Status Page Announcement Templates in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageAnnouncementTemplate,
        title: "Delete Status Page Announcement Template",
        description:
          "This permission can delete Status Page Announcement Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageAnnouncementTemplate,
        title: "Edit Status Page Announcement Template",
        description:
          "This permission can edit Status Page Announcement Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageAnnouncementTemplate,
        title: "Read Status Page Announcement Template",
        description:
          "This permission can read Status Page Announcement Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageSubscriberNotificationTemplate,
        title: "Create Subscriber Notification Template",
        description:
          "This permission can create Subscriber Notification Templates in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageSubscriberNotificationTemplate,
        title: "Delete Subscriber Notification Template",
        description:
          "This permission can delete Subscriber Notification Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageSubscriberNotificationTemplate,
        title: "Edit Subscriber Notification Template",
        description:
          "This permission can edit Subscriber Notification Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageSubscriberNotificationTemplate,
        title: "Read Subscriber Notification Template",
        description:
          "This permission can read Subscriber Notification Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission:
          Permission.CreateStatusPageSubscriberNotificationTemplateStatusPage,
        title: "Create Status Page Subscriber Notification Template Link",
        description:
          "This permission can create Status Page Subscriber Notification Template Links in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission:
          Permission.DeleteStatusPageSubscriberNotificationTemplateStatusPage,
        title: "Delete Status Page Subscriber Notification Template Link",
        description:
          "This permission can delete Status Page Subscriber Notification Template Links of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission:
          Permission.EditStatusPageSubscriberNotificationTemplateStatusPage,
        title: "Edit Status Page Subscriber Notification Template Link",
        description:
          "This permission can edit Status Page Subscriber Notification Template Links of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission:
          Permission.ReadStatusPageSubscriberNotificationTemplateStatusPage,
        title: "Read Status Page Subscriber Notification Template Link",
        description:
          "This permission can read Status Page Subscriber Notification Template Links of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateProjectDomain,
        title: "Create Domain",
        description: "This permission can create Domain in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectDomain,
        title: "Delete Domain",
        description: "This permission can delete Domain in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectDomain,
        title: "Edit Domain",
        description: "This permission can edit Domain in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectDomain,
        title: "Read Domain",
        description: "This permission can read Domain in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateStatusPageHeaderLink,
        title: "Create Header Link",
        description: "This permission can create Header Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageHeaderLink,
        title: "Delete Header Link",
        description: "This permission can delete Header Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageHeaderLink,
        title: "Edit Header Link",
        description: "This permission can edit Header Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageHeaderLink,
        title: "Read Header Link",
        description: "This permission can read Header Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageFooterLink,
        title: "Create Footer Link",
        description: "This permission can create Footer Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageFooterLink,
        title: "Delete Footer Link",
        description: "This permission can delete Footer Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageFooterLink,
        title: "Edit Footer Link",
        description: "This permission can edit Footer Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageFooterLink,
        title: "Read Footer Link",
        description: "This permission can read Footer Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageResource,
        title: "Create Status Page Resource",
        description:
          "This permission can create Status Page Resource in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageResource,
        title: "Delete Status Page Resource",
        description:
          "This permission can delete Status Page Resource in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageResource,
        title: "Edit Status Page Resource",
        description:
          "This permission can edit Status Page Resource in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageResource,
        title: "Read Status Page Resource",
        description:
          "This permission can read Status Page Resource in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageHistoryChartBarColorRule,
        title: "Create Status Page History Chart Bar Color Rule",
        description:
          "This permission can create Status Page History Chart Bar Color Rule in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageHistoryChartBarColorRule,
        title: "Delete Status Page History Chart Bar Color Rule",
        description:
          "This permission can delete Status Page History Chart Bar Color Rule in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageHistoryChartBarColorRule,
        title: "Edit Status Page History Chart Bar Color Rule",
        description:
          "This permission can edit Status Page History Chart Bar Color Rule in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageHistoryChartBarColorRule,
        title: "Read Status Page History Chart Bar Color Rule",
        description:
          "This permission can read Status Page History Chart Bar Color Rule in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateWorkflow,
        title: "Create Workflow",
        description: "This permission can create Workflow in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflow,
        title: "Delete Workflow",
        description: "This permission can delete Workflow in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflow,
        title: "Edit Workflow",
        description: "This permission can edit Workflow in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflow,
        title: "Read Workflow",
        description: "This permission can read Workflow in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      // Workflow Owner Team Permissions
      {
        permission: Permission.CreateWorkflowOwnerTeam,
        title: "Create Workflow Team Owner",
        description:
          "This permission can create Workflow Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowOwnerTeam,
        title: "Delete Workflow Team Owner",
        description:
          "This permission can delete Workflow Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowOwnerTeam,
        title: "Edit Workflow Team Owner",
        description:
          "This permission can edit Workflow Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowOwnerTeam,
        title: "Read Workflow Team Owner",
        description:
          "This permission can read Workflow Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      // Workflow Owner User Permissions
      {
        permission: Permission.CreateWorkflowOwnerUser,
        title: "Create Workflow User Owner",
        description:
          "This permission can create Workflow User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowOwnerUser,
        title: "Delete Workflow User Owner",
        description:
          "This permission can delete Workflow User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowOwnerUser,
        title: "Edit Workflow User Owner",
        description:
          "This permission can edit Workflow User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowOwnerUser,
        title: "Read Workflow User Owner",
        description:
          "This permission can read Workflow User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      // Workflow Owner Rule Permissions
      {
        permission: Permission.CreateWorkflowOwnerRule,
        title: "Create Workflow Owner Rule",
        description:
          "This permission can create Workflow Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowOwnerRule,
        title: "Delete Workflow Owner Rule",
        description:
          "This permission can delete Workflow Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowOwnerRule,
        title: "Edit Workflow Owner Rule",
        description:
          "This permission can edit Workflow Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowOwnerRule,
        title: "Read Workflow Owner Rule",
        description:
          "This permission can read Workflow Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      // Workflow Label Rule Permissions
      {
        permission: Permission.CreateWorkflowLabelRule,
        title: "Create Workflow Label Rule",
        description:
          "This permission can create Workflow Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowLabelRule,
        title: "Delete Workflow Label Rule",
        description:
          "This permission can delete Workflow Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowLabelRule,
        title: "Edit Workflow Label Rule",
        description:
          "This permission can edit Workflow Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowLabelRule,
        title: "Read Workflow Label Rule",
        description:
          "This permission can read Workflow Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      {
        permission: Permission.DeleteProject,
        title: "Delete Project",
        description: "This permission can delete Project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.EditProject,
        title: "Edit Project",
        description: "This permission can edit Project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.ReadProject,
        title: "Read Project",
        description: "This permission can read this Project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },

      {
        permission: Permission.CreateWorkflowVariable,
        title: "Create Workflow Variables",
        description:
          "This permission can create Workflow Variables in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowVariable,
        title: "Delete Workflow Variables",
        description:
          "This permission can delete Workflow Variables in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowVariable,
        title: "Edit Workflow Variables",
        description:
          "This permission can edit Workflow Variables in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowVariable,
        title: "Read Workflow Variables",
        description:
          "This permission can read Workflow Variables in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      {
        permission: Permission.CreateWorkflowLog,
        title: "Create Workflow Log",
        description: "This permission can create Workflow Log in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.DeleteWorkflowLog,
        title: "Delete Workflow Log",
        description: "This permission can delete Workflow Log in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.EditWorkflowLog,
        title: "Edit Workflow Log",
        description: "This permission can edit Workflow Log in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },
      {
        permission: Permission.ReadWorkflowLog,
        title: "Read Workflow Log",
        description: "This permission can read Workflow Log in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Workflow,
      },

      {
        permission: Permission.CreateRunbook,
        title: "Create Runbook",
        description: "This permission can create Runbook in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbook,
        title: "Delete Runbook",
        description: "This permission can delete Runbook in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbook,
        title: "Edit Runbook",
        description: "This permission can edit Runbook in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbook,
        title: "Read Runbook",
        description: "This permission can read Runbook in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunbookExecution,
        title: "Create Runbook Execution",
        description:
          "This permission can create Runbook Executions in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookExecution,
        title: "Delete Runbook Execution",
        description:
          "This permission can delete Runbook Executions in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookExecution,
        title: "Edit Runbook Execution",
        description:
          "This permission can edit Runbook Executions (e.g. tick off manual steps) in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookExecution,
        title: "Read Runbook Execution",
        description:
          "This permission can read Runbook Executions in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunbookRule,
        title: "Create Runbook Rule",
        description:
          "This permission can create Runbook Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookRule,
        title: "Delete Runbook Rule",
        description:
          "This permission can delete Runbook Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookRule,
        title: "Edit Runbook Rule",
        description: "This permission can edit Runbook Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookRule,
        title: "Read Runbook Rule",
        description: "This permission can read Runbook Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateAutoRemediationRule,
        title: "Create AI Rule",
        description:
          "This permission can create AI Rules in this project: which incidents and alerts OneUptime AI investigates and fixes.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AutoRemediation,
      },
      {
        permission: Permission.DeleteAutoRemediationRule,
        title: "Delete AI Rule",
        description: "This permission can delete AI Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AutoRemediation,
      },
      {
        permission: Permission.EditAutoRemediationRule,
        title: "Edit AI Rule",
        description: "This permission can edit AI Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AutoRemediation,
      },
      {
        permission: Permission.ReadAutoRemediationRule,
        title: "Read AI Rule",
        description: "This permission can read AI Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AutoRemediation,
      },

      {
        permission: Permission.CreateRunbookOwnerTeam,
        title: "Create Runbook Team Owner",
        description:
          "This permission can create Runbook Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookOwnerTeam,
        title: "Delete Runbook Team Owner",
        description:
          "This permission can delete Runbook Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookOwnerTeam,
        title: "Edit Runbook Team Owner",
        description:
          "This permission can edit Runbook Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookOwnerTeam,
        title: "Read Runbook Team Owner",
        description:
          "This permission can read Runbook Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunbookOwnerUser,
        title: "Create Runbook User Owner",
        description:
          "This permission can create Runbook User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookOwnerUser,
        title: "Delete Runbook User Owner",
        description:
          "This permission can delete Runbook User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookOwnerUser,
        title: "Edit Runbook User Owner",
        description:
          "This permission can edit Runbook User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookOwnerUser,
        title: "Read Runbook User Owner",
        description:
          "This permission can read Runbook User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunner,
        title: "Create Runbook Agent",
        description:
          "This permission can register Runbook Agents in this project. Runbook Agents execute Bash steps in your own infrastructure.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunner,
        title: "Delete Runbook Agent",
        description:
          "This permission can delete Runbook Agents in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunner,
        title: "Edit Runbook Agent",
        description:
          "This permission can edit Runbook Agents (name, description, tags, key) in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunner,
        title: "Read Runbook Agent",
        description: "This permission can read Runbook Agents in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunnerOwnerTeam,
        title: "Create Runbook Agent Team Owner",
        description:
          "This permission can create Runbook Agent Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunnerOwnerTeam,
        title: "Delete Runbook Agent Team Owner",
        description:
          "This permission can delete Runbook Agent Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunnerOwnerTeam,
        title: "Edit Runbook Agent Team Owner",
        description:
          "This permission can edit Runbook Agent Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunnerOwnerTeam,
        title: "Read Runbook Agent Team Owner",
        description:
          "This permission can read Runbook Agent Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunnerOwnerUser,
        title: "Create Runbook Agent User Owner",
        description:
          "This permission can create Runbook Agent User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunnerOwnerUser,
        title: "Delete Runbook Agent User Owner",
        description:
          "This permission can delete Runbook Agent User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunnerOwnerUser,
        title: "Edit Runbook Agent User Owner",
        description:
          "This permission can edit Runbook Agent User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunnerOwnerUser,
        title: "Read Runbook Agent User Owner",
        description:
          "This permission can read Runbook Agent User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateRunbookSecret,
        title: "Create Runbook Variable",
        description:
          "This permission can create runbook variables, secret ones included.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookSecret,
        title: "Delete Runbook Variable",
        description: "This permission can delete runbook variables.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookSecret,
        title: "Edit Runbook Variable",
        description:
          "This permission can edit runbook variables and replace a secret's value.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookSecret,
        title: "Read Runbook Variable",
        description:
          "This permission can read runbook variables. A secret's value is never returned by the API.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.ReadAuditLog,
        title: "Read Audit Log",
        description:
          "This permission can read audit log records of this project, with the values of the fields it may also read on each resource itself.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AuditLog,
      },

      {
        permission: Permission.CreateStatusPageGroup,
        title: "Create Status Page Group",
        description:
          "This permission can create Status Page Group in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageGroup,
        title: "Delete Status Page Group",
        description:
          "This permission can delete Status Page Group in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageGroup,
        title: "Edit Status Page Group",
        description:
          "This permission can edit Status Page Group in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageGroup,
        title: "Read Status Page Group",
        description:
          "This permission can read Status Page Group in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageDomain,
        title: "Create Status Page Domain",
        description:
          "This permission can create Status Page Domain in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageDomain,
        title: "Delete Status Page Domain",
        description:
          "This permission can delete Status Page Domain in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageDomain,
        title: "Edit Status Page Domain",
        description:
          "This permission can edit Status Page Domain in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageDomain,
        title: "Read Status Page Domain",
        description:
          "This permission can read Status Page Domain in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateMonitorGroup,
        title: "Create Monitor Group",
        description:
          "This permission can create Monitor Group in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorGroup,
        title: "Delete Monitor Group",
        description:
          "This permission can delete Monitor Group in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorGroup,
        title: "Edit Monitor Group",
        description: "This permission can edit Monitor Group in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorGroup,
        title: "Read Monitor Group",
        description: "This permission can read Monitor Group in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateProjectSSO,
        title: "Create Project SSO",
        description: "This permission can create Project SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectSSO,
        title: "Delete Project SSO",
        description: "This permission can delete Project SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectSSO,
        title: "Edit Project SSO",
        description: "This permission can edit Project SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectSSO,
        title: "Read Project SSO",
        description: "This permission can read Project SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateProjectOIDC,
        title: "Create Project OIDC",
        description: "This permission can create Project OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectOIDC,
        title: "Delete Project OIDC",
        description: "This permission can delete Project OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectOIDC,
        title: "Edit Project OIDC",
        description: "This permission can edit Project OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectOIDC,
        title: "Read Project OIDC",
        description: "This permission can read Project OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateStatusPageSSO,
        title: "Create Status Page SSO",
        description:
          "This permission can create Status Page SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageSSO,
        title: "Delete Status Page SSO",
        description:
          "This permission can delete Status Page SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageSSO,
        title: "Edit Status Page SSO",
        description:
          "This permission can edit Status Page SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageSSO,
        title: "Read Status Page SSO",
        description:
          "This permission can read Status Page SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPageOIDC,
        title: "Create Status Page OIDC",
        description:
          "This permission can create Status Page OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageOIDC,
        title: "Delete Status Page OIDC",
        description:
          "This permission can delete Status Page OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageOIDC,
        title: "Edit Status Page OIDC",
        description:
          "This permission can edit Status Page OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageOIDC,
        title: "Read Status Page OIDC",
        description:
          "This permission can read Status Page OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateProjectSMTPConfig,
        title: "Create SMTP Config",
        description: "This permission can create SMTP configs this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectSMTPConfig,
        title: "Delete SMTP Config",
        description: "This permission can delete SMTP configs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectSMTPConfig,
        title: "Edit SMTP Config",
        description: "This permission can edit SMTP configs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectSMTPConfig,
        title: "Read SMTP Config",
        description: "This permission can read SMTP configs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateProjectCallSMSConfig,
        title: "Create Call and SMS",
        description: "This permission can create Call and SMS this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteProjectCallSMSConfig,
        title: "Delete Call and SMS",
        description: "This permission can delete Call and SMS of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.EditProjectCallSMSConfig,
        title: "Edit Call and SMS",
        description: "This permission can edit Call and SMS of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadProjectCallSMSConfig,
        title: "Read Call and SMS",
        description: "This permission can read Call and SMS of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },

      {
        permission: Permission.CreateIncidentSeverity,
        title: "Create Incident Severity",
        description:
          "This permission can create Incident Severity this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentSeverity,
        title: "Delete Incident Severity",
        description:
          "This permission can delete Incident Severity of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentSeverity,
        title: "Edit Incident Severity",
        description:
          "This permission can edit Incident Severity of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentSeverity,
        title: "Read Incident Severity",
        description:
          "This permission can read Incident Severity of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertSeverity,
        title: "Create Alert Severity",
        description: "This permission can create Alert Severity this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertSeverity,
        title: "Delete Alert Severity",
        description:
          "This permission can delete Alert Severity of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertSeverity,
        title: "Edit Alert Severity",
        description: "This permission can edit Alert Severity of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertSeverity,
        title: "Read Alert Severity",
        description: "This permission can read Alert Severity of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateProjectTeam,
        title: "Create Team",
        description: "This permission can create teams in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.DeleteProjectTeam,
        title: "Delete Team",
        description:
          "This permission can delete teams of this project, and remove people from them.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.InviteProjectTeamMembers,
        title: "Invite New Members",
        description:
          "This permission can invite people to teams of this project.",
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
        description:
          "This permission can remove people from teams of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.EditProjectTeamPermissions,
        title: "Edit Team Permissions",
        description:
          "This permission can change what teams of this project may do: their permissions and custom roles.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.EditProjectTeam,
        title: "Edit Team",
        description:
          "This permission can edit teams of this project: their name, description and owners.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.ReadProjectTeam,
        title: "Read Teams",
        description: "This permission can read teams of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },

      {
        permission: Permission.CreateProjectMonitor,
        title: "Create Monitor",
        description: "This permission can create monitor this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteProjectMonitor,
        title: "Delete Monitor",
        description: "This permission can delete monitor of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditProjectMonitor,
        title: "Edit Monitor",
        description: "This permission can edit monitor of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadProjectMonitor,
        title: "Read Monitor",
        description: "This permission can read monitor of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateMonitorTemplate,
        title: "Create Monitor Template",
        description:
          "This permission can create Monitor Template this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorTemplate,
        title: "Delete Monitor Template",
        description:
          "This permission can delete Monitor Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorTemplate,
        title: "Edit Monitor Template",
        description:
          "This permission can edit Monitor Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorTemplate,
        title: "Read Monitor Template",
        description:
          "This permission can read Monitor Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateIncidentInternalNote,
        title: "Create Incident Internal Note",
        description:
          "This permission can create Incident Internal Note this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentInternalNote,
        title: "Delete Incident Internal Note",
        description:
          "This permission can delete Incident Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentInternalNote,
        title: "Edit Incident Internal Note",
        description:
          "This permission can edit Incident Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentInternalNote,
        title: "Read Incident Internal Note",
        description:
          "This permission can read Incident Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Postmortem Action Item Permissions
      {
        permission: Permission.CreateIncidentPostmortemActionItem,
        title: "Create Postmortem Action Item",
        description:
          "This permission can add action items to the postmortems of incidents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPostmortemActionItem,
        title: "Delete Postmortem Action Item",
        description:
          "This permission can delete action items of the postmortems of incidents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPostmortemActionItem,
        title: "Edit Postmortem Action Item",
        description:
          "This permission can edit action items of the postmortems of incidents of this project: rename them, give them an owner and a due date, and mark them done.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPostmortemActionItem,
        title: "Read Postmortem Action Item",
        description:
          "This permission can read action items of the postmortems of incidents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Postmortem Comment Permissions
      {
        permission: Permission.CreateIncidentPostmortemComment,
        title: "Create Postmortem Comment",
        description:
          "This permission can comment on the postmortems of incidents of this project, and reply to comments.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPostmortemComment,
        title: "Delete Postmortem Comment",
        description:
          "This permission can delete their own comments on the postmortems of incidents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPostmortemComment,
        title: "Edit Postmortem Comment",
        description:
          "This permission can edit their own comments on the postmortems of incidents of this project, and resolve and reopen anyone's.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPostmortemComment,
        title: "Read Postmortem Comment",
        description:
          "This permission can read the comments on the postmortems of incidents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Postmortem Version Permissions
      {
        permission: Permission.CreateIncidentPostmortemVersion,
        title: "Create Postmortem Version",
        description:
          "This permission can save a named version of the postmortems of incidents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPostmortemVersion,
        title: "Read Postmortem Version",
        description:
          "This permission can read every earlier version of the postmortems of incidents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertInternalNote,
        title: "Create Alert Internal Note",
        description:
          "This permission can create Alert Internal Note this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertInternalNote,
        title: "Delete Alert Internal Note",
        description:
          "This permission can delete Alert Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertInternalNote,
        title: "Edit Alert Internal Note",
        description:
          "This permission can edit Alert Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertInternalNote,
        title: "Read Alert Internal Note",
        description:
          "This permission can read Alert Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateIncidentVideoCall,
        title: "Create Incident Video Call",
        description:
          "This permission can start a video call for an incident, or add a meeting link to one, in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentVideoCall,
        title: "Delete Incident Video Call",
        description:
          "This permission can remove a video call from an incident of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentVideoCall,
        title: "Read Incident Video Call",
        description:
          "This permission can read the video calls of incidents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertVideoCall,
        title: "Create Alert Video Call",
        description:
          "This permission can start a video call for an alert, or add a meeting link to one, in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertVideoCall,
        title: "Delete Alert Video Call",
        description:
          "This permission can remove a video call from an alert of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertVideoCall,
        title: "Read Alert Video Call",
        description:
          "This permission can read the video calls of alerts of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateIncidentPublicNote,
        title: "Create Incident Status Page Note",
        description:
          "This permission can create Incident Status Page Note this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPublicNote,
        title: "Delete Incident Status Page Note",
        description:
          "This permission can delete Incident Status Page Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPublicNote,
        title: "Edit Incident Status Page Note",
        description:
          "This permission can edit Incident Status Page Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPublicNote,
        title: "Read Incident Status Page Note",
        description:
          "This permission can read Incident Status Page Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.CreateInvoices,
        title: "Create Invoices",
        description:
          "Grants nothing: invoices come from the payment provider, and OneUptime creates none, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.DeleteInvoices,
        title: "Delete Invoices",
        description:
          "Grants nothing: invoices come from the payment provider, and none can be deleted in OneUptime, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.EditInvoices,
        title: "Edit Invoices",
        description: "This permission can edit Invoices of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.ReadInvoices,
        title: "Read Invoices",
        description: "This permission can read Invoices of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },

      {
        permission: Permission.CreateBillingPaymentMethod,
        title: "Create Payment Method",
        description: "This permission can create Payment Method this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.DeleteBillingPaymentMethod,
        title: "Delete Payment Method",
        description:
          "This permission can delete Payment Method of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.EditBillingPaymentMethod,
        title: "Edit Payment Method",
        description: "This permission can edit Payment Method of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },
      {
        permission: Permission.ReadBillingPaymentMethod,
        title: "Read Payment Method",
        description: "This permission can read Payment Method of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Billing,
      },

      {
        permission: Permission.ReadProjectOnCallDutyPolicyExecutionLogTimeline,
        title: "Read On-Call Policy Execution Log Timeline",
        description:
          "This permission can read teams in on-call policy execution log timeline.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.ReadProjectOnCallDutyPolicyExecutionLog,
        title: "Read On-Call Policy Execution Log",
        description: "This permission can read on-call policy execution log.",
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
        description:
          "This permission can execute on-call policies: page their escalation rules about an incident, an alert or an episode.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicyEscalationRuleTeam,
        title: "Create On-Call Policy Escalation Rule",
        description:
          "This permission can create teams in on-call escalation rule this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicyEscalationRuleTeam,
        title: "Delete On-Call Policy Escalation Rule Team",
        description:
          "This permission can delete teams in on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicyEscalationRuleTeam,
        title: "Edit On-Call Policy Escalation Rule Team",
        description:
          "This permission can edit teams in on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicyEscalationRuleTeam,
        title: "Read On-Call Policy Escalation Rule Team",
        description:
          "This permission can read teams in on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Permissions
      {
        permission: Permission.CreateProjectIncomingCallPolicy,
        title: "Create Incoming Call Policy",
        description:
          "This permission can create incoming call policies for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectIncomingCallPolicy,
        title: "Delete Incoming Call Policy",
        description:
          "This permission can delete incoming call policies of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectIncomingCallPolicy,
        title: "Edit Incoming Call Policy",
        description:
          "This permission can edit incoming call policies of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectIncomingCallPolicy,
        title: "Read Incoming Call Policy",
        description:
          "This permission can read incoming call policies of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Escalation Rule Permissions
      {
        permission: Permission.CreateProjectIncomingCallPolicyEscalationRule,
        title: "Create Incoming Call Policy Escalation Rule",
        description:
          "This permission can create incoming call policy escalation rules for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectIncomingCallPolicyEscalationRule,
        title: "Delete Incoming Call Policy Escalation Rule",
        description:
          "This permission can delete incoming call policy escalation rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectIncomingCallPolicyEscalationRule,
        title: "Edit Incoming Call Policy Escalation Rule",
        description:
          "This permission can edit incoming call policy escalation rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectIncomingCallPolicyEscalationRule,
        title: "Read Incoming Call Policy Escalation Rule",
        description:
          "This permission can read incoming call policy escalation rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Owner User Permissions
      {
        permission: Permission.CreateIncomingCallPolicyOwnerUser,
        title: "Create Incoming Call Policy User Owner",
        description:
          "This permission can create Incoming Call Policy User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteIncomingCallPolicyOwnerUser,
        title: "Delete Incoming Call Policy User Owner",
        description:
          "This permission can delete Incoming Call Policy User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditIncomingCallPolicyOwnerUser,
        title: "Edit Incoming Call Policy User Owner",
        description:
          "This permission can edit Incoming Call Policy User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadIncomingCallPolicyOwnerUser,
        title: "Read Incoming Call Policy User Owner",
        description:
          "This permission can read Incoming Call Policy User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Owner Team Permissions
      {
        permission: Permission.CreateIncomingCallPolicyOwnerTeam,
        title: "Create Incoming Call Policy Team Owner",
        description:
          "This permission can create Incoming Call Policy Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteIncomingCallPolicyOwnerTeam,
        title: "Delete Incoming Call Policy Team Owner",
        description:
          "This permission can delete Incoming Call Policy Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditIncomingCallPolicyOwnerTeam,
        title: "Edit Incoming Call Policy Team Owner",
        description:
          "This permission can edit Incoming Call Policy Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadIncomingCallPolicyOwnerTeam,
        title: "Read Incoming Call Policy Team Owner",
        description:
          "This permission can read Incoming Call Policy Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // On-Call Policy Label Rule Permissions
      {
        permission: Permission.CreateOnCallDutyPolicyLabelRule,
        title: "Create On-Call Policy Label Rule",
        description:
          "This permission can create On-Call Policy Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyLabelRule,
        title: "Delete On-Call Policy Label Rule",
        description:
          "This permission can delete On-Call Policy Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyLabelRule,
        title: "Edit On-Call Policy Label Rule",
        description:
          "This permission can edit On-Call Policy Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyLabelRule,
        title: "Read On-Call Policy Label Rule",
        description:
          "This permission can read On-Call Policy Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // On-Call Policy Owner Rule Permissions
      {
        permission: Permission.CreateOnCallDutyPolicyOwnerRule,
        title: "Create On-Call Policy Owner Rule",
        description:
          "This permission can create On-Call Policy Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyOwnerRule,
        title: "Delete On-Call Policy Owner Rule",
        description:
          "This permission can delete On-Call Policy Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyOwnerRule,
        title: "Edit On-Call Policy Owner Rule",
        description:
          "This permission can edit On-Call Policy Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyOwnerRule,
        title: "Read On-Call Policy Owner Rule",
        description:
          "This permission can read On-Call Policy Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // On-Call Schedule Label Rule Permissions
      {
        permission: Permission.CreateOnCallDutyPolicyScheduleLabelRule,
        title: "Create On-Call Schedule Label Rule",
        description:
          "This permission can create On-Call Schedule Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleLabelRule,
        title: "Delete On-Call Schedule Label Rule",
        description:
          "This permission can delete On-Call Schedule Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleLabelRule,
        title: "Edit On-Call Schedule Label Rule",
        description:
          "This permission can edit On-Call Schedule Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleLabelRule,
        title: "Read On-Call Schedule Label Rule",
        description:
          "This permission can read On-Call Schedule Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // On-Call Schedule Owner Rule Permissions
      {
        permission: Permission.CreateOnCallDutyPolicyScheduleOwnerRule,
        title: "Create On-Call Schedule Owner Rule",
        description:
          "This permission can create On-Call Schedule Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleOwnerRule,
        title: "Delete On-Call Schedule Owner Rule",
        description:
          "This permission can delete On-Call Schedule Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleOwnerRule,
        title: "Edit On-Call Schedule Owner Rule",
        description:
          "This permission can edit On-Call Schedule Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleOwnerRule,
        title: "Read On-Call Schedule Owner Rule",
        description:
          "This permission can read On-Call Schedule Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Label Rule Permissions
      {
        permission: Permission.CreateIncomingCallPolicyLabelRule,
        title: "Create Incoming Call Policy Label Rule",
        description:
          "This permission can create Incoming Call Policy Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteIncomingCallPolicyLabelRule,
        title: "Delete Incoming Call Policy Label Rule",
        description:
          "This permission can delete Incoming Call Policy Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditIncomingCallPolicyLabelRule,
        title: "Edit Incoming Call Policy Label Rule",
        description:
          "This permission can edit Incoming Call Policy Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadIncomingCallPolicyLabelRule,
        title: "Read Incoming Call Policy Label Rule",
        description:
          "This permission can read Incoming Call Policy Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Policy Owner Rule Permissions
      {
        permission: Permission.CreateIncomingCallPolicyOwnerRule,
        title: "Create Incoming Call Policy Owner Rule",
        description:
          "This permission can create Incoming Call Policy Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteIncomingCallPolicyOwnerRule,
        title: "Delete Incoming Call Policy Owner Rule",
        description:
          "This permission can delete Incoming Call Policy Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditIncomingCallPolicyOwnerRule,
        title: "Edit Incoming Call Policy Owner Rule",
        description:
          "This permission can edit Incoming Call Policy Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadIncomingCallPolicyOwnerRule,
        title: "Read Incoming Call Policy Owner Rule",
        description:
          "This permission can read Incoming Call Policy Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Log Permissions
      {
        permission: Permission.ReadProjectIncomingCallLog,
        title: "Read Incoming Call Log",
        description:
          "This permission can read incoming call logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Incoming Call Log Item Permissions
      {
        permission: Permission.ReadProjectIncomingCallLogItem,
        title: "Read Incoming Call Log Item",
        description:
          "This permission can read incoming call log items of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission:
          Permission.CreateProjectOnCallDutyPolicyEscalationRuleSchedule,
        title: "Create On-Call Policy Escalation Rule Schedule",
        description:
          "This permission can create teams in on-call escalation rule schedule this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission:
          Permission.DeleteProjectOnCallDutyPolicyEscalationRuleSchedule,
        title: "Delete On-Call Policy Escalation Rule Schedule",
        description:
          "This permission can delete teams in on-call escalation rule schedule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission:
          Permission.EditProjectOnCallDutyPolicyEscalationRuleSchedule,
        title: "Edit On-Call Policy Escalation Rule Schedule",
        description:
          "This permission can edit teams in on-call escalation rule schedule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission:
          Permission.ReadProjectOnCallDutyPolicyEscalationRuleSchedule,
        title: "Read On-Call Policy Escalation Rule Schedule",
        description:
          "This permission can read teams in on-call escalation rule schedule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateMonitorSecret,
        title: "Create Monitor Secret",
        description: "This permission can create monitor secret.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorSecret,
        title: "Delete Monitor Secret",
        description: "This permission can delete monitor secret",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorSecret,
        title: "Edit Monitor Secret",
        description: "This permission can edit monitor secret.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorSecret,
        title: "Read Monitor Secret",
        description: "This permission can read monitor secret.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateIncomingRequestSecret,
        title: "Create Incoming Request Secret",
        description:
          "This permission can create incoming request secrets, which senders send to the project's Incoming Request monitors.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteIncomingRequestSecret,
        title: "Delete Incoming Request Secret",
        description:
          "This permission can delete incoming request secrets. While the project requires a secret, senders that still send a deleted one are refused.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditIncomingRequestSecret,
        title: "Edit Incoming Request Secret",
        description:
          "This permission can rename incoming request secrets, change which monitors can use them, and turn Require a secret on every request on or off.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadIncomingRequestSecret,
        title: "Read Incoming Request Secret",
        description:
          "This permission can read incoming request secrets, their values included, to set up senders.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicyEscalationRuleUser,
        title: "Create On-Call Policy Escalation Rule User",
        description:
          "This permission can create on-call escalation rule this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicyEscalationRuleUser,
        title: "Delete On-Call Policy Escalation Rule User",
        description:
          "This permission can delete on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicyEscalationRuleUser,
        title: "Edit On-Call Policy Escalation Rule User",
        description:
          "This permission can edit on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicyEscalationRuleUser,
        title: "Read On-Call Policy Escalation Rule User",
        description:
          "This permission can read on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicyEscalationRule,
        title: "Create On-Call Policy Escalation Rule",
        description:
          "This permission can create on-call escalation rule this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicyEscalationRule,
        title: "Delete On-Call Policy Escalation Rule",
        description:
          "This permission can delete on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicyEscalationRule,
        title: "Edit On-Call Policy Escalation Rule",
        description:
          "This permission can edit on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicyEscalationRule,
        title: "Read On-Call Policy Escalation Rule",
        description:
          "This permission can read on-call escalation rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.ReadOnCallDutyPolicyTimeLog,
        title: "Create On-Call Policy Time Log",
        description:
          "This permission can read on-call policy time log this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyUserOverride,
        title: "Create On-Call Policy User Override",
        description:
          "This permission can create on-call policy user override this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyUserOverride,
        title: "Delete On-Call Policy User Override",
        description:
          "This permission can delete on-call policy user override of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyUserOverride,
        title: "Edit On-Call Policy User Override",
        description:
          "This permission can edit on-call policy user override of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyUserOverride,
        title: "Read On-Call Policy User Override",
        description:
          "This permission can read on-call policy user override of this project.",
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
        description:
          "This permission can add, edit and delete user overrides for the people in the team it is given to: the person who is away and the person who covers must both be in that team. An API key is in no team, so it reaches nobody. Seeing the overrides takes Read On-Call Policy User Override.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicy,
        title: "Create On-Call Policy",
        description: "This permission can create on-call this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicy,
        title: "Delete On-Call Policy",
        description: "This permission can delete on-call of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicy,
        title: "Edit On-Call Policy",
        description: "This permission can edit on-call of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicy,
        title: "Read On-Call Policy",
        description: "This permission can read on-call of this project.",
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
        description:
          "This permission can read the on-call notification rules of any user in this project, and see which of their notification methods those rules point at. Delivery addresses are shown in a masked form and delivery credentials are never readable.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectUserNotificationRule,
        title: "Edit User Notification Rules",
        description:
          "This permission can create, edit and delete the on-call notification rules of any user in this project, in order to repair a member who would otherwise never be paged. It does not permit adding or changing a user's notification methods.",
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
        description:
          "This permission can add and remove the notification methods (email, SMS, call, WhatsApp) of any user in this project, so an administrator can set up a member who cannot yet be paged at all. Addresses are only ever shown masked, an added method stays unverified until the person who owns the device verifies it, and that person is emailed about every change.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectOnCallDutyPolicySchedule,
        title: "Create On-Call Schedule",
        description:
          "This permission can create on-call schedule this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteProjectOnCallDutyPolicySchedule,
        title: "Delete On-Call Schedule",
        description:
          "This permission can delete on-call schedule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditProjectOnCallDutyPolicySchedule,
        title: "Edit On-Call Schedule",
        description:
          "This permission can edit on-call schedule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadProjectOnCallDutyPolicySchedule,
        title: "Read On-Call Schedule",
        description:
          "This permission can read on-call schedule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateProjectStatusPage,
        title: "Create Status Page",
        description: "This permission can create status pages this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteProjectStatusPage,
        title: "Delete Status Page",
        description: "This permission can delete status pages of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditProjectStatusPage,
        title: "Edit Status Page",
        description: "This permission can edit status pages of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadProjectStatusPage,
        title: "Read Status Page",
        description: "This permission can read status pages of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateProjectProbe,
        title: "Create Probe",
        description: "This permission can create probe this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.DeleteProjectProbe,
        title: "Delete Probe",
        description: "This permission can delete probe of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.EditProjectProbe,
        title: "Edit Probe",
        description: "This permission can edit probe of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.ReadProjectProbe,
        title: "Read Probe",
        description: "This permission can read probe of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },

      {
        permission: Permission.CreateProjectAIAgent,
        title: "Create AI Agent",
        description: "This permission can create AI agents for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteProjectAIAgent,
        title: "Delete AI Agent",
        description: "This permission can delete AI agents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditProjectAIAgent,
        title: "Edit AI Agent",
        description: "This permission can edit AI agents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadProjectAIAgent,
        title: "Read AI Agent",
        description: "This permission can read AI agents of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateProjectAIAgentTask,
        title: "Create AI Agent Task",
        description:
          "This permission can create AI agent fix task pull request records for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteProjectAIAgentTask,
        title: "Delete AI Agent Task",
        description:
          "This permission can delete AI agent fix task pull request records of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditProjectAIAgentTask,
        title: "Edit AI Agent Task",
        description:
          "This permission can edit AI agent fix task pull request records of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadProjectAIAgentTask,
        title: "Read AI Agent Task",
        description:
          "This permission can read AI agent fix tasks and their pull requests of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateProjectLlm,
        title: "Create LLM",
        description:
          "This permission can create LLM configurations for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteProjectLlm,
        title: "Delete LLM",
        description:
          "This permission can delete LLM configurations of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditProjectLlm,
        title: "Edit LLM",
        description:
          "This permission can edit LLM configurations of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadProjectLlm,
        title: "Read LLM",
        description:
          "This permission can read LLM configurations of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateTelemetryService,
        title: "Create Inventory Item",
        description:
          "This permission can create the inventory's items in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryService,
        title: "Delete Inventory Item",
        description:
          "This permission can delete the inventory's items in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryService,
        title: "Edit Inventory Item",
        description:
          "This permission can edit the inventory's items in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryService,
        title: "Read Inventory Item",
        description:
          "This permission can read the inventory's items in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateMonitorGroupResource,
        title: "Create Monitor Group Resource",
        description: "This permission can create monitor group resource.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorGroupResource,
        title: "Delete Monitor Group Resource",
        description: "This permission can delete monitor group resource.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorGroupResource,
        title: "Edit Monitor Group Resource",
        description: "This permission can edit monitor group resource.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorGroupResource,
        title: "Read Monitor Group Resource",
        description: "This permission can read monitor group resource.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyCustomField,
        title: "Create On-Call Policy Custom Field",
        description:
          "This permission can create On-Call Policy Custom Field this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyCustomField,
        title: "Delete On-Call Policy Custom Field",
        description:
          "This permission can delete On-Call Policy Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyCustomField,
        title: "Edit On-Call Policy Custom Field",
        description:
          "This permission can edit On-Call Policy Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyCustomField,
        title: "Read On-Call Policy Custom Field",
        description:
          "This permission can read On-Call Policy Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyScheduleLayer,
        title: "Create On-Call Schedule Layer",
        description:
          "This permission can add layers to the on-call schedules of this project, and add people to a layer.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleLayer,
        title: "Delete On-Call Schedule Layer",
        description:
          "This permission can delete layers of the on-call schedules of this project, and take people out of a layer.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleLayer,
        title: "Edit On-Call Schedule Layer",
        description:
          "This permission can edit layers of the on-call schedules of this project, and change the order the people of a layer take turns in.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleLayer,
        title: "Read On-Call Schedule Layer",
        description:
          "This permission can read the layers of the on-call schedules of this project, and who is in each.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.CreateOnCallDutyPolicyScheduleLayerUser,
        title: "Create On-Call Schedule Layer User",
        description:
          "Grants nothing: people are added to a layer of an on-call schedule with Create On-Call Schedule Layer, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleLayerUser,
        title: "Delete On-Call Schedule Layer User",
        description:
          "Grants nothing: people are taken out of a layer of an on-call schedule with Delete On-Call Schedule Layer, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditOnCallDutyPolicyScheduleLayerUser,
        title: "Edit On-Call Schedule Layer User",
        description:
          "Grants nothing: the order the people of a layer take turns in is changed with Edit On-Call Schedule Layer, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleLayerUser,
        title: "Read On-Call Schedule Layer User",
        description:
          "Grants nothing: who is in a layer of an on-call schedule is read with Read On-Call Schedule Layer, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateMonitorCustomField,
        title: "Create Monitor Custom Field",
        description:
          "This permission can create Monitor Custom Field this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorCustomField,
        title: "Delete Monitor Custom Field",
        description:
          "This permission can delete Monitor Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorCustomField,
        title: "Edit Monitor Custom Field",
        description:
          "This permission can edit Monitor Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorCustomField,
        title: "Read Monitor Custom Field",
        description:
          "This permission can read Monitor Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateTeamCustomField,
        title: "Create Team Custom Field",
        description:
          "This permission can create Team Custom Field this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.DeleteTeamCustomField,
        title: "Delete Team Custom Field",
        description:
          "This permission can delete Team Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.EditTeamCustomField,
        title: "Edit Team Custom Field",
        description:
          "This permission can edit Team Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.ReadTeamCustomField,
        title: "Read Team Custom Field",
        description:
          "This permission can read Team Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },

      {
        permission: Permission.CreateIncidentCustomField,
        title: "Create Incident Custom Field",
        description:
          "This permission can create Incident Custom Field this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentCustomField,
        title: "Delete Incident Custom Field",
        description:
          "This permission can delete Incident Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentCustomField,
        title: "Edit Incident Custom Field",
        description:
          "This permission can edit Incident Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentCustomField,
        title: "Read Incident Custom Field",
        description:
          "This permission can read Incident Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertCustomField,
        title: "Create Alert Custom Field",
        description:
          "This permission can create Alert Custom Field this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertCustomField,
        title: "Delete Alert Custom Field",
        description:
          "This permission can delete Alert Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertCustomField,
        title: "Edit Alert Custom Field",
        description:
          "This permission can edit Alert Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertCustomField,
        title: "Read Alert Custom Field",
        description:
          "This permission can read Alert Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateTeamMemberCustomField,
        title: "Create Team Member Custom Field",
        description:
          "This permission can create Team Member Custom Field for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.DeleteTeamMemberCustomField,
        title: "Delete Team Member Custom Field",
        description:
          "This permission can delete Team Member Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.EditTeamMemberCustomField,
        title: "Edit Team Member Custom Field",
        description:
          "This permission can edit Team Member Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },
      {
        permission: Permission.ReadTeamMemberCustomField,
        title: "Read Team Member Custom Field",
        description:
          "This permission can read Team Member Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Team,
      },

      {
        permission: Permission.CreateStatusPageCustomField,
        title: "Create Status Page Custom Field",
        description:
          "This permission can create Status Page Custom Field this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageCustomField,
        title: "Delete Status Page Custom Field",
        description:
          "This permission can delete Status Page Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageCustomField,
        title: "Edit Status Page Custom Field",
        description:
          "This permission can edit Status Page Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageCustomField,
        title: "Read Status Page Custom Field",
        description:
          "This permission can read Status Page Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateScheduledMaintenanceCustomField,
        title: "Create Scheduled Maintenance Custom Field",
        description:
          "This permission can create Scheduled Maintenance Custom Field this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceCustomField,
        title: "Delete Scheduled Maintenance Custom Field",
        description:
          "This permission can delete Scheduled Maintenance Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceCustomField,
        title: "Edit Scheduled Maintenance Custom Field",
        description:
          "This permission can edit Scheduled Maintenance Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceCustomField,
        title: "Read Scheduled Maintenance Custom Field",
        description:
          "This permission can read Scheduled Maintenance Custom Field of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.ReadSmsLog,
        title: "Read SMS Log",
        description: "This permission can read SMS Log of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadWhatsAppLog,
        title: "Read WhatsApp Log",
        description: "This permission can read WhatsApp Log of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadTelegramLog,
        title: "Read Telegram Log",
        description: "This permission can read Telegram Log of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadCallLog,
        title: "Read Call Log",
        description: "This permission can read Call Logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadPushLog,
        title: "Read Push Log",
        description:
          "This permission can read Push Notification Logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadWebhookLog,
        title: "Read Webhook Log",
        description:
          "This permission can read outbound Webhook request Logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadWorkspaceNotificationLog,
        title: "Read Workspace Notification Log",
        description:
          "This permission can read Workspace Notification Logs (Slack / Microsoft Teams) of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.ReadLlmLog,
        title: "Read LLM Log",
        description: "This permission can read LLM Logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.NotificationLog,
      },

      {
        permission: Permission.CreateMonitorProbe,
        title: "Create Monitor Probe",
        description: "This permission can create Monitor Probe this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorProbe,
        title: "Delete Monitor Probe",
        description:
          "This permission can delete Monitor Probe of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorProbe,
        title: "Edit Monitor Probe",
        description: "This permission can edit Monitor Probe of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorProbe,
        title: "Read Monitor Probe",
        description: "This permission can read Monitor Probe of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateTelemetryServiceLog,
        title: "Create Logs",
        description: "This permission can create the logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryServiceLog,
        title: "Delete Logs",
        description: "This permission can delete the logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryServiceLog,
        title: "Edit Logs",
        description: "This permission can edit the logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryServiceLog,
        title: "Read Logs",
        description: "This permission can read the logs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Security Event Permissions
      {
        permission: Permission.CreateSecurityEvent,
        title: "Create Security Event",
        description:
          "This permission can create Security Events in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityEvent,
        title: "Delete Security Event",
        description:
          "This permission can delete Security Events of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityEvent,
        title: "Edit Security Event",
        description:
          "This permission can edit Security Events of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityEvent,
        title: "Read Security Event",
        description:
          "This permission can read Security Events of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Detection Rule Permissions
      {
        permission: Permission.CreateProjectDetectionRule,
        title: "Create Detection Rule",
        description:
          "This permission can create Detection Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteProjectDetectionRule,
        title: "Delete Detection Rule",
        description:
          "This permission can delete Detection Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditProjectDetectionRule,
        title: "Edit Detection Rule",
        description:
          "This permission can edit Detection Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadProjectDetectionRule,
        title: "Read Detection Rule",
        description:
          "This permission can read Detection Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Threat Intel Feed Permissions
      {
        permission: Permission.CreateProjectThreatIntelFeed,
        title: "Create Threat Intel Feed",
        description:
          "This permission can create Threat Intel Feeds in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteProjectThreatIntelFeed,
        title: "Delete Threat Intel Feed",
        description:
          "This permission can delete Threat Intel Feeds of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditProjectThreatIntelFeed,
        title: "Edit Threat Intel Feed",
        description:
          "This permission can edit Threat Intel Feeds of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadProjectThreatIntelFeed,
        title: "Read Threat Intel Feed",
        description:
          "This permission can read Threat Intel Feeds of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Permissions
      {
        permission: Permission.CreateSecurityCase,
        title: "Create Security Case",
        description:
          "This permission can create Security Cases in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCase,
        title: "Delete Security Case",
        description:
          "This permission can delete Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCase,
        title: "Edit Security Case",
        description:
          "This permission can edit Security Cases of this project: assign them, change their status and priority, and close them.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCase,
        title: "Read Security Case",
        description: "This permission can read Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Note Permissions
      {
        permission: Permission.CreateSecurityCaseNote,
        title: "Create Security Case Note",
        description:
          "This permission can add notes to Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseNote,
        title: "Delete Security Case Note",
        description:
          "This permission can delete notes of Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseNote,
        title: "Edit Security Case Note",
        description:
          "This permission can edit notes of Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseNote,
        title: "Read Security Case Note",
        description:
          "This permission can read notes of Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Feed Permissions
      {
        permission: Permission.ReadSecurityCaseFeed,
        title: "Read Security Case Feed",
        description:
          "This permission can read the feed of Security Cases of this project: what happened on each case and when.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Task Permissions
      {
        permission: Permission.CreateSecurityCaseTask,
        title: "Create Security Case Task",
        description:
          "This permission can add tasks to Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseTask,
        title: "Delete Security Case Task",
        description:
          "This permission can delete tasks of Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseTask,
        title: "Edit Security Case Task",
        description:
          "This permission can edit tasks of Security Cases of this project: rename them, assign them and mark them done.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseTask,
        title: "Read Security Case Task",
        description:
          "This permission can read tasks of Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Step Check Permissions
      {
        permission: Permission.ReadSecurityCaseStepCheck,
        title: "Read Security Case Step Check",
        description:
          "This permission can read what OneUptime found when it checked the steps of Security Cases' Response Plans of this project, and the evidence for it.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Pull Request Permissions
      {
        permission: Permission.CreateSecurityCasePullRequest,
        title: "Create Security Case Pull Request",
        description:
          "This permission can link a pull request to a Security Case of this project as its fix, for OneUptime to follow to its deploy.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCasePullRequest,
        title: "Delete Security Case Pull Request",
        description:
          "This permission can take a pull request linked to a Security Case of this project off it.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCasePullRequest,
        title: "Read Security Case Pull Request",
        description:
          "This permission can read the pull requests linked to Security Cases of this project, and whether each merged and shipped.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case AI Action Permissions
      {
        permission: Permission.ReadSecurityCaseAiAction,
        title: "Read Security Case AI Action",
        description:
          "This permission can read what OneUptime AI did, asked a person about or left to a person on the Security Cases of this project it works, and why.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Evidence Permissions
      {
        permission: Permission.CreateSecurityCaseEvidence,
        title: "Create Security Case Evidence",
        description:
          "This permission can add evidence - files and links - to Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseEvidence,
        title: "Delete Security Case Evidence",
        description:
          "This permission can remove evidence from Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseEvidence,
        title: "Edit Security Case Evidence",
        description:
          "This permission can rename the evidence of Security Cases of this project and change its description. What a piece of evidence holds never changes.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseEvidence,
        title: "Read Security Case Evidence",
        description:
          "This permission can read and download the evidence of Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Status Permissions
      {
        permission: Permission.CreateSecurityCaseStatus,
        title: "Create Security Case Status",
        description:
          "This permission can add Security Case Statuses to this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseStatus,
        title: "Delete Security Case Status",
        description:
          "This permission can delete Security Case Statuses of this project that no case is in.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseStatus,
        title: "Edit Security Case Status",
        description:
          "This permission can rename, recolour, reorder and archive Security Case Statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseStatus,
        title: "Read Security Case Status",
        description:
          "This permission can read Security Case Statuses of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Priority Permissions
      {
        permission: Permission.CreateSecurityCasePriority,
        title: "Create Security Case Priority",
        description:
          "This permission can add Security Case Priorities to this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCasePriority,
        title: "Delete Security Case Priority",
        description:
          "This permission can delete Security Case Priorities of this project that no case is at.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCasePriority,
        title: "Edit Security Case Priority",
        description:
          "This permission can rename, recolour, reorder and archive Security Case Priorities of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCasePriority,
        title: "Read Security Case Priority",
        description:
          "This permission can read Security Case Priorities of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Note Template Permissions
      {
        permission: Permission.CreateSecurityCaseNoteTemplate,
        title: "Create Security Case Note Template",
        description:
          "This permission can add Security Case Note Templates to this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseNoteTemplate,
        title: "Delete Security Case Note Template",
        description:
          "This permission can delete Security Case Note Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseNoteTemplate,
        title: "Edit Security Case Note Template",
        description:
          "This permission can edit Security Case Note Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseNoteTemplate,
        title: "Read Security Case Note Template",
        description:
          "This permission can read Security Case Note Templates of this project, and pick them when writing a case's note.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Case Custom Field Permissions
      {
        permission: Permission.CreateSecurityCaseCustomField,
        title: "Create Security Case Custom Field",
        description:
          "This permission can add Security Case Custom Fields to this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityCaseCustomField,
        title: "Delete Security Case Custom Field",
        description:
          "This permission can delete Security Case Custom Fields of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityCaseCustomField,
        title: "Edit Security Case Custom Field",
        description:
          "This permission can edit Security Case Custom Fields of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityCaseCustomField,
        title: "Read Security Case Custom Field",
        description:
          "This permission can read Security Case Custom Fields of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Detection Permissions
      {
        permission: Permission.DeleteSecurityDetection,
        title: "Delete Security Detection",
        description:
          "This permission can delete Security Detections of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityDetection,
        title: "Read Security Detection",
        description:
          "This permission can read Security Detections of this project: the signals each case is made of.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Playbook Permissions
      {
        permission: Permission.CreateSecurityPlaybook,
        title: "Create Security Playbook",
        description:
          "This permission can create Security Playbooks in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityPlaybook,
        title: "Delete Security Playbook",
        description:
          "This permission can delete Security Playbooks of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityPlaybook,
        title: "Edit Security Playbook",
        description:
          "This permission can edit Security Playbooks of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityPlaybook,
        title: "Read Security Playbook",
        description:
          "This permission can read Security Playbooks of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Security Playbook Run Permissions
      {
        permission: Permission.CreateSecurityPlaybookRun,
        title: "Run Security Playbook",
        description:
          "This permission can run Security Playbooks on Security Cases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityPlaybookRun,
        title: "Approve Security Playbook Steps",
        description:
          "This permission can approve, reject and cancel the steps of Security Playbook runs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityPlaybookRun,
        title: "Read Security Playbook Run",
        description:
          "This permission can read Security Playbook runs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Blocklist Permissions
      {
        permission: Permission.CreateSecurityBlock,
        title: "Create Security Block",
        description:
          "This permission can block IP addresses and ranges on the Blocklist of this project, except the project's protected addresses.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityBlock,
        title: "Edit Security Block",
        description:
          "This permission can lift and extend the blocks on the Blocklist of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityBlock,
        title: "Read Security Block",
        description:
          "This permission can read the Blocklist of this project: what is blocked, why, until when and where it is enforced.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Blocklist Feed Permissions
      {
        permission: Permission.CreateSecurityBlocklistFeed,
        title: "Create Security Blocklist Feed",
        description:
          "This permission can create the Blocklist feeds of this project: the secret URLs firewalls and proxies read the Blocklist from.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteSecurityBlocklistFeed,
        title: "Delete Security Blocklist Feed",
        description:
          "This permission can delete the Blocklist feeds of this project, which stops their URLs working.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditSecurityBlocklistFeed,
        title: "Edit Security Blocklist Feed",
        description:
          "This permission can change, rotate and revoke the secrets of the Blocklist feeds of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityBlocklistFeed,
        title: "Read Security Blocklist Feed",
        description:
          "This permission can read the Blocklist feeds of this project and when each firewall last fetched one, never their secrets.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Erasure Request Permissions (#10908)
      {
        permission: Permission.CreateSecurityUserErasureRequest,
        title: "Create Security Erasure Request",
        description:
          "This permission can erase a person from Security Events' user vault, for example to satisfy a right-to-erasure request: the vault never names them again, and the events, cases and proposals it named them in show the token instead.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadSecurityUserErasureRequest,
        title: "Read Security Erasure Request",
        description:
          "This permission can read Security Events' erasure requests and what each one changed. They never name the person.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Permissions
      {
        permission: Permission.CreateDataStore,
        title: "Create Data Store",
        description: "This permission can create Data Stores of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStore,
        title: "Delete Data Store",
        description: "This permission can delete Data Stores of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStore,
        title: "Edit Data Store",
        description: "This permission can edit Data Stores of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStore,
        title: "Read Data Store",
        description: "This permission can read Data Stores of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Finding Permissions
      {
        permission: Permission.DeleteDataStoreFinding,
        title: "Delete Data Store Finding",
        description:
          "This permission can delete Data Store Findings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreFinding,
        title: "Edit Data Store Finding",
        description:
          "This permission can edit Data Store Findings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreFinding,
        title: "Read Data Store Finding",
        description:
          "This permission can read Data Store Findings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Access Permissions
      {
        permission: Permission.DeleteDataStoreAccess,
        title: "Delete Data Store Access",
        description:
          "This permission can delete Data Store Access entries of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreAccess,
        title: "Read Data Store Access",
        description:
          "This permission can read Data Store Access entries of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Identity Permissions
      {
        permission: Permission.ReadDataSecurityIdentity,
        title: "Read Data Security Identity",
        description:
          "This permission can read the identities that can reach this project's data stores.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Flow Permissions
      {
        permission: Permission.DeleteDataSecurityFlow,
        title: "Delete Data Flow",
        description: "This permission can delete Data Flows of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityFlow,
        title: "Read Data Flow",
        description: "This permission can read Data Flows of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Issue Permissions
      {
        permission: Permission.DeleteDataSecurityIssue,
        title: "Delete Data Security Issue",
        description:
          "This permission can delete Data Security Issues of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecurityIssue,
        title: "Edit Data Security Issue",
        description:
          "This permission can edit Data Security Issues of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityIssue,
        title: "Read Data Security Issue",
        description:
          "This permission can read Data Security Issues of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Issue Feed Permissions
      {
        permission: Permission.ReadDataSecurityIssueFeed,
        title: "Read Data Security Issue Feed",
        description:
          "This permission can read the timelines of Data Security Issues of this project: what happened on each issue and when.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security AI Permissions
      {
        permission: Permission.ReadDataSecurityAiProposal,
        title: "Read Data Security AI Proposal",
        description:
          "This permission can read what OneUptime AI proposes for the Data Security Issues of this project, and what it did without asking. Approving one takes the permission to make the change itself.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityAiDecision,
        title: "Read Data Security AI Decision",
        description:
          "This permission can read why OneUptime AI did, or did not, act on each Data Security Issue of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Scan Permissions
      {
        permission: Permission.DeleteDataSecurityScan,
        title: "Delete Data Security Scan",
        description:
          "This permission can delete Data Security Scans of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityScan,
        title: "Read Data Security Scan",
        description:
          "This permission can read Data Security Scans of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Custom Data Type Permissions
      {
        permission: Permission.CreateDataSecurityCustomDataType,
        title: "Create Custom Data Type",
        description:
          "This permission can create Custom Data Types of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataSecurityCustomDataType,
        title: "Delete Custom Data Type",
        description:
          "This permission can delete Custom Data Types of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecurityCustomDataType,
        title: "Edit Custom Data Type",
        description:
          "This permission can edit Custom Data Types of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityCustomDataType,
        title: "Read Custom Data Type",
        description:
          "This permission can read Custom Data Types of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Check Setting Permissions
      {
        permission: Permission.CreateDataSecurityCheckSetting,
        title: "Create Data Security Check Setting",
        description:
          "This permission can create Data Security Check Settings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataSecurityCheckSetting,
        title: "Delete Data Security Check Setting",
        description:
          "This permission can delete Data Security Check Settings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecurityCheckSetting,
        title: "Edit Data Security Check Setting",
        description:
          "This permission can edit Data Security Check Settings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityCheckSetting,
        title: "Read Data Security Check Setting",
        description:
          "This permission can read Data Security Check Settings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Residency Rule Permissions
      {
        permission: Permission.CreateDataSecurityResidencyRule,
        title: "Create Residency Rule",
        description:
          "This permission can create Residency Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataSecurityResidencyRule,
        title: "Delete Residency Rule",
        description:
          "This permission can delete Residency Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecurityResidencyRule,
        title: "Edit Residency Rule",
        description:
          "This permission can edit Residency Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecurityResidencyRule,
        title: "Read Residency Rule",
        description:
          "This permission can read Residency Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Security Setting Permissions
      {
        permission: Permission.CreateDataSecuritySetting,
        title: "Create Data Security Setting",
        description:
          "This permission can create Data Security Settings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataSecuritySetting,
        title: "Delete Data Security Setting",
        description:
          "This permission can delete Data Security Settings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataSecuritySetting,
        title: "Edit Data Security Setting",
        description:
          "This permission can edit Data Security Settings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataSecuritySetting,
        title: "Read Data Security Setting",
        description:
          "This permission can read Data Security Settings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store User Owner Permissions
      {
        permission: Permission.CreateDataStoreOwnerUser,
        title: "Create Data Store User Owner",
        description:
          "This permission can create Data Store User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStoreOwnerUser,
        title: "Delete Data Store User Owner",
        description:
          "This permission can delete Data Store User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreOwnerUser,
        title: "Edit Data Store User Owner",
        description:
          "This permission can edit Data Store User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreOwnerUser,
        title: "Read Data Store User Owner",
        description:
          "This permission can read Data Store User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Team Owner Permissions
      {
        permission: Permission.CreateDataStoreOwnerTeam,
        title: "Create Data Store Team Owner",
        description:
          "This permission can create Data Store Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStoreOwnerTeam,
        title: "Delete Data Store Team Owner",
        description:
          "This permission can delete Data Store Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreOwnerTeam,
        title: "Edit Data Store Team Owner",
        description:
          "This permission can edit Data Store Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreOwnerTeam,
        title: "Read Data Store Team Owner",
        description:
          "This permission can read Data Store Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Owner Rule Permissions
      {
        permission: Permission.CreateDataStoreOwnerRule,
        title: "Create Data Store Owner Rule",
        description:
          "This permission can create Data Store Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStoreOwnerRule,
        title: "Delete Data Store Owner Rule",
        description:
          "This permission can delete Data Store Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreOwnerRule,
        title: "Edit Data Store Owner Rule",
        description:
          "This permission can edit Data Store Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreOwnerRule,
        title: "Read Data Store Owner Rule",
        description:
          "This permission can read Data Store Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Data Store Label Rule Permissions
      {
        permission: Permission.CreateDataStoreLabelRule,
        title: "Create Data Store Label Rule",
        description:
          "This permission can create Data Store Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.DeleteDataStoreLabelRule,
        title: "Delete Data Store Label Rule",
        description:
          "This permission can delete Data Store Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.EditDataStoreLabelRule,
        title: "Edit Data Store Label Rule",
        description:
          "This permission can edit Data Store Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreLabelRule,
        title: "Read Data Store Label Rule",
        description:
          "This permission can read Data Store Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Table User Owner Permissions
      {
        permission: Permission.CreateDataAssetOwnerUser,
        title: "Create Table User Owner",
        description:
          "This permission can create Table User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAssetOwnerUser,
        title: "Delete Table User Owner",
        description:
          "This permission can delete Table User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAssetOwnerUser,
        title: "Edit Table User Owner",
        description:
          "This permission can edit Table User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetOwnerUser,
        title: "Read Table User Owner",
        description:
          "This permission can read Table User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Table Team Owner Permissions
      {
        permission: Permission.CreateDataAssetOwnerTeam,
        title: "Create Table Team Owner",
        description:
          "This permission can create Table Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAssetOwnerTeam,
        title: "Delete Table Team Owner",
        description:
          "This permission can delete Table Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAssetOwnerTeam,
        title: "Edit Table Team Owner",
        description:
          "This permission can edit Table Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetOwnerTeam,
        title: "Read Table Team Owner",
        description:
          "This permission can read Table Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Pipeline User Owner Permissions
      {
        permission: Permission.CreateDataPipelineOwnerUser,
        title: "Create Pipeline User Owner",
        description:
          "This permission can create Pipeline User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataPipelineOwnerUser,
        title: "Delete Pipeline User Owner",
        description:
          "This permission can delete Pipeline User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataPipelineOwnerUser,
        title: "Edit Pipeline User Owner",
        description:
          "This permission can edit Pipeline User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataPipelineOwnerUser,
        title: "Read Pipeline User Owner",
        description:
          "This permission can read Pipeline User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Pipeline Team Owner Permissions
      {
        permission: Permission.CreateDataPipelineOwnerTeam,
        title: "Create Pipeline Team Owner",
        description:
          "This permission can create Pipeline Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataPipelineOwnerTeam,
        title: "Delete Pipeline Team Owner",
        description:
          "This permission can delete Pipeline Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataPipelineOwnerTeam,
        title: "Edit Pipeline Team Owner",
        description:
          "This permission can edit Pipeline Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataPipelineOwnerTeam,
        title: "Read Pipeline Team Owner",
        description:
          "This permission can read Pipeline Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Table Owner Rule Permissions
      {
        permission: Permission.CreateDataAssetOwnerRule,
        title: "Create Table Owner Rule",
        description:
          "This permission can create Table Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAssetOwnerRule,
        title: "Delete Table Owner Rule",
        description:
          "This permission can delete Table Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAssetOwnerRule,
        title: "Edit Table Owner Rule",
        description:
          "This permission can edit Table Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetOwnerRule,
        title: "Read Table Owner Rule",
        description:
          "This permission can read Table Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Pipeline Owner Rule Permissions
      {
        permission: Permission.CreateDataPipelineOwnerRule,
        title: "Create Pipeline Owner Rule",
        description:
          "This permission can create Pipeline Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataPipelineOwnerRule,
        title: "Delete Pipeline Owner Rule",
        description:
          "This permission can delete Pipeline Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataPipelineOwnerRule,
        title: "Edit Pipeline Owner Rule",
        description:
          "This permission can edit Pipeline Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataPipelineOwnerRule,
        title: "Read Pipeline Owner Rule",
        description:
          "This permission can read Pipeline Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Table Label Rule Permissions
      {
        permission: Permission.CreateDataAssetLabelRule,
        title: "Create Table Label Rule",
        description:
          "This permission can create Table Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAssetLabelRule,
        title: "Delete Table Label Rule",
        description:
          "This permission can delete Table Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAssetLabelRule,
        title: "Edit Table Label Rule",
        description:
          "This permission can edit Table Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetLabelRule,
        title: "Read Table Label Rule",
        description:
          "This permission can read Table Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Data Store Feed Permissions
      {
        permission: Permission.CreateDataStoreFeed,
        title: "Create Data Store Feed",
        description:
          "This permission can add items to the feeds of Data Stores of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },
      {
        permission: Permission.ReadDataStoreFeed,
        title: "Read Data Store Feed",
        description:
          "This permission can read the feeds of Data Stores of this project: what happened to each store and when.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Security,
      },

      // Log Pipeline Permissions
      {
        permission: Permission.CreateProjectLogPipeline,
        title: "Create Log Pipeline",
        description:
          "This permission can create Log Pipelines in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogPipeline,
        title: "Delete Log Pipeline",
        description:
          "This permission can delete Log Pipelines of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogPipeline,
        title: "Edit Log Pipeline",
        description: "This permission can edit Log Pipelines of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogPipeline,
        title: "Read Log Pipeline",
        description: "This permission can read Log Pipelines of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Log Pipeline Processor Permissions
      {
        permission: Permission.CreateProjectLogPipelineProcessor,
        title: "Create Log Pipeline Processor",
        description:
          "This permission can create Log Pipeline Processors in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogPipelineProcessor,
        title: "Delete Log Pipeline Processor",
        description:
          "This permission can delete Log Pipeline Processors of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogPipelineProcessor,
        title: "Edit Log Pipeline Processor",
        description:
          "This permission can edit Log Pipeline Processors of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogPipelineProcessor,
        title: "Read Log Pipeline Processor",
        description:
          "This permission can read Log Pipeline Processors of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Log Drop Filter Permissions
      {
        permission: Permission.CreateProjectLogDropFilter,
        title: "Create Log Drop Filter",
        description:
          "This permission can create Log Drop Filters in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogDropFilter,
        title: "Delete Log Drop Filter",
        description:
          "This permission can delete Log Drop Filters of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogDropFilter,
        title: "Edit Log Drop Filter",
        description:
          "This permission can edit Log Drop Filters of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogDropFilter,
        title: "Read Log Drop Filter",
        description:
          "This permission can read Log Drop Filters of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Log Scrub Rule Permissions
      {
        permission: Permission.CreateProjectLogScrubRule,
        title: "Create Log Scrub Rule",
        description:
          "This permission can create Log Scrub Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogScrubRule,
        title: "Delete Log Scrub Rule",
        description:
          "This permission can delete Log Scrub Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogScrubRule,
        title: "Edit Log Scrub Rule",
        description:
          "This permission can edit Log Scrub Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogScrubRule,
        title: "Read Log Scrub Rule",
        description:
          "This permission can read Log Scrub Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Log Recording Rule Permissions (derived metrics from logs)
      {
        permission: Permission.CreateProjectLogRecordingRule,
        title: "Create Log Recording Rule",
        description:
          "This permission can create Log Recording Rules (derived metrics from logs) in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLogRecordingRule,
        title: "Delete Log Recording Rule",
        description:
          "This permission can delete Log Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLogRecordingRule,
        title: "Edit Log Recording Rule",
        description:
          "This permission can edit Log Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLogRecordingRule,
        title: "Read Log Recording Rule",
        description:
          "This permission can read Log Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Metric Pipeline Rule Permissions
      {
        permission: Permission.CreateProjectMetricPipelineRule,
        title: "Create Metric Pipeline Rule",
        description:
          "This permission can create Metric Pipeline Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectMetricPipelineRule,
        title: "Delete Metric Pipeline Rule",
        description:
          "This permission can delete Metric Pipeline Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectMetricPipelineRule,
        title: "Edit Metric Pipeline Rule",
        description:
          "This permission can edit Metric Pipeline Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectMetricPipelineRule,
        title: "Read Metric Pipeline Rule",
        description:
          "This permission can read Metric Pipeline Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // LLM Cost Budget Permissions
      {
        permission: Permission.CreateProjectLlmCostBudget,
        title: "Create LLM Cost Budget",
        description:
          "This permission can create LLM Cost Budgets in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLlmCostBudget,
        title: "Delete LLM Cost Budget",
        description:
          "This permission can delete LLM Cost Budgets of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLlmCostBudget,
        title: "Edit LLM Cost Budget",
        description:
          "This permission can edit LLM Cost Budgets of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLlmCostBudget,
        title: "Read LLM Cost Budget",
        description:
          "This permission can read LLM Cost Budgets of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // LLM Model Price Permissions
      {
        permission: Permission.CreateProjectLlmModelPrice,
        title: "Create LLM Model Price",
        description:
          "This permission can create LLM Model Prices in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectLlmModelPrice,
        title: "Delete LLM Model Price",
        description:
          "This permission can delete LLM Model Prices of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectLlmModelPrice,
        title: "Edit LLM Model Price",
        description:
          "This permission can edit LLM Model Prices of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectLlmModelPrice,
        title: "Read LLM Model Price",
        description:
          "This permission can read LLM Model Prices of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Metric Recording Rule Permissions (derived metrics)
      {
        permission: Permission.CreateProjectMetricRecordingRule,
        title: "Create Metric Recording Rule",
        description:
          "This permission can create Metric Recording Rules (derived metrics) in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectMetricRecordingRule,
        title: "Delete Metric Recording Rule",
        description:
          "This permission can delete Metric Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectMetricRecordingRule,
        title: "Edit Metric Recording Rule",
        description:
          "This permission can edit Metric Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectMetricRecordingRule,
        title: "Read Metric Recording Rule",
        description:
          "This permission can read Metric Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Pipeline Permissions
      {
        permission: Permission.CreateProjectTracePipeline,
        title: "Create Trace Pipeline",
        description:
          "This permission can create Trace Pipelines in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTracePipeline,
        title: "Delete Trace Pipeline",
        description:
          "This permission can delete Trace Pipelines of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTracePipeline,
        title: "Edit Trace Pipeline",
        description:
          "This permission can edit Trace Pipelines of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTracePipeline,
        title: "Read Trace Pipeline",
        description:
          "This permission can read Trace Pipelines of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Pipeline Processor Permissions
      {
        permission: Permission.CreateProjectTracePipelineProcessor,
        title: "Create Trace Pipeline Processor",
        description:
          "This permission can create Trace Pipeline Processors in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTracePipelineProcessor,
        title: "Delete Trace Pipeline Processor",
        description:
          "This permission can delete Trace Pipeline Processors of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTracePipelineProcessor,
        title: "Edit Trace Pipeline Processor",
        description:
          "This permission can edit Trace Pipeline Processors of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTracePipelineProcessor,
        title: "Read Trace Pipeline Processor",
        description:
          "This permission can read Trace Pipeline Processors of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Drop Filter Permissions
      {
        permission: Permission.CreateProjectTraceDropFilter,
        title: "Create Trace Drop Filter",
        description:
          "This permission can create Trace Drop Filters in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTraceDropFilter,
        title: "Delete Trace Drop Filter",
        description:
          "This permission can delete Trace Drop Filters of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTraceDropFilter,
        title: "Edit Trace Drop Filter",
        description:
          "This permission can edit Trace Drop Filters of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTraceDropFilter,
        title: "Read Trace Drop Filter",
        description:
          "This permission can read Trace Drop Filters of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Scrub Rule Permissions
      {
        permission: Permission.CreateProjectTraceScrubRule,
        title: "Create Trace Scrub Rule",
        description:
          "This permission can create Trace Scrub Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTraceScrubRule,
        title: "Delete Trace Scrub Rule",
        description:
          "This permission can delete Trace Scrub Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTraceScrubRule,
        title: "Edit Trace Scrub Rule",
        description:
          "This permission can edit Trace Scrub Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTraceScrubRule,
        title: "Read Trace Scrub Rule",
        description:
          "This permission can read Trace Scrub Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Trace Recording Rule Permissions (derived metrics from spans)
      {
        permission: Permission.CreateProjectTraceRecordingRule,
        title: "Create Trace Recording Rule",
        description:
          "This permission can create Trace Recording Rules (derived metrics from spans) in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProjectTraceRecordingRule,
        title: "Delete Trace Recording Rule",
        description:
          "This permission can delete Trace Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProjectTraceRecordingRule,
        title: "Edit Trace Recording Rule",
        description:
          "This permission can edit Trace Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProjectTraceRecordingRule,
        title: "Read Trace Recording Rule",
        description:
          "This permission can read Trace Recording Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetryException,
        title: "Create Exceptions",
        description:
          "This permission can create the exceptions of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryException,
        title: "Delete Exceptions",
        description:
          "This permission can delete the exceptions of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryException,
        title: "Edit Exceptions",
        description: "This permission can edit the exceptions of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryException,
        title: "Read Exceptions",
        description: "This permission can read the exceptions of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetrySourceMap,
        title: "Create Telemetry Source Map",
        description:
          "This permission can upload source maps for telemetry services of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetrySourceMap,
        title: "Delete Telemetry Source Map",
        description:
          "This permission can delete source maps for telemetry services of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetrySourceMap,
        title: "Edit Telemetry Source Map",
        description:
          "This permission can edit source maps for telemetry services of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetrySourceMap,
        title: "Read Telemetry Source Map",
        description:
          "This permission can read source maps for telemetry services of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetryDsym,
        title: "Create Telemetry dSYM",
        description:
          "This permission can upload the dSYMs of this project's iOS apps.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryDsym,
        title: "Delete Telemetry dSYM",
        description:
          "This permission can delete the dSYMs of this project's iOS apps.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryDsym,
        title: "Edit Telemetry dSYM",
        description:
          "This permission can edit the dSYMs of this project's iOS apps.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryDsym,
        title: "Read Telemetry dSYM",
        description:
          "This permission can read the dSYMs of this project's iOS apps, the function symbols of each build included.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProbeOwnerTeam,
        title: "Create Probe Owner Team",
        description: "This permission can create owners for probes.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.DeleteProbeOwnerTeam,
        title: "Delete Probe Owner Team",
        description: "This permission can delete owners for probes",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.EditProbeOwnerTeam,
        title: "Edit Probe Owner Team",
        description: "This permission can edit owners for probes",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.ReadProbeOwnerTeam,
        title: "Read Probe Owner Team",
        description: "This permission can read owners for probes",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },

      {
        permission: Permission.CreateProbeOwnerUser,
        title: "Create Probe Owner User",
        description: "This permission can create owners for probes.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.DeleteProbeOwnerUser,
        title: "Delete Probe Owner User",
        description: "This permission can delete owners for probes",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.EditProbeOwnerUser,
        title: "Edit Probe Owner User",
        description: "This permission can edit owners for probes",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },
      {
        permission: Permission.ReadProbeOwnerUser,
        title: "Read Probe Owner User",
        description: "This permission can read owners for probes",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Probe,
      },

      {
        permission: Permission.CreateAIAgentOwnerTeam,
        title: "Create AI Agent Owner Team",
        description: "This permission can create team owners for AI agents.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteAIAgentOwnerTeam,
        title: "Delete AI Agent Owner Team",
        description: "This permission can delete team owners for AI agents",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditAIAgentOwnerTeam,
        title: "Edit AI Agent Owner Team",
        description: "This permission can edit team owners for AI agents",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadAIAgentOwnerTeam,
        title: "Read AI Agent Owner Team",
        description: "This permission can read team owners for AI agents",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateAIAgentOwnerUser,
        title: "Create AI Agent Owner User",
        description: "This permission can create user owners for AI agents.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.DeleteAIAgentOwnerUser,
        title: "Delete AI Agent Owner User",
        description: "This permission can delete user owners for AI agents",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.EditAIAgentOwnerUser,
        title: "Edit AI Agent Owner User",
        description: "This permission can edit user owners for AI agents",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },
      {
        permission: Permission.ReadAIAgentOwnerUser,
        title: "Read AI Agent Owner User",
        description: "This permission can read user owners for AI agents",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.AIAgent,
      },

      {
        permission: Permission.CreateKubernetesCluster,
        title: "Create Kubernetes Cluster",
        description:
          "This permission can create Kubernetes Cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesCluster,
        title: "Delete Kubernetes Cluster",
        description:
          "This permission can delete Kubernetes Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesCluster,
        title: "Edit Kubernetes Cluster",
        description:
          "This permission can edit Kubernetes Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesCluster,
        title: "Read Kubernetes Cluster",
        description:
          "This permission can read Kubernetes Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerHost,
        title: "Create Docker Host",
        description: "This permission can create Docker Host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHost,
        title: "Delete Docker Host",
        description: "This permission can delete Docker Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHost,
        title: "Edit Docker Host",
        description: "This permission can edit Docker Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHost,
        title: "Read Docker Host",
        description: "This permission can read Docker Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDevice,
        title: "Create Network Device",
        description:
          "This permission can create Network Device in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDevice,
        title: "Delete Network Device",
        description:
          "This permission can delete Network Device of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDevice,
        title: "Edit Network Device",
        description: "This permission can edit Network Device of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDevice,
        title: "Read Network Device",
        description: "This permission can read Network Device of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceDiscoveryScan,
        title: "Create Network Device Discovery Scan",
        description:
          "This permission can create Network Device Discovery Scan in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceDiscoveryScan,
        title: "Delete Network Device Discovery Scan",
        description:
          "This permission can delete Network Device Discovery Scan of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceDiscoveryScan,
        title: "Edit Network Device Discovery Scan",
        description:
          "This permission can edit Network Device Discovery Scan of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceDiscoveryScan,
        title: "Read Network Device Discovery Scan",
        description:
          "This permission can read Network Device Discovery Scan of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceDiagnostic,
        title: "Create Network Device Diagnostic",
        description:
          "This permission can run an on-demand ping or traceroute against a Network Device of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceDiagnostic,
        title: "Delete Network Device Diagnostic",
        description:
          "This permission can delete Network Device Diagnostic of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceDiagnostic,
        title: "Edit Network Device Diagnostic",
        description:
          "This permission can edit Network Device Diagnostic of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceDiagnostic,
        title: "Read Network Device Diagnostic",
        description:
          "This permission can read Network Device Diagnostic of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreatePacketCapture,
        title: "Start Packet Capture",
        description:
          "This permission can start and stop packet captures on this project's probes. A capture records the network traffic itself, so give it only to people who need it.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeletePacketCapture,
        title: "Delete Packet Capture",
        description:
          "This permission can delete packet captures of this project, and their files.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadPacketCapture,
        title: "Read Packet Capture",
        description:
          "This permission can see the packet captures of this project: when they ran, on which probe and with which filter. It cannot download their files.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DownloadPacketCapture,
        title: "Download Packet Capture",
        description:
          "This permission can download the pcap files of this project's packet captures. The files hold the captured network traffic, which can include passwords and personal data.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSite,
        title: "Create Network Site",
        description: "This permission can create Network Site in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSite,
        title: "Delete Network Site",
        description: "This permission can delete Network Site of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSite,
        title: "Edit Network Site",
        description: "This permission can edit Network Site of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSite,
        title: "Read Network Site",
        description: "This permission can read Network Site of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteOwnerTeam,
        title: "Create Network Site Team Owner",
        description:
          "This permission can create Network Site Team Owner in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteOwnerTeam,
        title: "Delete Network Site Team Owner",
        description:
          "This permission can delete Network Site Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteOwnerTeam,
        title: "Edit Network Site Team Owner",
        description:
          "This permission can edit Network Site Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteOwnerTeam,
        title: "Read Network Site Team Owner",
        description:
          "This permission can read Network Site Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteOwnerUser,
        title: "Create Network Site User Owner",
        description:
          "This permission can create Network Site User Owner in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteOwnerUser,
        title: "Delete Network Site User Owner",
        description:
          "This permission can delete Network Site User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteOwnerUser,
        title: "Edit Network Site User Owner",
        description:
          "This permission can edit Network Site User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteOwnerUser,
        title: "Read Network Site User Owner",
        description:
          "This permission can read Network Site User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteType,
        title: "Create Network Site Type",
        description:
          "This permission can create Network Site Type in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteType,
        title: "Delete Network Site Type",
        description:
          "This permission can delete Network Site Type of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteType,
        title: "Edit Network Site Type",
        description:
          "This permission can edit Network Site Type of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteType,
        title: "Read Network Site Type",
        description:
          "This permission can read Network Site Type of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceRole,
        title: "Create Network Device Role",
        description:
          "This permission can create Network Device Role in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceRole,
        title: "Delete Network Device Role",
        description:
          "This permission can delete Network Device Role of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceRole,
        title: "Edit Network Device Role",
        description:
          "This permission can edit Network Device Role of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceRole,
        title: "Read Network Device Role",
        description:
          "This permission can read Network Device Role of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSnmpCredentialProfile,
        title: "Create SNMP Credential Profile",
        description:
          "This permission can create SNMP Credential Profile in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSnmpCredentialProfile,
        title: "Delete SNMP Credential Profile",
        description:
          "This permission can delete SNMP Credential Profile of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSnmpCredentialProfile,
        title: "Edit SNMP Credential Profile",
        description:
          "This permission can edit SNMP Credential Profile of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSnmpCredentialProfile,
        title: "Read SNMP Credential Profile",
        description:
          "This permission can read SNMP Credential Profile of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkAlertPolicy,
        title: "Create Network Alert Policy",
        description:
          "This permission can create Network Alert Policy in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkAlertPolicy,
        title: "Delete Network Alert Policy",
        description:
          "This permission can delete Network Alert Policy of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkAlertPolicy,
        title: "Edit Network Alert Policy",
        description:
          "This permission can edit Network Alert Policy of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkAlertPolicy,
        title: "Read Network Alert Policy",
        description:
          "This permission can read Network Alert Policy of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateRecommendationDismissal,
        title: "Create Recommendation Dismissal",
        description:
          "This permission can dismiss recommendations in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteRecommendationDismissal,
        title: "Delete Recommendation Dismissal",
        description:
          "This permission can restore dismissed recommendations of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditRecommendationDismissal,
        title: "Edit Recommendation Dismissal",
        description:
          "This permission can edit dismissed recommendations of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadRecommendationDismissal,
        title: "Read Recommendation Dismissal",
        description:
          "This permission can read dismissed recommendations of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkEndpoint,
        title: "Create Network Endpoint",
        description:
          "This permission can create Network Endpoint in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkEndpoint,
        title: "Delete Network Endpoint",
        description:
          "This permission can delete Network Endpoint of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkEndpoint,
        title: "Edit Network Endpoint",
        description:
          "This permission can edit Network Endpoint of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkEndpoint,
        title: "Read Network Endpoint",
        description:
          "This permission can read Network Endpoint of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteStatusTimeline,
        title: "Create Network Site Status Timeline",
        description:
          "This permission can create Network Site Status Timeline in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteStatusTimeline,
        title: "Delete Network Site Status Timeline",
        description:
          "This permission can delete Network Site Status Timeline of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteStatusTimeline,
        title: "Edit Network Site Status Timeline",
        description:
          "This permission can edit Network Site Status Timeline of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteStatusTimeline,
        title: "Read Network Site Status Timeline",
        description:
          "This permission can read Network Site Status Timeline of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteLink,
        title: "Create Network Site Link",
        description:
          "This permission can create Network Site Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteLink,
        title: "Delete Network Site Link",
        description:
          "This permission can delete Network Site Link of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteLink,
        title: "Edit Network Site Link",
        description:
          "This permission can edit Network Site Link of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteLink,
        title: "Read Network Site Link",
        description:
          "This permission can read Network Site Link of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceLink,
        title: "Create Network Device Link",
        description:
          "This permission can create Network Device Link in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceLink,
        title: "Delete Network Device Link",
        description:
          "This permission can delete Network Device Link of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceLink,
        title: "Edit Network Device Link",
        description:
          "This permission can edit Network Device Link of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceLink,
        title: "Read Network Device Link",
        description:
          "This permission can read Network Device Link of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceLinkRule,
        title: "Create Network Device Link Rule",
        description:
          "This permission can create Network Device Link Rule in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceLinkRule,
        title: "Delete Network Device Link Rule",
        description:
          "This permission can delete Network Device Link Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceLinkRule,
        title: "Edit Network Device Link Rule",
        description:
          "This permission can edit Network Device Link Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceLinkRule,
        title: "Read Network Device Link Rule",
        description:
          "This permission can read Network Device Link Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkTopologySuppression,
        title: "Create Network Topology Suppression",
        description:
          "This permission can hide nodes from the Network Topology map in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkTopologySuppression,
        title: "Delete Network Topology Suppression",
        description:
          "This permission can restore hidden nodes to the Network Topology map of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkTopologySuppression,
        title: "Edit Network Topology Suppression",
        description:
          "This permission can edit Network Topology Suppression of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkTopologySuppression,
        title: "Read Network Topology Suppression",
        description:
          "This permission can read Network Topology Suppression of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkSiteAssignmentRule,
        title: "Create Network Site Assignment Rule",
        description:
          "This permission can create Network Site Assignment Rule in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkSiteAssignmentRule,
        title: "Delete Network Site Assignment Rule",
        description:
          "This permission can delete Network Site Assignment Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkSiteAssignmentRule,
        title: "Edit Network Site Assignment Rule",
        description:
          "This permission can edit Network Site Assignment Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkSiteAssignmentRule,
        title: "Read Network Site Assignment Rule",
        description:
          "This permission can read Network Site Assignment Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreateNetworkDeviceNamingRule,
        title: "Create Network Device Naming Rule",
        description:
          "This permission can create Network Device Naming Rule in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteNetworkDeviceNamingRule,
        title: "Delete Network Device Naming Rule",
        description:
          "This permission can delete Network Device Naming Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditNetworkDeviceNamingRule,
        title: "Edit Network Device Naming Rule",
        description:
          "This permission can edit Network Device Naming Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadNetworkDeviceNamingRule,
        title: "Read Network Device Naming Rule",
        description:
          "This permission can read Network Device Naming Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.CreatePodmanHost,
        title: "Create Podman Host",
        description: "This permission can create Podman Host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHost,
        title: "Delete Podman Host",
        description: "This permission can delete Podman Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHost,
        title: "Edit Podman Host",
        description: "This permission can edit Podman Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHost,
        title: "Read Podman Host",
        description: "This permission can read Podman Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProxmoxCluster,
        title: "Create Proxmox Cluster",
        description:
          "This permission can create Proxmox Cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPool,
        title: "Create XCP-ng Pool",
        description: "This permission can add XCP-ng pools to this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloud,
        title: "Create OpenStack Cloud",
        description:
          "This permission can create OpenStack Cloud in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmCluster,
        title: "Create Docker Swarm Cluster",
        description:
          "This permission can create Docker Swarm Cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxCluster,
        title: "Delete Proxmox Cluster",
        description:
          "This permission can delete Proxmox Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPool,
        title: "Delete XCP-ng Pool",
        description: "This permission can delete XCP-ng pools of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloud,
        title: "Delete OpenStack Cloud",
        description:
          "This permission can delete OpenStack Cloud of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmCluster,
        title: "Delete Docker Swarm Cluster",
        description:
          "This permission can delete Docker Swarm Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxCluster,
        title: "Edit Proxmox Cluster",
        description:
          "This permission can edit Proxmox Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPool,
        title: "Edit XCP-ng Pool",
        description: "This permission can edit XCP-ng pools of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloud,
        title: "Edit OpenStack Cloud",
        description:
          "This permission can edit OpenStack Cloud of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmCluster,
        title: "Edit Docker Swarm Cluster",
        description:
          "This permission can edit Docker Swarm Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxCluster,
        title: "Read Proxmox Cluster",
        description:
          "This permission can read Proxmox Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPool,
        title: "Read XCP-ng Pool",
        description: "This permission can read XCP-ng pools of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloud,
        title: "Read OpenStack Cloud",
        description:
          "This permission can read OpenStack Cloud of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmCluster,
        title: "Read Docker Swarm Cluster",
        description:
          "This permission can read Docker Swarm Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateIoTFleet,
        title: "Create IoT Fleet",
        description: "This permission can create IoT Fleet in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleet,
        title: "Delete IoT Fleet",
        description: "This permission can delete IoT Fleet of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleet,
        title: "Edit IoT Fleet",
        description: "This permission can edit IoT Fleet of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleet,
        title: "Read IoT Fleet",
        description: "This permission can read IoT Fleet of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateIoTDeviceCredential,
        title: "Create IoT Device Credential",
        description:
          "This permission can create IoT Device Credentials in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTDeviceCredential,
        title: "Delete IoT Device Credential",
        description:
          "This permission can delete IoT Device Credentials of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTDeviceCredential,
        title: "Edit IoT Device Credential",
        description:
          "This permission can edit IoT Device Credentials of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTDeviceCredential,
        title: "Read IoT Device Credential",
        description:
          "This permission can read IoT Device Credentials of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCephCluster,
        title: "Create Ceph Cluster",
        description: "This permission can create Ceph Cluster in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephCluster,
        title: "Delete Ceph Cluster",
        description: "This permission can delete Ceph Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephCluster,
        title: "Edit Ceph Cluster",
        description: "This permission can edit Ceph Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephCluster,
        title: "Read Ceph Cluster",
        description: "This permission can read Ceph Cluster of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArray,
        title: "Create Storage Array",
        description:
          "This permission can create Storage Array in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArray,
        title: "Delete Storage Array",
        description:
          "This permission can delete Storage Array of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArray,
        title: "Edit Storage Array",
        description: "This permission can edit Storage Array of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArray,
        title: "Read Storage Array",
        description: "This permission can read Storage Array of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateVMwareVCenter,
        title: "Create vCenter",
        description: "This permission can create vCenter in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenter,
        title: "Delete vCenter",
        description: "This permission can delete vCenter of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenter,
        title: "Edit vCenter",
        description: "This permission can edit vCenter of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenter,
        title: "Read vCenter",
        description: "This permission can read vCenter of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDatabaseServer,
        title: "Create Database",
        description: "This permission can create databases in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServer,
        title: "Delete Database",
        description: "This permission can delete databases of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServer,
        title: "Edit Database",
        description:
          "This permission can edit databases of this project, including their endpoints.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServer,
        title: "Read Database",
        description:
          "This permission can read databases of this project, including their endpoints.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDataAsset,
        title: "Create Data Asset",
        description:
          "This permission can create data assets (the tables and views of connected data stores) in this project. OneUptime finds them on its own; this is for adding one by hand.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDataAsset,
        title: "Delete Data Asset",
        description:
          "This permission can delete data assets of this project, with their history.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDataAsset,
        title: "Edit Data Asset",
        description:
          "This permission can edit data assets of this project: their descriptions and how they are watched.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAsset,
        title: "Read Data Asset",
        description:
          "This permission can read data assets of this project: each table's columns, row count, size and when it last changed.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDataAssetFeed,
        title: "Create Data Asset Feed",
        description:
          "This permission can add entries to the timelines of data assets of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDataAssetFeed,
        title: "Read Data Asset Feed",
        description:
          "This permission can read the timelines of data assets of this project: schema changes, tables dropped and restored.",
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
        description:
          "This permission can create Serverless Function of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunction,
        title: "Delete Serverless Function",
        description:
          "This permission can delete Serverless Function of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunction,
        title: "Edit Serverless Function",
        description:
          "This permission can edit Serverless Function of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunction,
        title: "Read Serverless Function",
        description:
          "This permission can read Serverless Function of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateServerlessFunctionOwnerTeam,
        title: "Create Serverless Function Team Owner",
        description:
          "This permission can create Serverless Function Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunctionOwnerTeam,
        title: "Delete Serverless Function Team Owner",
        description:
          "This permission can delete Serverless Function Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunctionOwnerTeam,
        title: "Edit Serverless Function Team Owner",
        description:
          "This permission can edit Serverless Function Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunctionOwnerTeam,
        title: "Read Serverless Function Team Owner",
        description:
          "This permission can read Serverless Function Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateServerlessFunctionOwnerUser,
        title: "Create Serverless Function User Owner",
        description:
          "This permission can create Serverless Function User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunctionOwnerUser,
        title: "Delete Serverless Function User Owner",
        description:
          "This permission can delete Serverless Function User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunctionOwnerUser,
        title: "Edit Serverless Function User Owner",
        description:
          "This permission can edit Serverless Function User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunctionOwnerUser,
        title: "Read Serverless Function User Owner",
        description:
          "This permission can read Serverless Function User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResource,
        title: "Create Cloud Resource",
        description:
          "This permission can create Cloud Resource of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResource,
        title: "Delete Cloud Resource",
        description:
          "This permission can delete Cloud Resource of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResource,
        title: "Edit Cloud Resource",
        description: "This permission can edit Cloud Resource of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResource,
        title: "Read Cloud Resource",
        description: "This permission can read Cloud Resource of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResourceOwnerTeam,
        title: "Create Cloud Resource Team Owner",
        description:
          "This permission can create Cloud Resource Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResourceOwnerTeam,
        title: "Delete Cloud Resource Team Owner",
        description:
          "This permission can delete Cloud Resource Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResourceOwnerTeam,
        title: "Edit Cloud Resource Team Owner",
        description:
          "This permission can edit Cloud Resource Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceOwnerTeam,
        title: "Read Cloud Resource Team Owner",
        description:
          "This permission can read Cloud Resource Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResourceOwnerUser,
        title: "Create Cloud Resource User Owner",
        description:
          "This permission can create Cloud Resource User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResourceOwnerUser,
        title: "Delete Cloud Resource User Owner",
        description:
          "This permission can delete Cloud Resource User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResourceOwnerUser,
        title: "Edit Cloud Resource User Owner",
        description:
          "This permission can edit Cloud Resource User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceOwnerUser,
        title: "Read Cloud Resource User Owner",
        description:
          "This permission can read Cloud Resource User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumApplication,
        title: "Create RUM Application",
        description:
          "This permission can create RUM Application of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplication,
        title: "Delete RUM Application",
        description:
          "This permission can delete RUM Application of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplication,
        title: "Edit RUM Application",
        description:
          "This permission can edit RUM Application of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplication,
        title: "Read RUM Application",
        description:
          "This permission can read RUM Application of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumSessionReplay,
        title: "Create Session Replay",
        description:
          "This permission can ingest session replay recordings for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumSessionReplay,
        title: "List Session Replays",
        description:
          "This permission can list session replay recordings and their metadata for this project. It does NOT grant the ability to watch a recording.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumSessionReplayPayload,
        title: "Watch Session Replays",
        description:
          "This permission can play back session replay recordings, viewing what a real end user saw on screen. Grant sparingly and separately from listing.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumSessionReplay,
        title: "Delete Session Replays",
        description:
          "This permission can delete session replay recordings of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumSessionReplayAudit,
        title: "Read Session Replay Audit",
        description:
          "This permission can read the audit trail of who watched which session replay recording.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateRumSessionErasureRequest,
        title: "Create Session Replay Erasure Request",
        description:
          "This permission can request erasure of session replay recordings, for example to satisfy a right-to-erasure request from an end user.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumSessionErasureRequest,
        title: "Read Session Replay Erasure Requests",
        description:
          "This permission can read session replay erasure requests and their completion status.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumApplicationOwnerTeam,
        title: "Create RUM Application Team Owner",
        description:
          "This permission can create RUM Application Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplicationOwnerTeam,
        title: "Delete RUM Application Team Owner",
        description:
          "This permission can delete RUM Application Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplicationOwnerTeam,
        title: "Edit RUM Application Team Owner",
        description:
          "This permission can edit RUM Application Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplicationOwnerTeam,
        title: "Read RUM Application Team Owner",
        description:
          "This permission can read RUM Application Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumApplicationOwnerUser,
        title: "Create RUM Application User Owner",
        description:
          "This permission can create RUM Application User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplicationOwnerUser,
        title: "Delete RUM Application User Owner",
        description:
          "This permission can delete RUM Application User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplicationOwnerUser,
        title: "Edit RUM Application User Owner",
        description:
          "This permission can edit RUM Application User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplicationOwnerUser,
        title: "Read RUM Application User Owner",
        description:
          "This permission can read RUM Application User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateServerlessFunctionLabelRule,
        title: "Create Serverless Function Label Rule",
        description:
          "This permission can create Serverless Function Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunctionLabelRule,
        title: "Delete Serverless Function Label Rule",
        description:
          "This permission can delete Serverless Function Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunctionLabelRule,
        title: "Edit Serverless Function Label Rule",
        description:
          "This permission can edit Serverless Function Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunctionLabelRule,
        title: "Read Serverless Function Label Rule",
        description:
          "This permission can read Serverless Function Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateServerlessFunctionOwnerRule,
        title: "Create Serverless Function Owner Rule",
        description:
          "This permission can create Serverless Function Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteServerlessFunctionOwnerRule,
        title: "Delete Serverless Function Owner Rule",
        description:
          "This permission can delete Serverless Function Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditServerlessFunctionOwnerRule,
        title: "Edit Serverless Function Owner Rule",
        description:
          "This permission can edit Serverless Function Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadServerlessFunctionOwnerRule,
        title: "Read Serverless Function Owner Rule",
        description:
          "This permission can read Serverless Function Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCloudResourceLabelRule,
        title: "Create Cloud Resource Label Rule",
        description:
          "This permission can create Cloud Resource Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResourceLabelRule,
        title: "Delete Cloud Resource Label Rule",
        description:
          "This permission can delete Cloud Resource Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResourceLabelRule,
        title: "Edit Cloud Resource Label Rule",
        description:
          "This permission can edit Cloud Resource Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceLabelRule,
        title: "Read Cloud Resource Label Rule",
        description:
          "This permission can read Cloud Resource Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateCloudResourceOwnerRule,
        title: "Create Cloud Resource Owner Rule",
        description:
          "This permission can create Cloud Resource Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCloudResourceOwnerRule,
        title: "Delete Cloud Resource Owner Rule",
        description:
          "This permission can delete Cloud Resource Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCloudResourceOwnerRule,
        title: "Edit Cloud Resource Owner Rule",
        description:
          "This permission can edit Cloud Resource Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCloudResourceOwnerRule,
        title: "Read Cloud Resource Owner Rule",
        description:
          "This permission can read Cloud Resource Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateRumApplicationLabelRule,
        title: "Create RUM Application Label Rule",
        description:
          "This permission can create RUM Application Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplicationLabelRule,
        title: "Delete RUM Application Label Rule",
        description:
          "This permission can delete RUM Application Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplicationLabelRule,
        title: "Edit RUM Application Label Rule",
        description:
          "This permission can edit RUM Application Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplicationLabelRule,
        title: "Read RUM Application Label Rule",
        description:
          "This permission can read RUM Application Label Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateRumApplicationOwnerRule,
        title: "Create RUM Application Owner Rule",
        description:
          "This permission can create RUM Application Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteRumApplicationOwnerRule,
        title: "Delete RUM Application Owner Rule",
        description:
          "This permission can delete RUM Application Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditRumApplicationOwnerRule,
        title: "Edit RUM Application Owner Rule",
        description:
          "This permission can edit RUM Application Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadRumApplicationOwnerRule,
        title: "Read RUM Application Owner Rule",
        description:
          "This permission can read RUM Application Owner Rule of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateKubernetesClusterOwnerTeam,
        title: "Create Kubernetes Cluster Team Owner",
        description:
          "This permission can create Kubernetes Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesClusterOwnerTeam,
        title: "Delete Kubernetes Cluster Team Owner",
        description:
          "This permission can delete Kubernetes Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesClusterOwnerTeam,
        title: "Edit Kubernetes Cluster Team Owner",
        description:
          "This permission can edit Kubernetes Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterOwnerTeam,
        title: "Read Kubernetes Cluster Team Owner",
        description:
          "This permission can read Kubernetes Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateKubernetesClusterOwnerUser,
        title: "Create Kubernetes Cluster User Owner",
        description:
          "This permission can create Kubernetes Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesClusterOwnerUser,
        title: "Delete Kubernetes Cluster User Owner",
        description:
          "This permission can delete Kubernetes Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesClusterOwnerUser,
        title: "Edit Kubernetes Cluster User Owner",
        description:
          "This permission can edit Kubernetes Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterOwnerUser,
        title: "Read Kubernetes Cluster User Owner",
        description:
          "This permission can read Kubernetes Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProxmoxClusterOwnerTeam,
        title: "Create Proxmox Cluster Team Owner",
        description:
          "This permission can create Proxmox Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolOwnerTeam,
        title: "Create XCP-ng Pool Team Owner",
        description:
          "This permission can create XCP-ng Pool Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudOwnerTeam,
        title: "Create OpenStack Cloud Team Owner",
        description:
          "This permission can create OpenStack Cloud Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmClusterOwnerTeam,
        title: "Create Docker Swarm Cluster Team Owner",
        description:
          "This permission can create Docker Swarm Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxClusterOwnerTeam,
        title: "Delete Proxmox Cluster Team Owner",
        description:
          "This permission can delete Proxmox Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPoolOwnerTeam,
        title: "Delete XCP-ng Pool Team Owner",
        description:
          "This permission can delete XCP-ng Pool Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloudOwnerTeam,
        title: "Delete OpenStack Cloud Team Owner",
        description:
          "This permission can delete OpenStack Cloud Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmClusterOwnerTeam,
        title: "Delete Docker Swarm Cluster Team Owner",
        description:
          "This permission can delete Docker Swarm Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxClusterOwnerTeam,
        title: "Edit Proxmox Cluster Team Owner",
        description:
          "This permission can edit Proxmox Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPoolOwnerTeam,
        title: "Edit XCP-ng Pool Team Owner",
        description:
          "This permission can edit XCP-ng Pool Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloudOwnerTeam,
        title: "Edit OpenStack Cloud Team Owner",
        description:
          "This permission can edit OpenStack Cloud Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmClusterOwnerTeam,
        title: "Edit Docker Swarm Cluster Team Owner",
        description:
          "This permission can edit Docker Swarm Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterOwnerTeam,
        title: "Read Proxmox Cluster Team Owner",
        description:
          "This permission can read Proxmox Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolOwnerTeam,
        title: "Read XCP-ng Pool Team Owner",
        description:
          "This permission can read XCP-ng Pool Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudOwnerTeam,
        title: "Read OpenStack Cloud Team Owner",
        description:
          "This permission can read OpenStack Cloud Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterOwnerTeam,
        title: "Read Docker Swarm Cluster Team Owner",
        description:
          "This permission can read Docker Swarm Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateIoTFleetOwnerTeam,
        title: "Create IoT Fleet Team Owner",
        description:
          "This permission can create IoT Fleet Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleetOwnerTeam,
        title: "Delete IoT Fleet Team Owner",
        description:
          "This permission can delete IoT Fleet Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleetOwnerTeam,
        title: "Edit IoT Fleet Team Owner",
        description:
          "This permission can edit IoT Fleet Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleetOwnerTeam,
        title: "Read IoT Fleet Team Owner",
        description:
          "This permission can read IoT Fleet Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateProxmoxClusterOwnerUser,
        title: "Create Proxmox Cluster User Owner",
        description:
          "This permission can create Proxmox Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolOwnerUser,
        title: "Create XCP-ng Pool User Owner",
        description:
          "This permission can create XCP-ng Pool User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudOwnerUser,
        title: "Create OpenStack Cloud User Owner",
        description:
          "This permission can create OpenStack Cloud User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmClusterOwnerUser,
        title: "Create Docker Swarm Cluster User Owner",
        description:
          "This permission can create Docker Swarm Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxClusterOwnerUser,
        title: "Delete Proxmox Cluster User Owner",
        description:
          "This permission can delete Proxmox Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPoolOwnerUser,
        title: "Delete XCP-ng Pool User Owner",
        description:
          "This permission can delete XCP-ng Pool User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloudOwnerUser,
        title: "Delete OpenStack Cloud User Owner",
        description:
          "This permission can delete OpenStack Cloud User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmClusterOwnerUser,
        title: "Delete Docker Swarm Cluster User Owner",
        description:
          "This permission can delete Docker Swarm Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxClusterOwnerUser,
        title: "Edit Proxmox Cluster User Owner",
        description:
          "This permission can edit Proxmox Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPoolOwnerUser,
        title: "Edit XCP-ng Pool User Owner",
        description:
          "This permission can edit XCP-ng Pool User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloudOwnerUser,
        title: "Edit OpenStack Cloud User Owner",
        description:
          "This permission can edit OpenStack Cloud User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmClusterOwnerUser,
        title: "Edit Docker Swarm Cluster User Owner",
        description:
          "This permission can edit Docker Swarm Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterOwnerUser,
        title: "Read Proxmox Cluster User Owner",
        description:
          "This permission can read Proxmox Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolOwnerUser,
        title: "Read XCP-ng Pool User Owner",
        description:
          "This permission can read XCP-ng Pool User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudOwnerUser,
        title: "Read OpenStack Cloud User Owner",
        description:
          "This permission can read OpenStack Cloud User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterOwnerUser,
        title: "Read Docker Swarm Cluster User Owner",
        description:
          "This permission can read Docker Swarm Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateIoTFleetOwnerUser,
        title: "Create IoT Fleet User Owner",
        description:
          "This permission can create IoT Fleet User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleetOwnerUser,
        title: "Delete IoT Fleet User Owner",
        description:
          "This permission can delete IoT Fleet User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleetOwnerUser,
        title: "Edit IoT Fleet User Owner",
        description:
          "This permission can edit IoT Fleet User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleetOwnerUser,
        title: "Read IoT Fleet User Owner",
        description:
          "This permission can read IoT Fleet User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCephClusterOwnerTeam,
        title: "Create Ceph Cluster Team Owner",
        description:
          "This permission can create Ceph Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephClusterOwnerTeam,
        title: "Delete Ceph Cluster Team Owner",
        description:
          "This permission can delete Ceph Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephClusterOwnerTeam,
        title: "Edit Ceph Cluster Team Owner",
        description:
          "This permission can edit Ceph Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterOwnerTeam,
        title: "Read Ceph Cluster Team Owner",
        description:
          "This permission can read Ceph Cluster Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayOwnerTeam,
        title: "Create Storage Array Team Owner",
        description:
          "This permission can create Storage Array Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArrayOwnerTeam,
        title: "Delete Storage Array Team Owner",
        description:
          "This permission can delete Storage Array Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArrayOwnerTeam,
        title: "Edit Storage Array Team Owner",
        description:
          "This permission can edit Storage Array Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayOwnerTeam,
        title: "Read Storage Array Team Owner",
        description:
          "This permission can read Storage Array Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateVMwareVCenterOwnerTeam,
        title: "Create vCenter Team Owner",
        description:
          "This permission can create vCenter Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenterOwnerTeam,
        title: "Delete vCenter Team Owner",
        description:
          "This permission can delete vCenter Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenterOwnerTeam,
        title: "Edit vCenter Team Owner",
        description:
          "This permission can edit vCenter Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterOwnerTeam,
        title: "Read vCenter Team Owner",
        description:
          "This permission can read vCenter Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDatabaseServerOwnerTeam,
        title: "Create Database Team Owner",
        description:
          "This permission can create Database Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServerOwnerTeam,
        title: "Delete Database Team Owner",
        description:
          "This permission can delete Database Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServerOwnerTeam,
        title: "Edit Database Team Owner",
        description:
          "This permission can edit Database Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerOwnerTeam,
        title: "Read Database Team Owner",
        description:
          "This permission can read Database Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateCephClusterOwnerUser,
        title: "Create Ceph Cluster User Owner",
        description:
          "This permission can create Ceph Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephClusterOwnerUser,
        title: "Delete Ceph Cluster User Owner",
        description:
          "This permission can delete Ceph Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephClusterOwnerUser,
        title: "Edit Ceph Cluster User Owner",
        description:
          "This permission can edit Ceph Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterOwnerUser,
        title: "Read Ceph Cluster User Owner",
        description:
          "This permission can read Ceph Cluster User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayOwnerUser,
        title: "Create Storage Array User Owner",
        description:
          "This permission can create Storage Array User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArrayOwnerUser,
        title: "Delete Storage Array User Owner",
        description:
          "This permission can delete Storage Array User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArrayOwnerUser,
        title: "Edit Storage Array User Owner",
        description:
          "This permission can edit Storage Array User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayOwnerUser,
        title: "Read Storage Array User Owner",
        description:
          "This permission can read Storage Array User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateVMwareVCenterOwnerUser,
        title: "Create vCenter User Owner",
        description:
          "This permission can create vCenter User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenterOwnerUser,
        title: "Delete vCenter User Owner",
        description:
          "This permission can delete vCenter User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenterOwnerUser,
        title: "Edit vCenter User Owner",
        description:
          "This permission can edit vCenter User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterOwnerUser,
        title: "Read vCenter User Owner",
        description:
          "This permission can read vCenter User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDatabaseServerOwnerUser,
        title: "Create Database User Owner",
        description:
          "This permission can create Database User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServerOwnerUser,
        title: "Delete Database User Owner",
        description:
          "This permission can delete Database User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServerOwnerUser,
        title: "Edit Database User Owner",
        description:
          "This permission can edit Database User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerOwnerUser,
        title: "Read Database User Owner",
        description:
          "This permission can read Database User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerHostOwnerTeam,
        title: "Create Docker Host Team Owner",
        description:
          "This permission can create Docker Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDeviceOwnerTeam,
        title: "Create Network Device Team Owner",
        description:
          "This permission can create Network Device Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHostOwnerTeam,
        title: "Delete Docker Host Team Owner",
        description:
          "This permission can delete Docker Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceOwnerTeam,
        title: "Delete Network Device Team Owner",
        description:
          "This permission can delete Network Device Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHostOwnerTeam,
        title: "Edit Docker Host Team Owner",
        description:
          "This permission can edit Docker Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceOwnerTeam,
        title: "Edit Network Device Team Owner",
        description:
          "This permission can edit Network Device Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostOwnerTeam,
        title: "Read Docker Host Team Owner",
        description:
          "This permission can read Docker Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceOwnerTeam,
        title: "Read Network Device Team Owner",
        description:
          "This permission can read Network Device Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreatePodmanHostOwnerTeam,
        title: "Create Podman Host Team Owner",
        description:
          "This permission can create Podman Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHostOwnerTeam,
        title: "Delete Podman Host Team Owner",
        description:
          "This permission can delete Podman Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHostOwnerTeam,
        title: "Edit Podman Host Team Owner",
        description:
          "This permission can edit Podman Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostOwnerTeam,
        title: "Read Podman Host Team Owner",
        description:
          "This permission can read Podman Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateDockerHostOwnerUser,
        title: "Create Docker Host User Owner",
        description:
          "This permission can create Docker Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDeviceOwnerUser,
        title: "Create Network Device User Owner",
        description:
          "This permission can create Network Device User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHostOwnerUser,
        title: "Delete Docker Host User Owner",
        description:
          "This permission can delete Docker Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceOwnerUser,
        title: "Delete Network Device User Owner",
        description:
          "This permission can delete Network Device User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHostOwnerUser,
        title: "Edit Docker Host User Owner",
        description:
          "This permission can edit Docker Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceOwnerUser,
        title: "Edit Network Device User Owner",
        description:
          "This permission can edit Network Device User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostOwnerUser,
        title: "Read Docker Host User Owner",
        description:
          "This permission can read Docker Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceOwnerUser,
        title: "Read Network Device User Owner",
        description:
          "This permission can read Network Device User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreatePodmanHostOwnerUser,
        title: "Create Podman Host User Owner",
        description:
          "This permission can create Podman Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHostOwnerUser,
        title: "Delete Podman Host User Owner",
        description:
          "This permission can delete Podman Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHostOwnerUser,
        title: "Edit Podman Host User Owner",
        description:
          "This permission can edit Podman Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostOwnerUser,
        title: "Read Podman Host User Owner",
        description:
          "This permission can read Podman Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHost,
        title: "Create Host",
        description: "This permission can create Host in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHost,
        title: "Delete Host",
        description: "This permission can delete Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHost,
        title: "Edit Host",
        description: "This permission can edit Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHost,
        title: "Read Host",
        description: "This permission can read Host of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHostOwnerTeam,
        title: "Create Host Team Owner",
        description:
          "This permission can create Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostOwnerTeam,
        title: "Delete Host Team Owner",
        description:
          "This permission can delete Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostOwnerTeam,
        title: "Edit Host Team Owner",
        description:
          "This permission can edit Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostOwnerTeam,
        title: "Read Host Team Owner",
        description:
          "This permission can read Host Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHostOwnerUser,
        title: "Create Host User Owner",
        description:
          "This permission can create Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostOwnerUser,
        title: "Delete Host User Owner",
        description:
          "This permission can delete Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostOwnerUser,
        title: "Edit Host User Owner",
        description:
          "This permission can edit Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostOwnerUser,
        title: "Read Host User Owner",
        description:
          "This permission can read Host User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateHostCollectorConfig,
        title: "Create Collector Config",
        description:
          "This permission can create Collector Configs, which OneUptime sends to the hosts it manages.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostCollectorConfig,
        title: "Delete Collector Config",
        description:
          "This permission can delete Collector Configs of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostCollectorConfig,
        title: "Edit Collector Config",
        description:
          "This permission can edit Collector Configs, and with them what the hosts they apply to collect.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostCollectorConfig,
        title: "Read Collector Config",
        description:
          "This permission can read Collector Configs and their versions in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateService,
        title: "Create Service",
        description: "This permission can create Service in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteService,
        title: "Delete Service",
        description: "This permission can delete Service of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditService,
        title: "Edit Service",
        description: "This permission can edit Service of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadService,
        title: "Read Service",
        description: "This permission can read Service of this project.",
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
        description:
          "Grants nothing: OneUptime no longer keeps links between services and their telemetry, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceTelemetryService,
        title: "Delete Service Telemetry Link",
        description:
          "Grants nothing: OneUptime no longer keeps links between services and their telemetry, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceTelemetryService,
        title: "Edit Service Telemetry Link",
        description:
          "Grants nothing: OneUptime no longer keeps links between services and their telemetry, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceTelemetryService,
        title: "Read Service Telemetry Link",
        description:
          "Grants nothing: OneUptime no longer keeps links between services and their telemetry, so no record checks this permission.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      // Code Repository Permissions
      {
        permission: Permission.CreateCodeRepository,
        title: "Create Code Repository",
        description:
          "This permission can create Code Repositories in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteCodeRepository,
        title: "Delete Code Repository",
        description:
          "This permission can delete Code Repositories of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditCodeRepository,
        title: "Edit Code Repository",
        description:
          "This permission can edit Code Repositories of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadCodeRepository,
        title: "Read Code Repository",
        description:
          "This permission can read Code Repositories of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateTelemetryServiceTraces,
        title: "Create Traces",
        description: "This permission can create the traces of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryServiceTraces,
        title: "Delete Traces",
        description: "This permission can delete the traces of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryServiceTraces,
        title: "Edit Traces",
        description: "This permission can edit the traces of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryServiceTraces,
        title: "Read Traces",
        description: "This permission can read the traces of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetryServiceMetrics,
        title: "Create Metrics",
        description: "This permission can create the metrics of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryServiceMetrics,
        title: "Delete Metrics",
        description: "This permission can delete the metrics of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryServiceMetrics,
        title: "Edit Metrics",
        description: "This permission can edit the metrics of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryServiceMetrics,
        title: "Read Metrics",
        description: "This permission can read the metrics of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateTelemetryServiceProfiles,
        title: "Create Profiles",
        description: "This permission can create the profiles of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteTelemetryServiceProfiles,
        title: "Delete Profiles",
        description: "This permission can delete the profiles of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditTelemetryServiceProfiles,
        title: "Edit Profiles",
        description: "This permission can edit the profiles of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadTelemetryServiceProfiles,
        title: "Read Profiles",
        description: "This permission can read the profiles of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      {
        permission: Permission.CreateScheduledMaintenanceOwnerTeam,
        title: "Create Scheduled Maintenance Team Owner",
        description:
          "This permission can create Scheduled Maintenance Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceOwnerTeam,
        title: "Delete Scheduled Maintenance Team Owner",
        description:
          "This permission can delete Scheduled Maintenance Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceOwnerTeam,
        title: "Edit Scheduled Maintenance Team Owner",
        description:
          "This permission can edit Scheduled Maintenance Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceOwnerTeam,
        title: "Read Scheduled Maintenance Team Owner",
        description:
          "This permission can read Scheduled Maintenance Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceOwnerUser,
        title: "Create Scheduled Maintenance User Owner",
        description:
          "This permission can create Scheduled Maintenance User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceOwnerUser,
        title: "Delete Scheduled Maintenance User Owner",
        description:
          "This permission can delete Scheduled Maintenance User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceOwnerUser,
        title: "Edit Scheduled Maintenance User Owner",
        description:
          "This permission can edit Scheduled Maintenance User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceOwnerUser,
        title: "Read Scheduled Maintenance User Owner",
        description:
          "This permission can read Scheduled Maintenance User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceTemplateOwnerUser,
        title: "Create Scheduled Maintenance Template User Owner",
        description:
          "This permission can create Scheduled Maintenance Template User Owner in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceTemplateOwnerUser,
        title: "Delete Scheduled Maintenance Template User Owner",
        description:
          "This permission can delete Scheduled Maintenance Template User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceTemplateOwnerUser,
        title: "Edit Scheduled Maintenance Template User Owner",
        description:
          "This permission can edit Scheduled Maintenance Template User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceTemplateOwnerUser,
        title: "Read Scheduled Maintenance Template User Owner",
        description:
          "This permission can read Scheduled Maintenance Template User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceTemplateOwnerTeam,
        title: "Create Scheduled Maintenance Template Team Owner",
        description:
          "This permission can create Scheduled Maintenance Template Team Owner in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceTemplateOwnerTeam,
        title: "Delete Scheduled Maintenance Template Team Owner",
        description:
          "This permission can delete Scheduled Maintenance Template Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceTemplateOwnerTeam,
        title: "Edit Scheduled Maintenance Template Team Owner",
        description:
          "This permission can edit Scheduled Maintenance Template Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceTemplateOwnerTeam,
        title: "Read Scheduled Maintenance Template Team Owner",
        description:
          "This permission can read Scheduled Maintenance Template Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateIncidentOwnerTeam,
        title: "Create Incident Team Owner",
        description:
          "This permission can create Incident Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOwnerTeam,
        title: "Delete Incident Team Owner",
        description:
          "This permission can delete Incident Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOwnerTeam,
        title: "Edit Incident Team Owner",
        description:
          "This permission can edit Incident Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOwnerTeam,
        title: "Read Incident Team Owner",
        description:
          "This permission can read Incident Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertOwnerTeam,
        title: "Create Alert Team Owner",
        description:
          "This permission can create Alert Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOwnerTeam,
        title: "Delete Alert Team Owner",
        description:
          "This permission can delete Alert Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOwnerTeam,
        title: "Edit Alert Team Owner",
        description:
          "This permission can edit Alert Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOwnerTeam,
        title: "Read Alert Team Owner",
        description:
          "This permission can read Alert Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateIncidentNoteTemplate,
        title: "Create Incident Note Template",
        description:
          "This permission can create Incident Note Template this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentNoteTemplate,
        title: "Delete Incident Note Template",
        description:
          "This permission can delete Incident Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentNoteTemplate,
        title: "Edit Incident Note Template",
        description:
          "This permission can edit Incident Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentNoteTemplate,
        title: "Read Incident Note Template",
        description:
          "This permission can read Incident Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertNoteTemplate,
        title: "Create Alert Note Template",
        description:
          "This permission can create Alert Note Template this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertNoteTemplate,
        title: "Delete Alert Note Template",
        description:
          "This permission can delete Alert Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertNoteTemplate,
        title: "Edit Alert Note Template",
        description:
          "This permission can edit Alert Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertNoteTemplate,
        title: "Read Alert Note Template",
        description:
          "This permission can read Alert Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateScheduledMaintenanceNoteTemplate,
        title: "Create Scheduled Maintenance Note Template",
        description:
          "This permission can create Scheduled Maintenance Note Template this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceNoteTemplate,
        title: "Delete Scheduled Maintenance Note Template",
        description:
          "This permission can delete Scheduled Maintenance Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceNoteTemplate,
        title: "Edit Scheduled Maintenance Note Template",
        description:
          "This permission can edit Scheduled Maintenance Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceNoteTemplate,
        title: "Read Scheduled Maintenance Note Template",
        description:
          "This permission can read Scheduled Maintenance Note Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateIncidentTemplate,
        title: "Create Incident Template",
        description:
          "This permission can create Incident Template this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentTemplate,
        title: "Delete Incident Template",
        description:
          "This permission can delete Incident Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentTemplate,
        title: "Edit Incident Template",
        description:
          "This permission can edit Incident Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentTemplate,
        title: "Read Incident Template",
        description:
          "This permission can read Incident Template of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentOwnerUser,
        title: "Create Incident User Owner",
        description:
          "This permission can create Incident User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOwnerUser,
        title: "Delete Incident User Owner",
        description:
          "This permission can delete Incident User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOwnerUser,
        title: "Edit Incident User Owner",
        description:
          "This permission can edit Incident User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOwnerUser,
        title: "Read Incident User Owner",
        description:
          "This permission can read Incident User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentRole,
        title: "Create Incident Role",
        description:
          "This permission can create Incident Roles for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentRole,
        title: "Delete Incident Role",
        description:
          "This permission can delete Incident Roles of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentRole,
        title: "Edit Incident Role",
        description: "This permission can edit Incident Roles of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentRole,
        title: "Read Incident Role",
        description: "This permission can read Incident Roles of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentMember,
        title: "Create Incident Member",
        description:
          "This permission can create Incident Members for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentMember,
        title: "Delete Incident Member",
        description:
          "This permission can delete Incident Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentMember,
        title: "Edit Incident Member",
        description:
          "This permission can edit Incident Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentMember,
        title: "Read Incident Member",
        description:
          "This permission can read Incident Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateIncidentEpisodeRoleMember,
        title: "Create Incident Episode Role Member",
        description:
          "This permission can create Incident Episode Role Members for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeRoleMember,
        title: "Delete Incident Episode Role Member",
        description:
          "This permission can delete Incident Episode Role Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeRoleMember,
        title: "Edit Incident Episode Role Member",
        description:
          "This permission can edit Incident Episode Role Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeRoleMember,
        title: "Read Incident Episode Role Member",
        description:
          "This permission can read Incident Episode Role Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlertOwnerUser,
        title: "Create Alert User Owner",
        description:
          "This permission can create Alert User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOwnerUser,
        title: "Delete Alert User Owner",
        description:
          "This permission can delete Alert User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOwnerUser,
        title: "Edit Alert User Owner",
        description:
          "This permission can edit Alert User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOwnerUser,
        title: "Read Alert User Owner",
        description:
          "This permission can read Alert User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateStatusPageOwnerTeam,
        title: "Create Status Page Team Owner",
        description:
          "This permission can create Status Page Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageOwnerTeam,
        title: "Delete Status Page Team Owner",
        description:
          "This permission can delete Status Page Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageOwnerTeam,
        title: "Edit Status Page Team Owner",
        description:
          "This permission can edit Status Page Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageOwnerTeam,
        title: "Read Status Page Team Owner",
        description:
          "This permission can read Status Page Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateIncidentTemplateOwnerTeam,
        title: "Create IncidentTemplate Team Owner",
        description:
          "This permission can create IncidentTemplate Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentTemplateOwnerTeam,
        title: "Delete IncidentTemplate Team Owner",
        description:
          "This permission can delete IncidentTemplate Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentTemplateOwnerTeam,
        title: "Edit IncidentTemplate Team Owner",
        description:
          "This permission can edit IncidentTemplate Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentTemplateOwnerTeam,
        title: "Read IncidentTemplate Team Owner",
        description:
          "This permission can read IncidentTemplate Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateServiceOwnerTeam,
        title: "Create Service Team Owner",
        description:
          "This permission can create Service Team Owner in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceOwnerTeam,
        title: "Delete Service Team Owner",
        description:
          "This permission can delete Service Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceOwnerTeam,
        title: "Edit Service Team Owner",
        description:
          "This permission can edit Service Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceOwnerTeam,
        title: "Read Service Team Owner",
        description:
          "This permission can read Service Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateServiceOwnerUser,
        title: "Create Service User Owner",
        description:
          "This permission can create Service User Owner in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceOwnerUser,
        title: "Delete Service User Owner",
        description:
          "This permission can delete Service User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceOwnerUser,
        title: "Edit Service User Owner",
        description:
          "This permission can edit Service User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceOwnerUser,
        title: "Read Service User Owner",
        description:
          "This permission can read Service User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      {
        permission: Permission.CreateIncidentTemplateOwnerUser,
        title: "Create IncidentTemplate User Owner",
        description:
          "This permission can create IncidentTemplate User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentTemplateOwnerUser,
        title: "Delete IncidentTemplate User Owner",
        description:
          "This permission can delete IncidentTemplate User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentTemplateOwnerUser,
        title: "Edit IncidentTemplate User Owner",
        description:
          "This permission can edit IncidentTemplate User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentTemplateOwnerUser,
        title: "Read IncidentTemplate User Owner",
        description:
          "This permission can read IncidentTemplate User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateStatusPageOwnerUser,
        title: "Create Status Page User Owner",
        description:
          "This permission can create Status Page User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageOwnerUser,
        title: "Delete Status Page User Owner",
        description:
          "This permission can delete Status Page User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageOwnerUser,
        title: "Edit Status Page User Owner",
        description:
          "This permission can edit Status Page User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageOwnerUser,
        title: "Read Status Page User Owner",
        description:
          "This permission can read Status Page User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateMonitorOwnerTeam,
        title: "Create Monitor Team Owner",
        description:
          "This permission can create Monitor Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorOwnerTeam,
        title: "Delete Monitor Team Owner",
        description:
          "This permission can delete Monitor Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorOwnerTeam,
        title: "Edit Monitor Team Owner",
        description:
          "This permission can edit Monitor Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorOwnerTeam,
        title: "Read Monitor Team Owner",
        description:
          "This permission can read Monitor Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateMonitorOwnerUser,
        title: "Create Monitor User Owner",
        description:
          "This permission can create Monitor User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorOwnerUser,
        title: "Delete Monitor User Owner",
        description:
          "This permission can delete Monitor User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorOwnerUser,
        title: "Edit Monitor User Owner",
        description:
          "This permission can edit Monitor User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorOwnerUser,
        title: "Read Monitor User Owner",
        description:
          "This permission can read Monitor User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      // Monitor Owner Rule Permissions
      {
        permission: Permission.CreateMonitorOwnerRule,
        title: "Create Monitor Owner Rule",
        description:
          "This permission can create Monitor Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorOwnerRule,
        title: "Delete Monitor Owner Rule",
        description:
          "This permission can delete Monitor Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorOwnerRule,
        title: "Edit Monitor Owner Rule",
        description:
          "This permission can edit Monitor Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorOwnerRule,
        title: "Read Monitor Owner Rule",
        description:
          "This permission can read Monitor Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      // Monitor Label Rule Permissions
      {
        permission: Permission.CreateMonitorLabelRule,
        title: "Create Monitor Label Rule",
        description:
          "This permission can create Monitor Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorLabelRule,
        title: "Delete Monitor Label Rule",
        description:
          "This permission can delete Monitor Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorLabelRule,
        title: "Edit Monitor Label Rule",
        description:
          "This permission can edit Monitor Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorLabelRule,
        title: "Read Monitor Label Rule",
        description:
          "This permission can read Monitor Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      // Status Page Owner Rule Permissions
      {
        permission: Permission.CreateStatusPageOwnerRule,
        title: "Create Status Page Owner Rule",
        description:
          "This permission can create Status Page Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageOwnerRule,
        title: "Delete Status Page Owner Rule",
        description:
          "This permission can delete Status Page Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageOwnerRule,
        title: "Edit Status Page Owner Rule",
        description:
          "This permission can edit Status Page Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageOwnerRule,
        title: "Read Status Page Owner Rule",
        description:
          "This permission can read Status Page Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      // Status Page Label Rule Permissions
      {
        permission: Permission.CreateStatusPageLabelRule,
        title: "Create Status Page Label Rule",
        description:
          "This permission can create Status Page Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageLabelRule,
        title: "Delete Status Page Label Rule",
        description:
          "This permission can delete Status Page Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageLabelRule,
        title: "Edit Status Page Label Rule",
        description:
          "This permission can edit Status Page Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageLabelRule,
        title: "Read Status Page Label Rule",
        description:
          "This permission can read Status Page Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      // Status Page Monitor Rule Permissions
      {
        permission: Permission.CreateStatusPageMonitorRule,
        title: "Create Status Page Monitor Rule",
        description:
          "This permission can create Status Page Monitor Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageMonitorRule,
        title: "Delete Status Page Monitor Rule",
        description:
          "This permission can delete Status Page Monitor Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageMonitorRule,
        title: "Edit Status Page Monitor Rule",
        description:
          "This permission can edit Status Page Monitor Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageMonitorRule,
        title: "Read Status Page Monitor Rule",
        description:
          "This permission can read Status Page Monitor Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      // Host Owner Rule Permissions
      {
        permission: Permission.CreateHostOwnerRule,
        title: "Create Host Owner Rule",
        description:
          "This permission can create Host Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostOwnerRule,
        title: "Delete Host Owner Rule",
        description:
          "This permission can delete Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostOwnerRule,
        title: "Edit Host Owner Rule",
        description:
          "This permission can edit Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostOwnerRule,
        title: "Read Host Owner Rule",
        description:
          "This permission can read Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Host Label Rule Permissions
      {
        permission: Permission.CreateHostLabelRule,
        title: "Create Host Label Rule",
        description:
          "This permission can create Host Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteHostLabelRule,
        title: "Delete Host Label Rule",
        description:
          "This permission can delete Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditHostLabelRule,
        title: "Edit Host Label Rule",
        description:
          "This permission can edit Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadHostLabelRule,
        title: "Read Host Label Rule",
        description:
          "This permission can read Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Service Owner Rule Permissions
      {
        permission: Permission.CreateServiceOwnerRule,
        title: "Create Service Owner Rule",
        description:
          "This permission can create Service Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceOwnerRule,
        title: "Delete Service Owner Rule",
        description:
          "This permission can delete Service Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceOwnerRule,
        title: "Edit Service Owner Rule",
        description:
          "This permission can edit Service Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceOwnerRule,
        title: "Read Service Owner Rule",
        description:
          "This permission can read Service Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      // Service Label Rule Permissions
      {
        permission: Permission.CreateServiceLabelRule,
        title: "Create Service Label Rule",
        description:
          "This permission can create Service Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.DeleteServiceLabelRule,
        title: "Delete Service Label Rule",
        description:
          "This permission can delete Service Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.EditServiceLabelRule,
        title: "Edit Service Label Rule",
        description:
          "This permission can edit Service Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },
      {
        permission: Permission.ReadServiceLabelRule,
        title: "Read Service Label Rule",
        description:
          "This permission can read Service Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ServiceCatalog,
      },

      // Docker Host Owner Rule Permissions
      {
        permission: Permission.CreateDockerHostOwnerRule,
        title: "Create Docker Host Owner Rule",
        description:
          "This permission can create Docker Host Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDeviceOwnerRule,
        title: "Create Network Device Owner Rule",
        description:
          "This permission can create Network Device Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHostOwnerRule,
        title: "Delete Docker Host Owner Rule",
        description:
          "This permission can delete Docker Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceOwnerRule,
        title: "Delete Network Device Owner Rule",
        description:
          "This permission can delete Network Device Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHostOwnerRule,
        title: "Edit Docker Host Owner Rule",
        description:
          "This permission can edit Docker Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceOwnerRule,
        title: "Edit Network Device Owner Rule",
        description:
          "This permission can edit Network Device Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostOwnerRule,
        title: "Read Docker Host Owner Rule",
        description:
          "This permission can read Docker Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceOwnerRule,
        title: "Read Network Device Owner Rule",
        description:
          "This permission can read Network Device Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Podman Host Owner Rule Permissions
      {
        permission: Permission.CreatePodmanHostOwnerRule,
        title: "Create Podman Host Owner Rule",
        description:
          "This permission can create Podman Host Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHostOwnerRule,
        title: "Delete Podman Host Owner Rule",
        description:
          "This permission can delete Podman Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHostOwnerRule,
        title: "Edit Podman Host Owner Rule",
        description:
          "This permission can edit Podman Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostOwnerRule,
        title: "Read Podman Host Owner Rule",
        description:
          "This permission can read Podman Host Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Docker Host Label Rule Permissions
      {
        permission: Permission.CreateDockerHostLabelRule,
        title: "Create Docker Host Label Rule",
        description:
          "This permission can create Docker Host Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateNetworkDeviceLabelRule,
        title: "Create Network Device Label Rule",
        description:
          "This permission can create Network Device Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerHostLabelRule,
        title: "Delete Docker Host Label Rule",
        description:
          "This permission can delete Docker Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceLabelRule,
        title: "Delete Network Device Label Rule",
        description:
          "This permission can delete Network Device Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerHostLabelRule,
        title: "Edit Docker Host Label Rule",
        description:
          "This permission can edit Docker Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceLabelRule,
        title: "Edit Network Device Label Rule",
        description:
          "This permission can edit Network Device Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerHostLabelRule,
        title: "Read Docker Host Label Rule",
        description:
          "This permission can read Docker Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceLabelRule,
        title: "Read Network Device Label Rule",
        description:
          "This permission can read Network Device Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Network Device Auto Import Rule Permissions
      {
        permission: Permission.CreateNetworkDeviceAutoImportRule,
        title: "Create Network Device Auto Import Rule",
        description:
          "This permission can create Network Device Auto Import Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceAutoImportRule,
        title: "Delete Network Device Auto Import Rule",
        description:
          "This permission can delete Network Device Auto Import Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceAutoImportRule,
        title: "Edit Network Device Auto Import Rule",
        description:
          "This permission can edit Network Device Auto Import Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceAutoImportRule,
        title: "Read Network Device Auto Import Rule",
        description:
          "This permission can read Network Device Auto Import Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // OID Collection Template Permissions
      {
        permission: Permission.CreateNetworkDeviceOidTemplate,
        title: "Create OID Collection Template",
        description:
          "This permission can create OID Collection Templates in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteNetworkDeviceOidTemplate,
        title: "Delete OID Collection Template",
        description:
          "This permission can delete OID Collection Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditNetworkDeviceOidTemplate,
        title: "Edit OID Collection Template",
        description:
          "This permission can edit OID Collection Templates of this project. Editing a template changes what every linked device collects on its next poll.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadNetworkDeviceOidTemplate,
        title: "Read OID Collection Template",
        description:
          "This permission can read OID Collection Templates of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Podman Host Label Rule Permissions
      {
        permission: Permission.CreatePodmanHostLabelRule,
        title: "Create Podman Host Label Rule",
        description:
          "This permission can create Podman Host Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeletePodmanHostLabelRule,
        title: "Delete Podman Host Label Rule",
        description:
          "This permission can delete Podman Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditPodmanHostLabelRule,
        title: "Edit Podman Host Label Rule",
        description:
          "This permission can edit Podman Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadPodmanHostLabelRule,
        title: "Read Podman Host Label Rule",
        description:
          "This permission can read Podman Host Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Kubernetes Cluster Owner Rule Permissions
      {
        permission: Permission.CreateKubernetesClusterOwnerRule,
        title: "Create Kubernetes Cluster Owner Rule",
        description:
          "This permission can create Kubernetes Cluster Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesClusterOwnerRule,
        title: "Delete Kubernetes Cluster Owner Rule",
        description:
          "This permission can delete Kubernetes Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesClusterOwnerRule,
        title: "Edit Kubernetes Cluster Owner Rule",
        description:
          "This permission can edit Kubernetes Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterOwnerRule,
        title: "Read Kubernetes Cluster Owner Rule",
        description:
          "This permission can read Kubernetes Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Kubernetes Cluster Label Rule Permissions
      {
        permission: Permission.CreateKubernetesClusterLabelRule,
        title: "Create Kubernetes Cluster Label Rule",
        description:
          "This permission can create Kubernetes Cluster Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteKubernetesClusterLabelRule,
        title: "Delete Kubernetes Cluster Label Rule",
        description:
          "This permission can delete Kubernetes Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditKubernetesClusterLabelRule,
        title: "Edit Kubernetes Cluster Label Rule",
        description:
          "This permission can edit Kubernetes Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadKubernetesClusterLabelRule,
        title: "Read Kubernetes Cluster Label Rule",
        description:
          "This permission can read Kubernetes Cluster Label Rules of this project.",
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
        description:
          "This permission can create Proxmox Cluster Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolOwnerRule,
        title: "Create XCP-ng Pool Owner Rule",
        description:
          "This permission can create XCP-ng Pool Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudOwnerRule,
        title: "Create OpenStack Cloud Owner Rule",
        description:
          "This permission can create OpenStack Cloud Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmClusterOwnerRule,
        title: "Create Docker Swarm Cluster Owner Rule",
        description:
          "This permission can create Docker Swarm Cluster Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxClusterOwnerRule,
        title: "Delete Proxmox Cluster Owner Rule",
        description:
          "This permission can delete Proxmox Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPoolOwnerRule,
        title: "Delete XCP-ng Pool Owner Rule",
        description:
          "This permission can delete XCP-ng Pool Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloudOwnerRule,
        title: "Delete OpenStack Cloud Owner Rule",
        description:
          "This permission can delete OpenStack Cloud Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmClusterOwnerRule,
        title: "Delete Docker Swarm Cluster Owner Rule",
        description:
          "This permission can delete Docker Swarm Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxClusterOwnerRule,
        title: "Edit Proxmox Cluster Owner Rule",
        description:
          "This permission can edit Proxmox Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPoolOwnerRule,
        title: "Edit XCP-ng Pool Owner Rule",
        description:
          "This permission can edit XCP-ng Pool Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloudOwnerRule,
        title: "Edit OpenStack Cloud Owner Rule",
        description:
          "This permission can edit OpenStack Cloud Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmClusterOwnerRule,
        title: "Edit Docker Swarm Cluster Owner Rule",
        description:
          "This permission can edit Docker Swarm Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterOwnerRule,
        title: "Read Proxmox Cluster Owner Rule",
        description:
          "This permission can read Proxmox Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolOwnerRule,
        title: "Read XCP-ng Pool Owner Rule",
        description:
          "This permission can read XCP-ng Pool Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudOwnerRule,
        title: "Read OpenStack Cloud Owner Rule",
        description:
          "This permission can read OpenStack Cloud Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterOwnerRule,
        title: "Read Docker Swarm Cluster Owner Rule",
        description:
          "This permission can read Docker Swarm Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // IoT Fleet Owner Rule Permissions
      {
        permission: Permission.CreateIoTFleetOwnerRule,
        title: "Create IoT Fleet Owner Rule",
        description:
          "This permission can create IoT Fleet Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleetOwnerRule,
        title: "Delete IoT Fleet Owner Rule",
        description:
          "This permission can delete IoT Fleet Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleetOwnerRule,
        title: "Edit IoT Fleet Owner Rule",
        description:
          "This permission can edit IoT Fleet Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleetOwnerRule,
        title: "Read IoT Fleet Owner Rule",
        description:
          "This permission can read IoT Fleet Owner Rules of this project.",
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
        description:
          "This permission can create Proxmox Cluster Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateXcpNgPoolLabelRule,
        title: "Create XCP-ng Pool Label Rule",
        description:
          "This permission can create XCP-ng Pool Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateOpenStackCloudLabelRule,
        title: "Create OpenStack Cloud Label Rule",
        description:
          "This permission can create OpenStack Cloud Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateDockerSwarmClusterLabelRule,
        title: "Create Docker Swarm Cluster Label Rule",
        description:
          "This permission can create Docker Swarm Cluster Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteProxmoxClusterLabelRule,
        title: "Delete Proxmox Cluster Label Rule",
        description:
          "This permission can delete Proxmox Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteXcpNgPoolLabelRule,
        title: "Delete XCP-ng Pool Label Rule",
        description:
          "This permission can delete XCP-ng Pool Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteOpenStackCloudLabelRule,
        title: "Delete OpenStack Cloud Label Rule",
        description:
          "This permission can delete OpenStack Cloud Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDockerSwarmClusterLabelRule,
        title: "Delete Docker Swarm Cluster Label Rule",
        description:
          "This permission can delete Docker Swarm Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditProxmoxClusterLabelRule,
        title: "Edit Proxmox Cluster Label Rule",
        description:
          "This permission can edit Proxmox Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditXcpNgPoolLabelRule,
        title: "Edit XCP-ng Pool Label Rule",
        description:
          "This permission can edit XCP-ng Pool Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditOpenStackCloudLabelRule,
        title: "Edit OpenStack Cloud Label Rule",
        description:
          "This permission can edit OpenStack Cloud Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDockerSwarmClusterLabelRule,
        title: "Edit Docker Swarm Cluster Label Rule",
        description:
          "This permission can edit Docker Swarm Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadProxmoxClusterLabelRule,
        title: "Read Proxmox Cluster Label Rule",
        description:
          "This permission can read Proxmox Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadXcpNgPoolLabelRule,
        title: "Read XCP-ng Pool Label Rule",
        description:
          "This permission can read XCP-ng Pool Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadOpenStackCloudLabelRule,
        title: "Read OpenStack Cloud Label Rule",
        description:
          "This permission can read OpenStack Cloud Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDockerSwarmClusterLabelRule,
        title: "Read Docker Swarm Cluster Label Rule",
        description:
          "This permission can read Docker Swarm Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // IoT Fleet Label Rule Permissions
      {
        permission: Permission.CreateIoTFleetLabelRule,
        title: "Create IoT Fleet Label Rule",
        description:
          "This permission can create IoT Fleet Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteIoTFleetLabelRule,
        title: "Delete IoT Fleet Label Rule",
        description:
          "This permission can delete IoT Fleet Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditIoTFleetLabelRule,
        title: "Edit IoT Fleet Label Rule",
        description:
          "This permission can edit IoT Fleet Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadIoTFleetLabelRule,
        title: "Read IoT Fleet Label Rule",
        description:
          "This permission can read IoT Fleet Label Rules of this project.",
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
        description:
          "This permission can create Ceph Cluster Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephClusterOwnerRule,
        title: "Delete Ceph Cluster Owner Rule",
        description:
          "This permission can delete Ceph Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephClusterOwnerRule,
        title: "Edit Ceph Cluster Owner Rule",
        description:
          "This permission can edit Ceph Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterOwnerRule,
        title: "Read Ceph Cluster Owner Rule",
        description:
          "This permission can read Ceph Cluster Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayOwnerRule,
        title: "Create Storage Array Owner Rule",
        description:
          "This permission can create Storage Array Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArrayOwnerRule,
        title: "Delete Storage Array Owner Rule",
        description:
          "This permission can delete Storage Array Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArrayOwnerRule,
        title: "Edit Storage Array Owner Rule",
        description:
          "This permission can edit Storage Array Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayOwnerRule,
        title: "Read Storage Array Owner Rule",
        description:
          "This permission can read Storage Array Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // vCenter (VMware) Owner Rule Permissions
      {
        permission: Permission.CreateVMwareVCenterOwnerRule,
        title: "Create vCenter Owner Rule",
        description:
          "This permission can create vCenter Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenterOwnerRule,
        title: "Delete vCenter Owner Rule",
        description:
          "This permission can delete vCenter Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenterOwnerRule,
        title: "Edit vCenter Owner Rule",
        description:
          "This permission can edit vCenter Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterOwnerRule,
        title: "Read vCenter Owner Rule",
        description:
          "This permission can read vCenter Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Database Owner Rule Permissions
      {
        permission: Permission.CreateDatabaseServerOwnerRule,
        title: "Create Database Owner Rule",
        description:
          "This permission can create Database Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServerOwnerRule,
        title: "Delete Database Owner Rule",
        description:
          "This permission can delete Database Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServerOwnerRule,
        title: "Edit Database Owner Rule",
        description:
          "This permission can edit Database Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerOwnerRule,
        title: "Read Database Owner Rule",
        description:
          "This permission can read Database Owner Rules of this project.",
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
        description:
          "This permission can create Ceph Cluster Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteCephClusterLabelRule,
        title: "Delete Ceph Cluster Label Rule",
        description:
          "This permission can delete Ceph Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditCephClusterLabelRule,
        title: "Edit Ceph Cluster Label Rule",
        description:
          "This permission can edit Ceph Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadCephClusterLabelRule,
        title: "Read Ceph Cluster Label Rule",
        description:
          "This permission can read Ceph Cluster Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.CreateStorageArrayLabelRule,
        title: "Create Storage Array Label Rule",
        description:
          "This permission can create Storage Array Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteStorageArrayLabelRule,
        title: "Delete Storage Array Label Rule",
        description:
          "This permission can delete Storage Array Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditStorageArrayLabelRule,
        title: "Edit Storage Array Label Rule",
        description:
          "This permission can edit Storage Array Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadStorageArrayLabelRule,
        title: "Read Storage Array Label Rule",
        description:
          "This permission can read Storage Array Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // vCenter (VMware) Label Rule Permissions
      {
        permission: Permission.CreateVMwareVCenterLabelRule,
        title: "Create vCenter Label Rule",
        description:
          "This permission can create vCenter Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteVMwareVCenterLabelRule,
        title: "Delete vCenter Label Rule",
        description:
          "This permission can delete vCenter Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditVMwareVCenterLabelRule,
        title: "Edit vCenter Label Rule",
        description:
          "This permission can edit vCenter Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadVMwareVCenterLabelRule,
        title: "Read vCenter Label Rule",
        description:
          "This permission can read vCenter Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Database Label Rule Permissions
      {
        permission: Permission.CreateDatabaseServerLabelRule,
        title: "Create Database Label Rule",
        description:
          "This permission can create Database Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteDatabaseServerLabelRule,
        title: "Delete Database Label Rule",
        description:
          "This permission can delete Database Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditDatabaseServerLabelRule,
        title: "Edit Database Label Rule",
        description:
          "This permission can edit Database Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadDatabaseServerLabelRule,
        title: "Read Database Label Rule",
        description:
          "This permission can read Database Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue (MessageQueue) Permissions
      {
        permission: Permission.CreateMessageQueue,
        title: "Create Queue",
        description: "This permission can create queues in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueue,
        title: "Delete Queue",
        description: "This permission can delete queues of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueue,
        title: "Edit Queue",
        description: "This permission can edit queues of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueue,
        title: "Read Queue",
        description: "This permission can read queues of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue Team Owner Permissions
      {
        permission: Permission.CreateMessageQueueOwnerTeam,
        title: "Create Queue Team Owner",
        description:
          "This permission can create Queue Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueueOwnerTeam,
        title: "Delete Queue Team Owner",
        description:
          "This permission can delete Queue Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueueOwnerTeam,
        title: "Edit Queue Team Owner",
        description:
          "This permission can edit Queue Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueueOwnerTeam,
        title: "Read Queue Team Owner",
        description:
          "This permission can read Queue Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue User Owner Permissions
      {
        permission: Permission.CreateMessageQueueOwnerUser,
        title: "Create Queue User Owner",
        description:
          "This permission can create Queue User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueueOwnerUser,
        title: "Delete Queue User Owner",
        description:
          "This permission can delete Queue User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueueOwnerUser,
        title: "Edit Queue User Owner",
        description:
          "This permission can edit Queue User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueueOwnerUser,
        title: "Read Queue User Owner",
        description:
          "This permission can read Queue User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue Label Rule Permissions
      {
        permission: Permission.CreateMessageQueueLabelRule,
        title: "Create Queue Label Rule",
        description:
          "This permission can create Queue Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueueLabelRule,
        title: "Delete Queue Label Rule",
        description:
          "This permission can delete Queue Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueueLabelRule,
        title: "Edit Queue Label Rule",
        description:
          "This permission can edit Queue Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueueLabelRule,
        title: "Read Queue Label Rule",
        description:
          "This permission can read Queue Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Queue Owner Rule Permissions
      {
        permission: Permission.CreateMessageQueueOwnerRule,
        title: "Create Queue Owner Rule",
        description:
          "This permission can create Queue Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.DeleteMessageQueueOwnerRule,
        title: "Delete Queue Owner Rule",
        description:
          "This permission can delete Queue Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.EditMessageQueueOwnerRule,
        title: "Edit Queue Owner Rule",
        description:
          "This permission can edit Queue Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },
      {
        permission: Permission.ReadMessageQueueOwnerRule,
        title: "Read Queue Owner Rule",
        description:
          "This permission can read Queue Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Telemetry,
      },

      // Runbook Owner Rule Permissions
      {
        permission: Permission.CreateRunbookOwnerRule,
        title: "Create Runbook Owner Rule",
        description:
          "This permission can create Runbook Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookOwnerRule,
        title: "Delete Runbook Owner Rule",
        description:
          "This permission can delete Runbook Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookOwnerRule,
        title: "Edit Runbook Owner Rule",
        description:
          "This permission can edit Runbook Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookOwnerRule,
        title: "Read Runbook Owner Rule",
        description:
          "This permission can read Runbook Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      // Runbook Label Rule Permissions
      {
        permission: Permission.CreateRunbookLabelRule,
        title: "Create Runbook Label Rule",
        description:
          "This permission can create Runbook Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.DeleteRunbookLabelRule,
        title: "Delete Runbook Label Rule",
        description:
          "This permission can delete Runbook Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.EditRunbookLabelRule,
        title: "Edit Runbook Label Rule",
        description:
          "This permission can edit Runbook Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },
      {
        permission: Permission.ReadRunbookLabelRule,
        title: "Read Runbook Label Rule",
        description:
          "This permission can read Runbook Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Runbook,
      },

      {
        permission: Permission.CreateMonitorGroupOwnerTeam,
        title: "Create Monitor Group Team Owner",
        description:
          "This permission can create Monitor Group Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorGroupOwnerTeam,
        title: "Delete Monitor Group Team Owner",
        description:
          "This permission can delete Monitor Group Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorGroupOwnerTeam,
        title: "Edit Monitor Group Team Owner",
        description:
          "This permission can edit Monitor Group Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorGroupOwnerTeam,
        title: "Read Monitor Group Team Owner",
        description:
          "This permission can read Monitor Group Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyOwnerUser,
        title: "Create On-Call Policy User Owner",
        description:
          "This permission can create On-Call Policy User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyOwnerUser,
        title: "Delete On-Call Policy User Owner",
        description:
          "This permission can delete On-Call Policy User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyOwnerUser,
        title: "Edit On-Call Policy User Owner",
        description:
          "This permission can edit On-Call Policy User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyOwnerUser,
        title: "Read On-Call Policy User Owner",
        description:
          "This permission can read On-Call Policy User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyOwnerTeam,
        title: "Create On-Call Policy Team Owner",
        description:
          "This permission can create On-Call Policy Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyOwnerTeam,
        title: "Delete On-Call Policy Team Owner",
        description:
          "This permission can delete On-Call Policy Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyOwnerTeam,
        title: "Edit On-Call Policy Team Owner",
        description:
          "This permission can edit On-Call Policy Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyOwnerTeam,
        title: "Read On-Call Policy Team Owner",
        description:
          "This permission can read On-Call Policy Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyScheduleOwnerUser,
        title: "Create On-Call Schedule User Owner",
        description:
          "This permission can create On-Call Schedule User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleOwnerUser,
        title: "Delete On-Call Schedule User Owner",
        description:
          "This permission can delete On-Call Schedule User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleOwnerUser,
        title: "Edit On-Call Schedule User Owner",
        description:
          "This permission can edit On-Call Schedule User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleOwnerUser,
        title: "Read On-Call Schedule User Owner",
        description:
          "This permission can read On-Call Schedule User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateOnCallDutyPolicyScheduleOwnerTeam,
        title: "Create On-Call Schedule Team Owner",
        description:
          "This permission can create On-Call Schedule Team Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.DeleteOnCallDutyPolicyScheduleOwnerTeam,
        title: "Delete On-Call Schedule Team Owner",
        description:
          "This permission can delete On-Call Schedule Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.EditOnCallDutyPolicyScheduleOwnerTeam,
        title: "Edit On-Call Schedule Team Owner",
        description:
          "This permission can edit On-Call Schedule Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },
      {
        permission: Permission.ReadOnCallDutyPolicyScheduleOwnerTeam,
        title: "Read On-Call Schedule Team Owner",
        description:
          "This permission can read On-Call Schedule Team Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.OnCallDutyPolicy,
      },

      {
        permission: Permission.CreateMonitorGroupOwnerUser,
        title: "Create Monitor Group User Owner",
        description:
          "This permission can create Monitor Group User Owner this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.DeleteMonitorGroupOwnerUser,
        title: "Delete Monitor Group User Owner",
        description:
          "This permission can delete Monitor Group User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.EditMonitorGroupOwnerUser,
        title: "Edit Monitor Group User Owner",
        description:
          "This permission can edit Monitor Group User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },
      {
        permission: Permission.ReadMonitorGroupOwnerUser,
        title: "Read Monitor Group User Owner",
        description:
          "This permission can read Monitor Group User Owner of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Monitor,
      },

      {
        permission: Permission.CreateProjectIncident,
        title: "Create Incident",
        description: "This permission can create incident this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteProjectIncident,
        title: "Delete Incident",
        description: "This permission can delete incident of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditProjectIncident,
        title: "Edit Incident",
        description: "This permission can edit incident of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadProjectIncident,
        title: "Read Incident",
        description: "This permission can read incident of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      {
        permission: Permission.CreateAlert,
        title: "Create Alert",
        description: "This permission can create alerts for this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlert,
        title: "Delete Alert",
        description: "This permission can delete alerts of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlert,
        title: "Edit Alert",
        description: "This permission can edit alerts of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlert,
        title: "Read Alert",
        description: "This permission can read alerts of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      {
        permission: Permission.CreateScheduledMaintenanceTemplate,
        title: "Create Scheduled Maintenance Template",
        description:
          "This permission can create scheduled maintenance template in the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceTemplate,
        title: "Delete Scheduled Maintenance Template",
        description:
          "This permission can delete scheduled maintenance template in the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceTemplate,
        title: "Edit Scheduled Maintenance Template",
        description:
          "This permission can edit scheduled maintenance template in the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceTemplate,
        title: "Read Scheduled Maintenance Template",
        description:
          "This permission can read scheduled maintenance template in the project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateStatusPageSubscriber,
        title: "Create Status Page Subscriber",
        description:
          "This permission can create subscriber on status page this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPageSubscriber,
        title: "Delete Status Page Subscriber",
        description:
          "This permission can delete subscriber on status page of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPageSubscriber,
        title: "Edit Status Page Subscriber",
        description:
          "This permission can edit subscriber on status page of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPageSubscriber,
        title: "Read Status Page Subscriber",
        description:
          "This permission can read subscriber on status page of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      {
        permission: Permission.CreateStatusPagePrivateUser,
        title: "Create Status Page Private User",
        description:
          "This permission can create private user on status page this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.DeleteStatusPagePrivateUser,
        title: "Delete Status Page PrivateUser",
        description:
          "This permission can delete private user on status page of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.EditStatusPagePrivateUser,
        title: "Edit Status Page PrivateUser",
        description:
          "This permission can edit private user on status page of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },
      {
        permission: Permission.ReadStatusPagePrivateUser,
        title: "Read Status Page Private User",
        description:
          "This permission can read private user on status page of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.StatusPage,
      },

      // Scheduled Maintenance Permissions.

      {
        permission: Permission.CreateScheduledMaintenanceState,
        title: "Create Scheduled Maintenance State",
        description:
          "This permission can create Scheduled Maintenance states this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceState,
        title: "Delete Scheduled Maintenance State",
        description:
          "This permission can delete Scheduled Maintenance states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceState,
        title: "Edit Scheduled Maintenance State",
        description:
          "This permission can edit Scheduled Maintenance states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceState,
        title: "Read Scheduled Maintenance State",
        description:
          "This permission can read Scheduled Maintenance states of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateProjectScheduledMaintenance,
        title: "Create Scheduled Maintenance",
        description:
          "This permission can create Scheduled Maintenance this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteProjectScheduledMaintenance,
        title: "Delete Scheduled Maintenance",
        description:
          "This permission can delete Scheduled Maintenance of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditProjectScheduledMaintenance,
        title: "Edit Scheduled Maintenance",
        description:
          "This permission can edit Scheduled Maintenance of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadProjectScheduledMaintenance,
        title: "Read Scheduled Maintenance",
        description:
          "This permission can read Scheduled Maintenance of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceStateTimeline,
        title: "Create Scheduled Maintenance State Timeline",
        description:
          "This permission can create the state history of a maintenance event in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceStateTimeline,
        title: "Delete Scheduled Maintenance State Timeline",
        description:
          "This permission can delete the state history of a maintenance event in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceStateTimeline,
        title: "Edit Scheduled Maintenance State Timeline",
        description:
          "This permission can edit the state history of a maintenance event in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceStateTimeline,
        title: "Read Scheduled Maintenance State Timeline",
        description:
          "This permission can read the state history of a maintenance event in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenanceInternalNote,
        title: "Create Scheduled Maintenance Internal Note",
        description:
          "This permission can create Scheduled Maintenance Internal Note this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceInternalNote,
        title: "Delete Scheduled Maintenance Internal Note",
        description:
          "This permission can delete Scheduled Maintenance Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceInternalNote,
        title: "Edit Scheduled Maintenance Internal Note",
        description:
          "This permission can edit Scheduled Maintenance Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceInternalNote,
        title: "Read Scheduled Maintenance Internal Note",
        description:
          "This permission can read Scheduled Maintenance Internal Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      {
        permission: Permission.CreateScheduledMaintenancePublicNote,
        title: "Create Scheduled Maintenance Status Page Note",
        description:
          "This permission can create Scheduled Maintenance Status Page Note this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenancePublicNote,
        title: "Delete Scheduled Maintenance Status Page Note",
        description:
          "This permission can delete Scheduled Maintenance Status Page Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenancePublicNote,
        title: "Edit Scheduled Maintenance Status Page Note",
        description:
          "This permission can edit Scheduled Maintenance Status Page Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenancePublicNote,
        title: "Read Scheduled Maintenance Status Page Note",
        description:
          "This permission can read Scheduled Maintenance Status Page Note of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Scheduled Maintenance Owner Rule Permissions
      {
        permission: Permission.CreateScheduledMaintenanceOwnerRule,
        title: "Create Scheduled Maintenance Owner Rule",
        description:
          "This permission can create Scheduled Maintenance Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceOwnerRule,
        title: "Delete Scheduled Maintenance Owner Rule",
        description:
          "This permission can delete Scheduled Maintenance Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceOwnerRule,
        title: "Edit Scheduled Maintenance Owner Rule",
        description:
          "This permission can edit Scheduled Maintenance Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceOwnerRule,
        title: "Read Scheduled Maintenance Owner Rule",
        description:
          "This permission can read Scheduled Maintenance Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Scheduled Maintenance Label Rule Permissions
      {
        permission: Permission.CreateScheduledMaintenanceLabelRule,
        title: "Create Scheduled Maintenance Label Rule",
        description:
          "This permission can create Scheduled Maintenance Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceLabelRule,
        title: "Delete Scheduled Maintenance Label Rule",
        description:
          "This permission can delete Scheduled Maintenance Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceLabelRule,
        title: "Edit Scheduled Maintenance Label Rule",
        description:
          "This permission can edit Scheduled Maintenance Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceLabelRule,
        title: "Read Scheduled Maintenance Label Rule",
        description:
          "This permission can read Scheduled Maintenance Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Scheduled Maintenance Reminder Rule Permissions
      {
        permission: Permission.CreateScheduledMaintenanceReminderRule,
        title: "Create Scheduled Maintenance Reminder Rule",
        description:
          "This permission can create Scheduled Maintenance Reminder Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceReminderRule,
        title: "Delete Scheduled Maintenance Reminder Rule",
        description:
          "This permission can delete Scheduled Maintenance Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceReminderRule,
        title: "Edit Scheduled Maintenance Reminder Rule",
        description:
          "This permission can edit Scheduled Maintenance Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceReminderRule,
        title: "Read Scheduled Maintenance Reminder Rule",
        description:
          "This permission can read Scheduled Maintenance Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Alert Episode Permissions
      {
        permission: Permission.CreateAlertEpisode,
        title: "Create Alert Episode",
        description:
          "This permission can create Alert Episodes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisode,
        title: "Delete Alert Episode",
        description:
          "This permission can delete Alert Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisode,
        title: "Edit Alert Episode",
        description: "This permission can edit Alert Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisode,
        title: "Read Alert Episode",
        description: "This permission can read Alert Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Member Permissions
      {
        permission: Permission.CreateAlertEpisodeMember,
        title: "Create Alert Episode Member",
        description:
          "This permission can add alerts to Alert Episodes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeMember,
        title: "Delete Alert Episode Member",
        description:
          "This permission can remove alerts from Alert Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeMember,
        title: "Edit Alert Episode Member",
        description:
          "This permission can edit Alert Episode Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeMember,
        title: "Read Alert Episode Member",
        description:
          "This permission can read Alert Episode Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Grouping Rule Permissions
      {
        permission: Permission.CreateAlertGroupingRule,
        title: "Create Alert Grouping Rule",
        description:
          "This permission can create Alert Grouping Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertGroupingRule,
        title: "Delete Alert Grouping Rule",
        description:
          "This permission can delete Alert Grouping Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertGroupingRule,
        title: "Edit Alert Grouping Rule",
        description:
          "This permission can edit Alert Grouping Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertGroupingRule,
        title: "Read Alert Grouping Rule",
        description:
          "This permission can read Alert Grouping Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Reminder Rule Permissions
      {
        permission: Permission.CreateAlertReminderRule,
        title: "Create Alert Reminder Rule",
        description:
          "This permission can create Alert Reminder Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertReminderRule,
        title: "Delete Alert Reminder Rule",
        description:
          "This permission can delete Alert Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertReminderRule,
        title: "Edit Alert Reminder Rule",
        description:
          "This permission can edit Alert Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertReminderRule,
        title: "Read Alert Reminder Rule",
        description:
          "This permission can read Alert Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert On-Call Rule Permissions
      {
        permission: Permission.CreateAlertOnCallRule,
        title: "Create Alert On-Call Rule",
        description:
          "This permission can create Alert On-Call Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOnCallRule,
        title: "Delete Alert On-Call Rule",
        description:
          "This permission can delete Alert On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOnCallRule,
        title: "Edit Alert On-Call Rule",
        description:
          "This permission can edit Alert On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOnCallRule,
        title: "Read Alert On-Call Rule",
        description:
          "This permission can read Alert On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.CreateAlertOnCallRuleOwningTeam,
        title: "Create Alert On-Call Rule Owning Team",
        description:
          "This permission can make teams owners of Alert On-Call Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOnCallRuleOwningTeam,
        title: "Delete Alert On-Call Rule Owning Team",
        description:
          "This permission can remove owning teams from Alert On-Call Rules of this project. A rule with no owning teams can be changed by everyone who may change Alert On-Call Rules.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOnCallRuleOwningTeam,
        title: "Edit Alert On-Call Rule Owning Team",
        description:
          "This permission can edit the owning teams of Alert On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOnCallRuleOwningTeam,
        title: "Read Alert On-Call Rule Owning Team",
        description:
          "This permission can read which teams own Alert On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Incident Rule Permissions
      {
        permission: Permission.CreateAlertIncidentRule,
        title: "Create Alert Incident Rule",
        description:
          "This permission can create Alert Incident Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertIncidentRule,
        title: "Delete Alert Incident Rule",
        description:
          "This permission can delete Alert Incident Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertIncidentRule,
        title: "Edit Alert Incident Rule",
        description:
          "This permission can edit Alert Incident Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertIncidentRule,
        title: "Read Alert Incident Rule",
        description:
          "This permission can read Alert Incident Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Owner Rule Permissions
      {
        permission: Permission.CreateAlertOwnerRule,
        title: "Create Alert Owner Rule",
        description:
          "This permission can create Alert Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertOwnerRule,
        title: "Delete Alert Owner Rule",
        description:
          "This permission can delete Alert Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertOwnerRule,
        title: "Edit Alert Owner Rule",
        description:
          "This permission can edit Alert Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertOwnerRule,
        title: "Read Alert Owner Rule",
        description:
          "This permission can read Alert Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Privacy Rule Permissions
      {
        permission: Permission.CreateAlertPrivacyRule,
        title: "Create Alert Privacy Rule",
        description:
          "This permission can create Alert Privacy Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertPrivacyRule,
        title: "Delete Alert Privacy Rule",
        description:
          "This permission can delete Alert Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertPrivacyRule,
        title: "Edit Alert Privacy Rule",
        description:
          "This permission can edit Alert Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertPrivacyRule,
        title: "Read Alert Privacy Rule",
        description:
          "This permission can read Alert Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode On-Call Rule Permissions
      {
        permission: Permission.CreateAlertEpisodeOnCallRule,
        title: "Create Alert Episode On-Call Rule",
        description:
          "This permission can create Alert Episode On-Call Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOnCallRule,
        title: "Delete Alert Episode On-Call Rule",
        description:
          "This permission can delete Alert Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOnCallRule,
        title: "Edit Alert Episode On-Call Rule",
        description:
          "This permission can edit Alert Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOnCallRule,
        title: "Read Alert Episode On-Call Rule",
        description:
          "This permission can read Alert Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.CreateAlertEpisodeOnCallRuleOwningTeam,
        title: "Create Alert Episode On-Call Rule Owning Team",
        description:
          "This permission can make teams owners of Alert Episode On-Call Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOnCallRuleOwningTeam,
        title: "Delete Alert Episode On-Call Rule Owning Team",
        description:
          "This permission can remove owning teams from Alert Episode On-Call Rules of this project. A rule with no owning teams can be changed by everyone who may change Alert Episode On-Call Rules.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOnCallRuleOwningTeam,
        title: "Edit Alert Episode On-Call Rule Owning Team",
        description:
          "This permission can edit the owning teams of Alert Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOnCallRuleOwningTeam,
        title: "Read Alert Episode On-Call Rule Owning Team",
        description:
          "This permission can read which teams own Alert Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Owner Rule Permissions
      {
        permission: Permission.CreateAlertEpisodeOwnerRule,
        title: "Create Alert Episode Owner Rule",
        description:
          "This permission can create Alert Episode Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOwnerRule,
        title: "Delete Alert Episode Owner Rule",
        description:
          "This permission can delete Alert Episode Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOwnerRule,
        title: "Edit Alert Episode Owner Rule",
        description:
          "This permission can edit Alert Episode Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOwnerRule,
        title: "Read Alert Episode Owner Rule",
        description:
          "This permission can read Alert Episode Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Privacy Rule Permissions
      {
        permission: Permission.CreateAlertEpisodePrivacyRule,
        title: "Create Alert Episode Privacy Rule",
        description:
          "This permission can create Alert Episode Privacy Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodePrivacyRule,
        title: "Delete Alert Episode Privacy Rule",
        description:
          "This permission can delete Alert Episode Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodePrivacyRule,
        title: "Edit Alert Episode Privacy Rule",
        description:
          "This permission can edit Alert Episode Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodePrivacyRule,
        title: "Read Alert Episode Privacy Rule",
        description:
          "This permission can read Alert Episode Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Label Rule Permissions
      {
        permission: Permission.CreateAlertLabelRule,
        title: "Create Alert Label Rule",
        description:
          "This permission can create Alert Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertLabelRule,
        title: "Delete Alert Label Rule",
        description:
          "This permission can delete Alert Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertLabelRule,
        title: "Edit Alert Label Rule",
        description:
          "This permission can edit Alert Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertLabelRule,
        title: "Read Alert Label Rule",
        description:
          "This permission can read Alert Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Label Rule Permissions
      {
        permission: Permission.CreateAlertEpisodeLabelRule,
        title: "Create Alert Episode Label Rule",
        description:
          "This permission can create Alert Episode Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeLabelRule,
        title: "Delete Alert Episode Label Rule",
        description:
          "This permission can delete Alert Episode Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeLabelRule,
        title: "Edit Alert Episode Label Rule",
        description:
          "This permission can edit Alert Episode Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeLabelRule,
        title: "Read Alert Episode Label Rule",
        description:
          "This permission can read Alert Episode Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode State Timeline Permissions
      {
        permission: Permission.CreateAlertEpisodeStateTimeline,
        title: "Create Alert Episode State Timeline",
        description:
          "This permission can create Alert Episode state history in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeStateTimeline,
        title: "Delete Alert Episode State Timeline",
        description:
          "This permission can delete Alert Episode state history of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeStateTimeline,
        title: "Edit Alert Episode State Timeline",
        description:
          "This permission can edit Alert Episode state history of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeStateTimeline,
        title: "Read Alert Episode State Timeline",
        description:
          "This permission can read Alert Episode state history of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Owner User Permissions
      {
        permission: Permission.CreateAlertEpisodeOwnerUser,
        title: "Create Alert Episode User Owner",
        description:
          "This permission can add user owners to Alert Episodes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOwnerUser,
        title: "Delete Alert Episode User Owner",
        description:
          "This permission can remove user owners from Alert Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOwnerUser,
        title: "Edit Alert Episode User Owner",
        description:
          "This permission can edit Alert Episode user owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOwnerUser,
        title: "Read Alert Episode User Owner",
        description:
          "This permission can read Alert Episode user owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Owner Team Permissions
      {
        permission: Permission.CreateAlertEpisodeOwnerTeam,
        title: "Create Alert Episode Team Owner",
        description:
          "This permission can add team owners to Alert Episodes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeOwnerTeam,
        title: "Delete Alert Episode Team Owner",
        description:
          "This permission can remove team owners from Alert Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeOwnerTeam,
        title: "Edit Alert Episode Team Owner",
        description:
          "This permission can edit Alert Episode team owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeOwnerTeam,
        title: "Read Alert Episode Team Owner",
        description:
          "This permission can read Alert Episode team owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Internal Note Permissions
      {
        permission: Permission.CreateAlertEpisodeInternalNote,
        title: "Create Alert Episode Internal Note",
        description:
          "This permission can create Alert Episode internal notes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertEpisodeInternalNote,
        title: "Delete Alert Episode Internal Note",
        description:
          "This permission can delete Alert Episode internal notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertEpisodeInternalNote,
        title: "Edit Alert Episode Internal Note",
        description:
          "This permission can edit Alert Episode internal notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeInternalNote,
        title: "Read Alert Episode Internal Note",
        description:
          "This permission can read Alert Episode internal notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Episode Feed Permissions
      {
        permission: Permission.CreateAlertEpisodeFeed,
        title: "Create Alert Episode Feed",
        description:
          "This permission can create Alert Episode feed items in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditAlertEpisodeFeed,
        title: "Edit Alert Episode Feed",
        description:
          "Grants nothing: the feed of an alert episode only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertEpisodeFeed,
        title: "Read Alert Episode Feed",
        description:
          "This permission can read Alert Episode feed items of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Incident Episode Permissions
      {
        permission: Permission.CreateIncidentEpisode,
        title: "Create Incident Episode",
        description:
          "This permission can create Incident Episodes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisode,
        title: "Delete Incident Episode",
        description:
          "This permission can delete Incident Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisode,
        title: "Edit Incident Episode",
        description:
          "This permission can edit Incident Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisode,
        title: "Read Incident Episode",
        description:
          "This permission can read Incident Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Member Permissions
      {
        permission: Permission.CreateIncidentEpisodeMember,
        title: "Create Incident Episode Member",
        description:
          "This permission can add incidents to Incident Episodes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeMember,
        title: "Delete Incident Episode Member",
        description:
          "This permission can remove incidents from Incident Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeMember,
        title: "Edit Incident Episode Member",
        description:
          "This permission can edit Incident Episode Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeMember,
        title: "Read Incident Episode Member",
        description:
          "This permission can read Incident Episode Members of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Alert (alerts linked to an incident) Permissions
      {
        permission: Permission.CreateIncidentAlert,
        title: "Create Incident Alert",
        description:
          "This permission can link alerts to incidents in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentAlert,
        title: "Delete Incident Alert",
        description:
          "This permission can unlink alerts from incidents in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentAlert,
        title: "Edit Incident Alert",
        description:
          "This permission can edit the links between alerts and incidents in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentAlert,
        title: "Read Incident Alert",
        description:
          "This permission can read which alerts are linked to which incidents in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Form Permissions
      {
        permission: Permission.CreateForm,
        title: "Create Form",
        description:
          "This permission can create forms in this project. Anyone with a form's link can fill it in, and each submission creates an incident, an alert or a maintenance event. Setting up a form also takes permission to create the kind of record it creates.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteForm,
        title: "Delete Form",
        description: "This permission can delete forms in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditForm,
        title: "Edit Form",
        description:
          "This permission can edit forms in this project: their questions, what a submission creates, turning a form off, resetting its link and the form's own domains. Changing what a form creates, its questions, its templates or its On Submit settings also takes permission to create the kind of record it creates.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadForm,
        title: "Read Form",
        description:
          "This permission can read forms in this project, including their links.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form Submission Permissions
      {
        permission: Permission.DeleteFormSubmission,
        title: "Delete Form Submission",
        description:
          "This permission can delete form submissions in this project, and the answers, name and email they hold.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormSubmission,
        title: "Read Form Submission",
        description:
          "This permission can read the submissions made through forms in this project, including every answer and the submitter's name and email.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form Domain Permissions
      {
        permission: Permission.CreateFormDomain,
        title: "Create Form Domain",
        description:
          "This permission can add your own domains to forms in this project, such as report.acmeinc.com, so a form answers on them.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteFormDomain,
        title: "Delete Form Domain",
        description:
          "This permission can remove the domains of forms in this project. A removed domain stops showing its form.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditFormDomain,
        title: "Edit Form Domain",
        description:
          "This permission can check the domains of forms in this project, order and reissue their SSL certificates, and change the certificate a domain uses.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormDomain,
        title: "Read Form Domain",
        description:
          "This permission can read the domains of forms in this project, their DNS records and where each one is on its way to HTTPS.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form Private User permissions.
      {
        permission: Permission.CreateFormPrivateUser,
        title: "Create Form Private User",
        description:
          "This permission can invite private users to forms of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteFormPrivateUser,
        title: "Delete Form Private User",
        description:
          "This permission can remove private users from forms of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditFormPrivateUser,
        title: "Edit Form Private User",
        description:
          "This permission can edit private users of forms of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormPrivateUser,
        title: "Read Form Private User",
        description:
          "This permission can read private users of forms of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form SSO (SAML) permissions.
      {
        permission: Permission.CreateFormSSO,
        title: "Create Form SSO",
        description: "This permission can create Form SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteFormSSO,
        title: "Delete Form SSO",
        description: "This permission can delete Form SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditFormSSO,
        title: "Edit Form SSO",
        description: "This permission can edit Form SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormSSO,
        title: "Read Form SSO",
        description: "This permission can read Form SSO in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Form OIDC permissions.
      {
        permission: Permission.CreateFormOIDC,
        title: "Create Form OIDC",
        description: "This permission can create Form OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.DeleteFormOIDC,
        title: "Delete Form OIDC",
        description: "This permission can delete Form OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.EditFormOIDC,
        title: "Edit Form OIDC",
        description: "This permission can edit Form OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },
      {
        permission: Permission.ReadFormOIDC,
        title: "Read Form OIDC",
        description: "This permission can read Form OIDC in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Form,
      },

      // Incident Episode State Timeline Permissions
      {
        permission: Permission.CreateIncidentEpisodeStateTimeline,
        title: "Create Incident Episode State Timeline",
        description:
          "This permission can create Incident Episode state history in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeStateTimeline,
        title: "Delete Incident Episode State Timeline",
        description:
          "This permission can delete Incident Episode state history of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeStateTimeline,
        title: "Edit Incident Episode State Timeline",
        description:
          "This permission can edit Incident Episode state history of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeStateTimeline,
        title: "Read Incident Episode State Timeline",
        description:
          "This permission can read Incident Episode state history of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Owner User Permissions
      {
        permission: Permission.CreateIncidentEpisodeOwnerUser,
        title: "Create Incident Episode User Owner",
        description:
          "This permission can add user owners to Incident Episodes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOwnerUser,
        title: "Delete Incident Episode User Owner",
        description:
          "This permission can remove user owners from Incident Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOwnerUser,
        title: "Edit Incident Episode User Owner",
        description:
          "This permission can edit Incident Episode user owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOwnerUser,
        title: "Read Incident Episode User Owner",
        description:
          "This permission can read Incident Episode user owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Owner Team Permissions
      {
        permission: Permission.CreateIncidentEpisodeOwnerTeam,
        title: "Create Incident Episode Team Owner",
        description:
          "This permission can add team owners to Incident Episodes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOwnerTeam,
        title: "Delete Incident Episode Team Owner",
        description:
          "This permission can remove team owners from Incident Episodes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOwnerTeam,
        title: "Edit Incident Episode Team Owner",
        description:
          "This permission can edit Incident Episode team owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOwnerTeam,
        title: "Read Incident Episode Team Owner",
        description:
          "This permission can read Incident Episode team owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Internal Note Permissions
      {
        permission: Permission.CreateIncidentEpisodeInternalNote,
        title: "Create Incident Episode Internal Note",
        description:
          "This permission can create Incident Episode internal notes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeInternalNote,
        title: "Delete Incident Episode Internal Note",
        description:
          "This permission can delete Incident Episode internal notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeInternalNote,
        title: "Edit Incident Episode Internal Note",
        description:
          "This permission can edit Incident Episode internal notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeInternalNote,
        title: "Read Incident Episode Internal Note",
        description:
          "This permission can read Incident Episode internal notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Feed Permissions
      {
        permission: Permission.CreateIncidentEpisodeFeed,
        title: "Create Incident Episode Feed",
        description:
          "This permission can create Incident Episode feed items in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditIncidentEpisodeFeed,
        title: "Edit Incident Episode Feed",
        description:
          "Grants nothing: the feed of an incident episode only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeFeed,
        title: "Read Incident Episode Feed",
        description:
          "This permission can read Incident Episode feed items of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Public Note Permissions
      {
        permission: Permission.CreateIncidentEpisodePublicNote,
        title: "Create Incident Episode Public Note",
        description:
          "This permission can create Incident Episode public notes in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodePublicNote,
        title: "Delete Incident Episode Public Note",
        description:
          "This permission can delete Incident Episode public notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodePublicNote,
        title: "Edit Incident Episode Public Note",
        description:
          "This permission can edit Incident Episode public notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodePublicNote,
        title: "Read Incident Episode Public Note",
        description:
          "This permission can read Incident Episode public notes of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Grouping Rule Permissions
      {
        permission: Permission.CreateIncidentGroupingRule,
        title: "Create Incident Grouping Rule",
        description:
          "This permission can create Incident Grouping Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentGroupingRule,
        title: "Delete Incident Grouping Rule",
        description:
          "This permission can delete Incident Grouping Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentGroupingRule,
        title: "Edit Incident Grouping Rule",
        description:
          "This permission can edit Incident Grouping Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentGroupingRule,
        title: "Read Incident Grouping Rule",
        description:
          "This permission can read Incident Grouping Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident On-Call Rule Permissions
      {
        permission: Permission.CreateIncidentOnCallRule,
        title: "Create Incident On-Call Rule",
        description:
          "This permission can create Incident On-Call Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOnCallRule,
        title: "Delete Incident On-Call Rule",
        description:
          "This permission can delete Incident On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOnCallRule,
        title: "Edit Incident On-Call Rule",
        description:
          "This permission can edit Incident On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOnCallRule,
        title: "Read Incident On-Call Rule",
        description:
          "This permission can read Incident On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.CreateIncidentOnCallRuleOwningTeam,
        title: "Create Incident On-Call Rule Owning Team",
        description:
          "This permission can make teams owners of Incident On-Call Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOnCallRuleOwningTeam,
        title: "Delete Incident On-Call Rule Owning Team",
        description:
          "This permission can remove owning teams from Incident On-Call Rules of this project. A rule with no owning teams can be changed by everyone who may change Incident On-Call Rules.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOnCallRuleOwningTeam,
        title: "Edit Incident On-Call Rule Owning Team",
        description:
          "This permission can edit the owning teams of Incident On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOnCallRuleOwningTeam,
        title: "Read Incident On-Call Rule Owning Team",
        description:
          "This permission can read which teams own Incident On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Owner Rule Permissions
      {
        permission: Permission.CreateIncidentOwnerRule,
        title: "Create Incident Owner Rule",
        description:
          "This permission can create Incident Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOwnerRule,
        title: "Delete Incident Owner Rule",
        description:
          "This permission can delete Incident Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOwnerRule,
        title: "Edit Incident Owner Rule",
        description:
          "This permission can edit Incident Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOwnerRule,
        title: "Read Incident Owner Rule",
        description:
          "This permission can read Incident Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.CreateIncidentOwnerRuleOwningTeam,
        title: "Create Incident Owner Rule Owning Team",
        description:
          "This permission can make teams owners of Incident Owner Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentOwnerRuleOwningTeam,
        title: "Delete Incident Owner Rule Owning Team",
        description:
          "This permission can remove owning teams from Incident Owner Rules of this project. A rule with no owning teams can be changed by everyone who may change Incident Owner Rules.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentOwnerRuleOwningTeam,
        title: "Edit Incident Owner Rule Owning Team",
        description:
          "This permission can edit the owning teams of Incident Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentOwnerRuleOwningTeam,
        title: "Read Incident Owner Rule Owning Team",
        description:
          "This permission can read which teams own Incident Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Privacy Rule Permissions
      {
        permission: Permission.CreateIncidentPrivacyRule,
        title: "Create Incident Privacy Rule",
        description:
          "This permission can create Incident Privacy Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentPrivacyRule,
        title: "Delete Incident Privacy Rule",
        description:
          "This permission can delete Incident Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentPrivacyRule,
        title: "Edit Incident Privacy Rule",
        description:
          "This permission can edit Incident Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentPrivacyRule,
        title: "Read Incident Privacy Rule",
        description:
          "This permission can read Incident Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode On-Call Rule Permissions
      {
        permission: Permission.CreateIncidentEpisodeOnCallRule,
        title: "Create Incident Episode On-Call Rule",
        description:
          "This permission can create Incident Episode On-Call Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOnCallRule,
        title: "Delete Incident Episode On-Call Rule",
        description:
          "This permission can delete Incident Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOnCallRule,
        title: "Edit Incident Episode On-Call Rule",
        description:
          "This permission can edit Incident Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOnCallRule,
        title: "Read Incident Episode On-Call Rule",
        description:
          "This permission can read Incident Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.CreateIncidentEpisodeOnCallRuleOwningTeam,
        title: "Create Incident Episode On-Call Rule Owning Team",
        description:
          "This permission can make teams owners of Incident Episode On-Call Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOnCallRuleOwningTeam,
        title: "Delete Incident Episode On-Call Rule Owning Team",
        description:
          "This permission can remove owning teams from Incident Episode On-Call Rules of this project. A rule with no owning teams can be changed by everyone who may change Incident Episode On-Call Rules.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOnCallRuleOwningTeam,
        title: "Edit Incident Episode On-Call Rule Owning Team",
        description:
          "This permission can edit the owning teams of Incident Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOnCallRuleOwningTeam,
        title: "Read Incident Episode On-Call Rule Owning Team",
        description:
          "This permission can read which teams own Incident Episode On-Call Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Owner Rule Permissions
      {
        permission: Permission.CreateIncidentEpisodeOwnerRule,
        title: "Create Incident Episode Owner Rule",
        description:
          "This permission can create Incident Episode Owner Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeOwnerRule,
        title: "Delete Incident Episode Owner Rule",
        description:
          "This permission can delete Incident Episode Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeOwnerRule,
        title: "Edit Incident Episode Owner Rule",
        description:
          "This permission can edit Incident Episode Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeOwnerRule,
        title: "Read Incident Episode Owner Rule",
        description:
          "This permission can read Incident Episode Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Privacy Rule Permissions
      {
        permission: Permission.CreateIncidentEpisodePrivacyRule,
        title: "Create Incident Episode Privacy Rule",
        description:
          "This permission can create Incident Episode Privacy Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodePrivacyRule,
        title: "Delete Incident Episode Privacy Rule",
        description:
          "This permission can delete Incident Episode Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodePrivacyRule,
        title: "Edit Incident Episode Privacy Rule",
        description:
          "This permission can edit Incident Episode Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodePrivacyRule,
        title: "Read Incident Episode Privacy Rule",
        description:
          "This permission can read Incident Episode Privacy Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Label Rule Permissions
      {
        permission: Permission.CreateIncidentLabelRule,
        title: "Create Incident Label Rule",
        description:
          "This permission can create Incident Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentLabelRule,
        title: "Delete Incident Label Rule",
        description:
          "This permission can delete Incident Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentLabelRule,
        title: "Edit Incident Label Rule",
        description:
          "This permission can edit Incident Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentLabelRule,
        title: "Read Incident Label Rule",
        description:
          "This permission can read Incident Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Episode Label Rule Permissions
      {
        permission: Permission.CreateIncidentEpisodeLabelRule,
        title: "Create Incident Episode Label Rule",
        description:
          "This permission can create Incident Episode Label Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentEpisodeLabelRule,
        title: "Delete Incident Episode Label Rule",
        description:
          "This permission can delete Incident Episode Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentEpisodeLabelRule,
        title: "Edit Incident Episode Label Rule",
        description:
          "This permission can edit Incident Episode Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentEpisodeLabelRule,
        title: "Read Incident Episode Label Rule",
        description:
          "This permission can read Incident Episode Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident SLA Rule Permissions
      {
        permission: Permission.CreateIncidentSlaRule,
        title: "Create Incident SLA Rule",
        description:
          "This permission can create Incident SLA Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentSlaRule,
        title: "Delete Incident SLA Rule",
        description:
          "This permission can delete Incident SLA Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentSlaRule,
        title: "Edit Incident SLA Rule",
        description:
          "This permission can edit Incident SLA Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentSlaRule,
        title: "Read Incident SLA Rule",
        description:
          "This permission can read Incident SLA Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Measurement Permissions
      {
        permission: Permission.CreateIncidentMeasurement,
        title: "Create Incident Measurement",
        description:
          "This permission can create Incident Measurements in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentMeasurement,
        title: "Delete Incident Measurement",
        description:
          "This permission can delete Incident Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentMeasurement,
        title: "Edit Incident Measurement",
        description:
          "This permission can edit Incident Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentMeasurement,
        title: "Read Incident Measurement",
        description:
          "This permission can read Incident Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident Measurement Value Permissions
      {
        permission: Permission.ReadIncidentMeasurementValue,
        title: "Read Incident Measurement Value",
        description:
          "This permission can read Incident Measurement Values of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Alert Measurement Permissions
      {
        permission: Permission.CreateAlertMeasurement,
        title: "Create Alert Measurement",
        description:
          "This permission can create Alert Measurements in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.DeleteAlertMeasurement,
        title: "Delete Alert Measurement",
        description:
          "This permission can delete Alert Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.EditAlertMeasurement,
        title: "Edit Alert Measurement",
        description:
          "This permission can edit Alert Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },
      {
        permission: Permission.ReadAlertMeasurement,
        title: "Read Alert Measurement",
        description:
          "This permission can read Alert Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Alert Measurement Value Permissions
      {
        permission: Permission.ReadAlertMeasurementValue,
        title: "Read Alert Measurement Value",
        description:
          "This permission can read Alert Measurement Values of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Alert,
      },

      // Scheduled Maintenance Measurement Permissions
      {
        permission: Permission.CreateScheduledMaintenanceMeasurement,
        title: "Create Scheduled Maintenance Measurement",
        description:
          "This permission can create Scheduled Maintenance Measurements in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.DeleteScheduledMaintenanceMeasurement,
        title: "Delete Scheduled Maintenance Measurement",
        description:
          "This permission can delete Scheduled Maintenance Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.EditScheduledMaintenanceMeasurement,
        title: "Edit Scheduled Maintenance Measurement",
        description:
          "This permission can edit Scheduled Maintenance Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },
      {
        permission: Permission.ReadScheduledMaintenanceMeasurement,
        title: "Read Scheduled Maintenance Measurement",
        description:
          "This permission can read Scheduled Maintenance Measurements of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Scheduled Maintenance Measurement Value Permissions
      {
        permission: Permission.ReadScheduledMaintenanceMeasurementValue,
        title: "Read Scheduled Maintenance Measurement Value",
        description:
          "This permission can read Scheduled Maintenance Measurement Values of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.ScheduledMaintenance,
      },

      // Incident Reminder Rule Permissions
      {
        permission: Permission.CreateIncidentReminderRule,
        title: "Create Incident Reminder Rule",
        description:
          "This permission can create Incident Reminder Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentReminderRule,
        title: "Delete Incident Reminder Rule",
        description:
          "This permission can delete Incident Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentReminderRule,
        title: "Edit Incident Reminder Rule",
        description:
          "This permission can edit Incident Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentReminderRule,
        title: "Read Incident Reminder Rule",
        description:
          "This permission can read Incident Reminder Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Incident SLA Permissions
      {
        permission: Permission.CreateIncidentSla,
        title: "Create Incident SLA",
        description:
          "This permission can create Incident SLA records in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.DeleteIncidentSla,
        title: "Delete Incident SLA",
        description:
          "This permission can delete Incident SLA records of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.EditIncidentSla,
        title: "Edit Incident SLA",
        description:
          "This permission can edit Incident SLA records of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },
      {
        permission: Permission.ReadIncidentSla,
        title: "Read Incident SLA",
        description:
          "This permission can read Incident SLA records of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Incident,
      },

      // Service Level Objective Permissions
      {
        permission: Permission.CreateServiceLevelObjective,
        title: "Create Service Level Objective",
        description:
          "Permission to create Service Level Objectives (SLOs) in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjective,
        title: "Delete Service Level Objective",
        description:
          "Permission to delete Service Level Objectives (SLOs) of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjective,
        title: "Edit Service Level Objective",
        description:
          "Permission to edit Service Level Objectives (SLOs) of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjective,
        title: "Read Service Level Objective",
        description:
          "Permission to read Service Level Objectives (SLOs) of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: true,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Burn Rate Rule Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveBurnRateRule,
        title: "Create SLO Burn Rate Rule",
        description:
          "Permission to create SLO Burn Rate Rules in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveBurnRateRule,
        title: "Delete SLO Burn Rate Rule",
        description:
          "Permission to delete SLO Burn Rate Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveBurnRateRule,
        title: "Edit SLO Burn Rate Rule",
        description: "Permission to edit SLO Burn Rate Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveBurnRateRule,
        title: "Read SLO Burn Rate Rule",
        description: "Permission to read SLO Burn Rate Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Error Budget Policy Tier Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveErrorBudgetPolicyTier,
        title: "Create SLO Error Budget Policy Tier",
        description:
          "Permission to create SLO Error Budget Policy Tiers, which record what the team does as an SLO's error budget runs down, in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveErrorBudgetPolicyTier,
        title: "Delete SLO Error Budget Policy Tier",
        description:
          "Permission to delete SLO Error Budget Policy Tiers of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveErrorBudgetPolicyTier,
        title: "Edit SLO Error Budget Policy Tier",
        description:
          "Permission to edit SLO Error Budget Policy Tiers of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveErrorBudgetPolicyTier,
        title: "Read SLO Error Budget Policy Tier",
        description:
          "Permission to read SLO Error Budget Policy Tiers of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Monitor Rule Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveMonitorRule,
        title: "Create SLO Monitor Rule",
        description:
          "Permission to create SLO Monitor Rules, which attach matching monitors to an SLO, in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveMonitorRule,
        title: "Delete SLO Monitor Rule",
        description: "Permission to delete SLO Monitor Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveMonitorRule,
        title: "Edit SLO Monitor Rule",
        description: "Permission to edit SLO Monitor Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveMonitorRule,
        title: "Read SLO Monitor Rule",
        description: "Permission to read SLO Monitor Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Feed Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveFeed,
        title: "Create SLO Feed",
        description:
          "This permission can create the activity feed of a Service Level Objective in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      // Retired (see the enum): it grants nothing, so it is never offered.
      {
        permission: Permission.EditServiceLevelObjectiveFeed,
        title: "Edit SLO Feed",
        description:
          "Grants nothing: the feed of an SLO only records what happened, so no entry of it can be edited.",
        isAssignableToTenant: false,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveFeed,
        title: "Read SLO Feed",
        description:
          "This permission can read the activity feed of a Service Level Objective in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Owner User Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveOwnerUser,
        title: "Create SLO User Owner",
        description: "Permission to create SLO User Owners in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveOwnerUser,
        title: "Delete SLO User Owner",
        description: "Permission to delete SLO User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveOwnerUser,
        title: "Edit SLO User Owner",
        description: "Permission to edit SLO User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveOwnerUser,
        title: "Read SLO User Owner",
        description: "Permission to read SLO User Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Owner Team Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveOwnerTeam,
        title: "Create SLO Team Owner",
        description: "Permission to create SLO Team Owners in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveOwnerTeam,
        title: "Delete SLO Team Owner",
        description: "Permission to delete SLO Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveOwnerTeam,
        title: "Edit SLO Team Owner",
        description: "Permission to edit SLO Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveOwnerTeam,
        title: "Read SLO Team Owner",
        description: "Permission to read SLO Team Owners of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Owner Rule Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveOwnerRule,
        title: "Create SLO Owner Rule",
        description:
          "Permission to create SLO Owner Rules, which add owner users and teams to matching SLOs, in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveOwnerRule,
        title: "Delete SLO Owner Rule",
        description: "Permission to delete SLO Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveOwnerRule,
        title: "Edit SLO Owner Rule",
        description: "Permission to edit SLO Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveOwnerRule,
        title: "Read SLO Owner Rule",
        description: "Permission to read SLO Owner Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Service Level Objective Label Rule Permissions
      {
        permission: Permission.CreateServiceLevelObjectiveLabelRule,
        title: "Create SLO Label Rule",
        description:
          "Permission to create SLO Label Rules, which attach labels to matching SLOs, in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.DeleteServiceLevelObjectiveLabelRule,
        title: "Delete SLO Label Rule",
        description: "Permission to delete SLO Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.EditServiceLevelObjectiveLabelRule,
        title: "Edit SLO Label Rule",
        description: "Permission to edit SLO Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },
      {
        permission: Permission.ReadServiceLevelObjectiveLabelRule,
        title: "Read SLO Label Rule",
        description: "Permission to read SLO Label Rules of this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.SLO,
      },

      // Operational Resource Wildcard Permissions
      {
        permission: Permission.ReadAllOperationalResources,
        title: "Read All Operational Resources",
        description:
          "Wildcard read permission for all operational resources in this project (Monitor, Incident, Alert, StatusPage, etc.).",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.EditAllOperationalResources,
        title: "Edit All Operational Resources",
        description:
          "Wildcard edit permission for all operational resources in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.DeleteAllOperationalResources,
        title: "Delete All Operational Resources",
        description:
          "Wildcard delete permission for all operational resources in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.CreateAllOperationalResources,
        title: "Create All Operational Resources",
        description:
          "Wildcard create permission for all operational resources in this project.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Project,
      },
      {
        permission: Permission.AuthorizeMcpClient,
        title: "Authorize MCP Client",
        description:
          "Every project member can connect an MCP client (an AI agent) to this project by signing in. Add this as a block permission on a team to stop its members from connecting MCP clients and to stop the clients they already connected.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.ReadMcpClientAuthorization,
        title: "Read MCP Client Authorization",
        description:
          "This permission can see which MCP clients every member has connected to this project. Members can always see their own.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
      {
        permission: Permission.DeleteMcpClientAuthorization,
        title: "Revoke MCP Client Authorization",
        description:
          "This permission can revoke an MCP client any member has connected to this project. Members can always revoke their own.",
        isAssignableToTenant: true,
        isAccessControlPermission: false,
        isRolePermission: false,
        group: PermissionGroup.Settings,
      },
    ];

    return [
      ...permissions,
      ...morePermissionProps,
      ...PRODUCT_LEVEL_PERMISSION_PROPS,
    ];
  }

  public static getPermissionsByGroup(
    group: PermissionGroup,
  ): Array<PermissionProps> {
    return this.getAllPermissionProps().filter((item: PermissionProps) => {
      return item.group === group;
    });
  }

  public static getAllPermissionPropsAsDictionary(): Dictionary<PermissionProps> {
    const permissions: Array<PermissionProps> =
      PermissionHelper.getAllPermissionProps();

    const dict: Dictionary<PermissionProps> = {};

    for (const permission of permissions) {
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

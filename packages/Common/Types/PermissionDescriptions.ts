import Dictionary from "./Dictionary";
import BadDataException from "./Exception/BadDataException";
import Permission, {
  PRODUCT_LEVEL_PERMISSIONS,
  PermissionProps,
  ProductLevelPermissions,
} from "./Permission";
import { PermissionHelper } from "./PermissionHelper";
import { PRODUCT_TITLES } from "./Product/ProductCatalog";

/*
 * WHAT EACH PERMISSION LETS ITS HOLDER DO, IN WORDS: what the permission
 * pickers, the role cards, the Permission Reference in the docs and the API
 * reference show beside a permission's title (#12424).
 *
 * Not on the permission's row in Types/Permission: every page loads that
 * file with the models, whose access control names permissions, and the
 * descriptions were 128 KB of the script each frontend's first load read
 * (12 KB of brotli) to be shown only where permissions are listed. Import
 * this file only where a description is shown:
 * Tests/Types/PermissionDescriptions.test.ts lists the files that do.
 */
export interface DescribedPermissionProps extends PermissionProps {
  description: string;
}

/*
 * Each row's description, by the row's permission, in the table's order
 * (the product levels' are built below). Every row has one, and only a row
 * has one (Tests/Types/PermissionDescriptions.test.ts).
 */
const DESCRIPTIONS: Dictionary<string> = {
  [Permission.ProjectOwner]:
    "Owner of this project. Does everything Project Admin does, and also manages billing and payment methods, sets up SCIM, and can delete the project.",
  [Permission.ProjectMember]:
    "Member of this project. Creates, changes and deletes monitors, incidents, alerts, status pages, on-call policies, scheduled maintenance, services and infrastructure, and runs runbooks. Project settings take Project Admin: team members and permissions, API keys, labels, SSO, rules, custom fields, states, secrets, dashboards, SLOs, and changing workflows and runbooks. Does not see API keys, the audit log, invoices, secrets, session replays or security data.",
  [Permission.ProjectAdmin]:
    "Admin of this project. Creates, changes and deletes everything in it, including team members and their permissions, API keys, labels, SSO, rules and custom fields, and reads the audit log. Cannot manage billing, set up SCIM or delete the project.",
  [Permission.IncidentAdmin]:
    "Does everything Incident Member does, and also creates, changes and deletes incident severities and states. Incident rules, custom fields, measurements and SLAs take Project Admin.",
  [Permission.IncidentMember]:
    "Creates, changes and deletes incidents and incident episodes, with their notes, state timelines, owners, roles and linked alerts, and incident, note and postmortem templates. Cannot change incident severities or states.",
  [Permission.IncidentViewer]:
    "Read-only access to incidents and incident resources.",
  [Permission.AlertAdmin]:
    "Does everything Alert Member does, and also creates, changes and deletes alert severities and states. Alert rules, custom fields and measurements take Project Admin.",
  [Permission.AlertMember]:
    "Creates, changes and deletes alerts and alert episodes, with their notes, state timelines and owners, links alerts to incidents, and manages alert note templates. Cannot change alert severities or states.",
  [Permission.AlertViewer]: "Read-only access to alerts and alert resources.",
  [Permission.MonitorAdmin]:
    "Does everything Monitor Member does, and also creates, changes and deletes monitor statuses. Monitor secrets, rules and custom fields take Project Admin. Probes are not part of it.",
  [Permission.MonitorMember]:
    "Creates, changes and deletes monitors, monitor groups and monitor templates, with their owners, tests and status timelines. Cannot change monitor statuses or manage monitor secrets.",
  [Permission.MonitorViewer]:
    "Read-only access to monitors and monitor resources.",
  [Permission.StatusPageAdmin]:
    "Creates, changes and deletes status pages and what they show: announcements, subscribers, resources, groups, links, domains, private users and templates. Status page SSO, SCIM, rules and custom fields take Project Admin.",
  [Permission.StatusPageMember]:
    "Same as Status Page Admin: creates, changes and deletes status pages and what they show, including announcements, subscribers, resources, groups, links, domains, private users and templates.",
  [Permission.StatusPageViewer]:
    "Read-only access to status pages and status page resources.",
  [Permission.OnCallAdmin]:
    "Creates, changes and deletes on-call policies with their escalation rules, on-call schedules with their layers, and user overrides. On-call rules and custom fields take Project Admin. Incoming call policies are not part of it.",
  [Permission.OnCallMember]:
    "Same as On-Call Admin: creates, changes and deletes on-call policies with their escalation rules, on-call schedules with their layers, and user overrides.",
  [Permission.OnCallViewer]:
    "Read-only access to on-call policies and schedules.",
  [Permission.ScheduledMaintenanceAdmin]:
    "Does everything Scheduled Maintenance Member does, and also creates, changes and deletes maintenance states. Scheduled maintenance rules, custom fields and measurements take Project Admin.",
  [Permission.ScheduledMaintenanceMember]:
    "Creates, changes and deletes maintenance events with their notes, state timelines and owners, and scheduled maintenance and note templates. Cannot change maintenance states.",
  [Permission.ScheduledMaintenanceViewer]:
    "Read-only access to scheduled maintenances and maintenance resources.",
  [Permission.TelemetryAdmin]:
    "Does everything Telemetry Member does, and also reads and deletes session replays, deletes change events and edits inventory items. Telemetry pipelines, ingestion keys, source maps, services and RUM applications are not part of it.",
  [Permission.TelemetryMember]:
    "Reads logs, traces, metrics, profiles and exceptions, sends and deletes them, manages saved views, and creates and changes metric types. Does not see session replays. Cannot resolve or archive exceptions, or manage telemetry pipelines, ingestion keys, source maps or services.",
  [Permission.TelemetryViewer]:
    "Reads logs, traces, metrics, profiles, exceptions and saved views, and changes nothing. Does not see session replays.",
  [Permission.SecurityAdmin]:
    "Full control over security operations: security events, cases with their detections, notes, tasks and evidence, the cases' custom fields and note templates, response playbooks and their runs, the blocklist and its protected addresses, Sigma detection rules, threat intelligence feeds and their indicators, and security event connections (Google SecOps, Microsoft Sentinel, CrowdStrike Falcon and other sources). Outside the Security roles, only Project Owner and Project Admin read security data.",
  [Permission.SecurityMember]:
    "Reads security events and threat intelligence, sends security events, works security cases (opens, assigns, changes and closes them, fills in their custom fields, writes their notes, works their tasks and adds evidence), runs playbooks and approves their steps, blocks addresses on the blocklist and lifts their blocks, and creates, changes and deletes detection rules and threat intel feeds. Cannot configure playbooks, security event connections or the cases' settings, or delete security data.",
  [Permission.SecurityViewer]:
    "Read-only access to security events, cases with their detections, notes, tasks and evidence, the cases' custom fields and note templates, playbooks and their runs, the blocklist, detection rules, threat intelligence feeds and indicators, and security event connections.",
  [Permission.SettingsAdmin]:
    "Does everything Settings Member does, and also connects video call providers and reads the audit log. API keys, teams and their permissions, labels, SSO, SMTP, call and SMS settings and domains take Project Admin.",
  [Permission.SettingsMember]:
    "Creates, changes and deletes the project's services, probes, hosts, clusters and other infrastructure, AI agents, LLM providers, incoming call policies, dashboard domains and Slack and Microsoft Teams notification rules, and connects code repositories. Cannot manage API keys, teams, labels, SSO or video call connections.",
  [Permission.SettingsViewer]:
    "Reads the project's settings, including teams and their permissions, labels, SSO, domains, probes, services and infrastructure, and changes nothing. Does not see API keys or the audit log.",
  /*
   * What the role grants, and no more (Utils/Project/ProjectBilling):
   * Billing Member's reads and contact details, and the four
   * notification channel switches (Project's enableSmsNotifications and
   * the three beside it). The plan, payment methods, balances and
   * paying invoices are checked against Project Owner and Manage
   * Billing.
   */
  [Permission.BillingAdmin]:
    "Does what Billing Member does, and turns the project's SMS, phone call, WhatsApp and Telegram notifications on and off. Changing the plan, payment methods or balances, and paying invoices, takes Project Owner or Manage Billing.",
  // Billing Viewer's reads, invoice downloads and the contact details.
  [Permission.BillingMember]:
    "Reads the project's billing as Billing Viewer does, downloads invoices, and changes the billing contact details: the billing address, the finance email and whether invoices are emailed to it. Changing the plan, payment methods or balances, and paying invoices, takes Project Owner or Manage Billing.",
  // Every billing page and record, read only (Utils/Project/ProjectBilling).
  [Permission.BillingViewer]:
    "Reads the project's billing: the plan and subscription, invoices, usage, balances, AI credits, payment methods and billing contact details. Changes nothing.",
  [Permission.Viewer]:
    "Reads the project's resources and changes nothing. Does not see API keys, the audit log, invoices, secrets, session replays, security data, or AI conversations, insights and remediation suggestions.",
  [Permission.WorkflowAdmin]:
    "Builds workflows: creates, edits, runs and deletes them, manages workflow variables, and reads every run.",
  [Permission.WorkflowMember]:
    "Opens workflows and their runs, and runs workflows by hand. Cannot create, change or delete them.",
  [Permission.WorkflowViewer]:
    "Read-only access to workflows and workflow logs.",
  [Permission.RunbookAdmin]:
    "Creates, changes, runs and deletes runbooks with their rules and owners, and the Runners they run on, and manages their runs. Reads runbook variables to use them in steps. Runbook credentials, variables, label rules and owner rules take Project Admin to change.",
  [Permission.RunbookMember]:
    "Opens runbooks and their runs, and runs runbooks by hand: starts a run, completes or skips its steps, and cancels it. Cannot create, change or delete runbooks or Runners.",
  [Permission.RunbookViewer]:
    "Read-only access to runbooks and their runs. Cannot run them.",
  [Permission.ProjectUser]:
    "Member of this project. Every user in the project holds this permission; it grants read access to shared workspace resources such as saved table views, labels, teams and member profiles.",
  [Permission.CurrentUser]:
    "This permission is assigned to any registered user.",
  [Permission.CustomerSupport]: "Customer Support Resource of OneUptime.",
  [Permission.User]:
    "Owner of this project, manages billing, inviting other admins to this project, and can delete this project.",
  [Permission.Public]:
    "Non registered user. Typically used for sign up or log in.",
  [Permission.ManageProjectBilling]:
    "This permission can update project billing.",
  [Permission.CreateProjectApiKey]:
    "This permission can create api keys of this project",
  [Permission.DeleteProjectApiKey]:
    "This permission can delete api keys of this project.",
  [Permission.EditProjectApiKeyPermissions]:
    "This permission can edit api key permissions of this project.",
  [Permission.EditProjectApiKey]:
    "This permission can edit api keys of this project.",
  [Permission.ReadProjectApiKey]:
    "This permission can read api keys of this project.",
  [Permission.CreateTelemetryIngestionKey]:
    "This permission can create ingestion keys of this project",
  [Permission.DeleteTelemetryIngestionKey]:
    "This permission can delete ingestion keys of this project.",
  [Permission.EditTelemetryIngestionKey]:
    "This permission can edit ingestion keys of this project.",
  [Permission.ReadTelemetryIngestionKey]:
    "This permission can read ingestion keys of this project.",
  [Permission.CreateDashboard]:
    "This permission can create Dashboards of this project",
  [Permission.DeleteDashboard]:
    "This permission can delete Dashboard of this project.",
  [Permission.EditDashboard]:
    "This permission can edit Dashboards of this project.",
  [Permission.ReadDashboard]:
    "This permission can read Dashboards of this project.",
  [Permission.CreateDataSource]:
    "This permission can create Data Sources of this project",
  [Permission.DeleteDataSource]:
    "This permission can delete Data Sources of this project.",
  [Permission.EditDataSource]:
    "This permission can edit Data Sources of this project.",
  [Permission.ReadDataSource]:
    "This permission can read Data Sources of this project.",
  [Permission.CreateDashboardOwnerTeam]:
    "This permission can create Dashboard Team Owner of this project.",
  [Permission.DeleteDashboardOwnerTeam]:
    "This permission can delete Dashboard Team Owner of this project.",
  [Permission.EditDashboardOwnerTeam]:
    "This permission can edit Dashboard Team Owner of this project.",
  [Permission.ReadDashboardOwnerTeam]:
    "This permission can read Dashboard Team Owner of this project.",
  [Permission.CreateDashboardOwnerUser]:
    "This permission can create Dashboard User Owner of this project.",
  [Permission.DeleteDashboardOwnerUser]:
    "This permission can delete Dashboard User Owner of this project.",
  [Permission.EditDashboardOwnerUser]:
    "This permission can edit Dashboard User Owner of this project.",
  [Permission.ReadDashboardOwnerUser]:
    "This permission can read Dashboard User Owner of this project.",
  [Permission.CreateDashboardOwnerRule]:
    "This permission can create Dashboard Owner Rules in this project.",
  [Permission.DeleteDashboardOwnerRule]:
    "This permission can delete Dashboard Owner Rules of this project.",
  [Permission.EditDashboardOwnerRule]:
    "This permission can edit Dashboard Owner Rules of this project.",
  [Permission.ReadDashboardOwnerRule]:
    "This permission can read Dashboard Owner Rules of this project.",
  [Permission.CreateDashboardLabelRule]:
    "This permission can create Dashboard Label Rules in this project.",
  [Permission.DeleteDashboardLabelRule]:
    "This permission can delete Dashboard Label Rules of this project.",
  [Permission.EditDashboardLabelRule]:
    "This permission can edit Dashboard Label Rules of this project.",
  [Permission.ReadDashboardLabelRule]:
    "This permission can read Dashboard Label Rules of this project.",
  [Permission.CreateDashboardDomain]:
    "This permission can create Dashboard Domains of this project.",
  [Permission.DeleteDashboardDomain]:
    "This permission can delete Dashboard Domains of this project.",
  [Permission.EditDashboardDomain]:
    "This permission can edit Dashboard Domains of this project.",
  [Permission.ReadDashboardDomain]:
    "This permission can read Dashboard Domains of this project.",
  [Permission.CreateDashboardPrivateUser]:
    "This permission can invite private users to dashboards of this project.",
  [Permission.DeleteDashboardPrivateUser]:
    "This permission can remove private users from dashboards of this project.",
  [Permission.EditDashboardPrivateUser]:
    "This permission can edit private users of dashboards of this project.",
  [Permission.ReadDashboardPrivateUser]:
    "This permission can read private users of dashboards of this project.",
  [Permission.CreateDashboardSSO]:
    "This permission can create Dashboard SSO in this project.",
  [Permission.DeleteDashboardSSO]:
    "This permission can delete Dashboard SSO in this project.",
  [Permission.EditDashboardSSO]:
    "This permission can edit Dashboard SSO in this project.",
  [Permission.ReadDashboardSSO]:
    "This permission can read Dashboard SSO in this project.",
  [Permission.CreateDashboardOIDC]:
    "This permission can create Dashboard OIDC in this project.",
  [Permission.DeleteDashboardOIDC]:
    "This permission can delete Dashboard OIDC in this project.",
  [Permission.EditDashboardOIDC]:
    "This permission can edit Dashboard OIDC in this project.",
  [Permission.ReadDashboardOIDC]:
    "This permission can read Dashboard OIDC in this project.",
  [Permission.CreateDashboardPlaylist]:
    "This permission can create Dashboard Playlists of this project.",
  [Permission.DeleteDashboardPlaylist]:
    "This permission can delete Dashboard Playlists of this project.",
  [Permission.EditDashboardPlaylist]:
    "This permission can edit Dashboard Playlists of this project.",
  [Permission.ReadDashboardPlaylist]:
    "This permission can read and play Dashboard Playlists of this project.",
  [Permission.CreateTableView]:
    "This permission can create table views of this project.",
  [Permission.DeleteTableView]:
    "This permission can delete table views of this project.",
  [Permission.EditTableView]:
    "This permission can edit table views of this project.",
  [Permission.ReadTableView]:
    "This permission can read table views of this project.",
  [Permission.CreateProjectLabel]:
    "This permission can create labels this project.",
  [Permission.DeleteProjectLabel]:
    "This permission can delete labels of this project.",
  [Permission.AddLabelsToProjectResources]:
    "Grants nothing: a label is added to a resource with that resource's own Edit permission, such as Edit Monitor, so no record checks this permission.",
  [Permission.EditProjectLabel]:
    "This permission can edit labels of this project.",
  [Permission.ReadProjectLabel]:
    "This permission can read labels of this project.",
  [Permission.CreateIncidentState]:
    "This permission can create incident states this project.",
  [Permission.DeleteIncidentState]:
    "This permission can delete incident states of this project.",
  [Permission.EditIncidentState]:
    "This permission can edit incident states of this project.",
  [Permission.ReadIncidentState]:
    "This permission can read incident states of this project.",
  [Permission.CreateIncidentPostmortemStatus]:
    "This permission can create postmortem statuses of this project.",
  [Permission.DeleteIncidentPostmortemStatus]:
    "This permission can delete postmortem statuses of this project.",
  [Permission.EditIncidentPostmortemStatus]:
    "This permission can edit postmortem statuses of this project.",
  [Permission.ReadIncidentPostmortemStatus]:
    "This permission can read postmortem statuses of this project.",
  [Permission.CreateAlertState]:
    "This permission can create alert states this project.",
  [Permission.DeleteAlertState]:
    "This permission can delete alert states of this project.",
  [Permission.EditAlertState]:
    "This permission can edit alert states of this project.",
  [Permission.ReadAlertState]:
    "This permission can read alert states of this project.",
  [Permission.CreateWorkspaceNotificationRule]:
    "This permission can create alert states this project.",
  [Permission.DeleteWorkspaceNotificationRule]:
    "This permission can delete alert states of this project.",
  [Permission.EditWorkspaceNotificationRule]:
    "This permission can edit alert states of this project.",
  [Permission.ReadWorkspaceNotificationRule]:
    "This permission can read alert states of this project.",
  [Permission.CreateWorkspaceNotificationRuleOwningTeam]:
    "This permission can make teams owners of Workspace Notification Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
  [Permission.DeleteWorkspaceNotificationRuleOwningTeam]:
    "This permission can remove owning teams from Workspace Notification Rules of this project. A rule with no owning teams can be changed by everyone who may change Workspace Notification Rules.",
  [Permission.EditWorkspaceNotificationRuleOwningTeam]:
    "This permission can edit the owning teams of Workspace Notification Rules of this project.",
  [Permission.ReadWorkspaceNotificationRuleOwningTeam]:
    "This permission can read which teams own Workspace Notification Rules of this project.",
  [Permission.CreateVideoCallConnection]:
    "This permission can connect Zoom, Google Meet, Microsoft Teams or a meeting link to this project for incident and alert video calls.",
  [Permission.DeleteVideoCallConnection]:
    "This permission can delete video call connections of this project.",
  [Permission.EditVideoCallConnection]:
    "This permission can edit video call connections of this project, including their credentials.",
  [Permission.ReadVideoCallConnection]:
    "This permission can read the video call connections of this project. Their credentials are never readable.",
  [Permission.CreateWorkspaceNotificationSummary]:
    "This permission can create workspace notification summaries for this project.",
  [Permission.DeleteWorkspaceNotificationSummary]:
    "This permission can delete workspace notification summaries of this project.",
  [Permission.EditWorkspaceNotificationSummary]:
    "This permission can edit workspace notification summaries of this project.",
  [Permission.ReadWorkspaceNotificationSummary]:
    "This permission can read workspace notification summaries of this project.",
  [Permission.CreateIncidentStateTimeline]:
    "This permission can create incident state history of an incident in this project.",
  [Permission.DeleteIncidentStateTimeline]:
    "This permission can delete incident state history of an incident in this project.",
  [Permission.EditIncidentStateTimeline]:
    "This permission can edit incident state history of an incident in this project.",
  [Permission.ReadIncidentStateTimeline]:
    "This permission can read incident state history of an incident in this project.",
  [Permission.CreateMonitorFeed]:
    "This permission can create log of an monitor in this project.",
  [Permission.EditMonitorFeed]:
    "Grants nothing: the feed of a monitor only records what happened, so no entry of it can be edited.",
  [Permission.ReadMonitorFeed]:
    "This permission can read log of an monitor in this project.",
  [Permission.CreateIncidentFeed]:
    "This permission can create log of an incident in this project.",
  [Permission.EditIncidentFeed]:
    "Grants nothing: the feed of an incident only records what happened, so no entry of it can be edited.",
  [Permission.ReadIncidentFeed]:
    "This permission can read log of an incident in this project.",
  [Permission.CreateOnCallDutyPolicyFeed]:
    "This permission can create log of an on-call policy in this project.",
  [Permission.EditOnCallDutyPolicyFeed]:
    "Grants nothing: the feed of an on-call policy only records what happened, so no entry of it can be edited.",
  [Permission.ReadOnCallDutyPolicyFeed]:
    "This permission can read log of an on-call policy in this project.",
  [Permission.CreateKubernetesClusterFeed]:
    "This permission can create the activity feed of a Kubernetes cluster in this project.",
  [Permission.EditKubernetesClusterFeed]:
    "Grants nothing: the feed of a Kubernetes cluster only records what happened, so no entry of it can be edited.",
  [Permission.ReadKubernetesClusterFeed]:
    "This permission can read the activity feed of a Kubernetes cluster in this project.",
  [Permission.CreateDockerHostFeed]:
    "This permission can create the activity feed of a Docker host in this project.",
  [Permission.EditDockerHostFeed]:
    "Grants nothing: the feed of a Docker host only records what happened, so no entry of it can be edited.",
  [Permission.ReadDockerHostFeed]:
    "This permission can read the activity feed of a Docker host in this project.",
  [Permission.CreateDockerSwarmClusterFeed]:
    "This permission can create the activity feed of a Docker Swarm cluster in this project.",
  [Permission.EditDockerSwarmClusterFeed]:
    "Grants nothing: the feed of a Docker Swarm cluster only records what happened, so no entry of it can be edited.",
  [Permission.ReadDockerSwarmClusterFeed]:
    "This permission can read the activity feed of a Docker Swarm cluster in this project.",
  [Permission.CreateCephClusterFeed]:
    "This permission can create the activity feed of a Ceph cluster in this project.",
  [Permission.EditCephClusterFeed]:
    "Grants nothing: the feed of a Ceph cluster only records what happened, so no entry of it can be edited.",
  [Permission.ReadCephClusterFeed]:
    "This permission can read the activity feed of a Ceph cluster in this project.",
  [Permission.CreateStorageArrayFeed]:
    "This permission can create the activity feed of a storage array in this project.",
  [Permission.EditStorageArrayFeed]:
    "Grants nothing: the feed of a storage array only records what happened, so no entry of it can be edited.",
  [Permission.ReadStorageArrayFeed]:
    "This permission can read the activity feed of a storage array in this project.",
  [Permission.CreateVMwareVCenterFeed]:
    "This permission can create the activity feed of a vCenter in this project.",
  [Permission.EditVMwareVCenterFeed]:
    "Grants nothing: the feed of a vCenter only records what happened, so no entry of it can be edited.",
  [Permission.ReadVMwareVCenterFeed]:
    "This permission can read the activity feed of a vCenter in this project.",
  [Permission.CreateDatabaseServerFeed]:
    "This permission can create the activity feed of a database in this project.",
  [Permission.EditDatabaseServerFeed]:
    "Grants nothing: the feed of a database only records what happened, so no entry of it can be edited.",
  [Permission.ReadDatabaseServerFeed]:
    "This permission can read the activity feed of a database in this project.",
  [Permission.CreatePodmanHostFeed]:
    "This permission can create the activity feed of a Podman host in this project.",
  [Permission.EditPodmanHostFeed]:
    "Grants nothing: the feed of a Podman host only records what happened, so no entry of it can be edited.",
  [Permission.ReadPodmanHostFeed]:
    "This permission can read the activity feed of a Podman host in this project.",
  [Permission.CreateProxmoxClusterFeed]:
    "This permission can create the activity feed of a Proxmox cluster in this project.",
  [Permission.CreateXcpNgPoolFeed]:
    "This permission can create the activity feed of an XCP-ng pool in this project.",
  [Permission.CreateOpenStackCloudFeed]:
    "This permission can create the activity feed of a OpenStack cloud in this project.",
  [Permission.EditProxmoxClusterFeed]:
    "Grants nothing: the feed of a Proxmox cluster only records what happened, so no entry of it can be edited.",
  [Permission.EditOpenStackCloudFeed]:
    "Grants nothing: the feed of an OpenStack cloud only records what happened, so no entry of it can be edited.",
  [Permission.ReadProxmoxClusterFeed]:
    "This permission can read the activity feed of a Proxmox cluster in this project.",
  [Permission.ReadXcpNgPoolFeed]:
    "This permission can read the activity feed of an XCP-ng pool in this project.",
  [Permission.ReadOpenStackCloudFeed]:
    "This permission can read the activity feed of a OpenStack cloud in this project.",
  [Permission.CreateHostFeed]:
    "This permission can create the activity feed of a host in this project.",
  [Permission.EditHostFeed]:
    "Grants nothing: the feed of a host only records what happened, so no entry of it can be edited.",
  [Permission.ReadHostFeed]:
    "This permission can read the activity feed of a host in this project.",
  [Permission.CreateCloudResourceFeed]:
    "This permission can create the activity feed of a cloud resource in this project.",
  [Permission.EditCloudResourceFeed]:
    "Grants nothing: the feed of a cloud resource only records what happened, so no entry of it can be edited.",
  [Permission.ReadCloudResourceFeed]:
    "This permission can read the activity feed of a cloud resource in this project.",
  [Permission.CreateServiceFeed]:
    "This permission can create the activity feed of a service in this project.",
  [Permission.EditServiceFeed]:
    "Grants nothing: the feed of a service only records what happened, so no entry of it can be edited.",
  [Permission.ReadServiceFeed]:
    "This permission can read the activity feed of a service in this project.",
  [Permission.CreateServiceAINote]:
    "This permission can write notes for OneUptime AI on a service in this project.",
  [Permission.EditServiceAINote]:
    "This permission can edit the notes for OneUptime AI on a service in this project.",
  [Permission.DeleteServiceAINote]:
    "This permission can delete the notes for OneUptime AI on a service in this project.",
  [Permission.ReadServiceAINote]:
    "This permission can read the notes for OneUptime AI on a service in this project.",
  [Permission.CreateAlertFeed]:
    "This permission can create log of an alert in this project.",
  [Permission.EditAlertFeed]:
    "Grants nothing: the feed of an alert only records what happened, so no entry of it can be edited.",
  [Permission.ReadAlertFeed]:
    "This permission can read log of an alert in this project.",
  [Permission.CreateScheduledMaintenanceFeed]:
    "This permission can add entries to the feed of a maintenance event in this project: the log of what happened to it (once called Scheduled Maintenance Log).",
  [Permission.EditScheduledMaintenanceFeed]:
    "Grants nothing: the feed of a maintenance event only records what happened, so no entry of it can be edited.",
  [Permission.ReadScheduledMaintenanceFeed]:
    "This permission can read the feed of a maintenance event in this project: the log of what happened to it (once called Scheduled Maintenance Log).",
  [Permission.CreateAlertStateTimeline]:
    "This permission can create alert state history of an alert in this project.",
  [Permission.DeleteAlertStateTimeline]:
    "This permission can delete alert state history of an alert in this project.",
  [Permission.EditAlertStateTimeline]:
    "This permission can edit incident alert history of an alert in this project.",
  [Permission.ReadAlertStateTimeline]:
    "This permission can read alert state history of an alert in this project.",
  [Permission.CreateMonitorStatusTimeline]:
    "This permission can create Monitor Status history of an incident in this project.",
  [Permission.DeleteMonitorStatusTimeline]:
    "This permission can delete Monitor Status history of an incident in this project.",
  [Permission.EditMonitorStatusTimeline]:
    "This permission can edit Monitor Status history of an incident in this project.",
  [Permission.ReadMonitorStatusTimeline]:
    "This permission can read Monitor Status history of an incident in this project.",
  [Permission.ReadEmailLog]:
    "This permission can read email logs of the project.",
  [Permission.ReadProjectSCIMLog]:
    "This permission can read SCIM provisioning logs of the project.",
  [Permission.ReadStatusPageSCIMLog]:
    "This permission can read SCIM provisioning logs of status pages in the project.",
  [Permission.CreateProjectMonitorStatus]:
    "This permission can create monitor statuses this project.",
  [Permission.DeleteProjectMonitorStatus]:
    "This permission can delete monitor statuses of this project.",
  [Permission.EditProjectMonitorStatus]:
    "This permission can edit monitor statuses of this project.",
  [Permission.ReadProjectMonitorStatus]:
    "This permission can read monitor statuses of this project.",
  [Permission.CreateStatusPageAnnouncement]:
    "This permission can create Status Page Announcements in this project.",
  [Permission.DeleteStatusPageAnnouncement]:
    "This permission can delete Status Page Announcements of this project.",
  [Permission.EditStatusPageAnnouncement]:
    "This permission can edit Status Page Announcements of this project.",
  [Permission.ReadStatusPageAnnouncement]:
    "This permission can read Status Page Announcements of this project.",
  [Permission.CreateStatusPageAnnouncementTemplate]:
    "This permission can create Status Page Announcement Templates in this project.",
  [Permission.DeleteStatusPageAnnouncementTemplate]:
    "This permission can delete Status Page Announcement Templates of this project.",
  [Permission.EditStatusPageAnnouncementTemplate]:
    "This permission can edit Status Page Announcement Templates of this project.",
  [Permission.ReadStatusPageAnnouncementTemplate]:
    "This permission can read Status Page Announcement Templates of this project.",
  [Permission.CreateStatusPageSubscriberNotificationTemplate]:
    "This permission can create Subscriber Notification Templates in this project.",
  [Permission.DeleteStatusPageSubscriberNotificationTemplate]:
    "This permission can delete Subscriber Notification Templates of this project.",
  [Permission.EditStatusPageSubscriberNotificationTemplate]:
    "This permission can edit Subscriber Notification Templates of this project.",
  [Permission.ReadStatusPageSubscriberNotificationTemplate]:
    "This permission can read Subscriber Notification Templates of this project.",
  [Permission.CreateStatusPageSubscriberNotificationTemplateStatusPage]:
    "This permission can create Status Page Subscriber Notification Template Links in this project.",
  [Permission.DeleteStatusPageSubscriberNotificationTemplateStatusPage]:
    "This permission can delete Status Page Subscriber Notification Template Links of this project.",
  [Permission.EditStatusPageSubscriberNotificationTemplateStatusPage]:
    "This permission can edit Status Page Subscriber Notification Template Links of this project.",
  [Permission.ReadStatusPageSubscriberNotificationTemplateStatusPage]:
    "This permission can read Status Page Subscriber Notification Template Links of this project.",
  [Permission.CreateProjectDomain]:
    "This permission can create Domain in this project.",
  [Permission.DeleteProjectDomain]:
    "This permission can delete Domain in this project.",
  [Permission.EditProjectDomain]:
    "This permission can edit Domain in this project.",
  [Permission.ReadProjectDomain]:
    "This permission can read Domain in this project.",
  [Permission.CreateStatusPageHeaderLink]:
    "This permission can create Header Link in this project.",
  [Permission.DeleteStatusPageHeaderLink]:
    "This permission can delete Header Link in this project.",
  [Permission.EditStatusPageHeaderLink]:
    "This permission can edit Header Link in this project.",
  [Permission.ReadStatusPageHeaderLink]:
    "This permission can read Header Link in this project.",
  [Permission.CreateStatusPageFooterLink]:
    "This permission can create Footer Link in this project.",
  [Permission.DeleteStatusPageFooterLink]:
    "This permission can delete Footer Link in this project.",
  [Permission.EditStatusPageFooterLink]:
    "This permission can edit Footer Link in this project.",
  [Permission.ReadStatusPageFooterLink]:
    "This permission can read Footer Link in this project.",
  [Permission.CreateStatusPageResource]:
    "This permission can create Status Page Resource in this project.",
  [Permission.DeleteStatusPageResource]:
    "This permission can delete Status Page Resource in this project.",
  [Permission.EditStatusPageResource]:
    "This permission can edit Status Page Resource in this project.",
  [Permission.ReadStatusPageResource]:
    "This permission can read Status Page Resource in this project.",
  [Permission.CreateStatusPageHistoryChartBarColorRule]:
    "This permission can create Status Page History Chart Bar Color Rule in this project.",
  [Permission.DeleteStatusPageHistoryChartBarColorRule]:
    "This permission can delete Status Page History Chart Bar Color Rule in this project.",
  [Permission.EditStatusPageHistoryChartBarColorRule]:
    "This permission can edit Status Page History Chart Bar Color Rule in this project.",
  [Permission.ReadStatusPageHistoryChartBarColorRule]:
    "This permission can read Status Page History Chart Bar Color Rule in this project.",
  [Permission.CreateWorkflow]:
    "This permission can create Workflow in this project.",
  [Permission.DeleteWorkflow]:
    "This permission can delete Workflow in this project.",
  [Permission.EditWorkflow]:
    "This permission can edit Workflow in this project.",
  [Permission.ReadWorkflow]:
    "This permission can read Workflow in this project.",
  [Permission.CreateWorkflowOwnerTeam]:
    "This permission can create Workflow Team Owner of this project.",
  [Permission.DeleteWorkflowOwnerTeam]:
    "This permission can delete Workflow Team Owner of this project.",
  [Permission.EditWorkflowOwnerTeam]:
    "This permission can edit Workflow Team Owner of this project.",
  [Permission.ReadWorkflowOwnerTeam]:
    "This permission can read Workflow Team Owner of this project.",
  [Permission.CreateWorkflowOwnerUser]:
    "This permission can create Workflow User Owner of this project.",
  [Permission.DeleteWorkflowOwnerUser]:
    "This permission can delete Workflow User Owner of this project.",
  [Permission.EditWorkflowOwnerUser]:
    "This permission can edit Workflow User Owner of this project.",
  [Permission.ReadWorkflowOwnerUser]:
    "This permission can read Workflow User Owner of this project.",
  [Permission.CreateWorkflowOwnerRule]:
    "This permission can create Workflow Owner Rules in this project.",
  [Permission.DeleteWorkflowOwnerRule]:
    "This permission can delete Workflow Owner Rules of this project.",
  [Permission.EditWorkflowOwnerRule]:
    "This permission can edit Workflow Owner Rules of this project.",
  [Permission.ReadWorkflowOwnerRule]:
    "This permission can read Workflow Owner Rules of this project.",
  [Permission.CreateWorkflowLabelRule]:
    "This permission can create Workflow Label Rules in this project.",
  [Permission.DeleteWorkflowLabelRule]:
    "This permission can delete Workflow Label Rules of this project.",
  [Permission.EditWorkflowLabelRule]:
    "This permission can edit Workflow Label Rules of this project.",
  [Permission.ReadWorkflowLabelRule]:
    "This permission can read Workflow Label Rules of this project.",
  [Permission.DeleteProject]: "This permission can delete Project.",
  [Permission.EditProject]: "This permission can edit Project.",
  [Permission.ReadProject]: "This permission can read this Project.",
  [Permission.CreateWorkflowVariable]:
    "This permission can create Workflow Variables in this project.",
  [Permission.DeleteWorkflowVariable]:
    "This permission can delete Workflow Variables in this project.",
  [Permission.EditWorkflowVariable]:
    "This permission can edit Workflow Variables in this project.",
  [Permission.ReadWorkflowVariable]:
    "This permission can read Workflow Variables in this project.",
  [Permission.CreateWorkflowLog]:
    "This permission can create Workflow Log in this project.",
  [Permission.DeleteWorkflowLog]:
    "This permission can delete Workflow Log in this project.",
  [Permission.EditWorkflowLog]:
    "This permission can edit Workflow Log in this project.",
  [Permission.ReadWorkflowLog]:
    "This permission can read Workflow Log in this project.",
  [Permission.CreateRunbook]:
    "This permission can create Runbook in this project.",
  [Permission.DeleteRunbook]:
    "This permission can delete Runbook in this project.",
  [Permission.EditRunbook]: "This permission can edit Runbook in this project.",
  [Permission.ReadRunbook]: "This permission can read Runbook in this project.",
  [Permission.CreateRunbookExecution]:
    "This permission can create Runbook Executions in this project.",
  [Permission.DeleteRunbookExecution]:
    "This permission can delete Runbook Executions in this project.",
  [Permission.EditRunbookExecution]:
    "This permission can edit Runbook Executions (e.g. tick off manual steps) in this project.",
  [Permission.ReadRunbookExecution]:
    "This permission can read Runbook Executions in this project.",
  [Permission.CreateRunbookRule]:
    "This permission can create Runbook Rules in this project.",
  [Permission.DeleteRunbookRule]:
    "This permission can delete Runbook Rules in this project.",
  [Permission.EditRunbookRule]:
    "This permission can edit Runbook Rules in this project.",
  [Permission.ReadRunbookRule]:
    "This permission can read Runbook Rules in this project.",
  [Permission.CreateAutoRemediationRule]:
    "This permission can create AI Rules in this project: which incidents and alerts OneUptime AI investigates and fixes.",
  [Permission.DeleteAutoRemediationRule]:
    "This permission can delete AI Rules in this project.",
  [Permission.EditAutoRemediationRule]:
    "This permission can edit AI Rules in this project.",
  [Permission.ReadAutoRemediationRule]:
    "This permission can read AI Rules in this project.",
  [Permission.CreateRunbookOwnerTeam]:
    "This permission can create Runbook Team Owner this project.",
  [Permission.DeleteRunbookOwnerTeam]:
    "This permission can delete Runbook Team Owner of this project.",
  [Permission.EditRunbookOwnerTeam]:
    "This permission can edit Runbook Team Owner of this project.",
  [Permission.ReadRunbookOwnerTeam]:
    "This permission can read Runbook Team Owner of this project.",
  [Permission.CreateRunbookOwnerUser]:
    "This permission can create Runbook User Owner this project.",
  [Permission.DeleteRunbookOwnerUser]:
    "This permission can delete Runbook User Owner of this project.",
  [Permission.EditRunbookOwnerUser]:
    "This permission can edit Runbook User Owner of this project.",
  [Permission.ReadRunbookOwnerUser]:
    "This permission can read Runbook User Owner of this project.",
  [Permission.CreateRunner]:
    "This permission can register Runbook Agents in this project. Runbook Agents execute Bash steps in your own infrastructure.",
  [Permission.DeleteRunner]:
    "This permission can delete Runbook Agents in this project.",
  [Permission.EditRunner]:
    "This permission can edit Runbook Agents (name, description, tags, key) in this project.",
  [Permission.ReadRunner]:
    "This permission can read Runbook Agents in this project.",
  [Permission.CreateRunnerOwnerTeam]:
    "This permission can create Runbook Agent Team Owners of this project.",
  [Permission.DeleteRunnerOwnerTeam]:
    "This permission can delete Runbook Agent Team Owner of this project.",
  [Permission.EditRunnerOwnerTeam]:
    "This permission can edit Runbook Agent Team Owner of this project.",
  [Permission.ReadRunnerOwnerTeam]:
    "This permission can read Runbook Agent Team Owner of this project.",
  [Permission.CreateRunnerOwnerUser]:
    "This permission can create Runbook Agent User Owners of this project.",
  [Permission.DeleteRunnerOwnerUser]:
    "This permission can delete Runbook Agent User Owner of this project.",
  [Permission.EditRunnerOwnerUser]:
    "This permission can edit Runbook Agent User Owner of this project.",
  [Permission.ReadRunnerOwnerUser]:
    "This permission can read Runbook Agent User Owner of this project.",
  [Permission.CreateRunbookSecret]:
    "This permission can create runbook variables, secret ones included.",
  [Permission.DeleteRunbookSecret]:
    "This permission can delete runbook variables.",
  [Permission.EditRunbookSecret]:
    "This permission can edit runbook variables and replace a secret's value.",
  [Permission.ReadRunbookSecret]:
    "This permission can read runbook variables. A secret's value is never returned by the API.",
  [Permission.ReadAuditLog]:
    "This permission can read audit log records of this project, with the values of the fields it may also read on each resource itself.",
  [Permission.CreateStatusPageGroup]:
    "This permission can create Status Page Group in this project.",
  [Permission.DeleteStatusPageGroup]:
    "This permission can delete Status Page Group in this project.",
  [Permission.EditStatusPageGroup]:
    "This permission can edit Status Page Group in this project.",
  [Permission.ReadStatusPageGroup]:
    "This permission can read Status Page Group in this project.",
  [Permission.CreateStatusPageDomain]:
    "This permission can create Status Page Domain in this project.",
  [Permission.DeleteStatusPageDomain]:
    "This permission can delete Status Page Domain in this project.",
  [Permission.EditStatusPageDomain]:
    "This permission can edit Status Page Domain in this project.",
  [Permission.ReadStatusPageDomain]:
    "This permission can read Status Page Domain in this project.",
  [Permission.CreateMonitorGroup]:
    "This permission can create Monitor Group in this project.",
  [Permission.DeleteMonitorGroup]:
    "This permission can delete Monitor Group in this project.",
  [Permission.EditMonitorGroup]:
    "This permission can edit Monitor Group in this project.",
  [Permission.ReadMonitorGroup]:
    "This permission can read Monitor Group in this project.",
  [Permission.CreateProjectSSO]:
    "This permission can create Project SSO in this project.",
  [Permission.DeleteProjectSSO]:
    "This permission can delete Project SSO in this project.",
  [Permission.EditProjectSSO]:
    "This permission can edit Project SSO in this project.",
  [Permission.ReadProjectSSO]:
    "This permission can read Project SSO in this project.",
  [Permission.CreateProjectOIDC]:
    "This permission can create Project OIDC in this project.",
  [Permission.DeleteProjectOIDC]:
    "This permission can delete Project OIDC in this project.",
  [Permission.EditProjectOIDC]:
    "This permission can edit Project OIDC in this project.",
  [Permission.ReadProjectOIDC]:
    "This permission can read Project OIDC in this project.",
  [Permission.CreateStatusPageSSO]:
    "This permission can create Status Page SSO in this project.",
  [Permission.DeleteStatusPageSSO]:
    "This permission can delete Status Page SSO in this project.",
  [Permission.EditStatusPageSSO]:
    "This permission can edit Status Page SSO in this project.",
  [Permission.ReadStatusPageSSO]:
    "This permission can read Status Page SSO in this project.",
  [Permission.CreateStatusPageOIDC]:
    "This permission can create Status Page OIDC in this project.",
  [Permission.DeleteStatusPageOIDC]:
    "This permission can delete Status Page OIDC in this project.",
  [Permission.EditStatusPageOIDC]:
    "This permission can edit Status Page OIDC in this project.",
  [Permission.ReadStatusPageOIDC]:
    "This permission can read Status Page OIDC in this project.",
  [Permission.CreateProjectSMTPConfig]:
    "This permission can create SMTP configs this project.",
  [Permission.DeleteProjectSMTPConfig]:
    "This permission can delete SMTP configs of this project.",
  [Permission.EditProjectSMTPConfig]:
    "This permission can edit SMTP configs of this project.",
  [Permission.ReadProjectSMTPConfig]:
    "This permission can read SMTP configs of this project.",
  [Permission.CreateProjectCallSMSConfig]:
    "This permission can create Call and SMS this project.",
  [Permission.DeleteProjectCallSMSConfig]:
    "This permission can delete Call and SMS of this project.",
  [Permission.EditProjectCallSMSConfig]:
    "This permission can edit Call and SMS of this project.",
  [Permission.ReadProjectCallSMSConfig]:
    "This permission can read Call and SMS of this project.",
  [Permission.CreateIncidentSeverity]:
    "This permission can create Incident Severity this project.",
  [Permission.DeleteIncidentSeverity]:
    "This permission can delete Incident Severity of this project.",
  [Permission.EditIncidentSeverity]:
    "This permission can edit Incident Severity of this project.",
  [Permission.ReadIncidentSeverity]:
    "This permission can read Incident Severity of this project.",
  [Permission.CreateAlertSeverity]:
    "This permission can create Alert Severity this project.",
  [Permission.DeleteAlertSeverity]:
    "This permission can delete Alert Severity of this project.",
  [Permission.EditAlertSeverity]:
    "This permission can edit Alert Severity of this project.",
  [Permission.ReadAlertSeverity]:
    "This permission can read Alert Severity of this project.",
  [Permission.CreateProjectTeam]:
    "This permission can create teams in this project.",
  [Permission.DeleteProjectTeam]:
    "This permission can delete teams of this project, and remove people from them.",
  [Permission.InviteProjectTeamMembers]:
    "This permission can invite people to teams of this project.",
  [Permission.RemoveProjectTeamMembers]:
    "This permission can remove people from teams of this project.",
  [Permission.EditProjectTeamPermissions]:
    "This permission can change what teams of this project may do: their permissions and custom roles.",
  [Permission.EditProjectTeam]:
    "This permission can edit teams of this project: their name, description and owners.",
  [Permission.ReadProjectTeam]:
    "This permission can read teams of this project.",
  [Permission.CreateProjectMonitor]:
    "This permission can create monitor this project.",
  [Permission.DeleteProjectMonitor]:
    "This permission can delete monitor of this project.",
  [Permission.EditProjectMonitor]:
    "This permission can edit monitor of this project.",
  [Permission.ReadProjectMonitor]:
    "This permission can read monitor of this project.",
  [Permission.CreateMonitorTemplate]:
    "This permission can create Monitor Template this project.",
  [Permission.DeleteMonitorTemplate]:
    "This permission can delete Monitor Template of this project.",
  [Permission.EditMonitorTemplate]:
    "This permission can edit Monitor Template of this project.",
  [Permission.ReadMonitorTemplate]:
    "This permission can read Monitor Template of this project.",
  [Permission.CreateIncidentInternalNote]:
    "This permission can create Incident Internal Note this project.",
  [Permission.DeleteIncidentInternalNote]:
    "This permission can delete Incident Internal Note of this project.",
  [Permission.EditIncidentInternalNote]:
    "This permission can edit Incident Internal Note of this project.",
  [Permission.ReadIncidentInternalNote]:
    "This permission can read Incident Internal Note of this project.",
  [Permission.CreateIncidentPostmortemActionItem]:
    "This permission can add action items to the postmortems of incidents of this project.",
  [Permission.DeleteIncidentPostmortemActionItem]:
    "This permission can delete action items of the postmortems of incidents of this project.",
  [Permission.EditIncidentPostmortemActionItem]:
    "This permission can edit action items of the postmortems of incidents of this project: rename them, give them an owner and a due date, and mark them done.",
  [Permission.ReadIncidentPostmortemActionItem]:
    "This permission can read action items of the postmortems of incidents of this project.",
  [Permission.CreateIncidentPostmortemComment]:
    "This permission can comment on the postmortems of incidents of this project, and reply to comments.",
  [Permission.DeleteIncidentPostmortemComment]:
    "This permission can delete their own comments on the postmortems of incidents of this project.",
  [Permission.EditIncidentPostmortemComment]:
    "This permission can edit their own comments on the postmortems of incidents of this project, and resolve and reopen anyone's.",
  [Permission.ReadIncidentPostmortemComment]:
    "This permission can read the comments on the postmortems of incidents of this project.",
  [Permission.CreateIncidentPostmortemVersion]:
    "This permission can save a named version of the postmortems of incidents of this project.",
  [Permission.ReadIncidentPostmortemVersion]:
    "This permission can read every earlier version of the postmortems of incidents of this project.",
  [Permission.CreateAlertInternalNote]:
    "This permission can create Alert Internal Note this project.",
  [Permission.DeleteAlertInternalNote]:
    "This permission can delete Alert Internal Note of this project.",
  [Permission.EditAlertInternalNote]:
    "This permission can edit Alert Internal Note of this project.",
  [Permission.ReadAlertInternalNote]:
    "This permission can read Alert Internal Note of this project.",
  [Permission.CreateIncidentVideoCall]:
    "This permission can start a video call for an incident, or add a meeting link to one, in this project.",
  [Permission.DeleteIncidentVideoCall]:
    "This permission can remove a video call from an incident of this project.",
  [Permission.ReadIncidentVideoCall]:
    "This permission can read the video calls of incidents of this project.",
  [Permission.CreateAlertVideoCall]:
    "This permission can start a video call for an alert, or add a meeting link to one, in this project.",
  [Permission.DeleteAlertVideoCall]:
    "This permission can remove a video call from an alert of this project.",
  [Permission.ReadAlertVideoCall]:
    "This permission can read the video calls of alerts of this project.",
  [Permission.CreateIncidentPublicNote]:
    "This permission can create Incident Status Page Note this project.",
  [Permission.DeleteIncidentPublicNote]:
    "This permission can delete Incident Status Page Note of this project.",
  [Permission.EditIncidentPublicNote]:
    "This permission can edit Incident Status Page Note of this project.",
  [Permission.ReadIncidentPublicNote]:
    "This permission can read Incident Status Page Note of this project.",
  [Permission.CreateInvoices]:
    "Grants nothing: invoices come from the payment provider, and OneUptime creates none, so no record checks this permission.",
  [Permission.DeleteInvoices]:
    "Grants nothing: invoices come from the payment provider, and none can be deleted in OneUptime, so no record checks this permission.",
  [Permission.EditInvoices]:
    "This permission can edit Invoices of this project.",
  [Permission.ReadInvoices]:
    "This permission can read Invoices of this project.",
  [Permission.CreateBillingPaymentMethod]:
    "This permission can create Payment Method this project.",
  [Permission.DeleteBillingPaymentMethod]:
    "This permission can delete Payment Method of this project.",
  [Permission.EditBillingPaymentMethod]:
    "This permission can edit Payment Method of this project.",
  [Permission.ReadBillingPaymentMethod]:
    "This permission can read Payment Method of this project.",
  [Permission.ReadProjectOnCallDutyPolicyExecutionLogTimeline]:
    "This permission can read teams in on-call policy execution log timeline.",
  [Permission.ReadProjectOnCallDutyPolicyExecutionLog]:
    "This permission can read on-call policy execution log.",
  [Permission.CreateProjectOnCallDutyPolicyExecutionLog]:
    "This permission can execute on-call policies: page their escalation rules about an incident, an alert or an episode.",
  [Permission.CreateProjectOnCallDutyPolicyEscalationRuleTeam]:
    "This permission can create teams in on-call escalation rule this project.",
  [Permission.DeleteProjectOnCallDutyPolicyEscalationRuleTeam]:
    "This permission can delete teams in on-call escalation rule of this project.",
  [Permission.EditProjectOnCallDutyPolicyEscalationRuleTeam]:
    "This permission can edit teams in on-call escalation rule of this project.",
  [Permission.ReadProjectOnCallDutyPolicyEscalationRuleTeam]:
    "This permission can read teams in on-call escalation rule of this project.",
  [Permission.CreateProjectIncomingCallPolicy]:
    "This permission can create incoming call policies for this project.",
  [Permission.DeleteProjectIncomingCallPolicy]:
    "This permission can delete incoming call policies of this project.",
  [Permission.EditProjectIncomingCallPolicy]:
    "This permission can edit incoming call policies of this project.",
  [Permission.ReadProjectIncomingCallPolicy]:
    "This permission can read incoming call policies of this project.",
  [Permission.CreateProjectIncomingCallPolicyEscalationRule]:
    "This permission can create incoming call policy escalation rules for this project.",
  [Permission.DeleteProjectIncomingCallPolicyEscalationRule]:
    "This permission can delete incoming call policy escalation rules of this project.",
  [Permission.EditProjectIncomingCallPolicyEscalationRule]:
    "This permission can edit incoming call policy escalation rules of this project.",
  [Permission.ReadProjectIncomingCallPolicyEscalationRule]:
    "This permission can read incoming call policy escalation rules of this project.",
  [Permission.CreateIncomingCallPolicyOwnerUser]:
    "This permission can create Incoming Call Policy User Owner of this project.",
  [Permission.DeleteIncomingCallPolicyOwnerUser]:
    "This permission can delete Incoming Call Policy User Owner of this project.",
  [Permission.EditIncomingCallPolicyOwnerUser]:
    "This permission can edit Incoming Call Policy User Owner of this project.",
  [Permission.ReadIncomingCallPolicyOwnerUser]:
    "This permission can read Incoming Call Policy User Owner of this project.",
  [Permission.CreateIncomingCallPolicyOwnerTeam]:
    "This permission can create Incoming Call Policy Team Owner of this project.",
  [Permission.DeleteIncomingCallPolicyOwnerTeam]:
    "This permission can delete Incoming Call Policy Team Owner of this project.",
  [Permission.EditIncomingCallPolicyOwnerTeam]:
    "This permission can edit Incoming Call Policy Team Owner of this project.",
  [Permission.ReadIncomingCallPolicyOwnerTeam]:
    "This permission can read Incoming Call Policy Team Owner of this project.",
  [Permission.CreateOnCallDutyPolicyLabelRule]:
    "This permission can create On-Call Policy Label Rule of this project.",
  [Permission.DeleteOnCallDutyPolicyLabelRule]:
    "This permission can delete On-Call Policy Label Rule of this project.",
  [Permission.EditOnCallDutyPolicyLabelRule]:
    "This permission can edit On-Call Policy Label Rule of this project.",
  [Permission.ReadOnCallDutyPolicyLabelRule]:
    "This permission can read On-Call Policy Label Rule of this project.",
  [Permission.CreateOnCallDutyPolicyOwnerRule]:
    "This permission can create On-Call Policy Owner Rule of this project.",
  [Permission.DeleteOnCallDutyPolicyOwnerRule]:
    "This permission can delete On-Call Policy Owner Rule of this project.",
  [Permission.EditOnCallDutyPolicyOwnerRule]:
    "This permission can edit On-Call Policy Owner Rule of this project.",
  [Permission.ReadOnCallDutyPolicyOwnerRule]:
    "This permission can read On-Call Policy Owner Rule of this project.",
  [Permission.CreateOnCallDutyPolicyScheduleLabelRule]:
    "This permission can create On-Call Schedule Label Rule of this project.",
  [Permission.DeleteOnCallDutyPolicyScheduleLabelRule]:
    "This permission can delete On-Call Schedule Label Rule of this project.",
  [Permission.EditOnCallDutyPolicyScheduleLabelRule]:
    "This permission can edit On-Call Schedule Label Rule of this project.",
  [Permission.ReadOnCallDutyPolicyScheduleLabelRule]:
    "This permission can read On-Call Schedule Label Rule of this project.",
  [Permission.CreateOnCallDutyPolicyScheduleOwnerRule]:
    "This permission can create On-Call Schedule Owner Rule of this project.",
  [Permission.DeleteOnCallDutyPolicyScheduleOwnerRule]:
    "This permission can delete On-Call Schedule Owner Rule of this project.",
  [Permission.EditOnCallDutyPolicyScheduleOwnerRule]:
    "This permission can edit On-Call Schedule Owner Rule of this project.",
  [Permission.ReadOnCallDutyPolicyScheduleOwnerRule]:
    "This permission can read On-Call Schedule Owner Rule of this project.",
  [Permission.CreateIncomingCallPolicyLabelRule]:
    "This permission can create Incoming Call Policy Label Rule of this project.",
  [Permission.DeleteIncomingCallPolicyLabelRule]:
    "This permission can delete Incoming Call Policy Label Rule of this project.",
  [Permission.EditIncomingCallPolicyLabelRule]:
    "This permission can edit Incoming Call Policy Label Rule of this project.",
  [Permission.ReadIncomingCallPolicyLabelRule]:
    "This permission can read Incoming Call Policy Label Rule of this project.",
  [Permission.CreateIncomingCallPolicyOwnerRule]:
    "This permission can create Incoming Call Policy Owner Rule of this project.",
  [Permission.DeleteIncomingCallPolicyOwnerRule]:
    "This permission can delete Incoming Call Policy Owner Rule of this project.",
  [Permission.EditIncomingCallPolicyOwnerRule]:
    "This permission can edit Incoming Call Policy Owner Rule of this project.",
  [Permission.ReadIncomingCallPolicyOwnerRule]:
    "This permission can read Incoming Call Policy Owner Rule of this project.",
  [Permission.ReadProjectIncomingCallLog]:
    "This permission can read incoming call logs of this project.",
  [Permission.ReadProjectIncomingCallLogItem]:
    "This permission can read incoming call log items of this project.",
  [Permission.CreateProjectOnCallDutyPolicyEscalationRuleSchedule]:
    "This permission can create teams in on-call escalation rule schedule this project.",
  [Permission.DeleteProjectOnCallDutyPolicyEscalationRuleSchedule]:
    "This permission can delete teams in on-call escalation rule schedule of this project.",
  [Permission.EditProjectOnCallDutyPolicyEscalationRuleSchedule]:
    "This permission can edit teams in on-call escalation rule schedule of this project.",
  [Permission.ReadProjectOnCallDutyPolicyEscalationRuleSchedule]:
    "This permission can read teams in on-call escalation rule schedule of this project.",
  [Permission.CreateMonitorSecret]:
    "This permission can create monitor secret.",
  [Permission.DeleteMonitorSecret]: "This permission can delete monitor secret",
  [Permission.EditMonitorSecret]: "This permission can edit monitor secret.",
  [Permission.ReadMonitorSecret]: "This permission can read monitor secret.",
  [Permission.CreateIncomingRequestSecret]:
    "This permission can create incoming request secrets, which senders send to the project's Incoming Request monitors.",
  [Permission.DeleteIncomingRequestSecret]:
    "This permission can delete incoming request secrets. While the project requires a secret, senders that still send a deleted one are refused.",
  [Permission.EditIncomingRequestSecret]:
    "This permission can rename incoming request secrets, change which monitors can use them, and turn Require a secret on every request on or off.",
  [Permission.ReadIncomingRequestSecret]:
    "This permission can read incoming request secrets, their values included, to set up senders.",
  [Permission.CreateProjectOnCallDutyPolicyEscalationRuleUser]:
    "This permission can create on-call escalation rule this project.",
  [Permission.DeleteProjectOnCallDutyPolicyEscalationRuleUser]:
    "This permission can delete on-call escalation rule of this project.",
  [Permission.EditProjectOnCallDutyPolicyEscalationRuleUser]:
    "This permission can edit on-call escalation rule of this project.",
  [Permission.ReadProjectOnCallDutyPolicyEscalationRuleUser]:
    "This permission can read on-call escalation rule of this project.",
  [Permission.CreateProjectOnCallDutyPolicyEscalationRule]:
    "This permission can create on-call escalation rule this project.",
  [Permission.DeleteProjectOnCallDutyPolicyEscalationRule]:
    "This permission can delete on-call escalation rule of this project.",
  [Permission.EditProjectOnCallDutyPolicyEscalationRule]:
    "This permission can edit on-call escalation rule of this project.",
  [Permission.ReadProjectOnCallDutyPolicyEscalationRule]:
    "This permission can read on-call escalation rule of this project.",
  [Permission.ReadOnCallDutyPolicyTimeLog]:
    "This permission can read on-call policy time log this project.",
  [Permission.CreateOnCallDutyPolicyUserOverride]:
    "This permission can create on-call policy user override this project.",
  [Permission.DeleteOnCallDutyPolicyUserOverride]:
    "This permission can delete on-call policy user override of this project.",
  [Permission.EditOnCallDutyPolicyUserOverride]:
    "This permission can edit on-call policy user override of this project.",
  [Permission.ReadOnCallDutyPolicyUserOverride]:
    "This permission can read on-call policy user override of this project.",
  [Permission.ManageTeamOnCallDutyPolicyUserOverride]:
    "This permission can add, edit and delete user overrides for the people in the team it is given to: the person who is away and the person who covers must both be in that team. An API key is in no team, so it reaches nobody. Seeing the overrides takes Read On-Call Policy User Override.",
  [Permission.CreateProjectOnCallDutyPolicy]:
    "This permission can create on-call this project.",
  [Permission.DeleteProjectOnCallDutyPolicy]:
    "This permission can delete on-call of this project.",
  [Permission.EditProjectOnCallDutyPolicy]:
    "This permission can edit on-call of this project.",
  [Permission.ReadProjectOnCallDutyPolicy]:
    "This permission can read on-call of this project.",
  [Permission.ReadProjectUserNotificationRule]:
    "This permission can read the on-call notification rules of any user in this project, and see which of their notification methods those rules point at. Delivery addresses are shown in a masked form and delivery credentials are never readable.",
  [Permission.EditProjectUserNotificationRule]:
    "This permission can create, edit and delete the on-call notification rules of any user in this project, in order to repair a member who would otherwise never be paged. It does not permit adding or changing a user's notification methods.",
  [Permission.ManageProjectUserNotificationMethod]:
    "This permission can add and remove the notification methods (email, SMS, call, WhatsApp) of any user in this project, so an administrator can set up a member who cannot yet be paged at all. Addresses are only ever shown masked, an added method stays unverified until the person who owns the device verifies it, and that person is emailed about every change.",
  [Permission.CreateProjectOnCallDutyPolicySchedule]:
    "This permission can create on-call schedule this project.",
  [Permission.DeleteProjectOnCallDutyPolicySchedule]:
    "This permission can delete on-call schedule of this project.",
  [Permission.EditProjectOnCallDutyPolicySchedule]:
    "This permission can edit on-call schedule of this project.",
  [Permission.ReadProjectOnCallDutyPolicySchedule]:
    "This permission can read on-call schedule of this project.",
  [Permission.CreateProjectStatusPage]:
    "This permission can create status pages this project.",
  [Permission.DeleteProjectStatusPage]:
    "This permission can delete status pages of this project.",
  [Permission.EditProjectStatusPage]:
    "This permission can edit status pages of this project.",
  [Permission.ReadProjectStatusPage]:
    "This permission can read status pages of this project.",
  [Permission.CreateProjectProbe]:
    "This permission can create probe this project.",
  [Permission.DeleteProjectProbe]:
    "This permission can delete probe of this project.",
  [Permission.EditProjectProbe]:
    "This permission can edit probe of this project.",
  [Permission.ReadProjectProbe]:
    "This permission can read probe of this project.",
  [Permission.CreateProjectAIAgent]:
    "This permission can create AI agents for this project.",
  [Permission.DeleteProjectAIAgent]:
    "This permission can delete AI agents of this project.",
  [Permission.EditProjectAIAgent]:
    "This permission can edit AI agents of this project.",
  [Permission.ReadProjectAIAgent]:
    "This permission can read AI agents of this project.",
  [Permission.CreateProjectAIAgentTask]:
    "This permission can create AI agent fix task pull request records for this project.",
  [Permission.DeleteProjectAIAgentTask]:
    "This permission can delete AI agent fix task pull request records of this project.",
  [Permission.EditProjectAIAgentTask]:
    "This permission can edit AI agent fix task pull request records of this project.",
  [Permission.ReadProjectAIAgentTask]:
    "This permission can read AI agent fix tasks and their pull requests of this project.",
  [Permission.CreateProjectLlm]:
    "This permission can create LLM configurations for this project.",
  [Permission.DeleteProjectLlm]:
    "This permission can delete LLM configurations of this project.",
  [Permission.EditProjectLlm]:
    "This permission can edit LLM configurations of this project.",
  [Permission.ReadProjectLlm]:
    "This permission can read LLM configurations of this project.",
  [Permission.CreateTelemetryService]:
    "This permission can create the inventory's items in this project.",
  [Permission.DeleteTelemetryService]:
    "This permission can delete the inventory's items in this project.",
  [Permission.EditTelemetryService]:
    "This permission can edit the inventory's items in this project.",
  [Permission.ReadTelemetryService]:
    "This permission can read the inventory's items in this project.",
  [Permission.CreateMonitorGroupResource]:
    "This permission can create monitor group resource.",
  [Permission.DeleteMonitorGroupResource]:
    "This permission can delete monitor group resource.",
  [Permission.EditMonitorGroupResource]:
    "This permission can edit monitor group resource.",
  [Permission.ReadMonitorGroupResource]:
    "This permission can read monitor group resource.",
  [Permission.CreateOnCallDutyPolicyCustomField]:
    "This permission can create On-Call Policy Custom Field this project.",
  [Permission.DeleteOnCallDutyPolicyCustomField]:
    "This permission can delete On-Call Policy Custom Field of this project.",
  [Permission.EditOnCallDutyPolicyCustomField]:
    "This permission can edit On-Call Policy Custom Field of this project.",
  [Permission.ReadOnCallDutyPolicyCustomField]:
    "This permission can read On-Call Policy Custom Field of this project.",
  [Permission.CreateOnCallDutyPolicyScheduleLayer]:
    "This permission can add layers to the on-call schedules of this project, and add people to a layer.",
  [Permission.DeleteOnCallDutyPolicyScheduleLayer]:
    "This permission can delete layers of the on-call schedules of this project, and take people out of a layer.",
  [Permission.EditOnCallDutyPolicyScheduleLayer]:
    "This permission can edit layers of the on-call schedules of this project, and change the order the people of a layer take turns in.",
  [Permission.ReadOnCallDutyPolicyScheduleLayer]:
    "This permission can read the layers of the on-call schedules of this project, and who is in each.",
  [Permission.CreateOnCallDutyPolicyScheduleLayerUser]:
    "Grants nothing: people are added to a layer of an on-call schedule with Create On-Call Schedule Layer, so no record checks this permission.",
  [Permission.DeleteOnCallDutyPolicyScheduleLayerUser]:
    "Grants nothing: people are taken out of a layer of an on-call schedule with Delete On-Call Schedule Layer, so no record checks this permission.",
  [Permission.EditOnCallDutyPolicyScheduleLayerUser]:
    "Grants nothing: the order the people of a layer take turns in is changed with Edit On-Call Schedule Layer, so no record checks this permission.",
  [Permission.ReadOnCallDutyPolicyScheduleLayerUser]:
    "Grants nothing: who is in a layer of an on-call schedule is read with Read On-Call Schedule Layer, so no record checks this permission.",
  [Permission.CreateMonitorCustomField]:
    "This permission can create Monitor Custom Field this project.",
  [Permission.DeleteMonitorCustomField]:
    "This permission can delete Monitor Custom Field of this project.",
  [Permission.EditMonitorCustomField]:
    "This permission can edit Monitor Custom Field of this project.",
  [Permission.ReadMonitorCustomField]:
    "This permission can read Monitor Custom Field of this project.",
  [Permission.CreateTeamCustomField]:
    "This permission can create Team Custom Field this project.",
  [Permission.DeleteTeamCustomField]:
    "This permission can delete Team Custom Field of this project.",
  [Permission.EditTeamCustomField]:
    "This permission can edit Team Custom Field of this project.",
  [Permission.ReadTeamCustomField]:
    "This permission can read Team Custom Field of this project.",
  [Permission.CreateIncidentCustomField]:
    "This permission can create Incident Custom Field this project.",
  [Permission.DeleteIncidentCustomField]:
    "This permission can delete Incident Custom Field of this project.",
  [Permission.EditIncidentCustomField]:
    "This permission can edit Incident Custom Field of this project.",
  [Permission.ReadIncidentCustomField]:
    "This permission can read Incident Custom Field of this project.",
  [Permission.CreateAlertCustomField]:
    "This permission can create Alert Custom Field this project.",
  [Permission.DeleteAlertCustomField]:
    "This permission can delete Alert Custom Field of this project.",
  [Permission.EditAlertCustomField]:
    "This permission can edit Alert Custom Field of this project.",
  [Permission.ReadAlertCustomField]:
    "This permission can read Alert Custom Field of this project.",
  [Permission.CreateTeamMemberCustomField]:
    "This permission can create Team Member Custom Field for this project.",
  [Permission.DeleteTeamMemberCustomField]:
    "This permission can delete Team Member Custom Field of this project.",
  [Permission.EditTeamMemberCustomField]:
    "This permission can edit Team Member Custom Field of this project.",
  [Permission.ReadTeamMemberCustomField]:
    "This permission can read Team Member Custom Field of this project.",
  [Permission.CreateStatusPageCustomField]:
    "This permission can create Status Page Custom Field this project.",
  [Permission.DeleteStatusPageCustomField]:
    "This permission can delete Status Page Custom Field of this project.",
  [Permission.EditStatusPageCustomField]:
    "This permission can edit Status Page Custom Field of this project.",
  [Permission.ReadStatusPageCustomField]:
    "This permission can read Status Page Custom Field of this project.",
  [Permission.CreateScheduledMaintenanceCustomField]:
    "This permission can create Scheduled Maintenance Custom Field this project.",
  [Permission.DeleteScheduledMaintenanceCustomField]:
    "This permission can delete Scheduled Maintenance Custom Field of this project.",
  [Permission.EditScheduledMaintenanceCustomField]:
    "This permission can edit Scheduled Maintenance Custom Field of this project.",
  [Permission.ReadScheduledMaintenanceCustomField]:
    "This permission can read Scheduled Maintenance Custom Field of this project.",
  [Permission.ReadSmsLog]: "This permission can read SMS Log of this project.",
  [Permission.ReadWhatsAppLog]:
    "This permission can read WhatsApp Log of this project.",
  [Permission.ReadTelegramLog]:
    "This permission can read Telegram Log of this project.",
  [Permission.ReadCallLog]:
    "This permission can read Call Logs of this project.",
  [Permission.ReadPushLog]:
    "This permission can read Push Notification Logs of this project.",
  [Permission.ReadWebhookLog]:
    "This permission can read outbound Webhook request Logs of this project.",
  [Permission.ReadWorkspaceNotificationLog]:
    "This permission can read Workspace Notification Logs (Slack / Microsoft Teams) of this project.",
  [Permission.ReadLlmLog]: "This permission can read LLM Logs of this project.",
  [Permission.CreateMonitorProbe]:
    "This permission can create Monitor Probe this project.",
  [Permission.DeleteMonitorProbe]:
    "This permission can delete Monitor Probe of this project.",
  [Permission.EditMonitorProbe]:
    "This permission can edit Monitor Probe of this project.",
  [Permission.ReadMonitorProbe]:
    "This permission can read Monitor Probe of this project.",
  [Permission.CreateTelemetryServiceLog]:
    "This permission can create the logs of this project.",
  [Permission.DeleteTelemetryServiceLog]:
    "This permission can delete the logs of this project.",
  [Permission.EditTelemetryServiceLog]:
    "This permission can edit the logs of this project.",
  [Permission.ReadTelemetryServiceLog]:
    "This permission can read the logs of this project.",
  [Permission.CreateSecurityEvent]:
    "This permission can create Security Events in this project.",
  [Permission.DeleteSecurityEvent]:
    "This permission can delete Security Events of this project.",
  [Permission.EditSecurityEvent]:
    "This permission can edit Security Events of this project.",
  [Permission.ReadSecurityEvent]:
    "This permission can read Security Events of this project.",
  [Permission.CreateProjectDetectionRule]:
    "This permission can create Detection Rules in this project.",
  [Permission.DeleteProjectDetectionRule]:
    "This permission can delete Detection Rules of this project.",
  [Permission.EditProjectDetectionRule]:
    "This permission can edit Detection Rules of this project.",
  [Permission.ReadProjectDetectionRule]:
    "This permission can read Detection Rules of this project.",
  [Permission.CreateProjectThreatIntelFeed]:
    "This permission can create Threat Intel Feeds in this project.",
  [Permission.DeleteProjectThreatIntelFeed]:
    "This permission can delete Threat Intel Feeds of this project.",
  [Permission.EditProjectThreatIntelFeed]:
    "This permission can edit Threat Intel Feeds of this project.",
  [Permission.ReadProjectThreatIntelFeed]:
    "This permission can read Threat Intel Feeds of this project.",
  [Permission.CreateSecurityCase]:
    "This permission can create Security Cases in this project.",
  [Permission.DeleteSecurityCase]:
    "This permission can delete Security Cases of this project.",
  [Permission.EditSecurityCase]:
    "This permission can edit Security Cases of this project: assign them, change their status and priority, and close them.",
  [Permission.ReadSecurityCase]:
    "This permission can read Security Cases of this project.",
  [Permission.CreateSecurityCaseNote]:
    "This permission can add notes to Security Cases of this project.",
  [Permission.DeleteSecurityCaseNote]:
    "This permission can delete notes of Security Cases of this project.",
  [Permission.EditSecurityCaseNote]:
    "This permission can edit notes of Security Cases of this project.",
  [Permission.ReadSecurityCaseNote]:
    "This permission can read notes of Security Cases of this project.",
  [Permission.ReadSecurityCaseFeed]:
    "This permission can read the feed of Security Cases of this project: what happened on each case and when.",
  [Permission.CreateSecurityCaseTask]:
    "This permission can add tasks to Security Cases of this project.",
  [Permission.DeleteSecurityCaseTask]:
    "This permission can delete tasks of Security Cases of this project.",
  [Permission.EditSecurityCaseTask]:
    "This permission can edit tasks of Security Cases of this project: rename them, assign them and mark them done.",
  [Permission.ReadSecurityCaseTask]:
    "This permission can read tasks of Security Cases of this project.",
  [Permission.ReadSecurityCaseStepCheck]:
    "This permission can read what OneUptime found when it checked the steps of Security Cases' Response Plans of this project, and the evidence for it.",
  [Permission.CreateSecurityCasePullRequest]:
    "This permission can link a pull request to a Security Case of this project as its fix, for OneUptime to follow to its deploy.",
  [Permission.DeleteSecurityCasePullRequest]:
    "This permission can take a pull request linked to a Security Case of this project off it.",
  [Permission.ReadSecurityCasePullRequest]:
    "This permission can read the pull requests linked to Security Cases of this project, and whether each merged and shipped.",
  [Permission.ReadSecurityCaseAiAction]:
    "This permission can read what OneUptime AI did, asked a person about or left to a person on the Security Cases of this project it works, and why.",
  [Permission.CreateSecurityCaseEvidence]:
    "This permission can add evidence - files and links - to Security Cases of this project.",
  [Permission.DeleteSecurityCaseEvidence]:
    "This permission can remove evidence from Security Cases of this project.",
  [Permission.EditSecurityCaseEvidence]:
    "This permission can rename the evidence of Security Cases of this project and change its description. What a piece of evidence holds never changes.",
  [Permission.ReadSecurityCaseEvidence]:
    "This permission can read and download the evidence of Security Cases of this project.",
  [Permission.CreateSecurityCaseStatus]:
    "This permission can add Security Case Statuses to this project.",
  [Permission.DeleteSecurityCaseStatus]:
    "This permission can delete Security Case Statuses of this project that no case is in.",
  [Permission.EditSecurityCaseStatus]:
    "This permission can rename, recolour, reorder and archive Security Case Statuses of this project.",
  [Permission.ReadSecurityCaseStatus]:
    "This permission can read Security Case Statuses of this project.",
  [Permission.CreateSecurityCasePriority]:
    "This permission can add Security Case Priorities to this project.",
  [Permission.DeleteSecurityCasePriority]:
    "This permission can delete Security Case Priorities of this project that no case is at.",
  [Permission.EditSecurityCasePriority]:
    "This permission can rename, recolour, reorder and archive Security Case Priorities of this project.",
  [Permission.ReadSecurityCasePriority]:
    "This permission can read Security Case Priorities of this project.",
  [Permission.CreateSecurityCaseNoteTemplate]:
    "This permission can add Security Case Note Templates to this project.",
  [Permission.DeleteSecurityCaseNoteTemplate]:
    "This permission can delete Security Case Note Templates of this project.",
  [Permission.EditSecurityCaseNoteTemplate]:
    "This permission can edit Security Case Note Templates of this project.",
  [Permission.ReadSecurityCaseNoteTemplate]:
    "This permission can read Security Case Note Templates of this project, and pick them when writing a case's note.",
  [Permission.CreateSecurityCaseCustomField]:
    "This permission can add Security Case Custom Fields to this project.",
  [Permission.DeleteSecurityCaseCustomField]:
    "This permission can delete Security Case Custom Fields of this project.",
  [Permission.EditSecurityCaseCustomField]:
    "This permission can edit Security Case Custom Fields of this project.",
  [Permission.ReadSecurityCaseCustomField]:
    "This permission can read Security Case Custom Fields of this project.",
  [Permission.DeleteSecurityDetection]:
    "This permission can delete Security Detections of this project.",
  [Permission.ReadSecurityDetection]:
    "This permission can read Security Detections of this project: the signals each case is made of.",
  [Permission.CreateSecurityPlaybook]:
    "This permission can create Security Playbooks in this project.",
  [Permission.DeleteSecurityPlaybook]:
    "This permission can delete Security Playbooks of this project.",
  [Permission.EditSecurityPlaybook]:
    "This permission can edit Security Playbooks of this project.",
  [Permission.ReadSecurityPlaybook]:
    "This permission can read Security Playbooks of this project.",
  [Permission.CreateSecurityPlaybookRun]:
    "This permission can run Security Playbooks on Security Cases of this project.",
  [Permission.EditSecurityPlaybookRun]:
    "This permission can approve, reject and cancel the steps of Security Playbook runs of this project.",
  [Permission.ReadSecurityPlaybookRun]:
    "This permission can read Security Playbook runs of this project.",
  [Permission.CreateSecurityBlock]:
    "This permission can block IP addresses and ranges on the Blocklist of this project, except the project's protected addresses.",
  [Permission.EditSecurityBlock]:
    "This permission can lift and extend the blocks on the Blocklist of this project.",
  [Permission.ReadSecurityBlock]:
    "This permission can read the Blocklist of this project: what is blocked, why, until when and where it is enforced.",
  [Permission.CreateSecurityBlocklistFeed]:
    "This permission can create the Blocklist feeds of this project: the secret URLs firewalls and proxies read the Blocklist from.",
  [Permission.DeleteSecurityBlocklistFeed]:
    "This permission can delete the Blocklist feeds of this project, which stops their URLs working.",
  [Permission.EditSecurityBlocklistFeed]:
    "This permission can change, rotate and revoke the secrets of the Blocklist feeds of this project.",
  [Permission.ReadSecurityBlocklistFeed]:
    "This permission can read the Blocklist feeds of this project and when each firewall last fetched one, never their secrets.",
  [Permission.CreateSecurityUserErasureRequest]:
    "This permission can erase a person from Security Events' user vault, for example to satisfy a right-to-erasure request: the vault never names them again, and the events, cases and proposals it named them in show the token instead.",
  [Permission.ReadSecurityUserErasureRequest]:
    "This permission can read Security Events' erasure requests and what each one changed. They never name the person.",
  [Permission.CreateDataStore]:
    "This permission can create Data Stores of this project.",
  [Permission.DeleteDataStore]:
    "This permission can delete Data Stores of this project.",
  [Permission.EditDataStore]:
    "This permission can edit Data Stores of this project.",
  [Permission.ReadDataStore]:
    "This permission can read Data Stores of this project.",
  [Permission.DeleteDataStoreFinding]:
    "This permission can delete Data Store Findings of this project.",
  [Permission.EditDataStoreFinding]:
    "This permission can edit Data Store Findings of this project.",
  [Permission.ReadDataStoreFinding]:
    "This permission can read Data Store Findings of this project.",
  [Permission.DeleteDataStoreAccess]:
    "This permission can delete Data Store Access entries of this project.",
  [Permission.ReadDataStoreAccess]:
    "This permission can read Data Store Access entries of this project.",
  [Permission.ReadDataSecurityIdentity]:
    "This permission can read the identities that can reach this project's data stores.",
  [Permission.DeleteDataSecurityFlow]:
    "This permission can delete Data Flows of this project.",
  [Permission.ReadDataSecurityFlow]:
    "This permission can read Data Flows of this project.",
  [Permission.DeleteDataSecurityIssue]:
    "This permission can delete Data Security Issues of this project.",
  [Permission.EditDataSecurityIssue]:
    "This permission can edit Data Security Issues of this project.",
  [Permission.ReadDataSecurityIssue]:
    "This permission can read Data Security Issues of this project.",
  [Permission.ReadDataSecurityIssueFeed]:
    "This permission can read the timelines of Data Security Issues of this project: what happened on each issue and when.",
  [Permission.ReadDataSecurityAiProposal]:
    "This permission can read what OneUptime AI proposes for the Data Security Issues of this project, and what it did without asking. Approving one takes the permission to make the change itself.",
  [Permission.ReadDataSecurityAiDecision]:
    "This permission can read why OneUptime AI did, or did not, act on each Data Security Issue of this project.",
  [Permission.DeleteDataSecurityScan]:
    "This permission can delete Data Security Scans of this project.",
  [Permission.ReadDataSecurityScan]:
    "This permission can read Data Security Scans of this project.",
  [Permission.CreateDataSecurityCustomDataType]:
    "This permission can create Custom Data Types of this project.",
  [Permission.DeleteDataSecurityCustomDataType]:
    "This permission can delete Custom Data Types of this project.",
  [Permission.EditDataSecurityCustomDataType]:
    "This permission can edit Custom Data Types of this project.",
  [Permission.ReadDataSecurityCustomDataType]:
    "This permission can read Custom Data Types of this project.",
  [Permission.CreateDataSecurityCheckSetting]:
    "This permission can create Data Security Check Settings of this project.",
  [Permission.DeleteDataSecurityCheckSetting]:
    "This permission can delete Data Security Check Settings of this project.",
  [Permission.EditDataSecurityCheckSetting]:
    "This permission can edit Data Security Check Settings of this project.",
  [Permission.ReadDataSecurityCheckSetting]:
    "This permission can read Data Security Check Settings of this project.",
  [Permission.CreateDataSecurityResidencyRule]:
    "This permission can create Residency Rules of this project.",
  [Permission.DeleteDataSecurityResidencyRule]:
    "This permission can delete Residency Rules of this project.",
  [Permission.EditDataSecurityResidencyRule]:
    "This permission can edit Residency Rules of this project.",
  [Permission.ReadDataSecurityResidencyRule]:
    "This permission can read Residency Rules of this project.",
  [Permission.CreateDataSecuritySetting]:
    "This permission can create Data Security Settings of this project.",
  [Permission.DeleteDataSecuritySetting]:
    "This permission can delete Data Security Settings of this project.",
  [Permission.EditDataSecuritySetting]:
    "This permission can edit Data Security Settings of this project.",
  [Permission.ReadDataSecuritySetting]:
    "This permission can read Data Security Settings of this project.",
  [Permission.CreateDataStoreOwnerUser]:
    "This permission can create Data Store User Owners of this project.",
  [Permission.DeleteDataStoreOwnerUser]:
    "This permission can delete Data Store User Owners of this project.",
  [Permission.EditDataStoreOwnerUser]:
    "This permission can edit Data Store User Owners of this project.",
  [Permission.ReadDataStoreOwnerUser]:
    "This permission can read Data Store User Owners of this project.",
  [Permission.CreateDataStoreOwnerTeam]:
    "This permission can create Data Store Team Owners of this project.",
  [Permission.DeleteDataStoreOwnerTeam]:
    "This permission can delete Data Store Team Owners of this project.",
  [Permission.EditDataStoreOwnerTeam]:
    "This permission can edit Data Store Team Owners of this project.",
  [Permission.ReadDataStoreOwnerTeam]:
    "This permission can read Data Store Team Owners of this project.",
  [Permission.CreateDataStoreOwnerRule]:
    "This permission can create Data Store Owner Rules of this project.",
  [Permission.DeleteDataStoreOwnerRule]:
    "This permission can delete Data Store Owner Rules of this project.",
  [Permission.EditDataStoreOwnerRule]:
    "This permission can edit Data Store Owner Rules of this project.",
  [Permission.ReadDataStoreOwnerRule]:
    "This permission can read Data Store Owner Rules of this project.",
  [Permission.CreateDataStoreLabelRule]:
    "This permission can create Data Store Label Rules of this project.",
  [Permission.DeleteDataStoreLabelRule]:
    "This permission can delete Data Store Label Rules of this project.",
  [Permission.EditDataStoreLabelRule]:
    "This permission can edit Data Store Label Rules of this project.",
  [Permission.ReadDataStoreLabelRule]:
    "This permission can read Data Store Label Rules of this project.",
  [Permission.CreateDataAssetOwnerUser]:
    "This permission can create Table User Owners of this project.",
  [Permission.DeleteDataAssetOwnerUser]:
    "This permission can delete Table User Owners of this project.",
  [Permission.EditDataAssetOwnerUser]:
    "This permission can edit Table User Owners of this project.",
  [Permission.ReadDataAssetOwnerUser]:
    "This permission can read Table User Owners of this project.",
  [Permission.CreateDataAssetOwnerTeam]:
    "This permission can create Table Team Owners of this project.",
  [Permission.DeleteDataAssetOwnerTeam]:
    "This permission can delete Table Team Owners of this project.",
  [Permission.EditDataAssetOwnerTeam]:
    "This permission can edit Table Team Owners of this project.",
  [Permission.ReadDataAssetOwnerTeam]:
    "This permission can read Table Team Owners of this project.",
  [Permission.CreateDataPipelineOwnerUser]:
    "This permission can create Pipeline User Owners of this project.",
  [Permission.DeleteDataPipelineOwnerUser]:
    "This permission can delete Pipeline User Owners of this project.",
  [Permission.EditDataPipelineOwnerUser]:
    "This permission can edit Pipeline User Owners of this project.",
  [Permission.ReadDataPipelineOwnerUser]:
    "This permission can read Pipeline User Owners of this project.",
  [Permission.CreateDataPipelineOwnerTeam]:
    "This permission can create Pipeline Team Owners of this project.",
  [Permission.DeleteDataPipelineOwnerTeam]:
    "This permission can delete Pipeline Team Owners of this project.",
  [Permission.EditDataPipelineOwnerTeam]:
    "This permission can edit Pipeline Team Owners of this project.",
  [Permission.ReadDataPipelineOwnerTeam]:
    "This permission can read Pipeline Team Owners of this project.",
  [Permission.CreateDataAssetOwnerRule]:
    "This permission can create Table Owner Rules of this project.",
  [Permission.DeleteDataAssetOwnerRule]:
    "This permission can delete Table Owner Rules of this project.",
  [Permission.EditDataAssetOwnerRule]:
    "This permission can edit Table Owner Rules of this project.",
  [Permission.ReadDataAssetOwnerRule]:
    "This permission can read Table Owner Rules of this project.",
  [Permission.CreateDataPipelineOwnerRule]:
    "This permission can create Pipeline Owner Rules of this project.",
  [Permission.DeleteDataPipelineOwnerRule]:
    "This permission can delete Pipeline Owner Rules of this project.",
  [Permission.EditDataPipelineOwnerRule]:
    "This permission can edit Pipeline Owner Rules of this project.",
  [Permission.ReadDataPipelineOwnerRule]:
    "This permission can read Pipeline Owner Rules of this project.",
  [Permission.CreateDataAssetLabelRule]:
    "This permission can create Table Label Rules of this project.",
  [Permission.DeleteDataAssetLabelRule]:
    "This permission can delete Table Label Rules of this project.",
  [Permission.EditDataAssetLabelRule]:
    "This permission can edit Table Label Rules of this project.",
  [Permission.ReadDataAssetLabelRule]:
    "This permission can read Table Label Rules of this project.",
  [Permission.CreateDataStoreFeed]:
    "This permission can add items to the feeds of Data Stores of this project.",
  [Permission.ReadDataStoreFeed]:
    "This permission can read the feeds of Data Stores of this project: what happened to each store and when.",
  [Permission.CreateProjectLogPipeline]:
    "This permission can create Log Pipelines in this project.",
  [Permission.DeleteProjectLogPipeline]:
    "This permission can delete Log Pipelines of this project.",
  [Permission.EditProjectLogPipeline]:
    "This permission can edit Log Pipelines of this project.",
  [Permission.ReadProjectLogPipeline]:
    "This permission can read Log Pipelines of this project.",
  [Permission.CreateProjectLogPipelineProcessor]:
    "This permission can create Log Pipeline Processors in this project.",
  [Permission.DeleteProjectLogPipelineProcessor]:
    "This permission can delete Log Pipeline Processors of this project.",
  [Permission.EditProjectLogPipelineProcessor]:
    "This permission can edit Log Pipeline Processors of this project.",
  [Permission.ReadProjectLogPipelineProcessor]:
    "This permission can read Log Pipeline Processors of this project.",
  [Permission.CreateProjectLogDropFilter]:
    "This permission can create Log Drop Filters in this project.",
  [Permission.DeleteProjectLogDropFilter]:
    "This permission can delete Log Drop Filters of this project.",
  [Permission.EditProjectLogDropFilter]:
    "This permission can edit Log Drop Filters of this project.",
  [Permission.ReadProjectLogDropFilter]:
    "This permission can read Log Drop Filters of this project.",
  [Permission.CreateProjectLogScrubRule]:
    "This permission can create Log Scrub Rules in this project.",
  [Permission.DeleteProjectLogScrubRule]:
    "This permission can delete Log Scrub Rules of this project.",
  [Permission.EditProjectLogScrubRule]:
    "This permission can edit Log Scrub Rules of this project.",
  [Permission.ReadProjectLogScrubRule]:
    "This permission can read Log Scrub Rules of this project.",
  [Permission.CreateProjectLogRecordingRule]:
    "This permission can create Log Recording Rules (derived metrics from logs) in this project.",
  [Permission.DeleteProjectLogRecordingRule]:
    "This permission can delete Log Recording Rules of this project.",
  [Permission.EditProjectLogRecordingRule]:
    "This permission can edit Log Recording Rules of this project.",
  [Permission.ReadProjectLogRecordingRule]:
    "This permission can read Log Recording Rules of this project.",
  [Permission.CreateProjectMetricPipelineRule]:
    "This permission can create Metric Pipeline Rules in this project.",
  [Permission.DeleteProjectMetricPipelineRule]:
    "This permission can delete Metric Pipeline Rules of this project.",
  [Permission.EditProjectMetricPipelineRule]:
    "This permission can edit Metric Pipeline Rules of this project.",
  [Permission.ReadProjectMetricPipelineRule]:
    "This permission can read Metric Pipeline Rules of this project.",
  [Permission.CreateProjectLlmCostBudget]:
    "This permission can create LLM Cost Budgets in this project.",
  [Permission.DeleteProjectLlmCostBudget]:
    "This permission can delete LLM Cost Budgets of this project.",
  [Permission.EditProjectLlmCostBudget]:
    "This permission can edit LLM Cost Budgets of this project.",
  [Permission.ReadProjectLlmCostBudget]:
    "This permission can read LLM Cost Budgets of this project.",
  [Permission.CreateProjectLlmModelPrice]:
    "This permission can create LLM Model Prices in this project.",
  [Permission.DeleteProjectLlmModelPrice]:
    "This permission can delete LLM Model Prices of this project.",
  [Permission.EditProjectLlmModelPrice]:
    "This permission can edit LLM Model Prices of this project.",
  [Permission.ReadProjectLlmModelPrice]:
    "This permission can read LLM Model Prices of this project.",
  [Permission.CreateProjectMetricRecordingRule]:
    "This permission can create Metric Recording Rules (derived metrics) in this project.",
  [Permission.DeleteProjectMetricRecordingRule]:
    "This permission can delete Metric Recording Rules of this project.",
  [Permission.EditProjectMetricRecordingRule]:
    "This permission can edit Metric Recording Rules of this project.",
  [Permission.ReadProjectMetricRecordingRule]:
    "This permission can read Metric Recording Rules of this project.",
  [Permission.CreateProjectTracePipeline]:
    "This permission can create Trace Pipelines in this project.",
  [Permission.DeleteProjectTracePipeline]:
    "This permission can delete Trace Pipelines of this project.",
  [Permission.EditProjectTracePipeline]:
    "This permission can edit Trace Pipelines of this project.",
  [Permission.ReadProjectTracePipeline]:
    "This permission can read Trace Pipelines of this project.",
  [Permission.CreateProjectTracePipelineProcessor]:
    "This permission can create Trace Pipeline Processors in this project.",
  [Permission.DeleteProjectTracePipelineProcessor]:
    "This permission can delete Trace Pipeline Processors of this project.",
  [Permission.EditProjectTracePipelineProcessor]:
    "This permission can edit Trace Pipeline Processors of this project.",
  [Permission.ReadProjectTracePipelineProcessor]:
    "This permission can read Trace Pipeline Processors of this project.",
  [Permission.CreateProjectTraceDropFilter]:
    "This permission can create Trace Drop Filters in this project.",
  [Permission.DeleteProjectTraceDropFilter]:
    "This permission can delete Trace Drop Filters of this project.",
  [Permission.EditProjectTraceDropFilter]:
    "This permission can edit Trace Drop Filters of this project.",
  [Permission.ReadProjectTraceDropFilter]:
    "This permission can read Trace Drop Filters of this project.",
  [Permission.CreateProjectTraceScrubRule]:
    "This permission can create Trace Scrub Rules in this project.",
  [Permission.DeleteProjectTraceScrubRule]:
    "This permission can delete Trace Scrub Rules of this project.",
  [Permission.EditProjectTraceScrubRule]:
    "This permission can edit Trace Scrub Rules of this project.",
  [Permission.ReadProjectTraceScrubRule]:
    "This permission can read Trace Scrub Rules of this project.",
  [Permission.CreateProjectTraceRecordingRule]:
    "This permission can create Trace Recording Rules (derived metrics from spans) in this project.",
  [Permission.DeleteProjectTraceRecordingRule]:
    "This permission can delete Trace Recording Rules of this project.",
  [Permission.EditProjectTraceRecordingRule]:
    "This permission can edit Trace Recording Rules of this project.",
  [Permission.ReadProjectTraceRecordingRule]:
    "This permission can read Trace Recording Rules of this project.",
  [Permission.CreateTelemetryException]:
    "This permission can create the exceptions of this project.",
  [Permission.DeleteTelemetryException]:
    "This permission can delete the exceptions of this project.",
  [Permission.EditTelemetryException]:
    "This permission can edit the exceptions of this project.",
  [Permission.ReadTelemetryException]:
    "This permission can read the exceptions of this project.",
  [Permission.CreateTelemetrySourceMap]:
    "This permission can upload source maps for telemetry services of this project.",
  [Permission.DeleteTelemetrySourceMap]:
    "This permission can delete source maps for telemetry services of this project.",
  [Permission.EditTelemetrySourceMap]:
    "This permission can edit source maps for telemetry services of this project.",
  [Permission.ReadTelemetrySourceMap]:
    "This permission can read source maps for telemetry services of this project.",
  [Permission.CreateTelemetryDsym]:
    "This permission can upload the dSYMs of this project's iOS apps.",
  [Permission.DeleteTelemetryDsym]:
    "This permission can delete the dSYMs of this project's iOS apps.",
  [Permission.EditTelemetryDsym]:
    "This permission can edit the dSYMs of this project's iOS apps.",
  [Permission.ReadTelemetryDsym]:
    "This permission can read the dSYMs of this project's iOS apps, the function symbols of each build included.",
  [Permission.CreateProbeOwnerTeam]:
    "This permission can create owners for probes.",
  [Permission.DeleteProbeOwnerTeam]:
    "This permission can delete owners for probes",
  [Permission.EditProbeOwnerTeam]: "This permission can edit owners for probes",
  [Permission.ReadProbeOwnerTeam]: "This permission can read owners for probes",
  [Permission.CreateProbeOwnerUser]:
    "This permission can create owners for probes.",
  [Permission.DeleteProbeOwnerUser]:
    "This permission can delete owners for probes",
  [Permission.EditProbeOwnerUser]: "This permission can edit owners for probes",
  [Permission.ReadProbeOwnerUser]: "This permission can read owners for probes",
  [Permission.CreateAIAgentOwnerTeam]:
    "This permission can create team owners for AI agents.",
  [Permission.DeleteAIAgentOwnerTeam]:
    "This permission can delete team owners for AI agents",
  [Permission.EditAIAgentOwnerTeam]:
    "This permission can edit team owners for AI agents",
  [Permission.ReadAIAgentOwnerTeam]:
    "This permission can read team owners for AI agents",
  [Permission.CreateAIAgentOwnerUser]:
    "This permission can create user owners for AI agents.",
  [Permission.DeleteAIAgentOwnerUser]:
    "This permission can delete user owners for AI agents",
  [Permission.EditAIAgentOwnerUser]:
    "This permission can edit user owners for AI agents",
  [Permission.ReadAIAgentOwnerUser]:
    "This permission can read user owners for AI agents",
  [Permission.CreateKubernetesCluster]:
    "This permission can create Kubernetes Cluster in this project.",
  [Permission.DeleteKubernetesCluster]:
    "This permission can delete Kubernetes Cluster of this project.",
  [Permission.EditKubernetesCluster]:
    "This permission can edit Kubernetes Cluster of this project.",
  [Permission.ReadKubernetesCluster]:
    "This permission can read Kubernetes Cluster of this project.",
  [Permission.CreateDockerHost]:
    "This permission can create Docker Host in this project.",
  [Permission.DeleteDockerHost]:
    "This permission can delete Docker Host of this project.",
  [Permission.EditDockerHost]:
    "This permission can edit Docker Host of this project.",
  [Permission.ReadDockerHost]:
    "This permission can read Docker Host of this project.",
  [Permission.CreateNetworkDevice]:
    "This permission can create Network Device in this project.",
  [Permission.DeleteNetworkDevice]:
    "This permission can delete Network Device of this project.",
  [Permission.EditNetworkDevice]:
    "This permission can edit Network Device of this project.",
  [Permission.ReadNetworkDevice]:
    "This permission can read Network Device of this project.",
  [Permission.CreateNetworkDeviceDiscoveryScan]:
    "This permission can create Network Device Discovery Scan in this project.",
  [Permission.DeleteNetworkDeviceDiscoveryScan]:
    "This permission can delete Network Device Discovery Scan of this project.",
  [Permission.EditNetworkDeviceDiscoveryScan]:
    "This permission can edit Network Device Discovery Scan of this project.",
  [Permission.ReadNetworkDeviceDiscoveryScan]:
    "This permission can read Network Device Discovery Scan of this project.",
  [Permission.CreateNetworkDeviceDiagnostic]:
    "This permission can run an on-demand ping or traceroute against a Network Device of this project.",
  [Permission.DeleteNetworkDeviceDiagnostic]:
    "This permission can delete Network Device Diagnostic of this project.",
  [Permission.EditNetworkDeviceDiagnostic]:
    "This permission can edit Network Device Diagnostic of this project.",
  [Permission.ReadNetworkDeviceDiagnostic]:
    "This permission can read Network Device Diagnostic of this project.",
  [Permission.CreatePacketCapture]:
    "This permission can start and stop packet captures on this project's probes. A capture records the network traffic itself, so give it only to people who need it.",
  [Permission.DeletePacketCapture]:
    "This permission can delete packet captures of this project, and their files.",
  [Permission.ReadPacketCapture]:
    "This permission can see the packet captures of this project: when they ran, on which probe and with which filter. It cannot download their files.",
  [Permission.DownloadPacketCapture]:
    "This permission can download the pcap files of this project's packet captures. The files hold the captured network traffic, which can include passwords and personal data.",
  [Permission.CreateNetworkSite]:
    "This permission can create Network Site in this project.",
  [Permission.DeleteNetworkSite]:
    "This permission can delete Network Site of this project.",
  [Permission.EditNetworkSite]:
    "This permission can edit Network Site of this project.",
  [Permission.ReadNetworkSite]:
    "This permission can read Network Site of this project.",
  [Permission.CreateNetworkSiteOwnerTeam]:
    "This permission can create Network Site Team Owner in this project.",
  [Permission.DeleteNetworkSiteOwnerTeam]:
    "This permission can delete Network Site Team Owner of this project.",
  [Permission.EditNetworkSiteOwnerTeam]:
    "This permission can edit Network Site Team Owner of this project.",
  [Permission.ReadNetworkSiteOwnerTeam]:
    "This permission can read Network Site Team Owner of this project.",
  [Permission.CreateNetworkSiteOwnerUser]:
    "This permission can create Network Site User Owner in this project.",
  [Permission.DeleteNetworkSiteOwnerUser]:
    "This permission can delete Network Site User Owner of this project.",
  [Permission.EditNetworkSiteOwnerUser]:
    "This permission can edit Network Site User Owner of this project.",
  [Permission.ReadNetworkSiteOwnerUser]:
    "This permission can read Network Site User Owner of this project.",
  [Permission.CreateNetworkSiteType]:
    "This permission can create Network Site Type in this project.",
  [Permission.DeleteNetworkSiteType]:
    "This permission can delete Network Site Type of this project.",
  [Permission.EditNetworkSiteType]:
    "This permission can edit Network Site Type of this project.",
  [Permission.ReadNetworkSiteType]:
    "This permission can read Network Site Type of this project.",
  [Permission.CreateNetworkDeviceRole]:
    "This permission can create Network Device Role in this project.",
  [Permission.DeleteNetworkDeviceRole]:
    "This permission can delete Network Device Role of this project.",
  [Permission.EditNetworkDeviceRole]:
    "This permission can edit Network Device Role of this project.",
  [Permission.ReadNetworkDeviceRole]:
    "This permission can read Network Device Role of this project.",
  [Permission.CreateNetworkSnmpCredentialProfile]:
    "This permission can create SNMP Credential Profile in this project.",
  [Permission.DeleteNetworkSnmpCredentialProfile]:
    "This permission can delete SNMP Credential Profile of this project.",
  [Permission.EditNetworkSnmpCredentialProfile]:
    "This permission can edit SNMP Credential Profile of this project.",
  [Permission.ReadNetworkSnmpCredentialProfile]:
    "This permission can read SNMP Credential Profile of this project.",
  [Permission.CreateNetworkAlertPolicy]:
    "This permission can create Network Alert Policy in this project.",
  [Permission.DeleteNetworkAlertPolicy]:
    "This permission can delete Network Alert Policy of this project.",
  [Permission.EditNetworkAlertPolicy]:
    "This permission can edit Network Alert Policy of this project.",
  [Permission.ReadNetworkAlertPolicy]:
    "This permission can read Network Alert Policy of this project.",
  [Permission.CreateRecommendationDismissal]:
    "This permission can dismiss recommendations in this project.",
  [Permission.DeleteRecommendationDismissal]:
    "This permission can restore dismissed recommendations of this project.",
  [Permission.EditRecommendationDismissal]:
    "This permission can edit dismissed recommendations of this project.",
  [Permission.ReadRecommendationDismissal]:
    "This permission can read dismissed recommendations of this project.",
  [Permission.CreateNetworkEndpoint]:
    "This permission can create Network Endpoint in this project.",
  [Permission.DeleteNetworkEndpoint]:
    "This permission can delete Network Endpoint of this project.",
  [Permission.EditNetworkEndpoint]:
    "This permission can edit Network Endpoint of this project.",
  [Permission.ReadNetworkEndpoint]:
    "This permission can read Network Endpoint of this project.",
  [Permission.CreateNetworkSiteStatusTimeline]:
    "This permission can create Network Site Status Timeline in this project.",
  [Permission.DeleteNetworkSiteStatusTimeline]:
    "This permission can delete Network Site Status Timeline of this project.",
  [Permission.EditNetworkSiteStatusTimeline]:
    "This permission can edit Network Site Status Timeline of this project.",
  [Permission.ReadNetworkSiteStatusTimeline]:
    "This permission can read Network Site Status Timeline of this project.",
  [Permission.CreateNetworkSiteLink]:
    "This permission can create Network Site Link in this project.",
  [Permission.DeleteNetworkSiteLink]:
    "This permission can delete Network Site Link of this project.",
  [Permission.EditNetworkSiteLink]:
    "This permission can edit Network Site Link of this project.",
  [Permission.ReadNetworkSiteLink]:
    "This permission can read Network Site Link of this project.",
  [Permission.CreateNetworkDeviceLink]:
    "This permission can create Network Device Link in this project.",
  [Permission.DeleteNetworkDeviceLink]:
    "This permission can delete Network Device Link of this project.",
  [Permission.EditNetworkDeviceLink]:
    "This permission can edit Network Device Link of this project.",
  [Permission.ReadNetworkDeviceLink]:
    "This permission can read Network Device Link of this project.",
  [Permission.CreateNetworkDeviceLinkRule]:
    "This permission can create Network Device Link Rule in this project.",
  [Permission.DeleteNetworkDeviceLinkRule]:
    "This permission can delete Network Device Link Rule of this project.",
  [Permission.EditNetworkDeviceLinkRule]:
    "This permission can edit Network Device Link Rule of this project.",
  [Permission.ReadNetworkDeviceLinkRule]:
    "This permission can read Network Device Link Rule of this project.",
  [Permission.CreateNetworkTopologySuppression]:
    "This permission can hide nodes from the Network Topology map in this project.",
  [Permission.DeleteNetworkTopologySuppression]:
    "This permission can restore hidden nodes to the Network Topology map of this project.",
  [Permission.EditNetworkTopologySuppression]:
    "This permission can edit Network Topology Suppression of this project.",
  [Permission.ReadNetworkTopologySuppression]:
    "This permission can read Network Topology Suppression of this project.",
  [Permission.CreateNetworkSiteAssignmentRule]:
    "This permission can create Network Site Assignment Rule in this project.",
  [Permission.DeleteNetworkSiteAssignmentRule]:
    "This permission can delete Network Site Assignment Rule of this project.",
  [Permission.EditNetworkSiteAssignmentRule]:
    "This permission can edit Network Site Assignment Rule of this project.",
  [Permission.ReadNetworkSiteAssignmentRule]:
    "This permission can read Network Site Assignment Rule of this project.",
  [Permission.CreateNetworkDeviceNamingRule]:
    "This permission can create Network Device Naming Rule in this project.",
  [Permission.DeleteNetworkDeviceNamingRule]:
    "This permission can delete Network Device Naming Rule of this project.",
  [Permission.EditNetworkDeviceNamingRule]:
    "This permission can edit Network Device Naming Rule of this project.",
  [Permission.ReadNetworkDeviceNamingRule]:
    "This permission can read Network Device Naming Rule of this project.",
  [Permission.CreatePodmanHost]:
    "This permission can create Podman Host in this project.",
  [Permission.DeletePodmanHost]:
    "This permission can delete Podman Host of this project.",
  [Permission.EditPodmanHost]:
    "This permission can edit Podman Host of this project.",
  [Permission.ReadPodmanHost]:
    "This permission can read Podman Host of this project.",
  [Permission.CreateProxmoxCluster]:
    "This permission can create Proxmox Cluster in this project.",
  [Permission.CreateXcpNgPool]:
    "This permission can add XCP-ng pools to this project.",
  [Permission.CreateOpenStackCloud]:
    "This permission can create OpenStack Cloud in this project.",
  [Permission.CreateDockerSwarmCluster]:
    "This permission can create Docker Swarm Cluster in this project.",
  [Permission.DeleteProxmoxCluster]:
    "This permission can delete Proxmox Cluster of this project.",
  [Permission.DeleteXcpNgPool]:
    "This permission can delete XCP-ng pools of this project.",
  [Permission.DeleteOpenStackCloud]:
    "This permission can delete OpenStack Cloud of this project.",
  [Permission.DeleteDockerSwarmCluster]:
    "This permission can delete Docker Swarm Cluster of this project.",
  [Permission.EditProxmoxCluster]:
    "This permission can edit Proxmox Cluster of this project.",
  [Permission.EditXcpNgPool]:
    "This permission can edit XCP-ng pools of this project.",
  [Permission.EditOpenStackCloud]:
    "This permission can edit OpenStack Cloud of this project.",
  [Permission.EditDockerSwarmCluster]:
    "This permission can edit Docker Swarm Cluster of this project.",
  [Permission.ReadProxmoxCluster]:
    "This permission can read Proxmox Cluster of this project.",
  [Permission.ReadXcpNgPool]:
    "This permission can read XCP-ng pools of this project.",
  [Permission.ReadOpenStackCloud]:
    "This permission can read OpenStack Cloud of this project.",
  [Permission.ReadDockerSwarmCluster]:
    "This permission can read Docker Swarm Cluster of this project.",
  [Permission.CreateIoTFleet]:
    "This permission can create IoT Fleet in this project.",
  [Permission.DeleteIoTFleet]:
    "This permission can delete IoT Fleet of this project.",
  [Permission.EditIoTFleet]:
    "This permission can edit IoT Fleet of this project.",
  [Permission.ReadIoTFleet]:
    "This permission can read IoT Fleet of this project.",
  [Permission.CreateIoTDeviceCredential]:
    "This permission can create IoT Device Credentials in this project.",
  [Permission.DeleteIoTDeviceCredential]:
    "This permission can delete IoT Device Credentials of this project.",
  [Permission.EditIoTDeviceCredential]:
    "This permission can edit IoT Device Credentials of this project.",
  [Permission.ReadIoTDeviceCredential]:
    "This permission can read IoT Device Credentials of this project.",
  [Permission.CreateCephCluster]:
    "This permission can create Ceph Cluster in this project.",
  [Permission.DeleteCephCluster]:
    "This permission can delete Ceph Cluster of this project.",
  [Permission.EditCephCluster]:
    "This permission can edit Ceph Cluster of this project.",
  [Permission.ReadCephCluster]:
    "This permission can read Ceph Cluster of this project.",
  [Permission.CreateStorageArray]:
    "This permission can create Storage Array in this project.",
  [Permission.DeleteStorageArray]:
    "This permission can delete Storage Array of this project.",
  [Permission.EditStorageArray]:
    "This permission can edit Storage Array of this project.",
  [Permission.ReadStorageArray]:
    "This permission can read Storage Array of this project.",
  [Permission.CreateVMwareVCenter]:
    "This permission can create vCenter in this project.",
  [Permission.DeleteVMwareVCenter]:
    "This permission can delete vCenter of this project.",
  [Permission.EditVMwareVCenter]:
    "This permission can edit vCenter of this project.",
  [Permission.ReadVMwareVCenter]:
    "This permission can read vCenter of this project.",
  [Permission.CreateDatabaseServer]:
    "This permission can create databases in this project.",
  [Permission.DeleteDatabaseServer]:
    "This permission can delete databases of this project.",
  [Permission.EditDatabaseServer]:
    "This permission can edit databases of this project, including their endpoints.",
  [Permission.ReadDatabaseServer]:
    "This permission can read databases of this project, including their endpoints.",
  [Permission.CreateDataAsset]:
    "This permission can create data assets (the tables and views of connected data stores) in this project. OneUptime finds them on its own; this is for adding one by hand.",
  [Permission.DeleteDataAsset]:
    "This permission can delete data assets of this project, with their history.",
  [Permission.EditDataAsset]:
    "This permission can edit data assets of this project: their descriptions and how they are watched.",
  [Permission.ReadDataAsset]:
    "This permission can read data assets of this project: each table's columns, row count, size and when it last changed.",
  [Permission.CreateDataAssetFeed]:
    "This permission can add entries to the timelines of data assets of this project.",
  [Permission.ReadDataAssetFeed]:
    "This permission can read the timelines of data assets of this project: schema changes, tables dropped and restored.",
  [Permission.CreateServerlessFunction]:
    "This permission can create Serverless Function of this project.",
  [Permission.DeleteServerlessFunction]:
    "This permission can delete Serverless Function of this project.",
  [Permission.EditServerlessFunction]:
    "This permission can edit Serverless Function of this project.",
  [Permission.ReadServerlessFunction]:
    "This permission can read Serverless Function of this project.",
  [Permission.CreateServerlessFunctionOwnerTeam]:
    "This permission can create Serverless Function Team Owner of this project.",
  [Permission.DeleteServerlessFunctionOwnerTeam]:
    "This permission can delete Serverless Function Team Owner of this project.",
  [Permission.EditServerlessFunctionOwnerTeam]:
    "This permission can edit Serverless Function Team Owner of this project.",
  [Permission.ReadServerlessFunctionOwnerTeam]:
    "This permission can read Serverless Function Team Owner of this project.",
  [Permission.CreateServerlessFunctionOwnerUser]:
    "This permission can create Serverless Function User Owner of this project.",
  [Permission.DeleteServerlessFunctionOwnerUser]:
    "This permission can delete Serverless Function User Owner of this project.",
  [Permission.EditServerlessFunctionOwnerUser]:
    "This permission can edit Serverless Function User Owner of this project.",
  [Permission.ReadServerlessFunctionOwnerUser]:
    "This permission can read Serverless Function User Owner of this project.",
  [Permission.CreateCloudResource]:
    "This permission can create Cloud Resource of this project.",
  [Permission.DeleteCloudResource]:
    "This permission can delete Cloud Resource of this project.",
  [Permission.EditCloudResource]:
    "This permission can edit Cloud Resource of this project.",
  [Permission.ReadCloudResource]:
    "This permission can read Cloud Resource of this project.",
  [Permission.CreateCloudResourceOwnerTeam]:
    "This permission can create Cloud Resource Team Owner of this project.",
  [Permission.DeleteCloudResourceOwnerTeam]:
    "This permission can delete Cloud Resource Team Owner of this project.",
  [Permission.EditCloudResourceOwnerTeam]:
    "This permission can edit Cloud Resource Team Owner of this project.",
  [Permission.ReadCloudResourceOwnerTeam]:
    "This permission can read Cloud Resource Team Owner of this project.",
  [Permission.CreateCloudResourceOwnerUser]:
    "This permission can create Cloud Resource User Owner of this project.",
  [Permission.DeleteCloudResourceOwnerUser]:
    "This permission can delete Cloud Resource User Owner of this project.",
  [Permission.EditCloudResourceOwnerUser]:
    "This permission can edit Cloud Resource User Owner of this project.",
  [Permission.ReadCloudResourceOwnerUser]:
    "This permission can read Cloud Resource User Owner of this project.",
  [Permission.CreateRumApplication]:
    "This permission can create RUM Application of this project.",
  [Permission.DeleteRumApplication]:
    "This permission can delete RUM Application of this project.",
  [Permission.EditRumApplication]:
    "This permission can edit RUM Application of this project.",
  [Permission.ReadRumApplication]:
    "This permission can read RUM Application of this project.",
  [Permission.CreateRumSessionReplay]:
    "This permission can ingest session replay recordings for this project.",
  [Permission.ReadRumSessionReplay]:
    "This permission can list session replay recordings and their metadata for this project. It does NOT grant the ability to watch a recording.",
  [Permission.ReadRumSessionReplayPayload]:
    "This permission can play back session replay recordings, viewing what a real end user saw on screen. Grant sparingly and separately from listing.",
  [Permission.DeleteRumSessionReplay]:
    "This permission can delete session replay recordings of this project.",
  [Permission.ReadRumSessionReplayAudit]:
    "This permission can read the audit trail of who watched which session replay recording.",
  [Permission.CreateRumSessionErasureRequest]:
    "This permission can request erasure of session replay recordings, for example to satisfy a right-to-erasure request from an end user.",
  [Permission.ReadRumSessionErasureRequest]:
    "This permission can read session replay erasure requests and their completion status.",
  [Permission.CreateRumApplicationOwnerTeam]:
    "This permission can create RUM Application Team Owner of this project.",
  [Permission.DeleteRumApplicationOwnerTeam]:
    "This permission can delete RUM Application Team Owner of this project.",
  [Permission.EditRumApplicationOwnerTeam]:
    "This permission can edit RUM Application Team Owner of this project.",
  [Permission.ReadRumApplicationOwnerTeam]:
    "This permission can read RUM Application Team Owner of this project.",
  [Permission.CreateRumApplicationOwnerUser]:
    "This permission can create RUM Application User Owner of this project.",
  [Permission.DeleteRumApplicationOwnerUser]:
    "This permission can delete RUM Application User Owner of this project.",
  [Permission.EditRumApplicationOwnerUser]:
    "This permission can edit RUM Application User Owner of this project.",
  [Permission.ReadRumApplicationOwnerUser]:
    "This permission can read RUM Application User Owner of this project.",
  [Permission.CreateServerlessFunctionLabelRule]:
    "This permission can create Serverless Function Label Rule of this project.",
  [Permission.DeleteServerlessFunctionLabelRule]:
    "This permission can delete Serverless Function Label Rule of this project.",
  [Permission.EditServerlessFunctionLabelRule]:
    "This permission can edit Serverless Function Label Rule of this project.",
  [Permission.ReadServerlessFunctionLabelRule]:
    "This permission can read Serverless Function Label Rule of this project.",
  [Permission.CreateServerlessFunctionOwnerRule]:
    "This permission can create Serverless Function Owner Rule of this project.",
  [Permission.DeleteServerlessFunctionOwnerRule]:
    "This permission can delete Serverless Function Owner Rule of this project.",
  [Permission.EditServerlessFunctionOwnerRule]:
    "This permission can edit Serverless Function Owner Rule of this project.",
  [Permission.ReadServerlessFunctionOwnerRule]:
    "This permission can read Serverless Function Owner Rule of this project.",
  [Permission.CreateCloudResourceLabelRule]:
    "This permission can create Cloud Resource Label Rule of this project.",
  [Permission.DeleteCloudResourceLabelRule]:
    "This permission can delete Cloud Resource Label Rule of this project.",
  [Permission.EditCloudResourceLabelRule]:
    "This permission can edit Cloud Resource Label Rule of this project.",
  [Permission.ReadCloudResourceLabelRule]:
    "This permission can read Cloud Resource Label Rule of this project.",
  [Permission.CreateCloudResourceOwnerRule]:
    "This permission can create Cloud Resource Owner Rule of this project.",
  [Permission.DeleteCloudResourceOwnerRule]:
    "This permission can delete Cloud Resource Owner Rule of this project.",
  [Permission.EditCloudResourceOwnerRule]:
    "This permission can edit Cloud Resource Owner Rule of this project.",
  [Permission.ReadCloudResourceOwnerRule]:
    "This permission can read Cloud Resource Owner Rule of this project.",
  [Permission.CreateRumApplicationLabelRule]:
    "This permission can create RUM Application Label Rule of this project.",
  [Permission.DeleteRumApplicationLabelRule]:
    "This permission can delete RUM Application Label Rule of this project.",
  [Permission.EditRumApplicationLabelRule]:
    "This permission can edit RUM Application Label Rule of this project.",
  [Permission.ReadRumApplicationLabelRule]:
    "This permission can read RUM Application Label Rule of this project.",
  [Permission.CreateRumApplicationOwnerRule]:
    "This permission can create RUM Application Owner Rule of this project.",
  [Permission.DeleteRumApplicationOwnerRule]:
    "This permission can delete RUM Application Owner Rule of this project.",
  [Permission.EditRumApplicationOwnerRule]:
    "This permission can edit RUM Application Owner Rule of this project.",
  [Permission.ReadRumApplicationOwnerRule]:
    "This permission can read RUM Application Owner Rule of this project.",
  [Permission.CreateKubernetesClusterOwnerTeam]:
    "This permission can create Kubernetes Cluster Team Owner of this project.",
  [Permission.DeleteKubernetesClusterOwnerTeam]:
    "This permission can delete Kubernetes Cluster Team Owner of this project.",
  [Permission.EditKubernetesClusterOwnerTeam]:
    "This permission can edit Kubernetes Cluster Team Owner of this project.",
  [Permission.ReadKubernetesClusterOwnerTeam]:
    "This permission can read Kubernetes Cluster Team Owner of this project.",
  [Permission.CreateKubernetesClusterOwnerUser]:
    "This permission can create Kubernetes Cluster User Owner of this project.",
  [Permission.DeleteKubernetesClusterOwnerUser]:
    "This permission can delete Kubernetes Cluster User Owner of this project.",
  [Permission.EditKubernetesClusterOwnerUser]:
    "This permission can edit Kubernetes Cluster User Owner of this project.",
  [Permission.ReadKubernetesClusterOwnerUser]:
    "This permission can read Kubernetes Cluster User Owner of this project.",
  [Permission.CreateProxmoxClusterOwnerTeam]:
    "This permission can create Proxmox Cluster Team Owner of this project.",
  [Permission.CreateXcpNgPoolOwnerTeam]:
    "This permission can create XCP-ng Pool Team Owner of this project.",
  [Permission.CreateOpenStackCloudOwnerTeam]:
    "This permission can create OpenStack Cloud Team Owner of this project.",
  [Permission.CreateDockerSwarmClusterOwnerTeam]:
    "This permission can create Docker Swarm Cluster Team Owner of this project.",
  [Permission.DeleteProxmoxClusterOwnerTeam]:
    "This permission can delete Proxmox Cluster Team Owner of this project.",
  [Permission.DeleteXcpNgPoolOwnerTeam]:
    "This permission can delete XCP-ng Pool Team Owner of this project.",
  [Permission.DeleteOpenStackCloudOwnerTeam]:
    "This permission can delete OpenStack Cloud Team Owner of this project.",
  [Permission.DeleteDockerSwarmClusterOwnerTeam]:
    "This permission can delete Docker Swarm Cluster Team Owner of this project.",
  [Permission.EditProxmoxClusterOwnerTeam]:
    "This permission can edit Proxmox Cluster Team Owner of this project.",
  [Permission.EditXcpNgPoolOwnerTeam]:
    "This permission can edit XCP-ng Pool Team Owner of this project.",
  [Permission.EditOpenStackCloudOwnerTeam]:
    "This permission can edit OpenStack Cloud Team Owner of this project.",
  [Permission.EditDockerSwarmClusterOwnerTeam]:
    "This permission can edit Docker Swarm Cluster Team Owner of this project.",
  [Permission.ReadProxmoxClusterOwnerTeam]:
    "This permission can read Proxmox Cluster Team Owner of this project.",
  [Permission.ReadXcpNgPoolOwnerTeam]:
    "This permission can read XCP-ng Pool Team Owner of this project.",
  [Permission.ReadOpenStackCloudOwnerTeam]:
    "This permission can read OpenStack Cloud Team Owner of this project.",
  [Permission.ReadDockerSwarmClusterOwnerTeam]:
    "This permission can read Docker Swarm Cluster Team Owner of this project.",
  [Permission.CreateIoTFleetOwnerTeam]:
    "This permission can create IoT Fleet Team Owner of this project.",
  [Permission.DeleteIoTFleetOwnerTeam]:
    "This permission can delete IoT Fleet Team Owner of this project.",
  [Permission.EditIoTFleetOwnerTeam]:
    "This permission can edit IoT Fleet Team Owner of this project.",
  [Permission.ReadIoTFleetOwnerTeam]:
    "This permission can read IoT Fleet Team Owner of this project.",
  [Permission.CreateProxmoxClusterOwnerUser]:
    "This permission can create Proxmox Cluster User Owner of this project.",
  [Permission.CreateXcpNgPoolOwnerUser]:
    "This permission can create XCP-ng Pool User Owner of this project.",
  [Permission.CreateOpenStackCloudOwnerUser]:
    "This permission can create OpenStack Cloud User Owner of this project.",
  [Permission.CreateDockerSwarmClusterOwnerUser]:
    "This permission can create Docker Swarm Cluster User Owner of this project.",
  [Permission.DeleteProxmoxClusterOwnerUser]:
    "This permission can delete Proxmox Cluster User Owner of this project.",
  [Permission.DeleteXcpNgPoolOwnerUser]:
    "This permission can delete XCP-ng Pool User Owner of this project.",
  [Permission.DeleteOpenStackCloudOwnerUser]:
    "This permission can delete OpenStack Cloud User Owner of this project.",
  [Permission.DeleteDockerSwarmClusterOwnerUser]:
    "This permission can delete Docker Swarm Cluster User Owner of this project.",
  [Permission.EditProxmoxClusterOwnerUser]:
    "This permission can edit Proxmox Cluster User Owner of this project.",
  [Permission.EditXcpNgPoolOwnerUser]:
    "This permission can edit XCP-ng Pool User Owner of this project.",
  [Permission.EditOpenStackCloudOwnerUser]:
    "This permission can edit OpenStack Cloud User Owner of this project.",
  [Permission.EditDockerSwarmClusterOwnerUser]:
    "This permission can edit Docker Swarm Cluster User Owner of this project.",
  [Permission.ReadProxmoxClusterOwnerUser]:
    "This permission can read Proxmox Cluster User Owner of this project.",
  [Permission.ReadXcpNgPoolOwnerUser]:
    "This permission can read XCP-ng Pool User Owner of this project.",
  [Permission.ReadOpenStackCloudOwnerUser]:
    "This permission can read OpenStack Cloud User Owner of this project.",
  [Permission.ReadDockerSwarmClusterOwnerUser]:
    "This permission can read Docker Swarm Cluster User Owner of this project.",
  [Permission.CreateIoTFleetOwnerUser]:
    "This permission can create IoT Fleet User Owner of this project.",
  [Permission.DeleteIoTFleetOwnerUser]:
    "This permission can delete IoT Fleet User Owner of this project.",
  [Permission.EditIoTFleetOwnerUser]:
    "This permission can edit IoT Fleet User Owner of this project.",
  [Permission.ReadIoTFleetOwnerUser]:
    "This permission can read IoT Fleet User Owner of this project.",
  [Permission.CreateCephClusterOwnerTeam]:
    "This permission can create Ceph Cluster Team Owner of this project.",
  [Permission.DeleteCephClusterOwnerTeam]:
    "This permission can delete Ceph Cluster Team Owner of this project.",
  [Permission.EditCephClusterOwnerTeam]:
    "This permission can edit Ceph Cluster Team Owner of this project.",
  [Permission.ReadCephClusterOwnerTeam]:
    "This permission can read Ceph Cluster Team Owner of this project.",
  [Permission.CreateStorageArrayOwnerTeam]:
    "This permission can create Storage Array Team Owner of this project.",
  [Permission.DeleteStorageArrayOwnerTeam]:
    "This permission can delete Storage Array Team Owner of this project.",
  [Permission.EditStorageArrayOwnerTeam]:
    "This permission can edit Storage Array Team Owner of this project.",
  [Permission.ReadStorageArrayOwnerTeam]:
    "This permission can read Storage Array Team Owner of this project.",
  [Permission.CreateVMwareVCenterOwnerTeam]:
    "This permission can create vCenter Team Owner of this project.",
  [Permission.DeleteVMwareVCenterOwnerTeam]:
    "This permission can delete vCenter Team Owner of this project.",
  [Permission.EditVMwareVCenterOwnerTeam]:
    "This permission can edit vCenter Team Owner of this project.",
  [Permission.ReadVMwareVCenterOwnerTeam]:
    "This permission can read vCenter Team Owner of this project.",
  [Permission.CreateDatabaseServerOwnerTeam]:
    "This permission can create Database Team Owner of this project.",
  [Permission.DeleteDatabaseServerOwnerTeam]:
    "This permission can delete Database Team Owner of this project.",
  [Permission.EditDatabaseServerOwnerTeam]:
    "This permission can edit Database Team Owner of this project.",
  [Permission.ReadDatabaseServerOwnerTeam]:
    "This permission can read Database Team Owner of this project.",
  [Permission.CreateCephClusterOwnerUser]:
    "This permission can create Ceph Cluster User Owner of this project.",
  [Permission.DeleteCephClusterOwnerUser]:
    "This permission can delete Ceph Cluster User Owner of this project.",
  [Permission.EditCephClusterOwnerUser]:
    "This permission can edit Ceph Cluster User Owner of this project.",
  [Permission.ReadCephClusterOwnerUser]:
    "This permission can read Ceph Cluster User Owner of this project.",
  [Permission.CreateStorageArrayOwnerUser]:
    "This permission can create Storage Array User Owner of this project.",
  [Permission.DeleteStorageArrayOwnerUser]:
    "This permission can delete Storage Array User Owner of this project.",
  [Permission.EditStorageArrayOwnerUser]:
    "This permission can edit Storage Array User Owner of this project.",
  [Permission.ReadStorageArrayOwnerUser]:
    "This permission can read Storage Array User Owner of this project.",
  [Permission.CreateVMwareVCenterOwnerUser]:
    "This permission can create vCenter User Owner of this project.",
  [Permission.DeleteVMwareVCenterOwnerUser]:
    "This permission can delete vCenter User Owner of this project.",
  [Permission.EditVMwareVCenterOwnerUser]:
    "This permission can edit vCenter User Owner of this project.",
  [Permission.ReadVMwareVCenterOwnerUser]:
    "This permission can read vCenter User Owner of this project.",
  [Permission.CreateDatabaseServerOwnerUser]:
    "This permission can create Database User Owner of this project.",
  [Permission.DeleteDatabaseServerOwnerUser]:
    "This permission can delete Database User Owner of this project.",
  [Permission.EditDatabaseServerOwnerUser]:
    "This permission can edit Database User Owner of this project.",
  [Permission.ReadDatabaseServerOwnerUser]:
    "This permission can read Database User Owner of this project.",
  [Permission.CreateDockerHostOwnerTeam]:
    "This permission can create Docker Host Team Owner of this project.",
  [Permission.CreateNetworkDeviceOwnerTeam]:
    "This permission can create Network Device Team Owner of this project.",
  [Permission.DeleteDockerHostOwnerTeam]:
    "This permission can delete Docker Host Team Owner of this project.",
  [Permission.DeleteNetworkDeviceOwnerTeam]:
    "This permission can delete Network Device Team Owner of this project.",
  [Permission.EditDockerHostOwnerTeam]:
    "This permission can edit Docker Host Team Owner of this project.",
  [Permission.EditNetworkDeviceOwnerTeam]:
    "This permission can edit Network Device Team Owner of this project.",
  [Permission.ReadDockerHostOwnerTeam]:
    "This permission can read Docker Host Team Owner of this project.",
  [Permission.ReadNetworkDeviceOwnerTeam]:
    "This permission can read Network Device Team Owner of this project.",
  [Permission.CreatePodmanHostOwnerTeam]:
    "This permission can create Podman Host Team Owner of this project.",
  [Permission.DeletePodmanHostOwnerTeam]:
    "This permission can delete Podman Host Team Owner of this project.",
  [Permission.EditPodmanHostOwnerTeam]:
    "This permission can edit Podman Host Team Owner of this project.",
  [Permission.ReadPodmanHostOwnerTeam]:
    "This permission can read Podman Host Team Owner of this project.",
  [Permission.CreateDockerHostOwnerUser]:
    "This permission can create Docker Host User Owner of this project.",
  [Permission.CreateNetworkDeviceOwnerUser]:
    "This permission can create Network Device User Owner of this project.",
  [Permission.DeleteDockerHostOwnerUser]:
    "This permission can delete Docker Host User Owner of this project.",
  [Permission.DeleteNetworkDeviceOwnerUser]:
    "This permission can delete Network Device User Owner of this project.",
  [Permission.EditDockerHostOwnerUser]:
    "This permission can edit Docker Host User Owner of this project.",
  [Permission.EditNetworkDeviceOwnerUser]:
    "This permission can edit Network Device User Owner of this project.",
  [Permission.ReadDockerHostOwnerUser]:
    "This permission can read Docker Host User Owner of this project.",
  [Permission.ReadNetworkDeviceOwnerUser]:
    "This permission can read Network Device User Owner of this project.",
  [Permission.CreatePodmanHostOwnerUser]:
    "This permission can create Podman Host User Owner of this project.",
  [Permission.DeletePodmanHostOwnerUser]:
    "This permission can delete Podman Host User Owner of this project.",
  [Permission.EditPodmanHostOwnerUser]:
    "This permission can edit Podman Host User Owner of this project.",
  [Permission.ReadPodmanHostOwnerUser]:
    "This permission can read Podman Host User Owner of this project.",
  [Permission.CreateHost]: "This permission can create Host in this project.",
  [Permission.DeleteHost]: "This permission can delete Host of this project.",
  [Permission.EditHost]: "This permission can edit Host of this project.",
  [Permission.ReadHost]: "This permission can read Host of this project.",
  [Permission.CreateHostOwnerTeam]:
    "This permission can create Host Team Owner of this project.",
  [Permission.DeleteHostOwnerTeam]:
    "This permission can delete Host Team Owner of this project.",
  [Permission.EditHostOwnerTeam]:
    "This permission can edit Host Team Owner of this project.",
  [Permission.ReadHostOwnerTeam]:
    "This permission can read Host Team Owner of this project.",
  [Permission.CreateHostOwnerUser]:
    "This permission can create Host User Owner of this project.",
  [Permission.DeleteHostOwnerUser]:
    "This permission can delete Host User Owner of this project.",
  [Permission.EditHostOwnerUser]:
    "This permission can edit Host User Owner of this project.",
  [Permission.ReadHostOwnerUser]:
    "This permission can read Host User Owner of this project.",
  [Permission.CreateHostCollectorConfig]:
    "This permission can create Collector Configs, which OneUptime sends to the hosts it manages.",
  [Permission.DeleteHostCollectorConfig]:
    "This permission can delete Collector Configs of this project.",
  [Permission.EditHostCollectorConfig]:
    "This permission can edit Collector Configs, and with them what the hosts they apply to collect.",
  [Permission.ReadHostCollectorConfig]:
    "This permission can read Collector Configs and their versions in this project.",
  [Permission.CreateService]:
    "This permission can create Service in this project.",
  [Permission.DeleteService]:
    "This permission can delete Service of this project.",
  [Permission.EditService]: "This permission can edit Service of this project.",
  [Permission.ReadService]: "This permission can read Service of this project.",
  [Permission.CreateServiceTelemetryService]:
    "Grants nothing: OneUptime no longer keeps links between services and their telemetry, so no record checks this permission.",
  [Permission.DeleteServiceTelemetryService]:
    "Grants nothing: OneUptime no longer keeps links between services and their telemetry, so no record checks this permission.",
  [Permission.EditServiceTelemetryService]:
    "Grants nothing: OneUptime no longer keeps links between services and their telemetry, so no record checks this permission.",
  [Permission.ReadServiceTelemetryService]:
    "Grants nothing: OneUptime no longer keeps links between services and their telemetry, so no record checks this permission.",
  [Permission.CreateCodeRepository]:
    "This permission can create Code Repositories in this project.",
  [Permission.DeleteCodeRepository]:
    "This permission can delete Code Repositories of this project.",
  [Permission.EditCodeRepository]:
    "This permission can edit Code Repositories of this project.",
  [Permission.ReadCodeRepository]:
    "This permission can read Code Repositories of this project.",
  [Permission.CreateTelemetryServiceTraces]:
    "This permission can create the traces of this project.",
  [Permission.DeleteTelemetryServiceTraces]:
    "This permission can delete the traces of this project.",
  [Permission.EditTelemetryServiceTraces]:
    "This permission can edit the traces of this project.",
  [Permission.ReadTelemetryServiceTraces]:
    "This permission can read the traces of this project.",
  [Permission.CreateTelemetryServiceMetrics]:
    "This permission can create the metrics of this project.",
  [Permission.DeleteTelemetryServiceMetrics]:
    "This permission can delete the metrics of this project.",
  [Permission.EditTelemetryServiceMetrics]:
    "This permission can edit the metrics of this project.",
  [Permission.ReadTelemetryServiceMetrics]:
    "This permission can read the metrics of this project.",
  [Permission.CreateTelemetryServiceProfiles]:
    "This permission can create the profiles of this project.",
  [Permission.DeleteTelemetryServiceProfiles]:
    "This permission can delete the profiles of this project.",
  [Permission.EditTelemetryServiceProfiles]:
    "This permission can edit the profiles of this project.",
  [Permission.ReadTelemetryServiceProfiles]:
    "This permission can read the profiles of this project.",
  [Permission.CreateScheduledMaintenanceOwnerTeam]:
    "This permission can create Scheduled Maintenance Team Owner this project.",
  [Permission.DeleteScheduledMaintenanceOwnerTeam]:
    "This permission can delete Scheduled Maintenance Team Owner of this project.",
  [Permission.EditScheduledMaintenanceOwnerTeam]:
    "This permission can edit Scheduled Maintenance Team Owner of this project.",
  [Permission.ReadScheduledMaintenanceOwnerTeam]:
    "This permission can read Scheduled Maintenance Team Owner of this project.",
  [Permission.CreateScheduledMaintenanceOwnerUser]:
    "This permission can create Scheduled Maintenance User Owner this project.",
  [Permission.DeleteScheduledMaintenanceOwnerUser]:
    "This permission can delete Scheduled Maintenance User Owner of this project.",
  [Permission.EditScheduledMaintenanceOwnerUser]:
    "This permission can edit Scheduled Maintenance User Owner of this project.",
  [Permission.ReadScheduledMaintenanceOwnerUser]:
    "This permission can read Scheduled Maintenance User Owner of this project.",
  [Permission.CreateScheduledMaintenanceTemplateOwnerUser]:
    "This permission can create Scheduled Maintenance Template User Owner in this project.",
  [Permission.DeleteScheduledMaintenanceTemplateOwnerUser]:
    "This permission can delete Scheduled Maintenance Template User Owner of this project.",
  [Permission.EditScheduledMaintenanceTemplateOwnerUser]:
    "This permission can edit Scheduled Maintenance Template User Owner of this project.",
  [Permission.ReadScheduledMaintenanceTemplateOwnerUser]:
    "This permission can read Scheduled Maintenance Template User Owner of this project.",
  [Permission.CreateScheduledMaintenanceTemplateOwnerTeam]:
    "This permission can create Scheduled Maintenance Template Team Owner in this project.",
  [Permission.DeleteScheduledMaintenanceTemplateOwnerTeam]:
    "This permission can delete Scheduled Maintenance Template Team Owner of this project.",
  [Permission.EditScheduledMaintenanceTemplateOwnerTeam]:
    "This permission can edit Scheduled Maintenance Template Team Owner of this project.",
  [Permission.ReadScheduledMaintenanceTemplateOwnerTeam]:
    "This permission can read Scheduled Maintenance Template Team Owner of this project.",
  [Permission.CreateIncidentOwnerTeam]:
    "This permission can create Incident Team Owner this project.",
  [Permission.DeleteIncidentOwnerTeam]:
    "This permission can delete Incident Team Owner of this project.",
  [Permission.EditIncidentOwnerTeam]:
    "This permission can edit Incident Team Owner of this project.",
  [Permission.ReadIncidentOwnerTeam]:
    "This permission can read Incident Team Owner of this project.",
  [Permission.CreateAlertOwnerTeam]:
    "This permission can create Alert Team Owner this project.",
  [Permission.DeleteAlertOwnerTeam]:
    "This permission can delete Alert Team Owner of this project.",
  [Permission.EditAlertOwnerTeam]:
    "This permission can edit Alert Team Owner of this project.",
  [Permission.ReadAlertOwnerTeam]:
    "This permission can read Alert Team Owner of this project.",
  [Permission.CreateIncidentNoteTemplate]:
    "This permission can create Incident Note Template this project.",
  [Permission.DeleteIncidentNoteTemplate]:
    "This permission can delete Incident Note Template of this project.",
  [Permission.EditIncidentNoteTemplate]:
    "This permission can edit Incident Note Template of this project.",
  [Permission.ReadIncidentNoteTemplate]:
    "This permission can read Incident Note Template of this project.",
  [Permission.CreateAlertNoteTemplate]:
    "This permission can create Alert Note Template this project.",
  [Permission.DeleteAlertNoteTemplate]:
    "This permission can delete Alert Note Template of this project.",
  [Permission.EditAlertNoteTemplate]:
    "This permission can edit Alert Note Template of this project.",
  [Permission.ReadAlertNoteTemplate]:
    "This permission can read Alert Note Template of this project.",
  [Permission.CreateScheduledMaintenanceNoteTemplate]:
    "This permission can create Scheduled Maintenance Note Template this project.",
  [Permission.DeleteScheduledMaintenanceNoteTemplate]:
    "This permission can delete Scheduled Maintenance Note Template of this project.",
  [Permission.EditScheduledMaintenanceNoteTemplate]:
    "This permission can edit Scheduled Maintenance Note Template of this project.",
  [Permission.ReadScheduledMaintenanceNoteTemplate]:
    "This permission can read Scheduled Maintenance Note Template of this project.",
  [Permission.CreateIncidentTemplate]:
    "This permission can create Incident Template this project.",
  [Permission.DeleteIncidentTemplate]:
    "This permission can delete Incident Template of this project.",
  [Permission.EditIncidentTemplate]:
    "This permission can edit Incident Template of this project.",
  [Permission.ReadIncidentTemplate]:
    "This permission can read Incident Template of this project.",
  [Permission.CreateIncidentOwnerUser]:
    "This permission can create Incident User Owner this project.",
  [Permission.DeleteIncidentOwnerUser]:
    "This permission can delete Incident User Owner of this project.",
  [Permission.EditIncidentOwnerUser]:
    "This permission can edit Incident User Owner of this project.",
  [Permission.ReadIncidentOwnerUser]:
    "This permission can read Incident User Owner of this project.",
  [Permission.CreateIncidentRole]:
    "This permission can create Incident Roles for this project.",
  [Permission.DeleteIncidentRole]:
    "This permission can delete Incident Roles of this project.",
  [Permission.EditIncidentRole]:
    "This permission can edit Incident Roles of this project.",
  [Permission.ReadIncidentRole]:
    "This permission can read Incident Roles of this project.",
  [Permission.CreateIncidentMember]:
    "This permission can create Incident Members for this project.",
  [Permission.DeleteIncidentMember]:
    "This permission can delete Incident Members of this project.",
  [Permission.EditIncidentMember]:
    "This permission can edit Incident Members of this project.",
  [Permission.ReadIncidentMember]:
    "This permission can read Incident Members of this project.",
  [Permission.CreateIncidentEpisodeRoleMember]:
    "This permission can create Incident Episode Role Members for this project.",
  [Permission.DeleteIncidentEpisodeRoleMember]:
    "This permission can delete Incident Episode Role Members of this project.",
  [Permission.EditIncidentEpisodeRoleMember]:
    "This permission can edit Incident Episode Role Members of this project.",
  [Permission.ReadIncidentEpisodeRoleMember]:
    "This permission can read Incident Episode Role Members of this project.",
  [Permission.CreateAlertOwnerUser]:
    "This permission can create Alert User Owner this project.",
  [Permission.DeleteAlertOwnerUser]:
    "This permission can delete Alert User Owner of this project.",
  [Permission.EditAlertOwnerUser]:
    "This permission can edit Alert User Owner of this project.",
  [Permission.ReadAlertOwnerUser]:
    "This permission can read Alert User Owner of this project.",
  [Permission.CreateStatusPageOwnerTeam]:
    "This permission can create Status Page Team Owner this project.",
  [Permission.DeleteStatusPageOwnerTeam]:
    "This permission can delete Status Page Team Owner of this project.",
  [Permission.EditStatusPageOwnerTeam]:
    "This permission can edit Status Page Team Owner of this project.",
  [Permission.ReadStatusPageOwnerTeam]:
    "This permission can read Status Page Team Owner of this project.",
  [Permission.CreateIncidentTemplateOwnerTeam]:
    "This permission can create IncidentTemplate Team Owner this project.",
  [Permission.DeleteIncidentTemplateOwnerTeam]:
    "This permission can delete IncidentTemplate Team Owner of this project.",
  [Permission.EditIncidentTemplateOwnerTeam]:
    "This permission can edit IncidentTemplate Team Owner of this project.",
  [Permission.ReadIncidentTemplateOwnerTeam]:
    "This permission can read IncidentTemplate Team Owner of this project.",
  [Permission.CreateServiceOwnerTeam]:
    "This permission can create Service Team Owner in this project.",
  [Permission.DeleteServiceOwnerTeam]:
    "This permission can delete Service Team Owner of this project.",
  [Permission.EditServiceOwnerTeam]:
    "This permission can edit Service Team Owner of this project.",
  [Permission.ReadServiceOwnerTeam]:
    "This permission can read Service Team Owner of this project.",
  [Permission.CreateServiceOwnerUser]:
    "This permission can create Service User Owner in this project.",
  [Permission.DeleteServiceOwnerUser]:
    "This permission can delete Service User Owner of this project.",
  [Permission.EditServiceOwnerUser]:
    "This permission can edit Service User Owner of this project.",
  [Permission.ReadServiceOwnerUser]:
    "This permission can read Service User Owner of this project.",
  [Permission.CreateIncidentTemplateOwnerUser]:
    "This permission can create IncidentTemplate User Owner this project.",
  [Permission.DeleteIncidentTemplateOwnerUser]:
    "This permission can delete IncidentTemplate User Owner of this project.",
  [Permission.EditIncidentTemplateOwnerUser]:
    "This permission can edit IncidentTemplate User Owner of this project.",
  [Permission.ReadIncidentTemplateOwnerUser]:
    "This permission can read IncidentTemplate User Owner of this project.",
  [Permission.CreateStatusPageOwnerUser]:
    "This permission can create Status Page User Owner this project.",
  [Permission.DeleteStatusPageOwnerUser]:
    "This permission can delete Status Page User Owner of this project.",
  [Permission.EditStatusPageOwnerUser]:
    "This permission can edit Status Page User Owner of this project.",
  [Permission.ReadStatusPageOwnerUser]:
    "This permission can read Status Page User Owner of this project.",
  [Permission.CreateMonitorOwnerTeam]:
    "This permission can create Monitor Team Owner this project.",
  [Permission.DeleteMonitorOwnerTeam]:
    "This permission can delete Monitor Team Owner of this project.",
  [Permission.EditMonitorOwnerTeam]:
    "This permission can edit Monitor Team Owner of this project.",
  [Permission.ReadMonitorOwnerTeam]:
    "This permission can read Monitor Team Owner of this project.",
  [Permission.CreateMonitorOwnerUser]:
    "This permission can create Monitor User Owner this project.",
  [Permission.DeleteMonitorOwnerUser]:
    "This permission can delete Monitor User Owner of this project.",
  [Permission.EditMonitorOwnerUser]:
    "This permission can edit Monitor User Owner of this project.",
  [Permission.ReadMonitorOwnerUser]:
    "This permission can read Monitor User Owner of this project.",
  [Permission.CreateMonitorOwnerRule]:
    "This permission can create Monitor Owner Rules in this project.",
  [Permission.DeleteMonitorOwnerRule]:
    "This permission can delete Monitor Owner Rules of this project.",
  [Permission.EditMonitorOwnerRule]:
    "This permission can edit Monitor Owner Rules of this project.",
  [Permission.ReadMonitorOwnerRule]:
    "This permission can read Monitor Owner Rules of this project.",
  [Permission.CreateMonitorLabelRule]:
    "This permission can create Monitor Label Rules in this project.",
  [Permission.DeleteMonitorLabelRule]:
    "This permission can delete Monitor Label Rules of this project.",
  [Permission.EditMonitorLabelRule]:
    "This permission can edit Monitor Label Rules of this project.",
  [Permission.ReadMonitorLabelRule]:
    "This permission can read Monitor Label Rules of this project.",
  [Permission.CreateStatusPageOwnerRule]:
    "This permission can create Status Page Owner Rules in this project.",
  [Permission.DeleteStatusPageOwnerRule]:
    "This permission can delete Status Page Owner Rules of this project.",
  [Permission.EditStatusPageOwnerRule]:
    "This permission can edit Status Page Owner Rules of this project.",
  [Permission.ReadStatusPageOwnerRule]:
    "This permission can read Status Page Owner Rules of this project.",
  [Permission.CreateStatusPageLabelRule]:
    "This permission can create Status Page Label Rules in this project.",
  [Permission.DeleteStatusPageLabelRule]:
    "This permission can delete Status Page Label Rules of this project.",
  [Permission.EditStatusPageLabelRule]:
    "This permission can edit Status Page Label Rules of this project.",
  [Permission.ReadStatusPageLabelRule]:
    "This permission can read Status Page Label Rules of this project.",
  [Permission.CreateStatusPageMonitorRule]:
    "This permission can create Status Page Monitor Rules in this project.",
  [Permission.DeleteStatusPageMonitorRule]:
    "This permission can delete Status Page Monitor Rules of this project.",
  [Permission.EditStatusPageMonitorRule]:
    "This permission can edit Status Page Monitor Rules of this project.",
  [Permission.ReadStatusPageMonitorRule]:
    "This permission can read Status Page Monitor Rules of this project.",
  [Permission.CreateStatusPageMonitorGroupRule]:
    "This permission can create Status Page Monitor Group Rules in this project.",
  [Permission.DeleteStatusPageMonitorGroupRule]:
    "This permission can delete Status Page Monitor Group Rules of this project.",
  [Permission.EditStatusPageMonitorGroupRule]:
    "This permission can edit Status Page Monitor Group Rules of this project.",
  [Permission.ReadStatusPageMonitorGroupRule]:
    "This permission can read Status Page Monitor Group Rules of this project.",
  [Permission.CreateHostOwnerRule]:
    "This permission can create Host Owner Rules in this project.",
  [Permission.DeleteHostOwnerRule]:
    "This permission can delete Host Owner Rules of this project.",
  [Permission.EditHostOwnerRule]:
    "This permission can edit Host Owner Rules of this project.",
  [Permission.ReadHostOwnerRule]:
    "This permission can read Host Owner Rules of this project.",
  [Permission.CreateHostLabelRule]:
    "This permission can create Host Label Rules in this project.",
  [Permission.DeleteHostLabelRule]:
    "This permission can delete Host Label Rules of this project.",
  [Permission.EditHostLabelRule]:
    "This permission can edit Host Label Rules of this project.",
  [Permission.ReadHostLabelRule]:
    "This permission can read Host Label Rules of this project.",
  [Permission.CreateServiceOwnerRule]:
    "This permission can create Service Owner Rules in this project.",
  [Permission.DeleteServiceOwnerRule]:
    "This permission can delete Service Owner Rules of this project.",
  [Permission.EditServiceOwnerRule]:
    "This permission can edit Service Owner Rules of this project.",
  [Permission.ReadServiceOwnerRule]:
    "This permission can read Service Owner Rules of this project.",
  [Permission.CreateServiceLabelRule]:
    "This permission can create Service Label Rules in this project.",
  [Permission.DeleteServiceLabelRule]:
    "This permission can delete Service Label Rules of this project.",
  [Permission.EditServiceLabelRule]:
    "This permission can edit Service Label Rules of this project.",
  [Permission.ReadServiceLabelRule]:
    "This permission can read Service Label Rules of this project.",
  [Permission.CreateDockerHostOwnerRule]:
    "This permission can create Docker Host Owner Rules in this project.",
  [Permission.CreateNetworkDeviceOwnerRule]:
    "This permission can create Network Device Owner Rules in this project.",
  [Permission.DeleteDockerHostOwnerRule]:
    "This permission can delete Docker Host Owner Rules of this project.",
  [Permission.DeleteNetworkDeviceOwnerRule]:
    "This permission can delete Network Device Owner Rules of this project.",
  [Permission.EditDockerHostOwnerRule]:
    "This permission can edit Docker Host Owner Rules of this project.",
  [Permission.EditNetworkDeviceOwnerRule]:
    "This permission can edit Network Device Owner Rules of this project.",
  [Permission.ReadDockerHostOwnerRule]:
    "This permission can read Docker Host Owner Rules of this project.",
  [Permission.ReadNetworkDeviceOwnerRule]:
    "This permission can read Network Device Owner Rules of this project.",
  [Permission.CreatePodmanHostOwnerRule]:
    "This permission can create Podman Host Owner Rules in this project.",
  [Permission.DeletePodmanHostOwnerRule]:
    "This permission can delete Podman Host Owner Rules of this project.",
  [Permission.EditPodmanHostOwnerRule]:
    "This permission can edit Podman Host Owner Rules of this project.",
  [Permission.ReadPodmanHostOwnerRule]:
    "This permission can read Podman Host Owner Rules of this project.",
  [Permission.CreateDockerHostLabelRule]:
    "This permission can create Docker Host Label Rules in this project.",
  [Permission.CreateNetworkDeviceLabelRule]:
    "This permission can create Network Device Label Rules in this project.",
  [Permission.DeleteDockerHostLabelRule]:
    "This permission can delete Docker Host Label Rules of this project.",
  [Permission.DeleteNetworkDeviceLabelRule]:
    "This permission can delete Network Device Label Rules of this project.",
  [Permission.EditDockerHostLabelRule]:
    "This permission can edit Docker Host Label Rules of this project.",
  [Permission.EditNetworkDeviceLabelRule]:
    "This permission can edit Network Device Label Rules of this project.",
  [Permission.ReadDockerHostLabelRule]:
    "This permission can read Docker Host Label Rules of this project.",
  [Permission.ReadNetworkDeviceLabelRule]:
    "This permission can read Network Device Label Rules of this project.",
  [Permission.CreateNetworkDeviceAutoImportRule]:
    "This permission can create Network Device Auto Import Rules in this project.",
  [Permission.DeleteNetworkDeviceAutoImportRule]:
    "This permission can delete Network Device Auto Import Rules of this project.",
  [Permission.EditNetworkDeviceAutoImportRule]:
    "This permission can edit Network Device Auto Import Rules of this project.",
  [Permission.ReadNetworkDeviceAutoImportRule]:
    "This permission can read Network Device Auto Import Rules of this project.",
  [Permission.CreateNetworkDeviceOidTemplate]:
    "This permission can create OID Collection Templates in this project.",
  [Permission.DeleteNetworkDeviceOidTemplate]:
    "This permission can delete OID Collection Templates of this project.",
  [Permission.EditNetworkDeviceOidTemplate]:
    "This permission can edit OID Collection Templates of this project. Editing a template changes what every linked device collects on its next poll.",
  [Permission.ReadNetworkDeviceOidTemplate]:
    "This permission can read OID Collection Templates of this project.",
  [Permission.CreatePodmanHostLabelRule]:
    "This permission can create Podman Host Label Rules in this project.",
  [Permission.DeletePodmanHostLabelRule]:
    "This permission can delete Podman Host Label Rules of this project.",
  [Permission.EditPodmanHostLabelRule]:
    "This permission can edit Podman Host Label Rules of this project.",
  [Permission.ReadPodmanHostLabelRule]:
    "This permission can read Podman Host Label Rules of this project.",
  [Permission.CreateKubernetesClusterOwnerRule]:
    "This permission can create Kubernetes Cluster Owner Rules in this project.",
  [Permission.DeleteKubernetesClusterOwnerRule]:
    "This permission can delete Kubernetes Cluster Owner Rules of this project.",
  [Permission.EditKubernetesClusterOwnerRule]:
    "This permission can edit Kubernetes Cluster Owner Rules of this project.",
  [Permission.ReadKubernetesClusterOwnerRule]:
    "This permission can read Kubernetes Cluster Owner Rules of this project.",
  [Permission.CreateKubernetesClusterLabelRule]:
    "This permission can create Kubernetes Cluster Label Rules in this project.",
  [Permission.DeleteKubernetesClusterLabelRule]:
    "This permission can delete Kubernetes Cluster Label Rules of this project.",
  [Permission.EditKubernetesClusterLabelRule]:
    "This permission can edit Kubernetes Cluster Label Rules of this project.",
  [Permission.ReadKubernetesClusterLabelRule]:
    "This permission can read Kubernetes Cluster Label Rules of this project.",
  [Permission.CreateProxmoxClusterOwnerRule]:
    "This permission can create Proxmox Cluster Owner Rules in this project.",
  [Permission.CreateXcpNgPoolOwnerRule]:
    "This permission can create XCP-ng Pool Owner Rules in this project.",
  [Permission.CreateOpenStackCloudOwnerRule]:
    "This permission can create OpenStack Cloud Owner Rules in this project.",
  [Permission.CreateDockerSwarmClusterOwnerRule]:
    "This permission can create Docker Swarm Cluster Owner Rules in this project.",
  [Permission.DeleteProxmoxClusterOwnerRule]:
    "This permission can delete Proxmox Cluster Owner Rules of this project.",
  [Permission.DeleteXcpNgPoolOwnerRule]:
    "This permission can delete XCP-ng Pool Owner Rules of this project.",
  [Permission.DeleteOpenStackCloudOwnerRule]:
    "This permission can delete OpenStack Cloud Owner Rules of this project.",
  [Permission.DeleteDockerSwarmClusterOwnerRule]:
    "This permission can delete Docker Swarm Cluster Owner Rules of this project.",
  [Permission.EditProxmoxClusterOwnerRule]:
    "This permission can edit Proxmox Cluster Owner Rules of this project.",
  [Permission.EditXcpNgPoolOwnerRule]:
    "This permission can edit XCP-ng Pool Owner Rules of this project.",
  [Permission.EditOpenStackCloudOwnerRule]:
    "This permission can edit OpenStack Cloud Owner Rules of this project.",
  [Permission.EditDockerSwarmClusterOwnerRule]:
    "This permission can edit Docker Swarm Cluster Owner Rules of this project.",
  [Permission.ReadProxmoxClusterOwnerRule]:
    "This permission can read Proxmox Cluster Owner Rules of this project.",
  [Permission.ReadXcpNgPoolOwnerRule]:
    "This permission can read XCP-ng Pool Owner Rules of this project.",
  [Permission.ReadOpenStackCloudOwnerRule]:
    "This permission can read OpenStack Cloud Owner Rules of this project.",
  [Permission.ReadDockerSwarmClusterOwnerRule]:
    "This permission can read Docker Swarm Cluster Owner Rules of this project.",
  [Permission.CreateIoTFleetOwnerRule]:
    "This permission can create IoT Fleet Owner Rules in this project.",
  [Permission.DeleteIoTFleetOwnerRule]:
    "This permission can delete IoT Fleet Owner Rules of this project.",
  [Permission.EditIoTFleetOwnerRule]:
    "This permission can edit IoT Fleet Owner Rules of this project.",
  [Permission.ReadIoTFleetOwnerRule]:
    "This permission can read IoT Fleet Owner Rules of this project.",
  [Permission.CreateProxmoxClusterLabelRule]:
    "This permission can create Proxmox Cluster Label Rules in this project.",
  [Permission.CreateXcpNgPoolLabelRule]:
    "This permission can create XCP-ng Pool Label Rules in this project.",
  [Permission.CreateOpenStackCloudLabelRule]:
    "This permission can create OpenStack Cloud Label Rules in this project.",
  [Permission.CreateDockerSwarmClusterLabelRule]:
    "This permission can create Docker Swarm Cluster Label Rules in this project.",
  [Permission.DeleteProxmoxClusterLabelRule]:
    "This permission can delete Proxmox Cluster Label Rules of this project.",
  [Permission.DeleteXcpNgPoolLabelRule]:
    "This permission can delete XCP-ng Pool Label Rules of this project.",
  [Permission.DeleteOpenStackCloudLabelRule]:
    "This permission can delete OpenStack Cloud Label Rules of this project.",
  [Permission.DeleteDockerSwarmClusterLabelRule]:
    "This permission can delete Docker Swarm Cluster Label Rules of this project.",
  [Permission.EditProxmoxClusterLabelRule]:
    "This permission can edit Proxmox Cluster Label Rules of this project.",
  [Permission.EditXcpNgPoolLabelRule]:
    "This permission can edit XCP-ng Pool Label Rules of this project.",
  [Permission.EditOpenStackCloudLabelRule]:
    "This permission can edit OpenStack Cloud Label Rules of this project.",
  [Permission.EditDockerSwarmClusterLabelRule]:
    "This permission can edit Docker Swarm Cluster Label Rules of this project.",
  [Permission.ReadProxmoxClusterLabelRule]:
    "This permission can read Proxmox Cluster Label Rules of this project.",
  [Permission.ReadXcpNgPoolLabelRule]:
    "This permission can read XCP-ng Pool Label Rules of this project.",
  [Permission.ReadOpenStackCloudLabelRule]:
    "This permission can read OpenStack Cloud Label Rules of this project.",
  [Permission.ReadDockerSwarmClusterLabelRule]:
    "This permission can read Docker Swarm Cluster Label Rules of this project.",
  [Permission.CreateIoTFleetLabelRule]:
    "This permission can create IoT Fleet Label Rules in this project.",
  [Permission.DeleteIoTFleetLabelRule]:
    "This permission can delete IoT Fleet Label Rules of this project.",
  [Permission.EditIoTFleetLabelRule]:
    "This permission can edit IoT Fleet Label Rules of this project.",
  [Permission.ReadIoTFleetLabelRule]:
    "This permission can read IoT Fleet Label Rules of this project.",
  [Permission.CreateCephClusterOwnerRule]:
    "This permission can create Ceph Cluster Owner Rules in this project.",
  [Permission.DeleteCephClusterOwnerRule]:
    "This permission can delete Ceph Cluster Owner Rules of this project.",
  [Permission.EditCephClusterOwnerRule]:
    "This permission can edit Ceph Cluster Owner Rules of this project.",
  [Permission.ReadCephClusterOwnerRule]:
    "This permission can read Ceph Cluster Owner Rules of this project.",
  [Permission.CreateStorageArrayOwnerRule]:
    "This permission can create Storage Array Owner Rules in this project.",
  [Permission.DeleteStorageArrayOwnerRule]:
    "This permission can delete Storage Array Owner Rules of this project.",
  [Permission.EditStorageArrayOwnerRule]:
    "This permission can edit Storage Array Owner Rules of this project.",
  [Permission.ReadStorageArrayOwnerRule]:
    "This permission can read Storage Array Owner Rules of this project.",
  [Permission.CreateVMwareVCenterOwnerRule]:
    "This permission can create vCenter Owner Rules in this project.",
  [Permission.DeleteVMwareVCenterOwnerRule]:
    "This permission can delete vCenter Owner Rules of this project.",
  [Permission.EditVMwareVCenterOwnerRule]:
    "This permission can edit vCenter Owner Rules of this project.",
  [Permission.ReadVMwareVCenterOwnerRule]:
    "This permission can read vCenter Owner Rules of this project.",
  [Permission.CreateDatabaseServerOwnerRule]:
    "This permission can create Database Owner Rules in this project.",
  [Permission.DeleteDatabaseServerOwnerRule]:
    "This permission can delete Database Owner Rules of this project.",
  [Permission.EditDatabaseServerOwnerRule]:
    "This permission can edit Database Owner Rules of this project.",
  [Permission.ReadDatabaseServerOwnerRule]:
    "This permission can read Database Owner Rules of this project.",
  [Permission.CreateCephClusterLabelRule]:
    "This permission can create Ceph Cluster Label Rules in this project.",
  [Permission.DeleteCephClusterLabelRule]:
    "This permission can delete Ceph Cluster Label Rules of this project.",
  [Permission.EditCephClusterLabelRule]:
    "This permission can edit Ceph Cluster Label Rules of this project.",
  [Permission.ReadCephClusterLabelRule]:
    "This permission can read Ceph Cluster Label Rules of this project.",
  [Permission.CreateStorageArrayLabelRule]:
    "This permission can create Storage Array Label Rules in this project.",
  [Permission.DeleteStorageArrayLabelRule]:
    "This permission can delete Storage Array Label Rules of this project.",
  [Permission.EditStorageArrayLabelRule]:
    "This permission can edit Storage Array Label Rules of this project.",
  [Permission.ReadStorageArrayLabelRule]:
    "This permission can read Storage Array Label Rules of this project.",
  [Permission.CreateVMwareVCenterLabelRule]:
    "This permission can create vCenter Label Rules in this project.",
  [Permission.DeleteVMwareVCenterLabelRule]:
    "This permission can delete vCenter Label Rules of this project.",
  [Permission.EditVMwareVCenterLabelRule]:
    "This permission can edit vCenter Label Rules of this project.",
  [Permission.ReadVMwareVCenterLabelRule]:
    "This permission can read vCenter Label Rules of this project.",
  [Permission.CreateDatabaseServerLabelRule]:
    "This permission can create Database Label Rules in this project.",
  [Permission.DeleteDatabaseServerLabelRule]:
    "This permission can delete Database Label Rules of this project.",
  [Permission.EditDatabaseServerLabelRule]:
    "This permission can edit Database Label Rules of this project.",
  [Permission.ReadDatabaseServerLabelRule]:
    "This permission can read Database Label Rules of this project.",
  [Permission.CreateMessageQueue]:
    "This permission can create queues in this project.",
  [Permission.DeleteMessageQueue]:
    "This permission can delete queues of this project.",
  [Permission.EditMessageQueue]:
    "This permission can edit queues of this project.",
  [Permission.ReadMessageQueue]:
    "This permission can read queues of this project.",
  [Permission.CreateMessageQueueOwnerTeam]:
    "This permission can create Queue Team Owner of this project.",
  [Permission.DeleteMessageQueueOwnerTeam]:
    "This permission can delete Queue Team Owner of this project.",
  [Permission.EditMessageQueueOwnerTeam]:
    "This permission can edit Queue Team Owner of this project.",
  [Permission.ReadMessageQueueOwnerTeam]:
    "This permission can read Queue Team Owner of this project.",
  [Permission.CreateMessageQueueOwnerUser]:
    "This permission can create Queue User Owner of this project.",
  [Permission.DeleteMessageQueueOwnerUser]:
    "This permission can delete Queue User Owner of this project.",
  [Permission.EditMessageQueueOwnerUser]:
    "This permission can edit Queue User Owner of this project.",
  [Permission.ReadMessageQueueOwnerUser]:
    "This permission can read Queue User Owner of this project.",
  [Permission.CreateMessageQueueLabelRule]:
    "This permission can create Queue Label Rules in this project.",
  [Permission.DeleteMessageQueueLabelRule]:
    "This permission can delete Queue Label Rules of this project.",
  [Permission.EditMessageQueueLabelRule]:
    "This permission can edit Queue Label Rules of this project.",
  [Permission.ReadMessageQueueLabelRule]:
    "This permission can read Queue Label Rules of this project.",
  [Permission.CreateMessageQueueOwnerRule]:
    "This permission can create Queue Owner Rules in this project.",
  [Permission.DeleteMessageQueueOwnerRule]:
    "This permission can delete Queue Owner Rules of this project.",
  [Permission.EditMessageQueueOwnerRule]:
    "This permission can edit Queue Owner Rules of this project.",
  [Permission.ReadMessageQueueOwnerRule]:
    "This permission can read Queue Owner Rules of this project.",
  [Permission.CreateRunbookOwnerRule]:
    "This permission can create Runbook Owner Rules in this project.",
  [Permission.DeleteRunbookOwnerRule]:
    "This permission can delete Runbook Owner Rules of this project.",
  [Permission.EditRunbookOwnerRule]:
    "This permission can edit Runbook Owner Rules of this project.",
  [Permission.ReadRunbookOwnerRule]:
    "This permission can read Runbook Owner Rules of this project.",
  [Permission.CreateRunbookLabelRule]:
    "This permission can create Runbook Label Rules in this project.",
  [Permission.DeleteRunbookLabelRule]:
    "This permission can delete Runbook Label Rules of this project.",
  [Permission.EditRunbookLabelRule]:
    "This permission can edit Runbook Label Rules of this project.",
  [Permission.ReadRunbookLabelRule]:
    "This permission can read Runbook Label Rules of this project.",
  [Permission.CreateMonitorGroupOwnerTeam]:
    "This permission can create Monitor Group Team Owner this project.",
  [Permission.DeleteMonitorGroupOwnerTeam]:
    "This permission can delete Monitor Group Team Owner of this project.",
  [Permission.EditMonitorGroupOwnerTeam]:
    "This permission can edit Monitor Group Team Owner of this project.",
  [Permission.ReadMonitorGroupOwnerTeam]:
    "This permission can read Monitor Group Team Owner of this project.",
  [Permission.CreateOnCallDutyPolicyOwnerUser]:
    "This permission can create On-Call Policy User Owner this project.",
  [Permission.DeleteOnCallDutyPolicyOwnerUser]:
    "This permission can delete On-Call Policy User Owner of this project.",
  [Permission.EditOnCallDutyPolicyOwnerUser]:
    "This permission can edit On-Call Policy User Owner of this project.",
  [Permission.ReadOnCallDutyPolicyOwnerUser]:
    "This permission can read On-Call Policy User Owner of this project.",
  [Permission.CreateOnCallDutyPolicyOwnerTeam]:
    "This permission can create On-Call Policy Team Owner this project.",
  [Permission.DeleteOnCallDutyPolicyOwnerTeam]:
    "This permission can delete On-Call Policy Team Owner of this project.",
  [Permission.EditOnCallDutyPolicyOwnerTeam]:
    "This permission can edit On-Call Policy Team Owner of this project.",
  [Permission.ReadOnCallDutyPolicyOwnerTeam]:
    "This permission can read On-Call Policy Team Owner of this project.",
  [Permission.CreateOnCallDutyPolicyScheduleOwnerUser]:
    "This permission can create On-Call Schedule User Owner this project.",
  [Permission.DeleteOnCallDutyPolicyScheduleOwnerUser]:
    "This permission can delete On-Call Schedule User Owner of this project.",
  [Permission.EditOnCallDutyPolicyScheduleOwnerUser]:
    "This permission can edit On-Call Schedule User Owner of this project.",
  [Permission.ReadOnCallDutyPolicyScheduleOwnerUser]:
    "This permission can read On-Call Schedule User Owner of this project.",
  [Permission.CreateOnCallDutyPolicyScheduleOwnerTeam]:
    "This permission can create On-Call Schedule Team Owner this project.",
  [Permission.DeleteOnCallDutyPolicyScheduleOwnerTeam]:
    "This permission can delete On-Call Schedule Team Owner of this project.",
  [Permission.EditOnCallDutyPolicyScheduleOwnerTeam]:
    "This permission can edit On-Call Schedule Team Owner of this project.",
  [Permission.ReadOnCallDutyPolicyScheduleOwnerTeam]:
    "This permission can read On-Call Schedule Team Owner of this project.",
  [Permission.CreateMonitorGroupOwnerUser]:
    "This permission can create Monitor Group User Owner this project.",
  [Permission.DeleteMonitorGroupOwnerUser]:
    "This permission can delete Monitor Group User Owner of this project.",
  [Permission.EditMonitorGroupOwnerUser]:
    "This permission can edit Monitor Group User Owner of this project.",
  [Permission.ReadMonitorGroupOwnerUser]:
    "This permission can read Monitor Group User Owner of this project.",
  [Permission.CreateProjectIncident]:
    "This permission can create incident this project.",
  [Permission.DeleteProjectIncident]:
    "This permission can delete incident of this project.",
  [Permission.EditProjectIncident]:
    "This permission can edit incident of this project.",
  [Permission.ReadProjectIncident]:
    "This permission can read incident of this project.",
  [Permission.CreateAlert]:
    "This permission can create alerts for this project.",
  [Permission.DeleteAlert]:
    "This permission can delete alerts of this project.",
  [Permission.EditAlert]: "This permission can edit alerts of this project.",
  [Permission.ReadAlert]: "This permission can read alerts of this project.",
  [Permission.CreateScheduledMaintenanceTemplate]:
    "This permission can create scheduled maintenance template in the project.",
  [Permission.DeleteScheduledMaintenanceTemplate]:
    "This permission can delete scheduled maintenance template in the project.",
  [Permission.EditScheduledMaintenanceTemplate]:
    "This permission can edit scheduled maintenance template in the project.",
  [Permission.ReadScheduledMaintenanceTemplate]:
    "This permission can read scheduled maintenance template in the project.",
  [Permission.CreateStatusPageSubscriber]:
    "This permission can create subscriber on status page this project.",
  [Permission.DeleteStatusPageSubscriber]:
    "This permission can delete subscriber on status page of this project.",
  [Permission.EditStatusPageSubscriber]:
    "This permission can edit subscriber on status page of this project.",
  [Permission.ReadStatusPageSubscriber]:
    "This permission can read subscriber on status page of this project.",
  [Permission.CreateStatusPagePrivateUser]:
    "This permission can create private user on status page this project.",
  [Permission.DeleteStatusPagePrivateUser]:
    "This permission can delete private user on status page of this project.",
  [Permission.EditStatusPagePrivateUser]:
    "This permission can edit private user on status page of this project.",
  [Permission.ReadStatusPagePrivateUser]:
    "This permission can read private user on status page of this project.",
  [Permission.CreateScheduledMaintenanceState]:
    "This permission can create Scheduled Maintenance states this project.",
  [Permission.DeleteScheduledMaintenanceState]:
    "This permission can delete Scheduled Maintenance states of this project.",
  [Permission.EditScheduledMaintenanceState]:
    "This permission can edit Scheduled Maintenance states of this project.",
  [Permission.ReadScheduledMaintenanceState]:
    "This permission can read Scheduled Maintenance states of this project.",
  [Permission.CreateProjectScheduledMaintenance]:
    "This permission can create Scheduled Maintenance this project.",
  [Permission.DeleteProjectScheduledMaintenance]:
    "This permission can delete Scheduled Maintenance of this project.",
  [Permission.EditProjectScheduledMaintenance]:
    "This permission can edit Scheduled Maintenance of this project.",
  [Permission.ReadProjectScheduledMaintenance]:
    "This permission can read Scheduled Maintenance of this project.",
  [Permission.CreateScheduledMaintenanceStateTimeline]:
    "This permission can create the state history of a maintenance event in this project.",
  [Permission.DeleteScheduledMaintenanceStateTimeline]:
    "This permission can delete the state history of a maintenance event in this project.",
  [Permission.EditScheduledMaintenanceStateTimeline]:
    "This permission can edit the state history of a maintenance event in this project.",
  [Permission.ReadScheduledMaintenanceStateTimeline]:
    "This permission can read the state history of a maintenance event in this project.",
  [Permission.CreateScheduledMaintenanceInternalNote]:
    "This permission can create Scheduled Maintenance Internal Note this project.",
  [Permission.DeleteScheduledMaintenanceInternalNote]:
    "This permission can delete Scheduled Maintenance Internal Note of this project.",
  [Permission.EditScheduledMaintenanceInternalNote]:
    "This permission can edit Scheduled Maintenance Internal Note of this project.",
  [Permission.ReadScheduledMaintenanceInternalNote]:
    "This permission can read Scheduled Maintenance Internal Note of this project.",
  [Permission.CreateScheduledMaintenancePublicNote]:
    "This permission can create Scheduled Maintenance Status Page Note this project.",
  [Permission.DeleteScheduledMaintenancePublicNote]:
    "This permission can delete Scheduled Maintenance Status Page Note of this project.",
  [Permission.EditScheduledMaintenancePublicNote]:
    "This permission can edit Scheduled Maintenance Status Page Note of this project.",
  [Permission.ReadScheduledMaintenancePublicNote]:
    "This permission can read Scheduled Maintenance Status Page Note of this project.",
  [Permission.CreateScheduledMaintenanceOwnerRule]:
    "This permission can create Scheduled Maintenance Owner Rules in this project.",
  [Permission.DeleteScheduledMaintenanceOwnerRule]:
    "This permission can delete Scheduled Maintenance Owner Rules of this project.",
  [Permission.EditScheduledMaintenanceOwnerRule]:
    "This permission can edit Scheduled Maintenance Owner Rules of this project.",
  [Permission.ReadScheduledMaintenanceOwnerRule]:
    "This permission can read Scheduled Maintenance Owner Rules of this project.",
  [Permission.CreateScheduledMaintenanceLabelRule]:
    "This permission can create Scheduled Maintenance Label Rules in this project.",
  [Permission.DeleteScheduledMaintenanceLabelRule]:
    "This permission can delete Scheduled Maintenance Label Rules of this project.",
  [Permission.EditScheduledMaintenanceLabelRule]:
    "This permission can edit Scheduled Maintenance Label Rules of this project.",
  [Permission.ReadScheduledMaintenanceLabelRule]:
    "This permission can read Scheduled Maintenance Label Rules of this project.",
  [Permission.CreateScheduledMaintenanceReminderRule]:
    "This permission can create Scheduled Maintenance Reminder Rules in this project.",
  [Permission.DeleteScheduledMaintenanceReminderRule]:
    "This permission can delete Scheduled Maintenance Reminder Rules of this project.",
  [Permission.EditScheduledMaintenanceReminderRule]:
    "This permission can edit Scheduled Maintenance Reminder Rules of this project.",
  [Permission.ReadScheduledMaintenanceReminderRule]:
    "This permission can read Scheduled Maintenance Reminder Rules of this project.",
  [Permission.CreateAlertEpisode]:
    "This permission can create Alert Episodes in this project.",
  [Permission.DeleteAlertEpisode]:
    "This permission can delete Alert Episodes of this project.",
  [Permission.EditAlertEpisode]:
    "This permission can edit Alert Episodes of this project.",
  [Permission.ReadAlertEpisode]:
    "This permission can read Alert Episodes of this project.",
  [Permission.CreateAlertEpisodeMember]:
    "This permission can add alerts to Alert Episodes in this project.",
  [Permission.DeleteAlertEpisodeMember]:
    "This permission can remove alerts from Alert Episodes of this project.",
  [Permission.EditAlertEpisodeMember]:
    "This permission can edit Alert Episode Members of this project.",
  [Permission.ReadAlertEpisodeMember]:
    "This permission can read Alert Episode Members of this project.",
  [Permission.CreateAlertGroupingRule]:
    "This permission can create Alert Grouping Rules in this project.",
  [Permission.DeleteAlertGroupingRule]:
    "This permission can delete Alert Grouping Rules of this project.",
  [Permission.EditAlertGroupingRule]:
    "This permission can edit Alert Grouping Rules of this project.",
  [Permission.ReadAlertGroupingRule]:
    "This permission can read Alert Grouping Rules of this project.",
  [Permission.CreateAlertReminderRule]:
    "This permission can create Alert Reminder Rules in this project.",
  [Permission.DeleteAlertReminderRule]:
    "This permission can delete Alert Reminder Rules of this project.",
  [Permission.EditAlertReminderRule]:
    "This permission can edit Alert Reminder Rules of this project.",
  [Permission.ReadAlertReminderRule]:
    "This permission can read Alert Reminder Rules of this project.",
  [Permission.CreateAlertOnCallRule]:
    "This permission can create Alert On-Call Rules in this project.",
  [Permission.DeleteAlertOnCallRule]:
    "This permission can delete Alert On-Call Rules of this project.",
  [Permission.EditAlertOnCallRule]:
    "This permission can edit Alert On-Call Rules of this project.",
  [Permission.ReadAlertOnCallRule]:
    "This permission can read Alert On-Call Rules of this project.",
  [Permission.CreateAlertOnCallRuleOwningTeam]:
    "This permission can make teams owners of Alert On-Call Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
  [Permission.DeleteAlertOnCallRuleOwningTeam]:
    "This permission can remove owning teams from Alert On-Call Rules of this project. A rule with no owning teams can be changed by everyone who may change Alert On-Call Rules.",
  [Permission.EditAlertOnCallRuleOwningTeam]:
    "This permission can edit the owning teams of Alert On-Call Rules of this project.",
  [Permission.ReadAlertOnCallRuleOwningTeam]:
    "This permission can read which teams own Alert On-Call Rules of this project.",
  [Permission.CreateAlertIncidentRule]:
    "This permission can create Alert Incident Rules in this project.",
  [Permission.DeleteAlertIncidentRule]:
    "This permission can delete Alert Incident Rules of this project.",
  [Permission.EditAlertIncidentRule]:
    "This permission can edit Alert Incident Rules of this project.",
  [Permission.ReadAlertIncidentRule]:
    "This permission can read Alert Incident Rules of this project.",
  [Permission.CreateAlertOwnerRule]:
    "This permission can create Alert Owner Rules in this project.",
  [Permission.DeleteAlertOwnerRule]:
    "This permission can delete Alert Owner Rules of this project.",
  [Permission.EditAlertOwnerRule]:
    "This permission can edit Alert Owner Rules of this project.",
  [Permission.ReadAlertOwnerRule]:
    "This permission can read Alert Owner Rules of this project.",
  [Permission.CreateAlertPrivacyRule]:
    "This permission can create Alert Privacy Rules in this project.",
  [Permission.DeleteAlertPrivacyRule]:
    "This permission can delete Alert Privacy Rules of this project.",
  [Permission.EditAlertPrivacyRule]:
    "This permission can edit Alert Privacy Rules of this project.",
  [Permission.ReadAlertPrivacyRule]:
    "This permission can read Alert Privacy Rules of this project.",
  [Permission.CreateAlertEpisodeOnCallRule]:
    "This permission can create Alert Episode On-Call Rules in this project.",
  [Permission.DeleteAlertEpisodeOnCallRule]:
    "This permission can delete Alert Episode On-Call Rules of this project.",
  [Permission.EditAlertEpisodeOnCallRule]:
    "This permission can edit Alert Episode On-Call Rules of this project.",
  [Permission.ReadAlertEpisodeOnCallRule]:
    "This permission can read Alert Episode On-Call Rules of this project.",
  [Permission.CreateAlertEpisodeOnCallRuleOwningTeam]:
    "This permission can make teams owners of Alert Episode On-Call Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
  [Permission.DeleteAlertEpisodeOnCallRuleOwningTeam]:
    "This permission can remove owning teams from Alert Episode On-Call Rules of this project. A rule with no owning teams can be changed by everyone who may change Alert Episode On-Call Rules.",
  [Permission.EditAlertEpisodeOnCallRuleOwningTeam]:
    "This permission can edit the owning teams of Alert Episode On-Call Rules of this project.",
  [Permission.ReadAlertEpisodeOnCallRuleOwningTeam]:
    "This permission can read which teams own Alert Episode On-Call Rules of this project.",
  [Permission.CreateAlertEpisodeOwnerRule]:
    "This permission can create Alert Episode Owner Rules in this project.",
  [Permission.DeleteAlertEpisodeOwnerRule]:
    "This permission can delete Alert Episode Owner Rules of this project.",
  [Permission.EditAlertEpisodeOwnerRule]:
    "This permission can edit Alert Episode Owner Rules of this project.",
  [Permission.ReadAlertEpisodeOwnerRule]:
    "This permission can read Alert Episode Owner Rules of this project.",
  [Permission.CreateAlertEpisodePrivacyRule]:
    "This permission can create Alert Episode Privacy Rules in this project.",
  [Permission.DeleteAlertEpisodePrivacyRule]:
    "This permission can delete Alert Episode Privacy Rules of this project.",
  [Permission.EditAlertEpisodePrivacyRule]:
    "This permission can edit Alert Episode Privacy Rules of this project.",
  [Permission.ReadAlertEpisodePrivacyRule]:
    "This permission can read Alert Episode Privacy Rules of this project.",
  [Permission.CreateAlertLabelRule]:
    "This permission can create Alert Label Rules in this project.",
  [Permission.DeleteAlertLabelRule]:
    "This permission can delete Alert Label Rules of this project.",
  [Permission.EditAlertLabelRule]:
    "This permission can edit Alert Label Rules of this project.",
  [Permission.ReadAlertLabelRule]:
    "This permission can read Alert Label Rules of this project.",
  [Permission.CreateAlertEpisodeLabelRule]:
    "This permission can create Alert Episode Label Rules in this project.",
  [Permission.DeleteAlertEpisodeLabelRule]:
    "This permission can delete Alert Episode Label Rules of this project.",
  [Permission.EditAlertEpisodeLabelRule]:
    "This permission can edit Alert Episode Label Rules of this project.",
  [Permission.ReadAlertEpisodeLabelRule]:
    "This permission can read Alert Episode Label Rules of this project.",
  [Permission.CreateAlertEpisodeStateTimeline]:
    "This permission can create Alert Episode state history in this project.",
  [Permission.DeleteAlertEpisodeStateTimeline]:
    "This permission can delete Alert Episode state history of this project.",
  [Permission.EditAlertEpisodeStateTimeline]:
    "This permission can edit Alert Episode state history of this project.",
  [Permission.ReadAlertEpisodeStateTimeline]:
    "This permission can read Alert Episode state history of this project.",
  [Permission.CreateAlertEpisodeOwnerUser]:
    "This permission can add user owners to Alert Episodes in this project.",
  [Permission.DeleteAlertEpisodeOwnerUser]:
    "This permission can remove user owners from Alert Episodes of this project.",
  [Permission.EditAlertEpisodeOwnerUser]:
    "This permission can edit Alert Episode user owners of this project.",
  [Permission.ReadAlertEpisodeOwnerUser]:
    "This permission can read Alert Episode user owners of this project.",
  [Permission.CreateAlertEpisodeOwnerTeam]:
    "This permission can add team owners to Alert Episodes in this project.",
  [Permission.DeleteAlertEpisodeOwnerTeam]:
    "This permission can remove team owners from Alert Episodes of this project.",
  [Permission.EditAlertEpisodeOwnerTeam]:
    "This permission can edit Alert Episode team owners of this project.",
  [Permission.ReadAlertEpisodeOwnerTeam]:
    "This permission can read Alert Episode team owners of this project.",
  [Permission.CreateAlertEpisodeInternalNote]:
    "This permission can create Alert Episode internal notes in this project.",
  [Permission.DeleteAlertEpisodeInternalNote]:
    "This permission can delete Alert Episode internal notes of this project.",
  [Permission.EditAlertEpisodeInternalNote]:
    "This permission can edit Alert Episode internal notes of this project.",
  [Permission.ReadAlertEpisodeInternalNote]:
    "This permission can read Alert Episode internal notes of this project.",
  [Permission.CreateAlertEpisodeFeed]:
    "This permission can create Alert Episode feed items in this project.",
  [Permission.EditAlertEpisodeFeed]:
    "Grants nothing: the feed of an alert episode only records what happened, so no entry of it can be edited.",
  [Permission.ReadAlertEpisodeFeed]:
    "This permission can read Alert Episode feed items of this project.",
  [Permission.CreateIncidentEpisode]:
    "This permission can create Incident Episodes in this project.",
  [Permission.DeleteIncidentEpisode]:
    "This permission can delete Incident Episodes of this project.",
  [Permission.EditIncidentEpisode]:
    "This permission can edit Incident Episodes of this project.",
  [Permission.ReadIncidentEpisode]:
    "This permission can read Incident Episodes of this project.",
  [Permission.CreateIncidentEpisodeMember]:
    "This permission can add incidents to Incident Episodes in this project.",
  [Permission.DeleteIncidentEpisodeMember]:
    "This permission can remove incidents from Incident Episodes of this project.",
  [Permission.EditIncidentEpisodeMember]:
    "This permission can edit Incident Episode Members of this project.",
  [Permission.ReadIncidentEpisodeMember]:
    "This permission can read Incident Episode Members of this project.",
  [Permission.CreateIncidentAlert]:
    "This permission can link alerts to incidents in this project.",
  [Permission.DeleteIncidentAlert]:
    "This permission can unlink alerts from incidents in this project.",
  [Permission.EditIncidentAlert]:
    "This permission can edit the links between alerts and incidents in this project.",
  [Permission.ReadIncidentAlert]:
    "This permission can read which alerts are linked to which incidents in this project.",
  [Permission.CreateForm]:
    "This permission can create forms in this project. Anyone with a form's link can fill it in, and each submission creates an incident, an alert or a maintenance event. Setting up a form also takes permission to create the kind of record it creates.",
  [Permission.DeleteForm]: "This permission can delete forms in this project.",
  [Permission.EditForm]:
    "This permission can edit forms in this project: their questions, what a submission creates, turning a form off, resetting its link and the form's own domains. Changing what a form creates, its questions, its templates or its On Submit settings also takes permission to create the kind of record it creates.",
  [Permission.ReadForm]:
    "This permission can read forms in this project, including their links.",
  [Permission.DeleteFormSubmission]:
    "This permission can delete form submissions in this project, and the answers, name and email they hold.",
  [Permission.ReadFormSubmission]:
    "This permission can read the submissions made through forms in this project, including every answer and the submitter's name and email.",
  [Permission.CreateFormDomain]:
    "This permission can add your own domains to forms in this project, such as report.acmeinc.com, so a form answers on them.",
  [Permission.DeleteFormDomain]:
    "This permission can remove the domains of forms in this project. A removed domain stops showing its form.",
  [Permission.EditFormDomain]:
    "This permission can check the domains of forms in this project, order and reissue their SSL certificates, and change the certificate a domain uses.",
  [Permission.ReadFormDomain]:
    "This permission can read the domains of forms in this project, their DNS records and where each one is on its way to HTTPS.",
  [Permission.CreateFormPrivateUser]:
    "This permission can invite private users to forms of this project.",
  [Permission.DeleteFormPrivateUser]:
    "This permission can remove private users from forms of this project.",
  [Permission.EditFormPrivateUser]:
    "This permission can edit private users of forms of this project.",
  [Permission.ReadFormPrivateUser]:
    "This permission can read private users of forms of this project.",
  [Permission.CreateFormSSO]:
    "This permission can create Form SSO in this project.",
  [Permission.DeleteFormSSO]:
    "This permission can delete Form SSO in this project.",
  [Permission.EditFormSSO]:
    "This permission can edit Form SSO in this project.",
  [Permission.ReadFormSSO]:
    "This permission can read Form SSO in this project.",
  [Permission.CreateFormOIDC]:
    "This permission can create Form OIDC in this project.",
  [Permission.DeleteFormOIDC]:
    "This permission can delete Form OIDC in this project.",
  [Permission.EditFormOIDC]:
    "This permission can edit Form OIDC in this project.",
  [Permission.ReadFormOIDC]:
    "This permission can read Form OIDC in this project.",
  [Permission.CreateIncidentEpisodeStateTimeline]:
    "This permission can create Incident Episode state history in this project.",
  [Permission.DeleteIncidentEpisodeStateTimeline]:
    "This permission can delete Incident Episode state history of this project.",
  [Permission.EditIncidentEpisodeStateTimeline]:
    "This permission can edit Incident Episode state history of this project.",
  [Permission.ReadIncidentEpisodeStateTimeline]:
    "This permission can read Incident Episode state history of this project.",
  [Permission.CreateIncidentEpisodeOwnerUser]:
    "This permission can add user owners to Incident Episodes in this project.",
  [Permission.DeleteIncidentEpisodeOwnerUser]:
    "This permission can remove user owners from Incident Episodes of this project.",
  [Permission.EditIncidentEpisodeOwnerUser]:
    "This permission can edit Incident Episode user owners of this project.",
  [Permission.ReadIncidentEpisodeOwnerUser]:
    "This permission can read Incident Episode user owners of this project.",
  [Permission.CreateIncidentEpisodeOwnerTeam]:
    "This permission can add team owners to Incident Episodes in this project.",
  [Permission.DeleteIncidentEpisodeOwnerTeam]:
    "This permission can remove team owners from Incident Episodes of this project.",
  [Permission.EditIncidentEpisodeOwnerTeam]:
    "This permission can edit Incident Episode team owners of this project.",
  [Permission.ReadIncidentEpisodeOwnerTeam]:
    "This permission can read Incident Episode team owners of this project.",
  [Permission.CreateIncidentEpisodeInternalNote]:
    "This permission can create Incident Episode internal notes in this project.",
  [Permission.DeleteIncidentEpisodeInternalNote]:
    "This permission can delete Incident Episode internal notes of this project.",
  [Permission.EditIncidentEpisodeInternalNote]:
    "This permission can edit Incident Episode internal notes of this project.",
  [Permission.ReadIncidentEpisodeInternalNote]:
    "This permission can read Incident Episode internal notes of this project.",
  [Permission.CreateIncidentEpisodeFeed]:
    "This permission can create Incident Episode feed items in this project.",
  [Permission.EditIncidentEpisodeFeed]:
    "Grants nothing: the feed of an incident episode only records what happened, so no entry of it can be edited.",
  [Permission.ReadIncidentEpisodeFeed]:
    "This permission can read Incident Episode feed items of this project.",
  [Permission.CreateIncidentEpisodePublicNote]:
    "This permission can create Incident Episode public notes in this project.",
  [Permission.DeleteIncidentEpisodePublicNote]:
    "This permission can delete Incident Episode public notes of this project.",
  [Permission.EditIncidentEpisodePublicNote]:
    "This permission can edit Incident Episode public notes of this project.",
  [Permission.ReadIncidentEpisodePublicNote]:
    "This permission can read Incident Episode public notes of this project.",
  [Permission.CreateIncidentGroupingRule]:
    "This permission can create Incident Grouping Rules in this project.",
  [Permission.DeleteIncidentGroupingRule]:
    "This permission can delete Incident Grouping Rules of this project.",
  [Permission.EditIncidentGroupingRule]:
    "This permission can edit Incident Grouping Rules of this project.",
  [Permission.ReadIncidentGroupingRule]:
    "This permission can read Incident Grouping Rules of this project.",
  [Permission.CreateIncidentOnCallRule]:
    "This permission can create Incident On-Call Rules in this project.",
  [Permission.DeleteIncidentOnCallRule]:
    "This permission can delete Incident On-Call Rules of this project.",
  [Permission.EditIncidentOnCallRule]:
    "This permission can edit Incident On-Call Rules of this project.",
  [Permission.ReadIncidentOnCallRule]:
    "This permission can read Incident On-Call Rules of this project.",
  [Permission.CreateIncidentOnCallRuleOwningTeam]:
    "This permission can make teams owners of Incident On-Call Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
  [Permission.DeleteIncidentOnCallRuleOwningTeam]:
    "This permission can remove owning teams from Incident On-Call Rules of this project. A rule with no owning teams can be changed by everyone who may change Incident On-Call Rules.",
  [Permission.EditIncidentOnCallRuleOwningTeam]:
    "This permission can edit the owning teams of Incident On-Call Rules of this project.",
  [Permission.ReadIncidentOnCallRuleOwningTeam]:
    "This permission can read which teams own Incident On-Call Rules of this project.",
  [Permission.CreateIncidentOwnerRule]:
    "This permission can create Incident Owner Rules in this project.",
  [Permission.DeleteIncidentOwnerRule]:
    "This permission can delete Incident Owner Rules of this project.",
  [Permission.EditIncidentOwnerRule]:
    "This permission can edit Incident Owner Rules of this project.",
  [Permission.ReadIncidentOwnerRule]:
    "This permission can read Incident Owner Rules of this project.",
  [Permission.CreateIncidentOwnerRuleOwningTeam]:
    "This permission can make teams owners of Incident Owner Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
  [Permission.DeleteIncidentOwnerRuleOwningTeam]:
    "This permission can remove owning teams from Incident Owner Rules of this project. A rule with no owning teams can be changed by everyone who may change Incident Owner Rules.",
  [Permission.EditIncidentOwnerRuleOwningTeam]:
    "This permission can edit the owning teams of Incident Owner Rules of this project.",
  [Permission.ReadIncidentOwnerRuleOwningTeam]:
    "This permission can read which teams own Incident Owner Rules of this project.",
  [Permission.CreateIncidentPrivacyRule]:
    "This permission can create Incident Privacy Rules in this project.",
  [Permission.DeleteIncidentPrivacyRule]:
    "This permission can delete Incident Privacy Rules of this project.",
  [Permission.EditIncidentPrivacyRule]:
    "This permission can edit Incident Privacy Rules of this project.",
  [Permission.ReadIncidentPrivacyRule]:
    "This permission can read Incident Privacy Rules of this project.",
  [Permission.CreateIncidentEpisodeOnCallRule]:
    "This permission can create Incident Episode On-Call Rules in this project.",
  [Permission.DeleteIncidentEpisodeOnCallRule]:
    "This permission can delete Incident Episode On-Call Rules of this project.",
  [Permission.EditIncidentEpisodeOnCallRule]:
    "This permission can edit Incident Episode On-Call Rules of this project.",
  [Permission.ReadIncidentEpisodeOnCallRule]:
    "This permission can read Incident Episode On-Call Rules of this project.",
  [Permission.CreateIncidentEpisodeOnCallRuleOwningTeam]:
    "This permission can make teams owners of Incident Episode On-Call Rules of this project. Only an owning team's members, and Project Admins, can change or delete a rule with owning teams.",
  [Permission.DeleteIncidentEpisodeOnCallRuleOwningTeam]:
    "This permission can remove owning teams from Incident Episode On-Call Rules of this project. A rule with no owning teams can be changed by everyone who may change Incident Episode On-Call Rules.",
  [Permission.EditIncidentEpisodeOnCallRuleOwningTeam]:
    "This permission can edit the owning teams of Incident Episode On-Call Rules of this project.",
  [Permission.ReadIncidentEpisodeOnCallRuleOwningTeam]:
    "This permission can read which teams own Incident Episode On-Call Rules of this project.",
  [Permission.CreateIncidentEpisodeOwnerRule]:
    "This permission can create Incident Episode Owner Rules in this project.",
  [Permission.DeleteIncidentEpisodeOwnerRule]:
    "This permission can delete Incident Episode Owner Rules of this project.",
  [Permission.EditIncidentEpisodeOwnerRule]:
    "This permission can edit Incident Episode Owner Rules of this project.",
  [Permission.ReadIncidentEpisodeOwnerRule]:
    "This permission can read Incident Episode Owner Rules of this project.",
  [Permission.CreateIncidentEpisodePrivacyRule]:
    "This permission can create Incident Episode Privacy Rules in this project.",
  [Permission.DeleteIncidentEpisodePrivacyRule]:
    "This permission can delete Incident Episode Privacy Rules of this project.",
  [Permission.EditIncidentEpisodePrivacyRule]:
    "This permission can edit Incident Episode Privacy Rules of this project.",
  [Permission.ReadIncidentEpisodePrivacyRule]:
    "This permission can read Incident Episode Privacy Rules of this project.",
  [Permission.CreateIncidentLabelRule]:
    "This permission can create Incident Label Rules in this project.",
  [Permission.DeleteIncidentLabelRule]:
    "This permission can delete Incident Label Rules of this project.",
  [Permission.EditIncidentLabelRule]:
    "This permission can edit Incident Label Rules of this project.",
  [Permission.ReadIncidentLabelRule]:
    "This permission can read Incident Label Rules of this project.",
  [Permission.CreateIncidentEpisodeLabelRule]:
    "This permission can create Incident Episode Label Rules in this project.",
  [Permission.DeleteIncidentEpisodeLabelRule]:
    "This permission can delete Incident Episode Label Rules of this project.",
  [Permission.EditIncidentEpisodeLabelRule]:
    "This permission can edit Incident Episode Label Rules of this project.",
  [Permission.ReadIncidentEpisodeLabelRule]:
    "This permission can read Incident Episode Label Rules of this project.",
  [Permission.CreateIncidentSlaRule]:
    "This permission can create Incident SLA Rules in this project.",
  [Permission.DeleteIncidentSlaRule]:
    "This permission can delete Incident SLA Rules of this project.",
  [Permission.EditIncidentSlaRule]:
    "This permission can edit Incident SLA Rules of this project.",
  [Permission.ReadIncidentSlaRule]:
    "This permission can read Incident SLA Rules of this project.",
  [Permission.CreateIncidentMeasurement]:
    "This permission can create Incident Measurements in this project.",
  [Permission.DeleteIncidentMeasurement]:
    "This permission can delete Incident Measurements of this project.",
  [Permission.EditIncidentMeasurement]:
    "This permission can edit Incident Measurements of this project.",
  [Permission.ReadIncidentMeasurement]:
    "This permission can read Incident Measurements of this project.",
  [Permission.ReadIncidentMeasurementValue]:
    "This permission can read Incident Measurement Values of this project.",
  [Permission.CreateAlertMeasurement]:
    "This permission can create Alert Measurements in this project.",
  [Permission.DeleteAlertMeasurement]:
    "This permission can delete Alert Measurements of this project.",
  [Permission.EditAlertMeasurement]:
    "This permission can edit Alert Measurements of this project.",
  [Permission.ReadAlertMeasurement]:
    "This permission can read Alert Measurements of this project.",
  [Permission.ReadAlertMeasurementValue]:
    "This permission can read Alert Measurement Values of this project.",
  [Permission.CreateScheduledMaintenanceMeasurement]:
    "This permission can create Scheduled Maintenance Measurements in this project.",
  [Permission.DeleteScheduledMaintenanceMeasurement]:
    "This permission can delete Scheduled Maintenance Measurements of this project.",
  [Permission.EditScheduledMaintenanceMeasurement]:
    "This permission can edit Scheduled Maintenance Measurements of this project.",
  [Permission.ReadScheduledMaintenanceMeasurement]:
    "This permission can read Scheduled Maintenance Measurements of this project.",
  [Permission.ReadScheduledMaintenanceMeasurementValue]:
    "This permission can read Scheduled Maintenance Measurement Values of this project.",
  [Permission.CreateIncidentReminderRule]:
    "This permission can create Incident Reminder Rules in this project.",
  [Permission.DeleteIncidentReminderRule]:
    "This permission can delete Incident Reminder Rules of this project.",
  [Permission.EditIncidentReminderRule]:
    "This permission can edit Incident Reminder Rules of this project.",
  [Permission.ReadIncidentReminderRule]:
    "This permission can read Incident Reminder Rules of this project.",
  [Permission.CreateIncidentSla]:
    "This permission can create Incident SLA records in this project.",
  [Permission.DeleteIncidentSla]:
    "This permission can delete Incident SLA records of this project.",
  [Permission.EditIncidentSla]:
    "This permission can edit Incident SLA records of this project.",
  [Permission.ReadIncidentSla]:
    "This permission can read Incident SLA records of this project.",
  [Permission.CreateServiceLevelObjective]:
    "Permission to create Service Level Objectives (SLOs) in this project.",
  [Permission.DeleteServiceLevelObjective]:
    "Permission to delete Service Level Objectives (SLOs) of this project.",
  [Permission.EditServiceLevelObjective]:
    "Permission to edit Service Level Objectives (SLOs) of this project.",
  [Permission.ReadServiceLevelObjective]:
    "Permission to read Service Level Objectives (SLOs) of this project.",
  [Permission.CreateServiceLevelObjectiveBurnRateRule]:
    "Permission to create SLO Burn Rate Rules in this project.",
  [Permission.DeleteServiceLevelObjectiveBurnRateRule]:
    "Permission to delete SLO Burn Rate Rules of this project.",
  [Permission.EditServiceLevelObjectiveBurnRateRule]:
    "Permission to edit SLO Burn Rate Rules of this project.",
  [Permission.ReadServiceLevelObjectiveBurnRateRule]:
    "Permission to read SLO Burn Rate Rules of this project.",
  [Permission.CreateServiceLevelObjectiveErrorBudgetPolicyTier]:
    "Permission to create SLO Error Budget Policy Tiers, which record what the team does as an SLO's error budget runs down, in this project.",
  [Permission.DeleteServiceLevelObjectiveErrorBudgetPolicyTier]:
    "Permission to delete SLO Error Budget Policy Tiers of this project.",
  [Permission.EditServiceLevelObjectiveErrorBudgetPolicyTier]:
    "Permission to edit SLO Error Budget Policy Tiers of this project.",
  [Permission.ReadServiceLevelObjectiveErrorBudgetPolicyTier]:
    "Permission to read SLO Error Budget Policy Tiers of this project.",
  [Permission.CreateServiceLevelObjectiveMonitorRule]:
    "Permission to create SLO Monitor Rules, which attach matching monitors to an SLO, in this project.",
  [Permission.DeleteServiceLevelObjectiveMonitorRule]:
    "Permission to delete SLO Monitor Rules of this project.",
  [Permission.EditServiceLevelObjectiveMonitorRule]:
    "Permission to edit SLO Monitor Rules of this project.",
  [Permission.ReadServiceLevelObjectiveMonitorRule]:
    "Permission to read SLO Monitor Rules of this project.",
  [Permission.CreateServiceLevelObjectiveFeed]:
    "This permission can create the activity feed of a Service Level Objective in this project.",
  [Permission.EditServiceLevelObjectiveFeed]:
    "Grants nothing: the feed of an SLO only records what happened, so no entry of it can be edited.",
  [Permission.ReadServiceLevelObjectiveFeed]:
    "This permission can read the activity feed of a Service Level Objective in this project.",
  [Permission.CreateServiceLevelObjectiveOwnerUser]:
    "Permission to create SLO User Owners in this project.",
  [Permission.DeleteServiceLevelObjectiveOwnerUser]:
    "Permission to delete SLO User Owners of this project.",
  [Permission.EditServiceLevelObjectiveOwnerUser]:
    "Permission to edit SLO User Owners of this project.",
  [Permission.ReadServiceLevelObjectiveOwnerUser]:
    "Permission to read SLO User Owners of this project.",
  [Permission.CreateServiceLevelObjectiveOwnerTeam]:
    "Permission to create SLO Team Owners in this project.",
  [Permission.DeleteServiceLevelObjectiveOwnerTeam]:
    "Permission to delete SLO Team Owners of this project.",
  [Permission.EditServiceLevelObjectiveOwnerTeam]:
    "Permission to edit SLO Team Owners of this project.",
  [Permission.ReadServiceLevelObjectiveOwnerTeam]:
    "Permission to read SLO Team Owners of this project.",
  [Permission.CreateServiceLevelObjectiveOwnerRule]:
    "Permission to create SLO Owner Rules, which add owner users and teams to matching SLOs, in this project.",
  [Permission.DeleteServiceLevelObjectiveOwnerRule]:
    "Permission to delete SLO Owner Rules of this project.",
  [Permission.EditServiceLevelObjectiveOwnerRule]:
    "Permission to edit SLO Owner Rules of this project.",
  [Permission.ReadServiceLevelObjectiveOwnerRule]:
    "Permission to read SLO Owner Rules of this project.",
  [Permission.CreateServiceLevelObjectiveLabelRule]:
    "Permission to create SLO Label Rules, which attach labels to matching SLOs, in this project.",
  [Permission.DeleteServiceLevelObjectiveLabelRule]:
    "Permission to delete SLO Label Rules of this project.",
  [Permission.EditServiceLevelObjectiveLabelRule]:
    "Permission to edit SLO Label Rules of this project.",
  [Permission.ReadServiceLevelObjectiveLabelRule]:
    "Permission to read SLO Label Rules of this project.",
  [Permission.ReadAllOperationalResources]:
    "Wildcard read permission for all operational resources in this project (Monitor, Incident, Alert, StatusPage, etc.).",
  [Permission.EditAllOperationalResources]:
    "Wildcard edit permission for all operational resources in this project.",
  [Permission.DeleteAllOperationalResources]:
    "Wildcard delete permission for all operational resources in this project.",
  [Permission.CreateAllOperationalResources]:
    "Wildcard create permission for all operational resources in this project.",
  [Permission.AuthorizeMcpClient]:
    "Every project member can connect an MCP client (an AI agent) to this project by signing in. Add this as a block permission on a team to stop its members from connecting MCP clients and to stop the clients they already connected.",
  [Permission.ReadMcpClientAuthorization]:
    "This permission can see which MCP clients every member has connected to this project. Members can always see their own.",
  [Permission.DeleteMcpClientAuthorization]:
    "This permission can revoke an MCP client any member has connected to this project. Members can always revoke their own.",
};

// What no product level reaches, as each level's description says it.
const OUTSIDE_A_PRODUCT: string =
  "Nothing outside it: no other product, and none of the project's settings, teams, members, API keys, SSO or billing.";

/*
 * Each product level's description, built from PRODUCT_LEVEL_PERMISSIONS
 * (Types/Permission) so every product's levels read alike: what the
 * project-wide role it follows does, on the product's records alone.
 */
const getProductLevelDescriptions: () => Array<
  [Permission, string]
> = (): Array<[Permission, string]> => {
  return PRODUCT_LEVEL_PERMISSIONS.flatMap(
    (levels: ProductLevelPermissions): Array<[Permission, string]> => {
      const product: string = PRODUCT_TITLES[levels.product];
      const below: string = levels.member
        ? `${levels.roleName} Member`
        : `${levels.roleName} Viewer`;

      const descriptions: Array<[Permission, string]> = [
        [
          levels.admin,
          `Does everything ${below} does, and also does what Project Admin does on ${product}'s records, ${product}'s settings, connections and rules among them. ${OUTSIDE_A_PRODUCT}`,
        ],
      ];

      if (levels.member) {
        descriptions.push([
          levels.member,
          `Does everything ${levels.roleName} Viewer does, and also creates, changes and deletes ${product}'s records as Project Member does. ${product}'s settings, connections and rules take ${levels.roleName} Admin. ${OUTSIDE_A_PRODUCT}`,
        ]);
      }

      descriptions.push([
        levels.viewer,
        `Reads ${product}'s records as Viewer reads them, and changes nothing. ${OUTSIDE_A_PRODUCT}`,
      ]);

      return descriptions;
    },
  );
};

/*
 * The descriptions, and PermissionHelper's rows with theirs, built the
 * first time they are read and kept, as PermissionHelper keeps its table.
 */
interface DescribedTable {
  descriptions: ReadonlyMap<string, string>;
  all: ReadonlyArray<DescribedPermissionProps>;
  tenant: ReadonlyArray<DescribedPermissionProps>;
  role: ReadonlyArray<DescribedPermissionProps>;
}

let describedTable: DescribedTable | null = null;

export default class PermissionDescriptions {
  /*
   * What `permission` lets its holder do. Throws for a permission without
   * a row, as PermissionHelper.getTitle does.
   */
  public static getDescription(permission: Permission): string {
    const description: string | undefined =
      PermissionDescriptions.getTable().descriptions.get(permission);

    if (description === undefined) {
      /*
       * Every row has one (getTable checks), so this is a permission
       * without a row: refused by getTitle, in its words, as it always was.
       */
      PermissionHelper.getTitle(permission);

      throw new BadDataException(
        `The permission ${permission} has no description. Write one in Common/Types/PermissionDescriptions.ts.`,
      );
    }

    return description;
  }

  // PermissionHelper.getAllPermissionProps(), each row with its description.
  public static getAllPermissionProps(): Array<DescribedPermissionProps> {
    return [...PermissionDescriptions.getTable().all];
  }

  // PermissionHelper.getTenantPermissionProps(), each with its description.
  public static getTenantPermissionProps(): Array<DescribedPermissionProps> {
    return [...PermissionDescriptions.getTable().tenant];
  }

  // PermissionHelper.getRolePermissionProps(), each with its description.
  public static getRolePermissionProps(): Array<DescribedPermissionProps> {
    return [...PermissionDescriptions.getTable().role];
  }

  // PermissionHelper.getAllPermissionPropsAsDictionary(), with descriptions.
  public static getAllPermissionPropsAsDictionary(): Dictionary<DescribedPermissionProps> {
    const dict: Dictionary<DescribedPermissionProps> = {};

    for (const props of PermissionDescriptions.getTable().all) {
      dict[props.permission] = props;
    }

    return dict;
  }

  private static getTable(): DescribedTable {
    if (describedTable) {
      return describedTable;
    }

    const descriptions: Map<string, string> = new Map<string, string>([
      ...Object.entries(DESCRIPTIONS),
      ...getProductLevelDescriptions(),
    ]);

    // A row without a description is a mistake the tests catch: say which.
    const describe: (props: PermissionProps) => DescribedPermissionProps = (
      props: PermissionProps,
    ): DescribedPermissionProps => {
      const description: string | undefined = descriptions.get(
        props.permission,
      );

      if (description === undefined) {
        throw new BadDataException(
          `The permission ${props.permission} has a row but no description. Write one in Common/Types/PermissionDescriptions.ts.`,
        );
      }

      return { ...props, description: description };
    };

    const all: Array<DescribedPermissionProps> =
      PermissionHelper.getAllPermissionProps().map(describe);

    describedTable = {
      descriptions: descriptions,
      all: all,
      tenant: all.filter((props: DescribedPermissionProps): boolean => {
        return props.isAssignableToTenant;
      }),
      role: all.filter((props: DescribedPermissionProps): boolean => {
        return props.isAssignableToTenant && props.isRolePermission;
      }),
    };

    return describedTable;
  }
}

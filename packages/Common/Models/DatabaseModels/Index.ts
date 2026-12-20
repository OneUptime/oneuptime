import AcmeCertificate from "./AcmeCertificate";
import AcmeChallenge from "./AcmeChallenge";
import KubernetesCluster from "./KubernetesCluster";
import KubernetesAiAgent from "./KubernetesAiAgent";
import ResourceAiAgent from "./ResourceAiAgent";
import KubernetesClusterOwnerTeam from "./KubernetesClusterOwnerTeam";
import KubernetesClusterOwnerUser from "./KubernetesClusterOwnerUser";
import KubernetesResource from "./KubernetesResource";
import KubernetesContainer from "./KubernetesContainer";
import DockerHost from "./DockerHost";
import NetworkDevice from "./NetworkDevice";
import NetworkDeviceOwnerTeam from "./NetworkDeviceOwnerTeam";
import NetworkDeviceOwnerUser from "./NetworkDeviceOwnerUser";
import NetworkDeviceOwnerRule from "./NetworkDeviceOwnerRule";
import NetworkDeviceLabelRule from "./NetworkDeviceLabelRule";
import NetworkDeviceAutoImportRule from "./NetworkDeviceAutoImportRule";
import NetworkDeviceOidTemplate from "./NetworkDeviceOidTemplate";
import NetworkDeviceRole from "./NetworkDeviceRole";
import NetworkAlertPolicy from "./NetworkAlertPolicy";
import NetworkSnmpCredentialProfile from "./NetworkSnmpCredentialProfile";
import NetworkDeviceDiscoveryScan from "./NetworkDeviceDiscoveryScan";
import NetworkDeviceDiscoveryImport from "./NetworkDeviceDiscoveryImport";
import MonitorTemplateChange from "./MonitorTemplateChange";
import NetworkDeviceDiagnostic from "./NetworkDeviceDiagnostic";
import PacketCapture from "./PacketCapture";
import NetworkInterface from "./NetworkInterface";
import NetworkSite from "./NetworkSite";
import NetworkSiteOwnerTeam from "./NetworkSiteOwnerTeam";
import NetworkSiteOwnerUser from "./NetworkSiteOwnerUser";
import NetworkSiteType from "./NetworkSiteType";
import NetworkEndpoint from "./NetworkEndpoint";
import NetworkSiteStatusTimeline from "./NetworkSiteStatusTimeline";
import NetworkSiteLink from "./NetworkSiteLink";
import NetworkDeviceLink from "./NetworkDeviceLink";
import NetworkDeviceLinkRule from "./NetworkDeviceLinkRule";
import NetworkTopologySuppression from "./NetworkTopologySuppression";
import NetworkSiteAssignmentRule from "./NetworkSiteAssignmentRule";
import NetworkDeviceNamingRule from "./NetworkDeviceNamingRule";
import NetworkControllerConnection from "./NetworkControllerConnection";
import DeviceManagementConnection from "./DeviceManagementConnection";
import ManagedDevice from "./ManagedDevice";
import ManagedDeviceApp from "./ManagedDeviceApp";
import NetworkAddressName from "./NetworkAddressName";
import DockerHostOwnerTeam from "./DockerHostOwnerTeam";
import DockerHostOwnerUser from "./DockerHostOwnerUser";
import DockerResource from "./DockerResource";
import PodmanHost from "./PodmanHost";
import PodmanHostOwnerTeam from "./PodmanHostOwnerTeam";
import PodmanHostOwnerUser from "./PodmanHostOwnerUser";
import PodmanResource from "./PodmanResource";
import ProxmoxCluster from "./ProxmoxCluster";
import OpenStackCloud from "./OpenStackCloud";
import OpenStackCloudConnectionTest from "./OpenStackCloudConnectionTest";
import OpenStackCloudCheck from "./OpenStackCloudCheck";
import DockerSwarmCluster from "./DockerSwarmCluster";
import ProxmoxClusterOwnerTeam from "./ProxmoxClusterOwnerTeam";
import OpenStackCloudOwnerTeam from "./OpenStackCloudOwnerTeam";
import DockerSwarmClusterOwnerTeam from "./DockerSwarmClusterOwnerTeam";
import ProxmoxClusterOwnerUser from "./ProxmoxClusterOwnerUser";
import OpenStackCloudOwnerUser from "./OpenStackCloudOwnerUser";
import DockerSwarmClusterOwnerUser from "./DockerSwarmClusterOwnerUser";
import ProxmoxResource from "./ProxmoxResource";
import OpenStackResource from "./OpenStackResource";
import OpenStackProjectUsage from "./OpenStackProjectUsage";
import OpenStackBudget from "./OpenStackBudget";
import OpenStackProjectNotice from "./OpenStackProjectNotice";
import OpenStackProjectNoticeDelivery from "./OpenStackProjectNoticeDelivery";
import DockerSwarmResource from "./DockerSwarmResource";
import IoTFleet from "./IoTFleet";
import IoTFleetOwnerTeam from "./IoTFleetOwnerTeam";
import IoTFleetOwnerUser from "./IoTFleetOwnerUser";
import IoTDevice from "./IoTDevice";
import IoTDeviceCredential from "./IoTDeviceCredential";
import CephCluster from "./CephCluster";
import CephClusterOwnerTeam from "./CephClusterOwnerTeam";
import CephClusterOwnerUser from "./CephClusterOwnerUser";
import CephResource from "./CephResource";
import StorageArray from "./StorageArray";
import StorageArrayOwnerTeam from "./StorageArrayOwnerTeam";
import StorageArrayOwnerUser from "./StorageArrayOwnerUser";
import StorageArrayResource from "./StorageArrayResource";
import StorageArrayConnection from "./StorageArrayConnection";
import StorageArrayConnectionTest from "./StorageArrayConnectionTest";
import XcpNgPool from "./XcpNgPool";
import XcpNgPoolOwnerTeam from "./XcpNgPoolOwnerTeam";
import XcpNgPoolOwnerUser from "./XcpNgPoolOwnerUser";
import XcpNgResource from "./XcpNgResource";
import XcpNgConnection from "./XcpNgConnection";
import XcpNgConnectionTest from "./XcpNgConnectionTest";
import VMwareVCenter from "./VMwareVCenter";
import VMwareVCenterOwnerTeam from "./VMwareVCenterOwnerTeam";
import VMwareVCenterOwnerUser from "./VMwareVCenterOwnerUser";
import VMwareVCenterConnectionTest from "./VMwareVCenterConnectionTest";
import VMwareResource from "./VMwareResource";
import Host from "./Host";
import HostCredentialProfile from "./HostCredentialProfile";
import HostConnectionTest from "./HostConnectionTest";
import HostOwnerTeam from "./HostOwnerTeam";
import HostOwnerUser from "./HostOwnerUser";
import HostLogSession from "./HostLogSession";
// The config OneUptime sends to the hosts it manages, and its versions
import HostCollectorConfig from "./HostCollectorConfig";
import HostCollectorConfigVersion from "./HostCollectorConfigVersion";
import ServerlessFunction from "./ServerlessFunction";
import ServerlessFunctionOwnerTeam from "./ServerlessFunctionOwnerTeam";
import ServerlessFunctionOwnerUser from "./ServerlessFunctionOwnerUser";
import ServerlessFunctionLabelRule from "./ServerlessFunctionLabelRule";
import ServerlessFunctionOwnerRule from "./ServerlessFunctionOwnerRule";
import CloudAccount from "./CloudAccount";
import CloudAccountFeed from "./CloudAccountFeed";
import CloudBudget from "./CloudBudget";
import CloudCommitment from "./CloudCommitment";
import CloudCostGroup from "./CloudCostGroup";
import CloudCostLineItem from "./CloudCostLineItem";
import CloudCostView from "./CloudCostView";
import CloudRequiredTag from "./CloudRequiredTag";
import CloudTagCoverageDay from "./CloudTagCoverageDay";
import CloudTagFinding from "./CloudTagFinding";
import CloudTagSetting from "./CloudTagSetting";
import CloudCostRecommendation from "./CloudCostRecommendation";
import CloudCostReport from "./CloudCostReport";
import CloudCostSetting from "./CloudCostSetting";
import CloudOffHoursSchedule from "./CloudOffHoursSchedule";
import CloudSavingsAction from "./CloudSavingsAction";
import CloudConnection from "./CloudConnection";
import CloudResource from "./CloudResource";
import CloudResourceOwnerTeam from "./CloudResourceOwnerTeam";
import CloudResourceOwnerUser from "./CloudResourceOwnerUser";
import CloudResourceLabelRule from "./CloudResourceLabelRule";
import CloudResourceOwnerRule from "./CloudResourceOwnerRule";
import DatabaseServer from "./DatabaseServer";
import DatabaseServerEndpoint from "./DatabaseServerEndpoint";
import DatabaseServerFeed from "./DatabaseServerFeed";
import DatabaseServerOwnerTeam from "./DatabaseServerOwnerTeam";
import DatabaseServerOwnerUser from "./DatabaseServerOwnerUser";
import DatabaseServerLabelRule from "./DatabaseServerLabelRule";
import DatabaseServerOwnerRule from "./DatabaseServerOwnerRule";
import MessageQueue from "./MessageQueue";
import MessageQueueOwnerTeam from "./MessageQueueOwnerTeam";
import MessageQueueOwnerUser from "./MessageQueueOwnerUser";
import MessageQueueLabelRule from "./MessageQueueLabelRule";
import MessageQueueOwnerRule from "./MessageQueueOwnerRule";
import RumApplication from "./RumApplication";
import RumApplicationOwnerTeam from "./RumApplicationOwnerTeam";
import RumApplicationOwnerUser from "./RumApplicationOwnerUser";
import RumApplicationLabelRule from "./RumApplicationLabelRule";
import RumApplicationOwnerRule from "./RumApplicationOwnerRule";
import ServerlessFunctionInstance from "./ServerlessFunctionInstance";
import CloudResourceInstance from "./CloudResourceInstance";
import CloudApp from "./CloudApp";
import CloudAppRevision from "./CloudAppRevision";
import RumApplicationClient from "./RumApplicationClient";
import RumSessionReplayView from "./RumSessionReplayView";
import RumSessionErasureRequest from "./RumSessionErasureRequest";
import RumSessionPin from "./RumSessionPin";
import RumProductAnalyticsSavedView from "./RumProductAnalyticsSavedView";
// Activation milestones of a project (issue #6830)
import ProjectMilestone from "./ProjectMilestone";
import ProjectUserPreference from "./ProjectUserPreference";
// API Keys
import ApiKey from "./ApiKey";
import ApiKeyCustomRole from "./ApiKeyCustomRole";
import ApiKeyPermission from "./ApiKeyPermission";
import BillingInvoice from "./BillingInvoice";
import BillingPaymentMethods from "./BillingPaymentMethod";
import CallLog from "./CallLog";
// Date migration
import DataMigration from "./DataMigration";
import MigrationFailure from "./MigrationFailure";
import MigrationRun from "./MigrationRun";
import ClickhouseSchemaSync from "./ClickhouseSchemaSync";
import Domain from "./Domain";
import EmailLog from "./EmailLog";
import EmailVerificationToken from "./EmailVerificationToken";
import File from "./File";
import ShownImage from "./ShownImage";
import GlobalConfig from "./GlobalConfig";
import InstanceHealthLog from "./InstanceHealthLog";
import InstanceCapacitySample from "./InstanceCapacitySample";
import InstanceHealthFindingPeriod from "./InstanceHealthFindingPeriod";
import InstanceHealthCheckRun from "./InstanceHealthCheckRun";
import InstanceChangeEvent from "./InstanceChangeEvent";
import ServerEmailLog from "./ServerEmailLog";
import ProductFeedback from "./ProductFeedback";
import InstanceReceivingPeriod from "./InstanceReceivingPeriod";
import InstanceIngestLossPeriod from "./InstanceIngestLossPeriod";
import InstanceTokenSigningKey from "./InstanceTokenSigningKey";
import InstanceSamlSigningKey from "./InstanceSamlSigningKey";
import InstanceVapidKey from "./InstanceVapidKey";
import InstanceEncryptionKeyCheck from "./InstanceEncryptionKeyCheck";
import EncryptionSecretPendingRehash from "./EncryptionSecretPendingRehash";
// Incidents
import Incident from "./Incident";
import IncidentFeed from "./IncidentFeed";
import IncidentCustomField from "./IncidentCustomField";
import IncidentInternalNote from "./IncidentInternalNote";
import IncidentNoteTemplate from "./IncidentNoteTemplate";
import IncidentPostmortemTemplate from "./IncidentPostmortemTemplate";
import IncidentPostmortemStatus from "./IncidentPostmortemStatus";
import IncidentPostmortemActionItem from "./IncidentPostmortemActionItem";
import IncidentPostmortemDocument from "./IncidentPostmortemDocument";
import IncidentPostmortemDocumentEdit from "./IncidentPostmortemDocumentEdit";
import IncidentPostmortemComment from "./IncidentPostmortemComment";
import IncidentPostmortemVersion from "./IncidentPostmortemVersion";
import IncidentOwnerTeam from "./IncidentOwnerTeam";
import IncidentOwnerUser from "./IncidentOwnerUser";
import IncidentRole from "./IncidentRole";
import IncidentMember from "./IncidentMember";
import IncidentPublicNote from "./IncidentPublicNote";
import IncidentSeverity from "./IncidentSeverity";
import IncidentState from "./IncidentState";
import IncidentStateTimeline from "./IncidentStateTimeline";
import Form from "./Form";
import FormSubmission from "./FormSubmission";
import FormSubmissionFollower from "./FormSubmissionFollower";
import FormSubmissionMessage from "./FormSubmissionMessage";
import FormDomain from "./FormDomain";
import FormPrivateUser from "./FormPrivateUser";
import FormPrivateUserSession from "./FormPrivateUserSession";
import FormSSO from "./FormSso";
import FormOIDC from "./FormOidc";
import IncidentTemplate from "./IncidentTemplate";
import IncidentTemplateOwnerTeam from "./IncidentTemplateOwnerTeam";
import IncidentTemplateOwnerUser from "./IncidentTemplateOwnerUser";
//Labels.
import Label from "./Label";
import LogSavedView from "./LogSavedView";
import MetricSavedView from "./MetricSavedView";
import TraceSavedView from "./TraceSavedView";
import ExceptionSavedView from "./ExceptionSavedView";
import LogPipeline from "./LogPipeline";
import LogPipelineProcessor from "./LogPipelineProcessor";
import LogDropFilter from "./LogDropFilter";
import DetectionRule from "./DetectionRule";
import DetectionRuleException from "./DetectionRuleException";
import SecurityWatchlist from "./SecurityWatchlist";
import SecurityWatchlistItem from "./SecurityWatchlistItem";
import SecurityHunt from "./SecurityHunt";
import SecurityHuntRun from "./SecurityHuntRun";
import SecurityEventConnection from "./SecurityEventConnection";
import SecurityEventConnectionRun from "./SecurityEventConnectionRun";
import ToolImportRun from "./ToolImportRun";
import ToolImportRecord from "./ToolImportRecord";
import ThreatIntelFeed from "./ThreatIntelFeed";
import SecurityCase from "./SecurityCase";
import SecurityCaseFeed from "./SecurityCaseFeed";
import SecurityCaseNote from "./SecurityCaseNote";
import SecurityCaseTask from "./SecurityCaseTask";
import SecurityCaseStepCheck from "./SecurityCaseStepCheck";
import SecurityCasePullRequest from "./SecurityCasePullRequest";
import SecurityCaseAiAction from "./SecurityCaseAiAction";
import SecurityCaseEvidence from "./SecurityCaseEvidence";
import SecurityCasePriority from "./SecurityCasePriority";
import SecurityCaseStatus from "./SecurityCaseStatus";
import SecurityCaseNoteTemplate from "./SecurityCaseNoteTemplate";
import SecurityCaseCustomField from "./SecurityCaseCustomField";
import SecurityDetection from "./SecurityDetection";
import SecurityPlaybook from "./SecurityPlaybook";
import SecurityPlaybookRun from "./SecurityPlaybookRun";
import DataStore from "./DataStore";
import DataStoreFinding from "./DataStoreFinding";
import DataStoreAccess from "./DataStoreAccess";
import DataSecurityIdentity from "./DataSecurityIdentity";
import DataStoreFeed from "./DataStoreFeed";
import DataStoreOwnerUser from "./DataStoreOwnerUser";
import DataStoreOwnerTeam from "./DataStoreOwnerTeam";
import DataStoreOwnerRule from "./DataStoreOwnerRule";
import DataStoreLabelRule from "./DataStoreLabelRule";
import DataSecurityFlow from "./DataSecurityFlow";
import DataSecurityIssue from "./DataSecurityIssue";
import DataSecurityIssueFeed from "./DataSecurityIssueFeed";
import DataSecurityIssuePullRequest from "./DataSecurityIssuePullRequest";
import DataSecurityIssueGroup from "./DataSecurityIssueGroup";
import DataSecurityAiProposal from "./DataSecurityAiProposal";
import DataSecurityAiDecision from "./DataSecurityAiDecision";
import DataSecurityScan from "./DataSecurityScan";
import DataSecurityCustomDataType from "./DataSecurityCustomDataType";
import DataSecurityCheckSetting from "./DataSecurityCheckSetting";
import DataSecurityComplianceSetting from "./DataSecurityComplianceSetting";
import DataSecurityResidencyRule from "./DataSecurityResidencyRule";
import DataSecuritySetting from "./DataSecuritySetting";
import DataAsset from "./DataAsset";
import DataAssetFeed from "./DataAssetFeed";
import DataAssetUsage from "./DataAssetUsage";
import DataCheck from "./DataCheck";
import DataPipeline from "./DataPipeline";
import DataPipelineRun from "./DataPipelineRun";
import DataProduct from "./DataProduct";
import DataBiConnection from "./DataBiConnection";
import DataDashboard from "./DataDashboard";
import DataWarehouseJob from "./DataWarehouseJob";
import DataReconciliation from "./DataReconciliation";
import DataIssueReport from "./DataIssueReport";
import DataAssetOwnerUser from "./DataAssetOwnerUser";
import DataAssetOwnerTeam from "./DataAssetOwnerTeam";
import DataAssetOwnerRule from "./DataAssetOwnerRule";
import DataPipelineOwnerUser from "./DataPipelineOwnerUser";
import DataPipelineOwnerTeam from "./DataPipelineOwnerTeam";
import DataPipelineOwnerRule from "./DataPipelineOwnerRule";
import DataAssetLabelRule from "./DataAssetLabelRule";
import DataObservabilitySetting from "./DataObservabilitySetting";
import DataAssetLineage from "./DataAssetLineage";
import DataAlert from "./DataAlert";
import SecurityProtectedEntity from "./SecurityProtectedEntity";
import SecurityUserErasureRequest from "./SecurityUserErasureRequest";
import SecurityBlock from "./SecurityBlock";
import SecurityBlockEnforcement from "./SecurityBlockEnforcement";
import SecurityBlockDestinationConfirmation from "./SecurityBlockDestinationConfirmation";
import SecurityBlockCloudWaf from "./SecurityBlockCloudWaf";
import SecurityBlocklistFeed from "./SecurityBlocklistFeed";
import SecurityBlocklistFeedFetch from "./SecurityBlocklistFeedFetch";
import SecurityAutomaticResponsePolicy from "./SecurityAutomaticResponsePolicy";
import SecurityAutomaticResponseAction from "./SecurityAutomaticResponseAction";
import SecurityEntityRisk from "./SecurityEntityRisk";
import SecurityEntityCriticality from "./SecurityEntityCriticality";
import SecurityEventDestination from "./SecurityEventDestination";
import AuditLogExport from "./AuditLogExport";
import BackupSetting from "./BackupSetting";
import BackupRun from "./BackupRun";
import SecurityLogSource from "./SecurityLogSource";
import SecurityTelemetrySource from "./SecurityTelemetrySource";
import LogScrubRule from "./LogScrubRule";
import MetricPipelineRule from "./MetricPipelineRule";
import LlmCostBudget from "./LlmCostBudget";
import LlmModelPrice from "./LlmModelPrice";
import LlmObservabilityConnection from "./LlmObservabilityConnection";
import MetricRecordingRule from "./MetricRecordingRule";
import TracePipeline from "./TracePipeline";
import TracePipelineProcessor from "./TracePipelineProcessor";
import TraceDropFilter from "./TraceDropFilter";
import TraceScrubRule from "./TraceScrubRule";
import TraceRecordingRule from "./TraceRecordingRule";
import LogRecordingRule from "./LogRecordingRule";
// Monitors
import Monitor from "./Monitor";
import MonitorCustomField from "./MonitorCustomField";
import MonitorTemplate from "./MonitorTemplate";
// Monitor Groups
import MonitorGroup from "./MonitorGroup";
import MonitorGroupOwnerTeam from "./MonitorGroupOwnerTeam";
import MonitorGroupOwnerUser from "./MonitorGroupOwnerUser";
import MonitorGroupResource from "./MonitorGroupResource";
import MonitorOwnerTeam from "./MonitorOwnerTeam";
import MonitorOwnerUser from "./MonitorOwnerUser";
import MonitorProbe from "./MonitorProbe";
import MonitorNetworkDevice from "./MonitorNetworkDevice";
import MonitorSecret from "./MonitorSecret";
import IncomingRequestSecret from "./IncomingRequestSecret";
import MonitorStatus from "./MonitorStatus";
import MonitorStatusTimeline from "./MonitorStatusTimeline";
// On-Call Duty
import OnCallDutyPolicy from "./OnCallDutyPolicy";
import OnCallDutyPolicyCustomField from "./OnCallDutyPolicyCustomField";
import OnCallDutyPolicyEscalationRule from "./OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleSchedule from "./OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleTeam from "./OnCallDutyPolicyEscalationRuleTeam";
import OnCallDutyPolicyEscalationRuleUser from "./OnCallDutyPolicyEscalationRuleUser";
import OnCallDutyPolicyExecutionLog from "./OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "./OnCallDutyPolicyExecutionLogTimeline";
// owner team
import OnCallDutyPolicyOwnerTeam from "./OnCallDutyPolicyOwnerTeam";
import OnCallDutyPolicyOwnerUser from "./OnCallDutyPolicyOwnerUser";

// OnCall Duty Policy Feed
import OnCallDutyPolicyFeed from "./OnCallDutyPolicyFeed";
// On call duty policy schedule
import OnCallDutyPolicySchedule from "./OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "./OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "./OnCallDutyPolicyScheduleLayerUser";
// The days a schedule layer is off on, and an on-call rule leaves out of its working hours
import HolidayCalendar from "./HolidayCalendar";
import Holiday from "./Holiday";
import OnCallDutyPolicyScheduleOwnerTeam from "./OnCallDutyPolicyScheduleOwnerTeam";
import OnCallDutyPolicyScheduleOwnerUser from "./OnCallDutyPolicyScheduleOwnerUser";
// On-call calendar feeds and shift reminders
import UserOnCallCalendarFeed from "./UserOnCallCalendarFeed";
import OnCallDutyPolicyScheduleCalendarFeed from "./OnCallDutyPolicyScheduleCalendarFeed";
import ProjectOnCallCalendarFeed from "./ProjectOnCallCalendarFeed";
// The team's calendar link for scheduled maintenance
import ScheduledMaintenanceCalendarFeed from "./ScheduledMaintenanceCalendarFeed";
// Calendars from outside the project, drawn on the maintenance calendar
import ScheduledMaintenanceExternalCalendar from "./ScheduledMaintenanceExternalCalendar";
import ScheduledMaintenanceExternalCalendarEvent from "./ScheduledMaintenanceExternalCalendarEvent";
import UserOnCallShiftReminder from "./UserOnCallShiftReminder";
import UserOnCallShiftReminderLog from "./UserOnCallShiftReminderLog";

// On-Call Duty Label and Owner Rules
import OnCallDutyPolicyLabelRule from "./OnCallDutyPolicyLabelRule";
import OnCallDutyPolicyOwnerRule from "./OnCallDutyPolicyOwnerRule";
import OnCallDutyPolicyScheduleLabelRule from "./OnCallDutyPolicyScheduleLabelRule";
import OnCallDutyPolicyScheduleOwnerRule from "./OnCallDutyPolicyScheduleOwnerRule";

// Incoming Call Policy Owners and Rules
import IncomingCallPolicyOwnerTeam from "./IncomingCallPolicyOwnerTeam";
import IncomingCallPolicyOwnerUser from "./IncomingCallPolicyOwnerUser";
import IncomingCallPolicyLabelRule from "./IncomingCallPolicyLabelRule";
import IncomingCallPolicyOwnerRule from "./IncomingCallPolicyOwnerRule";
import OnCallDutyPolicyTimeLog from "./OnCallDutyPolicyTimeLog";

// Incoming Call Policy
import IncomingCallPolicy from "./IncomingCallPolicy";
import IncomingCallPolicyEscalationRule from "./IncomingCallPolicyEscalationRule";
import IncomingCallPolicyPhoneNumber from "./IncomingCallPolicyPhoneNumber";
import IncomingCallLog from "./IncomingCallLog";
import IncomingCallLogItem from "./IncomingCallLogItem";

import Probe from "./Probe";
import ProbeOwnerTeam from "./ProbeOwnerTeam";
import GlobalProbeSnmpTrapReport from "./GlobalProbeSnmpTrapReport";
import ProbeOwnerUser from "./ProbeOwnerUser";
import AIAgent from "./AIAgent";
import AIAgentOwnerTeam from "./AIAgentOwnerTeam";
import AIAgentOwnerUser from "./AIAgentOwnerUser";
import AIAgentTaskPullRequest from "./AIAgentTaskPullRequest";
import AIConversation from "./AIConversation";
import AIConversationMessage from "./AIConversationMessage";
import AIRun from "./AIRun";
import AIRunEvent from "./AIRunEvent";
import AIRunRecording from "./AIRunRecording";
import AIInsight from "./AIInsight";
import LlmProvider from "./LlmProvider";
import LlmLog from "./LlmLog";
import DataSource from "./DataSource";
import Project from "./Project";
import ProjectCallSMSConfig from "./ProjectCallSMSConfig";
import ProjectUserProfile from "./ProjectUserProfile";
// Project SMTP Config.
import ProjectSmtpConfig from "./ProjectSmtpConfig";
//SSO
import ProjectSSO from "./ProjectSso";
import ProjectOIDC from "./ProjectOidc";
import GlobalSSO from "./GlobalSso";
import GlobalOIDC from "./GlobalOidc";
import GlobalSSOProject from "./GlobalSsoProject";
import GlobalOIDCProject from "./GlobalOidcProject";
import PromoCode from "./PromoCode";
import EnterpriseLicense from "./EnterpriseLicense";
import EnterpriseLicenseInstance from "./EnterpriseLicenseInstance";
import EnterpriseLicenseAccessLink from "./EnterpriseLicenseAccessLink";
import EnterpriseLicenseActivity from "./EnterpriseLicenseActivity";
import OpenSourceDeployment from "./OpenSourceDeployment";
import Reseller from "./Reseller";
import ResellerPlan from "./ResellerPlan";

import RecommendationDismissal from "./RecommendationDismissal";

// ScheduledMaintenances
import ScheduledMaintenance from "./ScheduledMaintenance";
import ScheduledMaintenanceCustomField from "./ScheduledMaintenanceCustomField";
import ScheduledMaintenanceInternalNote from "./ScheduledMaintenanceInternalNote";
import ScheduledMaintenanceNoteTemplate from "./ScheduledMaintenanceNoteTemplate";
import ScheduledMaintenanceOwnerTeam from "./ScheduledMaintenanceOwnerTeam";
import ScheduledMaintenanceOwnerUser from "./ScheduledMaintenanceOwnerUser";
import ScheduledMaintenancePublicNote from "./ScheduledMaintenancePublicNote";
import ScheduledMaintenanceState from "./ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "./ScheduledMaintenanceStateTimeline";
import Service from "./Service";
import ServiceOwnerTeam from "./ServiceOwnerTeam";
import ServiceOwnerUser from "./ServiceOwnerUser";
import CodeRepository from "./CodeRepository";
import CodeRepositoryConnection from "./CodeRepositoryConnection";
import CodeRepositoryMintedToken from "./CodeRepositoryMintedToken";
// Short link.
import ShortLink from "./ShortLink";
// SMS
import SmsLog from "./SmsLog";
import WhatsAppLog from "./WhatsAppLog";
import TelegramLog from "./TelegramLog";
import WebhookLog from "./WebhookLog";
import PushNotificationLog from "./PushNotificationLog";
import WorkspaceNotificationLog from "./WorkspaceNotificationLog";
import WorkspaceLiveMessage from "./WorkspaceLiveMessage";
import WorkspacePublicNoteApprovalMessage from "./WorkspacePublicNoteApprovalMessage";
import WorkspaceHomeChoice from "./WorkspaceHomeChoice";
import GuidedSetupRun from "./GuidedSetupRun";
import OwnerNotificationDelivery from "./OwnerNotificationDelivery";
// Status Page
import StatusPage from "./StatusPage";
import StatusPageAnnouncement from "./StatusPageAnnouncement";
import StatusPageAnnouncementTemplate from "./StatusPageAnnouncementTemplate";
import StatusPageCustomField from "./StatusPageCustomField";
import StatusPageDomain from "./StatusPageDomain";
import StatusPageFooterLink from "./StatusPageFooterLink";
import StatusPageGroup from "./StatusPageGroup";
import StatusPageHeaderLink from "./StatusPageHeaderLink";
import StatusPageIncidentCategory from "./StatusPageIncidentCategory";
import StatusPageHistoryChartBarColorRule from "./StatusPageHistoryChartBarColorRule";
import StatusPageOwnerTeam from "./StatusPageOwnerTeam";
import StatusPageOwnerUser from "./StatusPageOwnerUser";
import StatusPagePrivateUser from "./StatusPagePrivateUser";
import StatusPagePrivateUserSession from "./StatusPagePrivateUserSession";
import StatusPageResource from "./StatusPageResource";
import StatusPageSCIM from "./StatusPageSCIM";
import StatusPageSSO from "./StatusPageSso";
import StatusPageOIDC from "./StatusPageOidc";
import StatusPageSubscriber from "./StatusPageSubscriber";
import StatusPageSubscriberNotificationTemplate from "./StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationTemplateStatusPage from "./StatusPageSubscriberNotificationTemplateStatusPage";
// Team
import Team from "./Team";
import TeamCustomField from "./TeamCustomField";
import TeamMember from "./TeamMember";
import TeamMemberCustomField from "./TeamMemberCustomField";
import TeamPermission from "./TeamPermission";
import CustomRole from "./CustomRole";
import CustomRolePermission from "./CustomRolePermission";
import TeamCustomRole from "./TeamCustomRole";
import TeamComplianceSetting from "./TeamComplianceSetting";
import UsageBilling from "./TelemetryUsageBilling";
import User from "./User";
import UserSession from "./UserSession";
import UserProjectSsoConsent from "./UserProjectSsoConsent";
import UserProjectSsoIdentity from "./UserProjectSsoIdentity";
import UserCall from "./UserCall";
// Notification Methods
import UserEmail from "./UserEmail";
import UserPush from "./UserPush";
import UserWhatsApp from "./UserWhatsApp";
import UserTelegram from "./UserTelegram";
import UserSlack from "./UserSlack";
import UserMicrosoftTeams from "./UserMicrosoftTeams";
import UserMattermost from "./UserMattermost";
import UserWebhook from "./UserWebhook";
import CustomNotificationChannel from "./CustomNotificationChannel";
// User Notification Rules
import UserNotificationRule from "./UserNotificationRule";
import UserNotificationSetting from "./UserNotificationSetting";
import UserOnCallLog from "./UserOnCallLog";
import UserOnCallLogTimeline from "./UserOnCallLogTimeline";
import UserSms from "./UserSMS";
import UserIncomingCallNumber from "./UserIncomingCallNumber";
// Workflows.
import Workflow from "./Workflow";
import WorkflowLog from "./WorkflowLog";
import WorkflowVersion from "./WorkflowVersion";
import WorkflowVariables from "./WorkflowVariable";
import WorkflowOwnerTeam from "./WorkflowOwnerTeam";
import WorkflowOwnerUser from "./WorkflowOwnerUser";
// Runbooks.
import Runbook from "./Runbook";
import Runner from "./Runner";
import RunnerJob from "./RunnerJob";
import RunnerOwnerTeam from "./RunnerOwnerTeam";
import RunnerOwnerUser from "./RunnerOwnerUser";
import TeamOwnerTeam from "./TeamOwnerTeam";
import TeamOwnerUser from "./TeamOwnerUser";
import RunbookVariable from "./RunbookVariable";
import RunbookExecution from "./RunbookExecution";
import RunbookOwnerTeam from "./RunbookOwnerTeam";
import RunbookOwnerUser from "./RunbookOwnerUser";
import RunbookRule from "./RunbookRule";

import AutoRemediationRule from "./AutoRemediationRule";
import AutoRemediationSuggestion from "./AutoRemediationSuggestion";
import AutoRemediationDecision from "./AutoRemediationDecision";
import AIPostmortemRule from "./AIPostmortemRule";
import ExternalMcpServer from "./ExternalMcpServer";
import ExternalMcpToolReadOnlyMark from "./ExternalMcpToolReadOnlyMark";

import UserTotpAuth from "./UserTotpAuth";
import UserTwoFactorBackupCode from "./UserTwoFactorBackupCode";
import UserWebAuthn from "./UserWebAuthn";

import TelemetryIngestionKey from "./TelemetryIngestionKey";
import TelemetryIngestionKeyRefusal from "./TelemetryIngestionKeyRefusal";
import TelemetryIngestionTeamLabelBudget from "./TelemetryIngestionTeamLabelBudget";

import TelemetryException from "./TelemetryException";
import TelemetryExceptionActivity from "./TelemetryExceptionActivity";
import TelemetrySourceMap from "./TelemetrySourceMap";
import TelemetrySourceMapContent from "./TelemetrySourceMapContent";
import TelemetryDsym from "./TelemetryDsym";
import InventoryItem from "./InventoryItem";
import InventoryItemCustomField from "./InventoryItemCustomField";
import InventoryItemRelationship from "./InventoryItemRelationship";
import ServiceCustomField from "./ServiceCustomField";
import ScheduledMaintenanceTemplate from "./ScheduledMaintenanceTemplate";
import ScheduledMaintenanceTemplateOwnerTeam from "./ScheduledMaintenanceTemplateOwnerTeam";
import ScheduledMaintenanceTemplateOwnerUser from "./ScheduledMaintenanceTemplateOwnerUser";

import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";

import AlertState from "./AlertState";
import Alert from "./Alert";
import AlertCustomField from "./AlertCustomField";
import AlertStateTimeline from "./AlertStateTimeline";
import AlertInternalNote from "./AlertInternalNote";
import AlertOwnerTeam from "./AlertOwnerTeam";
import AlertOwnerUser from "./AlertOwnerUser";
import AlertSeverity from "./AlertSeverity";
import AlertNoteTemplate from "./AlertNoteTemplate";
import AlertFeed from "./AlertFeed";

import AlertEpisode from "./AlertEpisode";
import AlertEpisodeMember from "./AlertEpisodeMember";
import AlertEpisodeStateTimeline from "./AlertEpisodeStateTimeline";
import AlertEpisodeOwnerUser from "./AlertEpisodeOwnerUser";
import AlertEpisodeOwnerTeam from "./AlertEpisodeOwnerTeam";
import AlertEpisodeInternalNote from "./AlertEpisodeInternalNote";
import AlertEpisodeFeed from "./AlertEpisodeFeed";
import AlertGroupingRule from "./AlertGroupingRule";
import AlertOnCallRule from "./AlertOnCallRule";
import AlertOnCallRuleOwningTeam from "./AlertOnCallRuleOwningTeam";
import AlertIncidentRule from "./AlertIncidentRule";
import AlertOwnerRule from "./AlertOwnerRule";
import AlertPrivacyRule from "./AlertPrivacyRule";
import AlertLabelRule from "./AlertLabelRule";
import AlertEpisodeOnCallRule from "./AlertEpisodeOnCallRule";
import AlertEpisodeOnCallRuleOwningTeam from "./AlertEpisodeOnCallRuleOwningTeam";
import AlertEpisodeOwnerRule from "./AlertEpisodeOwnerRule";
import AlertEpisodePrivacyRule from "./AlertEpisodePrivacyRule";
import AlertEpisodeLabelRule from "./AlertEpisodeLabelRule";

import IncidentEpisode from "./IncidentEpisode";
import IncidentEpisodeMember from "./IncidentEpisodeMember";
import IncidentAlert from "./IncidentAlert";
import IncidentEpisodeRoleMember from "./IncidentEpisodeRoleMember";
import IncidentEpisodeStateTimeline from "./IncidentEpisodeStateTimeline";
import IncidentEpisodeOwnerUser from "./IncidentEpisodeOwnerUser";
import IncidentEpisodeOwnerTeam from "./IncidentEpisodeOwnerTeam";
import IncidentEpisodeInternalNote from "./IncidentEpisodeInternalNote";
import IncidentEpisodeFeed from "./IncidentEpisodeFeed";
import IncidentEpisodePublicNote from "./IncidentEpisodePublicNote";
import IncidentGroupingRule from "./IncidentGroupingRule";
import IncidentOnCallRule from "./IncidentOnCallRule";
import IncidentOnCallRuleOwningTeam from "./IncidentOnCallRuleOwningTeam";
import IncidentOwnerRule from "./IncidentOwnerRule";
import IncidentOwnerRuleOwningTeam from "./IncidentOwnerRuleOwningTeam";
import IncidentPrivacyRule from "./IncidentPrivacyRule";
import IncidentLabelRule from "./IncidentLabelRule";
import ScheduledMaintenanceOwnerRule from "./ScheduledMaintenanceOwnerRule";
import ScheduledMaintenanceLabelRule from "./ScheduledMaintenanceLabelRule";
import IncidentEpisodeOnCallRule from "./IncidentEpisodeOnCallRule";
import IncidentEpisodeOnCallRuleOwningTeam from "./IncidentEpisodeOnCallRuleOwningTeam";
import IncidentEpisodeOwnerRule from "./IncidentEpisodeOwnerRule";
import IncidentEpisodePrivacyRule from "./IncidentEpisodePrivacyRule";
import IncidentEpisodeLabelRule from "./IncidentEpisodeLabelRule";
import IncidentSlaRule from "./IncidentSlaRule";
import IncidentMeasurement from "./IncidentMeasurement";
import IncidentMeasurementValue from "./IncidentMeasurementValue";
import AlertMeasurement from "./AlertMeasurement";
import AlertMeasurementValue from "./AlertMeasurementValue";
import ScheduledMaintenanceMeasurement from "./ScheduledMaintenanceMeasurement";
import ScheduledMaintenanceMeasurementValue from "./ScheduledMaintenanceMeasurementValue";
import IncidentSla from "./IncidentSla";
import ServiceLevelObjective from "./ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "./ServiceLevelObjectiveBurnRateRule";
import ServiceLevelObjectiveErrorBudgetPolicyTier from "./ServiceLevelObjectiveErrorBudgetPolicyTier";
import ServiceLevelObjectiveOwnerUser from "./ServiceLevelObjectiveOwnerUser";
import ServiceLevelObjectiveOwnerTeam from "./ServiceLevelObjectiveOwnerTeam";
import ServiceLevelObjectiveMonitorRule from "./ServiceLevelObjectiveMonitorRule";
import ServiceLevelObjectiveFeed from "./ServiceLevelObjectiveFeed";
import ServiceLevelObjectiveOwnerRule from "./ServiceLevelObjectiveOwnerRule";
import ServiceLevelObjectiveLabelRule from "./ServiceLevelObjectiveLabelRule";
import IncidentReminderRule from "./IncidentReminderRule";
import AlertReminderRule from "./AlertReminderRule";
import ScheduledMaintenanceReminderRule from "./ScheduledMaintenanceReminderRule";
import PublicNoteApprovalStep from "./PublicNoteApprovalStep";
import PublicNoteApprovalRequest from "./PublicNoteApprovalRequest";
import MonitorOwnerRule from "./MonitorOwnerRule";
import MonitorLabelRule from "./MonitorLabelRule";
import StatusPageOwnerRule from "./StatusPageOwnerRule";
import StatusPageLabelRule from "./StatusPageLabelRule";
import StatusPageMonitorRule from "./StatusPageMonitorRule";
import StatusPageMonitorGroupRule from "./StatusPageMonitorGroupRule";
import HostOwnerRule from "./HostOwnerRule";
import HostLabelRule from "./HostLabelRule";
import ServiceOwnerRule from "./ServiceOwnerRule";
import ServiceLabelRule from "./ServiceLabelRule";
import DockerHostOwnerRule from "./DockerHostOwnerRule";
import DockerHostLabelRule from "./DockerHostLabelRule";
import PodmanHostOwnerRule from "./PodmanHostOwnerRule";
import PodmanHostLabelRule from "./PodmanHostLabelRule";
import KubernetesClusterOwnerRule from "./KubernetesClusterOwnerRule";
import KubernetesClusterLabelRule from "./KubernetesClusterLabelRule";
import ProxmoxClusterOwnerRule from "./ProxmoxClusterOwnerRule";
import OpenStackCloudOwnerRule from "./OpenStackCloudOwnerRule";
import DockerSwarmClusterOwnerRule from "./DockerSwarmClusterOwnerRule";
import ProxmoxClusterLabelRule from "./ProxmoxClusterLabelRule";
import OpenStackCloudLabelRule from "./OpenStackCloudLabelRule";
import DockerSwarmClusterLabelRule from "./DockerSwarmClusterLabelRule";
import IoTFleetOwnerRule from "./IoTFleetOwnerRule";
import IoTFleetLabelRule from "./IoTFleetLabelRule";
import CephClusterOwnerRule from "./CephClusterOwnerRule";
import CephClusterLabelRule from "./CephClusterLabelRule";
import StorageArrayOwnerRule from "./StorageArrayOwnerRule";
import StorageArrayLabelRule from "./StorageArrayLabelRule";
import XcpNgPoolOwnerRule from "./XcpNgPoolOwnerRule";
import XcpNgPoolLabelRule from "./XcpNgPoolLabelRule";
import VMwareVCenterOwnerRule from "./VMwareVCenterOwnerRule";
import VMwareVCenterLabelRule from "./VMwareVCenterLabelRule";
import VMwareHealthSetting from "./VMwareHealthSetting";
import VMwareHealthRuleOverride from "./VMwareHealthRuleOverride";
import RunbookOwnerRule from "./RunbookOwnerRule";
import RunbookLabelRule from "./RunbookLabelRule";
import WorkflowOwnerRule from "./WorkflowOwnerRule";
import WorkflowLabelRule from "./WorkflowLabelRule";
import DashboardOwnerRule from "./DashboardOwnerRule";
import DashboardLabelRule from "./DashboardLabelRule";

import TableView from "./TableView";
import Dashboard from "./Dashboard";
import DashboardDomain from "./DashboardDomain";
import DashboardPrivateUser from "./DashboardPrivateUser";
import DashboardPrivateUserSession from "./DashboardPrivateUserSession";
import DashboardSSO from "./DashboardSso";
import DashboardOIDC from "./DashboardOidc";
import DashboardPlaylist from "./DashboardPlaylist";
import DashboardOwnerTeam from "./DashboardOwnerTeam";
import DashboardOwnerUser from "./DashboardOwnerUser";

import MonitorTest from "./MonitorTest";
import ScheduledMaintenanceFeed from "./ScheduledMaintenanceFeed";

import WorkspaceUserAuthToken from "./WorkspaceUserAuthToken";
import WorkspaceProjectAuthToken from "./WorkspaceProjectAuthToken";
import WorkspaceSetting from "./WorkspaceSetting";
import WorkspaceNotificationRule from "./WorkspaceNotificationRule";
import WorkspaceNotificationRuleOwningTeam from "./WorkspaceNotificationRuleOwningTeam";
import VideoCallConnection from "./VideoCallConnection";
import IncidentVideoCall from "./IncidentVideoCall";
import AlertVideoCall from "./AlertVideoCall";
import WorkspaceNotificationSummary from "./WorkspaceNotificationSummary";
import WorkspaceUserGroup from "./WorkspaceUserGroup";

import OnCallDutyPolicyUserOverride from "./OnCallDutyPolicyUserOverride";
import MonitorFeed from "./MonitorFeed";
import KubernetesClusterFeed from "./KubernetesClusterFeed";
import DockerHostFeed from "./DockerHostFeed";
import DockerSwarmClusterFeed from "./DockerSwarmClusterFeed";
import CephClusterFeed from "./CephClusterFeed";
import StorageArrayFeed from "./StorageArrayFeed";
import XcpNgPoolFeed from "./XcpNgPoolFeed";
import PodmanHostFeed from "./PodmanHostFeed";
import ProxmoxClusterFeed from "./ProxmoxClusterFeed";
import OpenStackCloudFeed from "./OpenStackCloudFeed";
import VMwareVCenterFeed from "./VMwareVCenterFeed";
import HostFeed from "./HostFeed";
import CloudResourceFeed from "./CloudResourceFeed";
import ServiceFeed from "./ServiceFeed";
import ServiceAINote from "./ServiceAINote";
import MetricType from "./MetricType";
import ProjectSCIM from "./ProjectSCIM";
import ProjectSCIMLog from "./ProjectSCIMLog";
import ProjectSCIMUser from "./ProjectSCIMUser";
import StatusPageSCIMLog from "./StatusPageSCIMLog";
import DeletedProject from "./DeletedProject";
import MarketplaceSubscription from "./MarketplaceSubscription";
import MarketplaceUsageReport from "./MarketplaceUsageReport";
import MarketplaceCharge from "./MarketplaceCharge";
import VercelMarketplaceInstallation from "./VercelMarketplaceInstallation";
import VercelMarketplaceConnection from "./VercelMarketplaceConnection";
import UserNotificationEmailRollupItem from "./UserNotificationEmailRollupItem";
import UserNotificationEmailRollupBatch from "./UserNotificationEmailRollupBatch";
import UserNotificationEmailRollupSetting from "./UserNotificationEmailRollupSetting";
import McpOAuthClient from "./McpOAuthClient";
import McpOAuthGrant from "./McpOAuthGrant";
import McpOAuthToken from "./McpOAuthToken";

const AllModelTypes: Array<{
  new (): BaseModel;
}> = [
  User,
  WorkspaceUserAuthToken,
  WorkspaceProjectAuthToken,
  Probe,
  Project,
  EmailVerificationToken,
  Team,
  TeamCustomField,
  TeamMember,
  TeamMemberCustomField,
  TeamPermission,
  CustomRole,
  CustomRolePermission,
  TeamCustomRole,
  TeamComplianceSetting,
  ApiKey,
  Label,
  LogSavedView,
  MetricSavedView,
  TraceSavedView,
  ExceptionSavedView,
  LogPipeline,
  LogPipelineProcessor,
  LogDropFilter,
  DetectionRule,
  DetectionRuleException,
  SecurityWatchlist,
  SecurityWatchlistItem,
  SecurityHunt,
  SecurityHuntRun,
  SecurityEventConnection,
  SecurityEventConnectionRun,
  ToolImportRun,
  ToolImportRecord,
  ThreatIntelFeed,
  SecurityCase,
  SecurityCaseFeed,
  SecurityCaseNote,
  SecurityCaseTask,
  SecurityCaseStepCheck,
  SecurityCasePullRequest,
  SecurityCaseAiAction,
  SecurityCaseEvidence,
  SecurityCasePriority,
  SecurityCaseStatus,
  SecurityCaseNoteTemplate,
  SecurityCaseCustomField,
  SecurityDetection,
  SecurityPlaybook,
  SecurityPlaybookRun,

  // Data Security (DSPM)
  DataStore,
  DataStoreFinding,
  DataStoreAccess,
  DataSecurityIdentity,
  DataStoreFeed,
  DataStoreOwnerUser,
  DataStoreOwnerTeam,
  DataStoreOwnerRule,
  DataStoreLabelRule,
  DataSecurityFlow,
  DataSecurityIssue,
  DataSecurityIssueFeed,
  DataSecurityIssuePullRequest,
  DataSecurityIssueGroup,
  DataSecurityAiProposal,
  DataSecurityAiDecision,
  DataSecurityScan,
  DataSecurityCustomDataType,
  DataSecurityCheckSetting,
  DataSecurityComplianceSetting,
  DataSecurityResidencyRule,
  DataSecuritySetting,
  DataAsset,
  DataAssetFeed,
  DataAssetUsage,
  DataCheck,
  DataPipeline,
  DataPipelineRun,
  DataProduct,
  DataBiConnection,
  DataDashboard,
  DataWarehouseJob,
  DataReconciliation,
  DataIssueReport,
  DataAssetOwnerUser,
  DataAssetOwnerTeam,
  DataAssetOwnerRule,
  DataPipelineOwnerUser,
  DataPipelineOwnerTeam,
  DataPipelineOwnerRule,
  DataAssetLabelRule,
  DataObservabilitySetting,
  DataAssetLineage,
  DataAlert,
  SecurityProtectedEntity,
  SecurityUserErasureRequest,
  SecurityBlock,
  SecurityBlockEnforcement,
  SecurityBlockDestinationConfirmation,
  SecurityBlockCloudWaf,
  SecurityBlocklistFeed,
  SecurityBlocklistFeedFetch,
  SecurityAutomaticResponsePolicy,
  SecurityAutomaticResponseAction,
  SecurityEntityRisk,
  SecurityEntityCriticality,
  SecurityEventDestination,
  AuditLogExport,
  BackupSetting,
  BackupRun,
  SecurityLogSource,
  SecurityTelemetrySource,
  LogScrubRule,
  MetricPipelineRule,
  LlmCostBudget,
  LlmModelPrice,
  LlmObservabilityConnection,
  MetricRecordingRule,
  TracePipeline,
  TracePipelineProcessor,
  TraceDropFilter,
  TraceScrubRule,
  TraceRecordingRule,
  LogRecordingRule,
  ApiKeyPermission,
  ApiKeyCustomRole,
  ProjectSmtpConfig,
  StatusPage,

  OnCallDutyPolicy,
  OnCallDutyPolicyCustomField,
  OnCallDutyPolicyEscalationRule,
  OnCallDutyPolicyEscalationRuleTeam,
  OnCallDutyPolicyEscalationRuleUser,
  OnCallDutyPolicyExecutionLog,
  OnCallDutyPolicyExecutionLogTimeline,
  OnCallDutyPolicyUserOverride,

  // Incoming Call Policy
  IncomingCallPolicy,
  IncomingCallPolicyEscalationRule,
  IncomingCallPolicyPhoneNumber,
  IncomingCallLog,
  IncomingCallLogItem,

  Monitor,
  MonitorSecret,
  IncomingRequestSecret,
  MonitorStatus,
  MonitorCustomField,
  MonitorTemplate,

  IncidentState,
  Incident,
  IncidentFeed,
  IncidentCustomField,
  IncidentStateTimeline,
  IncidentInternalNote,
  IncidentPublicNote,
  IncidentTemplate,
  IncidentTemplateOwnerTeam,
  IncidentTemplateOwnerUser,
  IncidentOwnerTeam,
  IncidentOwnerUser,
  IncidentRole,
  IncidentMember,
  IncidentSeverity,
  IncidentNoteTemplate,
  IncidentPostmortemTemplate,
  IncidentPostmortemStatus,
  IncidentPostmortemActionItem,
  IncidentPostmortemDocument,
  IncidentPostmortemDocumentEdit,
  IncidentPostmortemComment,
  IncidentPostmortemVersion,
  Form,
  FormSubmission,
  FormSubmissionFollower,
  FormSubmissionMessage,
  FormDomain,
  FormPrivateUser,
  FormPrivateUserSession,
  FormSSO,
  FormOIDC,

  AlertState,
  Alert,
  AlertFeed,
  AlertCustomField,
  AlertStateTimeline,
  AlertInternalNote,
  AlertOwnerTeam,
  AlertOwnerUser,
  AlertSeverity,
  AlertNoteTemplate,

  AlertEpisode,
  AlertEpisodeMember,
  AlertEpisodeStateTimeline,
  AlertEpisodeOwnerUser,
  AlertEpisodeOwnerTeam,
  AlertEpisodeInternalNote,
  AlertEpisodeFeed,
  AlertGroupingRule,
  AlertOnCallRule,
  AlertOnCallRuleOwningTeam,
  AlertIncidentRule,
  AlertOwnerRule,
  AlertPrivacyRule,
  AlertLabelRule,
  AlertEpisodeOnCallRule,
  AlertEpisodeOnCallRuleOwningTeam,
  AlertEpisodeOwnerRule,
  AlertEpisodePrivacyRule,
  AlertEpisodeLabelRule,

  IncidentEpisode,
  IncidentEpisodeMember,
  IncidentAlert,
  IncidentEpisodeRoleMember,
  IncidentEpisodeStateTimeline,
  IncidentEpisodeOwnerUser,
  IncidentEpisodeOwnerTeam,
  IncidentEpisodeInternalNote,
  IncidentEpisodeFeed,
  IncidentEpisodePublicNote,
  IncidentGroupingRule,
  IncidentOnCallRule,
  IncidentOnCallRuleOwningTeam,
  IncidentOwnerRule,
  IncidentOwnerRuleOwningTeam,
  IncidentPrivacyRule,
  IncidentLabelRule,
  ScheduledMaintenanceOwnerRule,
  ScheduledMaintenanceLabelRule,
  IncidentEpisodeOnCallRule,
  IncidentEpisodeOnCallRuleOwningTeam,
  IncidentEpisodeOwnerRule,
  IncidentEpisodePrivacyRule,
  IncidentEpisodeLabelRule,
  IncidentSlaRule,
  IncidentMeasurement,
  IncidentMeasurementValue,
  AlertMeasurement,
  AlertMeasurementValue,
  ScheduledMaintenanceMeasurement,
  ScheduledMaintenanceMeasurementValue,
  IncidentSla,
  ServiceLevelObjective,
  ServiceLevelObjectiveBurnRateRule,
  ServiceLevelObjectiveErrorBudgetPolicyTier,
  ServiceLevelObjectiveOwnerUser,
  ServiceLevelObjectiveOwnerTeam,
  ServiceLevelObjectiveMonitorRule,
  ServiceLevelObjectiveFeed,
  ServiceLevelObjectiveOwnerRule,
  ServiceLevelObjectiveLabelRule,
  IncidentReminderRule,
  AlertReminderRule,
  ScheduledMaintenanceReminderRule,
  PublicNoteApprovalStep,
  PublicNoteApprovalRequest,

  MonitorOwnerRule,
  MonitorLabelRule,
  StatusPageOwnerRule,
  StatusPageLabelRule,
  StatusPageMonitorRule,
  StatusPageMonitorGroupRule,
  HostOwnerRule,
  HostLabelRule,
  ServiceOwnerRule,
  ServiceLabelRule,
  DockerHostOwnerRule,
  DockerHostLabelRule,
  PodmanHostOwnerRule,
  PodmanHostLabelRule,
  KubernetesClusterOwnerRule,
  KubernetesClusterLabelRule,
  ProxmoxClusterOwnerRule,
  OpenStackCloudOwnerRule,
  DockerSwarmClusterOwnerRule,
  ProxmoxClusterLabelRule,
  OpenStackCloudLabelRule,
  DockerSwarmClusterLabelRule,
  IoTFleetOwnerRule,
  IoTFleetLabelRule,
  CephClusterOwnerRule,
  CephClusterLabelRule,
  StorageArrayOwnerRule,
  StorageArrayLabelRule,
  XcpNgPoolOwnerRule,
  XcpNgPoolLabelRule,
  VMwareVCenterOwnerRule,
  VMwareVCenterLabelRule,
  VMwareHealthSetting,
  VMwareHealthRuleOverride,
  RunbookOwnerRule,
  RunbookLabelRule,
  WorkflowOwnerRule,
  WorkflowLabelRule,
  DashboardOwnerRule,
  DashboardLabelRule,

  MonitorStatusTimeline,

  File,
  // Which records show each inline image (#11478).
  ShownImage,
  Domain,

  StatusPageGroup,
  StatusPageDomain,
  StatusPageCustomField,
  StatusPageResource,

  StatusPageAnnouncement,
  StatusPageAnnouncementTemplate,
  StatusPageSubscriber,
  StatusPageSubscriberNotificationTemplate,
  StatusPageSubscriberNotificationTemplateStatusPage,
  StatusPageFooterLink,
  StatusPageHeaderLink,
  StatusPageIncidentCategory,
  StatusPagePrivateUser,
  StatusPagePrivateUserSession,
  StatusPageHistoryChartBarColorRule,

  ScheduledMaintenanceState,
  ScheduledMaintenance,
  ScheduledMaintenanceStateTimeline,
  ScheduledMaintenancePublicNote,
  ScheduledMaintenanceInternalNote,
  ScheduledMaintenanceCustomField,
  ScheduledMaintenanceFeed,

  BillingPaymentMethods,
  BillingInvoice,

  Workflow,
  WorkflowVariables,
  WorkflowLog,
  WorkflowVersion,
  WorkflowOwnerTeam,
  WorkflowOwnerUser,

  Runbook,
  RunbookExecution,
  RunbookOwnerTeam,
  RunbookOwnerUser,
  RunbookRule,
  AutoRemediationRule,
  AutoRemediationSuggestion,
  AutoRemediationDecision,
  AIPostmortemRule,
  ExternalMcpServer,
  ExternalMcpToolReadOnlyMark,
  Runner,
  RunnerJob,
  RunnerOwnerTeam,
  RunnerOwnerUser,
  TeamOwnerTeam,
  TeamOwnerUser,
  RunbookVariable,

  ProjectSSO,
  ProjectOIDC,
  GlobalSSO,
  GlobalOIDC,
  GlobalSSOProject,
  GlobalOIDCProject,
  StatusPageSSO,
  StatusPageOIDC,
  StatusPageSCIM,

  MonitorProbe,
  MonitorNetworkDevice,

  MonitorOwnerTeam,
  MonitorOwnerUser,

  ScheduledMaintenanceOwnerTeam,
  ScheduledMaintenanceOwnerUser,

  StatusPageOwnerTeam,
  StatusPageOwnerUser,

  SmsLog,
  WhatsAppLog,
  TelegramLog,
  WebhookLog,
  PushNotificationLog,
  WorkspaceNotificationLog,
  WorkspaceLiveMessage,
  WorkspacePublicNoteApprovalMessage,
  WorkspaceHomeChoice,
  GuidedSetupRun,
  OwnerNotificationDelivery,
  CallLog,
  EmailLog,

  UserEmail,
  UserSms,
  UserCall,
  UserPush,
  UserWhatsApp,
  UserTelegram,
  UserSlack,
  UserMicrosoftTeams,
  UserMattermost,
  UserWebhook,
  CustomNotificationChannel,
  UserIncomingCallNumber,

  UserNotificationRule,
  UserOnCallLog,
  UserOnCallLogTimeline,
  UserNotificationSetting,

  DataMigration,

  MigrationFailure,
  MigrationRun,
  ClickhouseSchemaSync,

  ShortLink,

  ScheduledMaintenanceTemplate,
  ScheduledMaintenanceTemplateOwnerTeam,
  ScheduledMaintenanceTemplateOwnerUser,
  ScheduledMaintenanceNoteTemplate,

  Reseller,
  ResellerPlan,

  RecommendationDismissal,

  PromoCode,
  EnterpriseLicense,
  EnterpriseLicenseInstance,
  EnterpriseLicenseAccessLink,
  EnterpriseLicenseActivity,
  OpenSourceDeployment,

  GlobalConfig,
  InstanceHealthLog,
  InstanceCapacitySample,
  InstanceHealthFindingPeriod,
  InstanceHealthCheckRun,
  InstanceChangeEvent,
  ServerEmailLog,
  ProductFeedback,
  InstanceReceivingPeriod,
  InstanceIngestLossPeriod,
  InstanceTokenSigningKey,
  InstanceSamlSigningKey,
  InstanceVapidKey,
  InstanceEncryptionKeyCheck,
  EncryptionSecretPendingRehash,

  MonitorGroup,
  MonitorGroupOwnerTeam,
  MonitorGroupOwnerUser,
  MonitorGroupResource,

  OnCallDutyPolicySchedule,
  OnCallDutyPolicyScheduleLayer,
  OnCallDutyPolicyScheduleLayerUser,
  HolidayCalendar,
  Holiday,
  OnCallDutyPolicyScheduleOwnerTeam,
  OnCallDutyPolicyScheduleOwnerUser,
  OnCallDutyPolicyScheduleCalendarFeed,
  ProjectOnCallCalendarFeed,
  ScheduledMaintenanceCalendarFeed,
  ScheduledMaintenanceExternalCalendar,
  ScheduledMaintenanceExternalCalendarEvent,
  UserOnCallCalendarFeed,
  UserOnCallShiftReminder,
  UserOnCallShiftReminderLog,
  OnCallDutyPolicyFeed,
  OnCallDutyPolicyOwnerTeam,
  OnCallDutyPolicyOwnerUser,
  OnCallDutyPolicyLabelRule,
  OnCallDutyPolicyOwnerRule,
  OnCallDutyPolicyScheduleLabelRule,
  OnCallDutyPolicyScheduleOwnerRule,
  IncomingCallPolicyOwnerTeam,
  IncomingCallPolicyOwnerUser,
  IncomingCallPolicyLabelRule,
  IncomingCallPolicyOwnerRule,
  OnCallDutyPolicyEscalationRuleSchedule,

  UsageBilling,

  ProjectCallSMSConfig,
  ProjectUserProfile,

  AcmeCertificate,

  AcmeChallenge,

  Service,
  ServiceOwnerTeam,
  ServiceOwnerUser,

  // Code Repository
  CodeRepository,
  CodeRepositoryConnection,
  CodeRepositoryMintedToken,

  ProbeOwnerTeam,
  GlobalProbeSnmpTrapReport,
  ProbeOwnerUser,

  AIAgent,
  AIAgentOwnerTeam,
  AIAgentOwnerUser,
  AIAgentTaskPullRequest,
  AIConversation,
  AIConversationMessage,
  AIRun,
  AIRunEvent,
  AIRunRecording,
  AIInsight,

  LlmProvider,
  LlmLog,

  DataSource,

  UserSession,
  UserProjectSsoConsent,
  UserProjectSsoIdentity,
  UserTotpAuth,
  UserTwoFactorBackupCode,
  UserWebAuthn,

  TelemetryIngestionKey,
  TelemetryIngestionKeyRefusal,
  TelemetryIngestionTeamLabelBudget,

  TelemetryException,
  TelemetryExceptionActivity,
  TelemetrySourceMap,
  TelemetrySourceMapContent,
  TelemetryDsym,
  InventoryItem,
  InventoryItemCustomField,
  InventoryItemRelationship,
  ServiceCustomField,

  TableView,

  // Dashboards
  Dashboard,
  DashboardDomain,
  DashboardPrivateUser,
  DashboardPrivateUserSession,
  DashboardSSO,
  DashboardOIDC,
  DashboardOwnerTeam,
  DashboardOwnerUser,
  DashboardPlaylist,

  MonitorTest,

  WorkspaceSetting,
  WorkspaceNotificationRule,
  WorkspaceNotificationRuleOwningTeam,
  VideoCallConnection,
  IncidentVideoCall,
  AlertVideoCall,
  WorkspaceNotificationSummary,
  WorkspaceUserGroup,

  MonitorFeed,
  KubernetesClusterFeed,
  DockerHostFeed,
  DockerSwarmClusterFeed,
  CephClusterFeed,
  StorageArrayFeed,
  XcpNgPoolFeed,
  PodmanHostFeed,
  ProxmoxClusterFeed,
  OpenStackCloudFeed,
  VMwareVCenterFeed,
  HostFeed,
  CloudResourceFeed,
  ServiceFeed,
  ServiceAINote,

  MetricType,

  OnCallDutyPolicyTimeLog,

  ProjectSCIM,
  ProjectSCIMLog,
  ProjectSCIMUser,
  StatusPageSCIMLog,

  KubernetesCluster,
  KubernetesAiAgent,
  ResourceAiAgent,
  KubernetesClusterOwnerTeam,
  KubernetesClusterOwnerUser,
  KubernetesResource,
  KubernetesContainer,
  DockerHost,
  NetworkDevice,
  NetworkDeviceOwnerTeam,
  NetworkDeviceOwnerUser,
  NetworkDeviceOwnerRule,
  NetworkDeviceLabelRule,
  NetworkDeviceAutoImportRule,
  NetworkDeviceOidTemplate,
  NetworkDeviceRole,
  NetworkAlertPolicy,
  NetworkSnmpCredentialProfile,
  NetworkDeviceDiscoveryScan,
  NetworkDeviceDiscoveryImport,
  MonitorTemplateChange,
  NetworkDeviceDiagnostic,
  PacketCapture,
  NetworkInterface,
  NetworkSite,
  NetworkSiteOwnerTeam,
  NetworkSiteOwnerUser,
  NetworkSiteType,
  NetworkEndpoint,
  NetworkSiteStatusTimeline,
  NetworkSiteLink,
  NetworkDeviceLink,
  NetworkDeviceLinkRule,
  NetworkTopologySuppression,
  NetworkSiteAssignmentRule,
  NetworkDeviceNamingRule,
  NetworkControllerConnection,
  DeviceManagementConnection,
  ManagedDevice,
  ManagedDeviceApp,
  NetworkAddressName,
  DockerHostOwnerTeam,
  DockerHostOwnerUser,
  DockerResource,
  PodmanHost,
  PodmanHostOwnerTeam,
  PodmanHostOwnerUser,
  PodmanResource,
  ProxmoxCluster,
  OpenStackCloud,
  OpenStackCloudConnectionTest,
  OpenStackCloudCheck,
  DockerSwarmCluster,
  ProxmoxClusterOwnerTeam,
  OpenStackCloudOwnerTeam,
  DockerSwarmClusterOwnerTeam,
  ProxmoxClusterOwnerUser,
  OpenStackCloudOwnerUser,
  DockerSwarmClusterOwnerUser,
  ProxmoxResource,
  OpenStackResource,
  OpenStackProjectUsage,
  OpenStackBudget,
  OpenStackProjectNotice,
  OpenStackProjectNoticeDelivery,
  DockerSwarmResource,
  IoTFleet,
  IoTFleetOwnerTeam,
  IoTFleetOwnerUser,
  IoTDevice,
  IoTDeviceCredential,
  CephCluster,
  CephClusterOwnerTeam,
  CephClusterOwnerUser,
  CephResource,
  StorageArray,
  StorageArrayOwnerTeam,
  StorageArrayOwnerUser,
  StorageArrayResource,
  StorageArrayConnection,
  StorageArrayConnectionTest,
  XcpNgPool,
  XcpNgPoolOwnerTeam,
  XcpNgPoolOwnerUser,
  XcpNgResource,
  XcpNgConnection,
  XcpNgConnectionTest,
  VMwareVCenter,
  VMwareVCenterOwnerTeam,
  VMwareVCenterOwnerUser,
  VMwareVCenterConnectionTest,
  VMwareResource,
  Host,
  HostCredentialProfile,
  HostConnectionTest,
  HostOwnerTeam,
  HostOwnerUser,
  HostLogSession,
  HostCollectorConfig,
  HostCollectorConfigVersion,
  ServerlessFunction,
  ServerlessFunctionOwnerTeam,
  ServerlessFunctionOwnerUser,
  ServerlessFunctionLabelRule,
  ServerlessFunctionOwnerRule,
  CloudAccount,
  CloudAccountFeed,
  CloudBudget,
  CloudCommitment,
  CloudCostView,
  CloudCostGroup,
  CloudCostLineItem,
  CloudRequiredTag,
  CloudTagCoverageDay,
  CloudTagFinding,
  CloudTagSetting,
  CloudCostRecommendation,
  CloudCostReport,
  CloudCostSetting,
  CloudOffHoursSchedule,
  CloudSavingsAction,
  CloudConnection,
  CloudResource,
  CloudResourceOwnerTeam,
  CloudResourceOwnerUser,
  CloudResourceLabelRule,
  CloudResourceOwnerRule,
  DatabaseServer,
  DatabaseServerEndpoint,
  DatabaseServerFeed,
  DatabaseServerOwnerTeam,
  DatabaseServerOwnerUser,
  DatabaseServerLabelRule,
  DatabaseServerOwnerRule,
  MessageQueue,
  MessageQueueOwnerTeam,
  MessageQueueOwnerUser,
  MessageQueueLabelRule,
  MessageQueueOwnerRule,
  RumApplication,
  RumApplicationOwnerTeam,
  RumApplicationOwnerUser,
  RumApplicationLabelRule,
  RumApplicationOwnerRule,
  ServerlessFunctionInstance,
  CloudResourceInstance,
  CloudApp,
  CloudAppRevision,
  RumApplicationClient,
  RumSessionReplayView,
  RumSessionErasureRequest,
  RumSessionPin,
  RumProductAnalyticsSavedView,
  ProjectMilestone,
  ProjectUserPreference,
  DeletedProject,
  MarketplaceSubscription,
  MarketplaceUsageReport,
  MarketplaceCharge,
  VercelMarketplaceInstallation,
  VercelMarketplaceConnection,
  UserNotificationEmailRollupItem,
  UserNotificationEmailRollupBatch,
  UserNotificationEmailRollupSetting,
  McpOAuthClient,
  McpOAuthGrant,
  McpOAuthToken,
];

const modelTypeMap: { [key: string]: { new (): BaseModel } } = {};

type GetModelTypeByNameFunction = (
  tableName: string,
) => { new (): BaseModel } | null;

export const getModelTypeByName: GetModelTypeByNameFunction = (
  tableName: string,
): { new (): BaseModel } | null => {
  if (modelTypeMap[tableName]) {
    return modelTypeMap[tableName] || null;
  }

  const modelType: { new (): BaseModel } | undefined = AllModelTypes.find(
    (modelType: { new (): BaseModel }) => {
      return new modelType().tableName === tableName;
    },
  );

  if (!modelType) {
    return null;
  }

  modelTypeMap[tableName] = modelType;

  return modelType;
};

export default AllModelTypes;

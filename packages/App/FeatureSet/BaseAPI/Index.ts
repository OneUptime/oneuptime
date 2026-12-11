import BaseAPI from "Common/Server/API/BaseAPI";
// The values records pick from: BaseAPI, and what uses one. See the class.
import ArchivableValueAPI from "Common/Server/API/ArchivableValueAPI";
import HostLogSessionAPI from "Common/Server/API/HostLogSessionAPI";
import BaseAnalyticsAPI from "Common/Server/API/BaseAnalyticsAPI";
import BillingAPI from "Common/Server/API/BillingAPI";
import BillingInvoiceAPI from "Common/Server/API/BillingInvoiceAPI";
import BillingPaymentMethodAPI from "Common/Server/API/BillingPaymentMethodAPI";
import FileAPI from "Common/Server/API/FileAPI";
import CustomFieldFileAPI from "Common/Server/API/CustomFieldFileAPI";
import GlobalConfigAPI from "Common/Server/API/GlobalConfigAPI";
import MonitorGroupAPI from "Common/Server/API/MonitorGroupAPI";
import NotificationAPI from "Common/Server/API/NotificationAPI";
import AIBillingAPI from "Common/Server/API/AIBillingAPI";
import AIChatAPI from "Common/Server/API/AIChatAPI";
import SetupActionAPI from "Common/Server/API/SetupActionAPI";
import DataSecurityActionAPI from "Common/Server/API/DataSecurityActionAPI";
import AIReadinessAPI from "Common/Server/API/AIReadinessAPI";
import AIDailyUsageAPI from "Common/Server/API/AIDailyUsageAPI";
import AIInvestigationAPI from "Common/Server/API/AIInvestigationAPI";
import IncidentAlertAiActivityAPI from "Common/Server/API/IncidentAlertAiActivityAPI";
import TelemetryAiAPI from "Common/Server/API/TelemetryAiAPI";
import AIInvestigationConversationAPI from "Common/Server/API/AIInvestigationConversationAPI";
import AIInsightAPI from "Common/Server/API/AIInsightAPI";
import AutoRemediationAPI from "Common/Server/API/AutoRemediationAPI";
import UnifiedApprovalAPI from "Common/Server/API/UnifiedApprovalAPI";
import ClosedLoopOverviewAPI from "Common/Server/API/ClosedLoopOverviewAPI";
import CanaryGateAPI from "Common/Server/API/CanaryGateAPI";
import AiFirstResponderAPI from "Common/Server/API/AiFirstResponderAPI";
import ScrubRuleReadersAPI from "Common/Server/API/ScrubRuleReadersAPI";
import ScrubRuleAddressesAPI from "Common/Server/API/ScrubRuleAddressesAPI";
import ScrubRuleValueCountsAPI from "Common/Server/API/ScrubRuleValueCountsAPI";
import DropFilterImpactAPI from "Common/Server/API/DropFilterImpactAPI";
import DropFilterAPI from "Common/Server/API/DropFilterAPI";
import AIConversation from "Common/Models/DatabaseModels/AIConversation";
import AIConversationService, {
  Service as AIConversationServiceType,
} from "Common/Server/Services/AIConversationService";
import AIConversationMessage from "Common/Models/DatabaseModels/AIConversationMessage";
import AIConversationMessageService, {
  Service as AIConversationMessageServiceType,
} from "Common/Server/Services/AIConversationMessageService";
import AIRun from "Common/Models/DatabaseModels/AIRun";
import AIRunService, {
  Service as AIRunServiceType,
} from "Common/Server/Services/AIRunService";
import AIRunEvent from "Common/Models/DatabaseModels/AIRunEvent";
import AIRunEventService, {
  Service as AIRunEventServiceType,
} from "Common/Server/Services/AIRunEventService";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightService, {
  Service as AIInsightServiceType,
} from "Common/Server/Services/AIInsightService";
import TelemetryAPI from "Common/Server/API/TelemetryAPI";
import PrometheusAPI from "Common/Server/API/PrometheusAPI";
import LokiAPI from "Common/Server/API/LokiAPI";
import SessionReplayReadService from "Common/Server/Utils/SessionReplay/SessionReplayReadService";
import { getRecorderVersion } from "../BrowserRecorder/Manifest";
import ProbeAPI from "Common/Server/API/ProbeAPI";
import PacketCaptureAPI from "Common/Server/API/PacketCaptureAPI";
import AIAgentAPI from "Common/Server/API/AIAgentAPI";
import AIAgentTaskAPI from "Common/Server/API/AIAgentTaskAPI";
import AIAgentTaskLogAPI from "Common/Server/API/AIAgentTaskLogAPI";
import AIAgentTaskPullRequestAPI from "Common/Server/API/AIAgentTaskPullRequestAPI";
import AIAgentDataAPI from "Common/Server/API/AIAgentDataAPI";
import AIAgentGitHubAPI from "Common/Server/API/AIAgentGitHubAPI";
import AIAgentCodeTaskAPI from "Common/Server/API/AIAgentCodeTaskAPI";
import AIAgentTelemetryAPI from "Common/Server/API/AIAgentTelemetryAPI";
import CodeTaskAPI from "Common/Server/API/CodeTaskAPI";
import CodeRepositoryConnectionAPI from "Common/Server/API/CodeRepositoryConnectionAPI";
import CodeHostWebhookAPI from "Common/Server/API/CodeHostWebhookAPI";
import CodeFixRunAPI from "Common/Server/API/CodeFixRunAPI";
import LlmProviderAPI from "Common/Server/API/LlmProviderAPI";
import DataSourceAPI from "Common/Server/API/DataSourceAPI";
import WorkflowVariableAPI from "Common/Server/API/WorkflowVariableAPI";
import ProjectAPI from "Common/Server/API/ProjectAPI";
import ProjectSsoAPI from "Common/Server/API/ProjectSSO";
import ProjectOidcAPI from "Common/Server/API/ProjectOIDC";
import GlobalSso from "Common/Models/DatabaseModels/GlobalSso";
import GlobalOidc from "Common/Models/DatabaseModels/GlobalOidc";
import GlobalSsoProject from "Common/Models/DatabaseModels/GlobalSsoProject";
import GlobalOidcProject from "Common/Models/DatabaseModels/GlobalOidcProject";
import GlobalSsoService, {
  Service as GlobalSsoServiceType,
} from "Common/Server/Services/GlobalSsoService";
import GlobalOidcService, {
  Service as GlobalOidcServiceType,
} from "Common/Server/Services/GlobalOidcService";
import GlobalSsoProjectService, {
  Service as GlobalSsoProjectServiceType,
} from "Common/Server/Services/GlobalSsoProjectService";
import GlobalOidcProjectService, {
  Service as GlobalOidcProjectServiceType,
} from "Common/Server/Services/GlobalOidcProjectService";
import WhatsAppLogAPI from "./WhatsAppLogAPI";
import TelegramLogAPI from "./TelegramLogAPI";

// Import API
import ResellerPlanAPI from "Common/Server/API/ResellerPlanAPI";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import OpenSourceDeploymentAPI from "Common/Server/API/OpenSourceDeploymentAPI";
import MonitorAPI from "Common/Server/API/MonitorAPI";
import AffectedResourceSearchAPI from "Common/Server/API/AffectedResourceSearchAPI";
import MonitorTemplateAPI from "Common/Server/API/MonitorTemplateAPI";
import ShortLinkAPI from "Common/Server/API/ShortLinkAPI";
import StatusPageAPI from "Common/Server/API/StatusPageAPI";
import WorkspaceNotificationRuleAPI from "Common/Server/API/WorkspaceNotificationRuleAPI";
import WorkspaceUserGroupAPI from "Common/Server/API/WorkspaceUserGroupAPI";
import VideoCallConnectionAPI from "Common/Server/API/VideoCallConnectionAPI";
import IncidentVideoCallAPI from "Common/Server/API/IncidentVideoCallAPI";
import AlertVideoCall from "Common/Models/DatabaseModels/AlertVideoCall";
import AlertVideoCallService, {
  Service as AlertVideoCallServiceType,
} from "Common/Server/Services/AlertVideoCallService";
import WorkspaceNotificationSummaryAPI from "Common/Server/API/WorkspaceNotificationSummaryAPI";
import DashboardAPI from "Common/Server/API/DashboardAPI";
import DashboardDomainAPI from "Common/Server/API/DashboardDomainAPI";
import DashboardHeaderCountsAPI from "Common/Server/API/DashboardHeaderCountsAPI";
import PermissionSnapshotAPI from "Common/Server/API/PermissionSnapshotAPI";
import DashboardHomeOverviewAPI from "Common/Server/API/DashboardHomeOverviewAPI";
import StatusPageDomainAPI from "Common/Server/API/StatusPageDomainAPI";
import DomainAPI from "Common/Server/API/DomainAPI";
import ApiKeyAPI from "Common/Server/API/ApiKeyAPI";
import StatusPageSubscriberAPI from "Common/Server/API/StatusPageSubscriberAPI";
import UserCallAPI from "Common/Server/API/UserCallAPI";
import UserTotpAuthAPI from "Common/Server/API/UserTotpAuthAPI";
import UserTwoFactorBackupCodeAPI from "Common/Server/API/UserTwoFactorBackupCodeAPI";
import UserWebAuthnAPI from "Common/Server/API/UserWebAuthnAPI";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";
import IncidentInternalNoteAPI from "Common/Server/API/IncidentInternalNoteAPI";
import IncidentPostmortemActionItemAPI from "Common/Server/API/IncidentPostmortemActionItemAPI";
import IncidentPublicNoteAPI from "Common/Server/API/IncidentPublicNoteAPI";
import IncidentEpisodePublicNoteAPI from "Common/Server/API/IncidentEpisodePublicNoteAPI";
import ScheduledMaintenanceInternalNoteAPI from "Common/Server/API/ScheduledMaintenanceInternalNoteAPI";
import ScheduledMaintenancePublicNoteAPI from "Common/Server/API/ScheduledMaintenancePublicNoteAPI";
import IncidentAPI from "Common/Server/API/IncidentAPI";
import FormAPI from "Common/Server/API/FormAPI";
import FormDomainAPI from "Common/Server/API/FormDomainAPI";
import IncidentEpisodeAPI from "Common/Server/API/IncidentEpisodeAPI";
import AlertEpisodeAPI from "Common/Server/API/AlertEpisodeAPI";
import IncidentEpisodeMemberAPI from "Common/Server/API/IncidentEpisodeMemberAPI";
import AlertEpisodeMemberAPI from "Common/Server/API/AlertEpisodeMemberAPI";
import ScheduledMaintenanceAPI from "Common/Server/API/ScheduledMaintenanceAPI";
import AlertAPI from "Common/Server/API/AlertAPI";
// User Notification methods.
import UserEmailAPI from "Common/Server/API/UserEmailAPI";
import UserNotificationLogTimelineAPI from "Common/Server/API/UserOnCallLogTimelineAPI";
import UserSMSAPI from "Common/Server/API/UserSmsAPI";
import UserIncomingCallNumberAPI from "Common/Server/API/UserIncomingCallNumberAPI";
import UserWhatsAppAPI from "Common/Server/API/UserWhatsAppAPI";
import UserTelegramAPI from "Common/Server/API/UserTelegramAPI";
import UserSlackAPI from "Common/Server/API/UserSlackAPI";
import UserMicrosoftTeamsAPI from "Common/Server/API/UserMicrosoftTeamsAPI";
import UserMattermostAPI from "Common/Server/API/UserMattermostAPI";
import UserWebhookAPI from "Common/Server/API/UserWebhookAPI";
import CustomNotificationChannelAPI from "Common/Server/API/CustomNotificationChannelAPI";
import UserPushAPI from "Common/Server/API/UserPushAPI";
import UserAPI from "Common/Server/API/UserAPI";
import NetworkTrafficAPI from "./API/NetworkTraffic";
import NetworkDeviceTopologyAPI from "./API/NetworkDeviceTopology";
import NetworkLatencyMatrixAPI from "./API/NetworkLatencyMatrix";
import NetworkRuleRunAPI from "./API/NetworkRuleRun";
import RuleRunAPI from "./API/RuleRun";
import NetworkSiteHierarchyAPI from "./API/NetworkSiteHierarchy";
import NetworkSummaryAPI from "./API/NetworkSummary";
import InventoryOverviewAPI from "./API/InventoryOverview";
import InventoryPlacementOptionsAPI from "./API/InventoryPlacementOptions";
import ServiceDependencyTimeseriesAPI from "./API/ServiceDependencyTimeseries";
import MessageQueueTopologyAPI from "./API/MessageQueueTopology";
import ReceivingGapsAPI from "./API/ReceivingGaps";
import ServiceOperationalStatusAPI from "./API/ServiceOperationalStatus";
import TopologyAPI from "./API/Topology";
import ApiKeyPermissionService, {
  Service as ApiKeyPermissionServiceType,
} from "Common/Server/Services/ApiKeyPermissionService";
import CallLogService, {
  Service as CallLogServiceType,
} from "Common/Server/Services/CallLogService";
import EmailLogService, {
  Service as EmailLogServiceType,
} from "Common/Server/Services/EmailLogService";
import ProjectSCIMLogService, {
  Service as ProjectSCIMLogServiceType,
} from "Common/Server/Services/ProjectSCIMLogService";
import StatusPageSCIMLogService, {
  Service as StatusPageSCIMLogServiceType,
} from "Common/Server/Services/StatusPageSCIMLogService";
import TelemetryIngestionKeyService, {
  Service as TelemetryIngestionKeyServiceType,
} from "Common/Server/Services/TelemetryIngestionKeyService";
import TelemetryIngestionKeyRefusalService, {
  Service as TelemetryIngestionKeyRefusalServiceType,
} from "Common/Server/Services/TelemetryIngestionKeyRefusalService";
import TelemetryIngestionTeamLabelBudgetService, {
  Service as TelemetryIngestionTeamLabelBudgetServiceType,
} from "Common/Server/Services/TelemetryIngestionTeamLabelBudgetService";
import TelemetrySourceMapService, {
  Service as TelemetrySourceMapServiceType,
} from "Common/Server/Services/TelemetrySourceMapService";
import TelemetryDsymService, {
  Service as TelemetryDsymServiceType,
} from "Common/Server/Services/TelemetryDsymService";
import IoTDeviceCredentialService, {
  Service as IoTDeviceCredentialServiceType,
} from "Common/Server/Services/IoTDeviceCredentialService";
import EmailVerificationTokenService, {
  Service as EmailVerificationTokenServiceType,
} from "Common/Server/Services/EmailVerificationTokenService";

import AlertCustomFieldService, {
  Service as AlertCustomFieldServiceType,
} from "Common/Server/Services/AlertCustomFieldService";
import AlertInternalNoteAPI from "Common/Server/API/AlertInternalNoteAPI";
import SecurityCaseEvidenceAPI from "Common/Server/API/SecurityCaseEvidenceAPI";
import CustomFieldDefinitionAPI from "Common/Server/API/CustomFieldDefinitionAPI";
import TelemetryExceptionAPI from "Common/Server/API/TelemetryExceptionAPI";
import TelemetryExceptionActivity from "Common/Models/DatabaseModels/TelemetryExceptionActivity";
import TelemetryExceptionActivityService, {
  Service as TelemetryExceptionActivityServiceType,
} from "Common/Server/Services/TelemetryExceptionActivityService";
import KubernetesResourceAPI from "Common/Server/API/KubernetesResourceAPI";
import KubernetesClusterAiAccessAPI from "Common/Server/API/KubernetesClusterAiAccessAPI";
import ResourceAiAccessAPI from "Common/Server/API/ResourceAiAccessAPI";
import ProxmoxResourceAPI from "Common/Server/API/ProxmoxResourceAPI";
import OpenStackResourceAPI from "Common/Server/API/OpenStackResourceAPI";
import OpenStackProjectNoticeAPI from "Common/Server/API/OpenStackProjectNoticeAPI";
import HostAPI from "Common/Server/API/HostAPI";
import VMwareResourceAPI from "Common/Server/API/VMwareResourceAPI";
import IoTDeviceAPI from "Common/Server/API/IoTDeviceAPI";
import DockerSwarmResourceAPI from "Common/Server/API/DockerSwarmResourceAPI";
import CephResourceAPI from "Common/Server/API/CephResourceAPI";
import StorageArrayResourceAPI from "Common/Server/API/StorageArrayResourceAPI";
import XcpNgResourceAPI from "Common/Server/API/XcpNgResourceAPI";
import KubernetesContainer from "Common/Models/DatabaseModels/KubernetesContainer";
import KubernetesContainerService, {
  Service as KubernetesContainerServiceType,
} from "Common/Server/Services/KubernetesContainerService";
import AlertNoteTemplateService, {
  Service as AlertNoteTemplateServiceType,
} from "Common/Server/Services/AlertNoteTemplateService";
import AlertOwnerTeamService, {
  Service as AlertOwnerTeamServiceType,
} from "Common/Server/Services/AlertOwnerTeamService";

import DashboardService, {
  Service as DashboardServiceType,
} from "Common/Server/Services/DashboardService";

import DashboardPlaylistService, {
  Service as DashboardPlaylistServiceType,
} from "Common/Server/Services/DashboardPlaylistService";

import AlertOwnerUserService, {
  Service as AlertOwnerUserServiceType,
} from "Common/Server/Services/AlertOwnerUserService";

import AlertSeverityService, {
  Service as AlertSeverityServiceType,
} from "Common/Server/Services/AlertSeverityService";
import AlertStateService, {
  Service as AlertStateServiceType,
} from "Common/Server/Services/AlertStateService";
import AlertStateTimelineService, {
  Service as AlertStateTimelineServiceType,
} from "Common/Server/Services/AlertStateTimelineService";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import InventoryItemServiceInstance, {
  InventoryItemService as InventoryItemServiceType,
} from "Common/Server/Services/InventoryItemService";
import InventoryItemRelationship from "Common/Models/DatabaseModels/InventoryItemRelationship";
import InventoryItemCustomField from "Common/Models/DatabaseModels/InventoryItemCustomField";
import InventoryItemCustomFieldServiceInstance, {
  Service as InventoryItemCustomFieldServiceType,
} from "Common/Server/Services/InventoryItemCustomFieldService";
import ServiceCustomField from "Common/Models/DatabaseModels/ServiceCustomField";
import ServiceCustomFieldServiceInstance, {
  Service as ServiceCustomFieldServiceType,
} from "Common/Server/Services/ServiceCustomFieldService";
import InventoryItemRelationshipServiceInstance, {
  InventoryItemRelationshipService as InventoryItemRelationshipServiceType,
} from "Common/Server/Services/InventoryItemRelationshipService";

// AlertEpisode Services
import AlertEpisodeFeedService, {
  Service as AlertEpisodeFeedServiceType,
} from "Common/Server/Services/AlertEpisodeFeedService";
import AlertEpisodeInternalNoteService, {
  Service as AlertEpisodeInternalNoteServiceType,
} from "Common/Server/Services/AlertEpisodeInternalNoteService";
import AlertEpisodeOwnerTeamService, {
  Service as AlertEpisodeOwnerTeamServiceType,
} from "Common/Server/Services/AlertEpisodeOwnerTeamService";
import AlertEpisodeOwnerUserService, {
  Service as AlertEpisodeOwnerUserServiceType,
} from "Common/Server/Services/AlertEpisodeOwnerUserService";
import AlertEpisodeStateTimelineService, {
  Service as AlertEpisodeStateTimelineServiceType,
} from "Common/Server/Services/AlertEpisodeStateTimelineService";

// IncidentEpisode Services

import IncidentEpisodeFeedService, {
  Service as IncidentEpisodeFeedServiceType,
} from "Common/Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeInternalNoteService, {
  Service as IncidentEpisodeInternalNoteServiceType,
} from "Common/Server/Services/IncidentEpisodeInternalNoteService";
import IncidentAlertService, {
  Service as IncidentAlertServiceType,
} from "Common/Server/Services/IncidentAlertService";
import IncidentEpisodeOwnerTeamService, {
  Service as IncidentEpisodeOwnerTeamServiceType,
} from "Common/Server/Services/IncidentEpisodeOwnerTeamService";
import IncidentEpisodeOwnerUserService, {
  Service as IncidentEpisodeOwnerUserServiceType,
} from "Common/Server/Services/IncidentEpisodeOwnerUserService";
import IncidentEpisodeStateTimelineService, {
  Service as IncidentEpisodeStateTimelineServiceType,
} from "Common/Server/Services/IncidentEpisodeStateTimelineService";

import IncidentEpisodeRoleMemberService, {
  Service as IncidentEpisodeRoleMemberServiceType,
} from "Common/Server/Services/IncidentEpisodeRoleMemberService";

import AlertGroupingRuleService, {
  Service as AlertGroupingRuleServiceType,
} from "Common/Server/Services/AlertGroupingRuleService";

import IncidentGroupingRuleService, {
  Service as IncidentGroupingRuleServiceType,
} from "Common/Server/Services/IncidentGroupingRuleService";

import AlertOnCallRuleService, {
  Service as AlertOnCallRuleServiceType,
} from "Common/Server/Services/AlertOnCallRuleService";

import AlertIncidentRuleService, {
  Service as AlertIncidentRuleServiceType,
} from "Common/Server/Services/AlertIncidentRuleService";

import AlertOwnerRuleService, {
  Service as AlertOwnerRuleServiceType,
} from "Common/Server/Services/AlertOwnerRuleService";

import AlertPrivacyRuleService, {
  Service as AlertPrivacyRuleServiceType,
} from "Common/Server/Services/AlertPrivacyRuleService";

import AlertLabelRuleService, {
  Service as AlertLabelRuleServiceType,
} from "Common/Server/Services/AlertLabelRuleService";

import AlertEpisodeOnCallRuleService, {
  Service as AlertEpisodeOnCallRuleServiceType,
} from "Common/Server/Services/AlertEpisodeOnCallRuleService";

import AlertEpisodeOwnerRuleService, {
  Service as AlertEpisodeOwnerRuleServiceType,
} from "Common/Server/Services/AlertEpisodeOwnerRuleService";

import AlertEpisodePrivacyRuleService, {
  Service as AlertEpisodePrivacyRuleServiceType,
} from "Common/Server/Services/AlertEpisodePrivacyRuleService";

import AlertEpisodeLabelRuleService, {
  Service as AlertEpisodeLabelRuleServiceType,
} from "Common/Server/Services/AlertEpisodeLabelRuleService";

import IncidentOnCallRuleService, {
  Service as IncidentOnCallRuleServiceType,
} from "Common/Server/Services/IncidentOnCallRuleService";
import IncidentOnCallRuleOwningTeamService, {
  Service as IncidentOnCallRuleOwningTeamServiceType,
} from "Common/Server/Services/IncidentOnCallRuleOwningTeamService";
import IncidentOwnerRuleOwningTeamService, {
  Service as IncidentOwnerRuleOwningTeamServiceType,
} from "Common/Server/Services/IncidentOwnerRuleOwningTeamService";
import WorkspaceNotificationRuleOwningTeamService, {
  Service as WorkspaceNotificationRuleOwningTeamServiceType,
} from "Common/Server/Services/WorkspaceNotificationRuleOwningTeamService";
import AlertOnCallRuleOwningTeamService, {
  Service as AlertOnCallRuleOwningTeamServiceType,
} from "Common/Server/Services/AlertOnCallRuleOwningTeamService";
import IncidentEpisodeOnCallRuleOwningTeamService, {
  Service as IncidentEpisodeOnCallRuleOwningTeamServiceType,
} from "Common/Server/Services/IncidentEpisodeOnCallRuleOwningTeamService";
import AlertEpisodeOnCallRuleOwningTeamService, {
  Service as AlertEpisodeOnCallRuleOwningTeamServiceType,
} from "Common/Server/Services/AlertEpisodeOnCallRuleOwningTeamService";

import IncidentOwnerRuleService, {
  Service as IncidentOwnerRuleServiceType,
} from "Common/Server/Services/IncidentOwnerRuleService";

import IncidentPrivacyRuleService, {
  Service as IncidentPrivacyRuleServiceType,
} from "Common/Server/Services/IncidentPrivacyRuleService";

import IncidentLabelRuleService, {
  Service as IncidentLabelRuleServiceType,
} from "Common/Server/Services/IncidentLabelRuleService";

import MonitorOwnerRuleService, {
  Service as MonitorOwnerRuleServiceType,
} from "Common/Server/Services/MonitorOwnerRuleService";

import MonitorLabelRuleService, {
  Service as MonitorLabelRuleServiceType,
} from "Common/Server/Services/MonitorLabelRuleService";

import DashboardOwnerRuleService, {
  Service as DashboardOwnerRuleServiceType,
} from "Common/Server/Services/DashboardOwnerRuleService";

import DashboardLabelRuleService, {
  Service as DashboardLabelRuleServiceType,
} from "Common/Server/Services/DashboardLabelRuleService";

import WorkflowOwnerRuleService, {
  Service as WorkflowOwnerRuleServiceType,
} from "Common/Server/Services/WorkflowOwnerRuleService";

import WorkflowLabelRuleService, {
  Service as WorkflowLabelRuleServiceType,
} from "Common/Server/Services/WorkflowLabelRuleService";

import StatusPageOwnerRuleService, {
  Service as StatusPageOwnerRuleServiceType,
} from "Common/Server/Services/StatusPageOwnerRuleService";

import StatusPageLabelRuleService, {
  Service as StatusPageLabelRuleServiceType,
} from "Common/Server/Services/StatusPageLabelRuleService";

import StatusPageMonitorRuleService, {
  Service as StatusPageMonitorRuleServiceType,
} from "Common/Server/Services/StatusPageMonitorRuleService";

import StatusPageMonitorGroupRuleService, {
  Service as StatusPageMonitorGroupRuleServiceType,
} from "Common/Server/Services/StatusPageMonitorGroupRuleService";

import HostOwnerRuleService, {
  Service as HostOwnerRuleServiceType,
} from "Common/Server/Services/HostOwnerRuleService";

import HostLabelRuleService, {
  Service as HostLabelRuleServiceType,
} from "Common/Server/Services/HostLabelRuleService";

import ServiceOwnerRuleService, {
  Service as ServiceOwnerRuleServiceType,
} from "Common/Server/Services/ServiceOwnerRuleService";

import ServiceLabelRuleService, {
  Service as ServiceLabelRuleServiceType,
} from "Common/Server/Services/ServiceLabelRuleService";

import DockerHostOwnerRuleService, {
  Service as DockerHostOwnerRuleServiceType,
} from "Common/Server/Services/DockerHostOwnerRuleService";

import DockerHostLabelRuleService, {
  Service as DockerHostLabelRuleServiceType,
} from "Common/Server/Services/DockerHostLabelRuleService";

import PodmanHostOwnerRuleService, {
  Service as PodmanHostOwnerRuleServiceType,
} from "Common/Server/Services/PodmanHostOwnerRuleService";

import PodmanHostLabelRuleService, {
  Service as PodmanHostLabelRuleServiceType,
} from "Common/Server/Services/PodmanHostLabelRuleService";

import KubernetesClusterOwnerRuleService, {
  Service as KubernetesClusterOwnerRuleServiceType,
} from "Common/Server/Services/KubernetesClusterOwnerRuleService";

import KubernetesClusterLabelRuleService, {
  Service as KubernetesClusterLabelRuleServiceType,
} from "Common/Server/Services/KubernetesClusterLabelRuleService";

import ProxmoxClusterOwnerRuleService, {
  Service as ProxmoxClusterOwnerRuleServiceType,
} from "Common/Server/Services/ProxmoxClusterOwnerRuleService";
import OpenStackCloudOwnerRuleService, {
  Service as OpenStackCloudOwnerRuleServiceType,
} from "Common/Server/Services/OpenStackCloudOwnerRuleService";
import VMwareVCenterOwnerRuleService, {
  Service as VMwareVCenterOwnerRuleServiceType,
} from "Common/Server/Services/VMwareVCenterOwnerRuleService";
import IoTFleetOwnerRuleService, {
  Service as IoTFleetOwnerRuleServiceType,
} from "Common/Server/Services/IoTFleetOwnerRuleService";
import DockerSwarmClusterOwnerRuleService, {
  Service as DockerSwarmClusterOwnerRuleServiceType,
} from "Common/Server/Services/DockerSwarmClusterOwnerRuleService";

import ProxmoxClusterLabelRuleService, {
  Service as ProxmoxClusterLabelRuleServiceType,
} from "Common/Server/Services/ProxmoxClusterLabelRuleService";
import OpenStackCloudLabelRuleService, {
  Service as OpenStackCloudLabelRuleServiceType,
} from "Common/Server/Services/OpenStackCloudLabelRuleService";
import VMwareVCenterLabelRuleService, {
  Service as VMwareVCenterLabelRuleServiceType,
} from "Common/Server/Services/VMwareVCenterLabelRuleService";
import VMwareHealthSettingService, {
  Service as VMwareHealthSettingServiceType,
} from "Common/Server/Services/VMwareHealthSettingService";
import VMwareHealthRuleOverrideService, {
  Service as VMwareHealthRuleOverrideServiceType,
} from "Common/Server/Services/VMwareHealthRuleOverrideService";
import IoTFleetLabelRuleService, {
  Service as IoTFleetLabelRuleServiceType,
} from "Common/Server/Services/IoTFleetLabelRuleService";
import DockerSwarmClusterLabelRuleService, {
  Service as DockerSwarmClusterLabelRuleServiceType,
} from "Common/Server/Services/DockerSwarmClusterLabelRuleService";

import CephClusterOwnerRuleService, {
  Service as CephClusterOwnerRuleServiceType,
} from "Common/Server/Services/CephClusterOwnerRuleService";

import CephClusterLabelRuleService, {
  Service as CephClusterLabelRuleServiceType,
} from "Common/Server/Services/CephClusterLabelRuleService";

import StorageArrayOwnerRuleService, {
  Service as StorageArrayOwnerRuleServiceType,
} from "Common/Server/Services/StorageArrayOwnerRuleService";

import StorageArrayLabelRuleService, {
  Service as StorageArrayLabelRuleServiceType,
} from "Common/Server/Services/StorageArrayLabelRuleService";
import XcpNgPoolOwnerRuleService, {
  Service as XcpNgPoolOwnerRuleServiceType,
} from "Common/Server/Services/XcpNgPoolOwnerRuleService";
import XcpNgPoolLabelRuleService, {
  Service as XcpNgPoolLabelRuleServiceType,
} from "Common/Server/Services/XcpNgPoolLabelRuleService";

import RunbookOwnerRuleService, {
  Service as RunbookOwnerRuleServiceType,
} from "Common/Server/Services/RunbookOwnerRuleService";

import RunbookLabelRuleService, {
  Service as RunbookLabelRuleServiceType,
} from "Common/Server/Services/RunbookLabelRuleService";

import ScheduledMaintenanceOwnerRuleService, {
  Service as ScheduledMaintenanceOwnerRuleServiceType,
} from "Common/Server/Services/ScheduledMaintenanceOwnerRuleService";

import ScheduledMaintenanceLabelRuleService, {
  Service as ScheduledMaintenanceLabelRuleServiceType,
} from "Common/Server/Services/ScheduledMaintenanceLabelRuleService";

import IncidentEpisodeOnCallRuleService, {
  Service as IncidentEpisodeOnCallRuleServiceType,
} from "Common/Server/Services/IncidentEpisodeOnCallRuleService";

import IncidentEpisodeOwnerRuleService, {
  Service as IncidentEpisodeOwnerRuleServiceType,
} from "Common/Server/Services/IncidentEpisodeOwnerRuleService";

import IncidentEpisodePrivacyRuleService, {
  Service as IncidentEpisodePrivacyRuleServiceType,
} from "Common/Server/Services/IncidentEpisodePrivacyRuleService";

import IncidentEpisodeLabelRuleService, {
  Service as IncidentEpisodeLabelRuleServiceType,
} from "Common/Server/Services/IncidentEpisodeLabelRuleService";

import IncidentSlaService, {
  Service as IncidentSlaServiceType,
} from "Common/Server/Services/IncidentSlaService";

import IncidentSlaRuleService, {
  Service as IncidentSlaRuleServiceType,
} from "Common/Server/Services/IncidentSlaRuleService";
import IncidentMeasurementService, {
  Service as IncidentMeasurementServiceType,
} from "Common/Server/Services/IncidentMeasurementService";
import IncidentMeasurementValueService, {
  Service as IncidentMeasurementValueServiceType,
} from "Common/Server/Services/IncidentMeasurementValueService";
import AlertMeasurementService, {
  Service as AlertMeasurementServiceType,
} from "Common/Server/Services/AlertMeasurementService";
import AlertMeasurementValueService, {
  Service as AlertMeasurementValueServiceType,
} from "Common/Server/Services/AlertMeasurementValueService";
import ScheduledMaintenanceMeasurementService, {
  Service as ScheduledMaintenanceMeasurementServiceType,
} from "Common/Server/Services/ScheduledMaintenanceMeasurementService";
import ScheduledMaintenanceMeasurementValueService, {
  Service as ScheduledMaintenanceMeasurementValueServiceType,
} from "Common/Server/Services/ScheduledMaintenanceMeasurementValueService";

import LlmCostBudgetService, {
  Service as LlmCostBudgetServiceType,
} from "Common/Server/Services/LlmCostBudgetService";
import LlmModelPriceService, {
  Service as LlmModelPriceServiceType,
} from "Common/Server/Services/LlmModelPriceService";
import ServiceLevelObjectiveOwnerUserService, {
  Service as ServiceLevelObjectiveOwnerUserServiceType,
} from "Common/Server/Services/ServiceLevelObjectiveOwnerUserService";
import ServiceLevelObjectiveOwnerTeamService, {
  Service as ServiceLevelObjectiveOwnerTeamServiceType,
} from "Common/Server/Services/ServiceLevelObjectiveOwnerTeamService";
import ServiceLevelObjectiveMonitorRuleService, {
  Service as ServiceLevelObjectiveMonitorRuleServiceType,
} from "Common/Server/Services/ServiceLevelObjectiveMonitorRuleService";
import ServiceLevelObjectiveFeedService, {
  Service as ServiceLevelObjectiveFeedServiceType,
} from "Common/Server/Services/ServiceLevelObjectiveFeedService";
import ServiceLevelObjectiveOwnerRuleService, {
  Service as ServiceLevelObjectiveOwnerRuleServiceType,
} from "Common/Server/Services/ServiceLevelObjectiveOwnerRuleService";
import ServiceLevelObjectiveLabelRuleService, {
  Service as ServiceLevelObjectiveLabelRuleServiceType,
} from "Common/Server/Services/ServiceLevelObjectiveLabelRuleService";
import SloHistoryService, {
  SloHistoryService as SloHistoryServiceType,
} from "Common/Server/Services/SloHistoryService";

import IncidentReminderRuleService, {
  Service as IncidentReminderRuleServiceType,
} from "Common/Server/Services/IncidentReminderRuleService";
import PublicNoteApprovalStepService, {
  Service as PublicNoteApprovalStepServiceType,
} from "Common/Server/Services/PublicNoteApprovalStepService";

import AlertReminderRuleService, {
  Service as AlertReminderRuleServiceType,
} from "Common/Server/Services/AlertReminderRuleService";

import ScheduledMaintenanceReminderRuleService, {
  Service as ScheduledMaintenanceReminderRuleServiceType,
} from "Common/Server/Services/ScheduledMaintenanceReminderRuleService";

import IncidentCustomFieldService, {
  Service as IncidentCustomFieldServiceType,
} from "Common/Server/Services/IncidentCustomFieldService";
import IncidentNoteTemplateService, {
  Service as IncidentNoteTemplateServiceType,
} from "Common/Server/Services/IncidentNoteTemplateService";
import IncidentPostmortemTemplateService, {
  Service as IncidentPostmortemTemplateServiceType,
} from "Common/Server/Services/IncidentPostmortemTemplateService";
import TableViewService, {
  Service as TableViewServiceType,
} from "Common/Server/Services/TableViewService";
import LogSavedViewService, {
  Service as LogSavedViewServiceType,
} from "Common/Server/Services/LogSavedViewService";
import MetricSavedViewService, {
  Service as MetricSavedViewServiceType,
} from "Common/Server/Services/MetricSavedViewService";
import TraceSavedViewService, {
  Service as TraceSavedViewServiceType,
} from "Common/Server/Services/TraceSavedViewService";
import ExceptionSavedViewService, {
  Service as ExceptionSavedViewServiceType,
} from "Common/Server/Services/ExceptionSavedViewService";
import LogPipelineService, {
  Service as LogPipelineServiceType,
} from "Common/Server/Services/LogPipelineService";
import LogPipelineProcessorService, {
  Service as LogPipelineProcessorServiceType,
} from "Common/Server/Services/LogPipelineProcessorService";
import LogDropFilterService, {
  Service as LogDropFilterServiceType,
} from "Common/Server/Services/LogDropFilterService";
import DetectionRuleAPI from "Common/Server/API/DetectionRuleAPI";
import DataSecurityCustomDataTypeAPI from "Common/Server/API/DataSecurityCustomDataTypeAPI";
import ServiceLevelObjectiveAPI from "Common/Server/API/ServiceLevelObjectiveAPI";
import ServiceLevelObjectiveBurnRateRuleAPI from "Common/Server/API/ServiceLevelObjectiveBurnRateRuleAPI";
import ServiceLevelObjectiveErrorBudgetPolicyTierAPI from "Common/Server/API/ServiceLevelObjectiveErrorBudgetPolicyTierAPI";
import SecurityWatchlistAPI from "Common/Server/API/SecurityWatchlistAPI";
import SecurityWatchlistItem from "Common/Models/DatabaseModels/SecurityWatchlistItem";
import SecurityWatchlistItemService, {
  Service as SecurityWatchlistItemServiceType,
} from "Common/Server/Services/SecurityWatchlistItemService";
import SecurityHunt from "Common/Models/DatabaseModels/SecurityHunt";
import SecurityHuntService, {
  Service as SecurityHuntServiceType,
} from "Common/Server/Services/SecurityHuntService";
import SecurityHuntRun from "Common/Models/DatabaseModels/SecurityHuntRun";
import SecurityHuntRunService, {
  Service as SecurityHuntRunServiceType,
} from "Common/Server/Services/SecurityHuntRunService";
import DetectionRuleException from "Common/Models/DatabaseModels/DetectionRuleException";
import DetectionRuleExceptionService, {
  Service as DetectionRuleExceptionServiceType,
} from "Common/Server/Services/DetectionRuleExceptionService";
import SecurityEventConnectionAPI from "Common/Server/API/SecurityEventConnectionAPI";
import LlmObservabilityConnectionAPI from "Common/Server/API/LlmObservabilityConnectionAPI";
import CloudAccountAPI from "Common/Server/API/CloudAccountAPI";
import CloudResourceAPI from "Common/Server/API/CloudResourceAPI";
import CloudConnectionAPI from "Common/Server/API/CloudConnectionAPI";
import CloudBudgetAPI from "Common/Server/API/CloudBudgetAPI";
import CloudCostGroupAPI from "Common/Server/API/CloudCostGroupAPI";
import CloudCostViewAPI from "Common/Server/API/CloudCostViewAPI";
import CloudCostReportAPI from "Common/Server/API/CloudCostReportAPI";
import CloudCostLineItem from "Common/Models/DatabaseModels/CloudCostLineItem";
import CloudCostLineItemService, {
  Service as CloudCostLineItemServiceType,
} from "Common/Server/Services/CloudCostLineItemService";
import NetworkControllerConnectionAPI from "Common/Server/API/NetworkControllerConnectionAPI";
import DeviceManagementConnectionAPI from "Common/Server/API/DeviceManagementConnectionAPI";
import ManagedDevice from "Common/Models/DatabaseModels/ManagedDevice";
import ManagedDeviceService, {
  Service as ManagedDeviceServiceType,
} from "Common/Server/Services/ManagedDeviceService";
import ManagedDeviceApp from "Common/Models/DatabaseModels/ManagedDeviceApp";
import ManagedDeviceAppService, {
  Service as ManagedDeviceAppServiceType,
} from "Common/Server/Services/ManagedDeviceAppService";
import ExternalMcpServerAPI from "Common/Server/API/ExternalMcpServerAPI";
import ExternalMcpToolReadOnlyMark from "Common/Models/DatabaseModels/ExternalMcpToolReadOnlyMark";
import ExternalMcpToolReadOnlyMarkService, {
  Service as ExternalMcpToolReadOnlyMarkServiceType,
} from "Common/Server/Services/ExternalMcpToolReadOnlyMarkService";
import SecurityEventDestinationAPI from "Common/Server/API/SecurityEventDestinationAPI";
import AuditLogExportService, {
  Service as AuditLogExportServiceType,
} from "Common/Server/Services/AuditLogExportService";
import BackupSettingService, {
  Service as BackupSettingServiceType,
} from "Common/Server/Services/BackupSettingService";
import BackupRunService, {
  Service as BackupRunServiceType,
} from "Common/Server/Services/BackupRunService";
import SecurityLogSourceService, {
  Service as SecurityLogSourceServiceType,
} from "Common/Server/Services/SecurityLogSourceService";
import SecurityTelemetrySourceService, {
  Service as SecurityTelemetrySourceServiceType,
} from "Common/Server/Services/SecurityTelemetrySourceService";
import SecurityEventConnectionRunService, {
  Service as SecurityEventConnectionRunServiceType,
} from "Common/Server/Services/SecurityEventConnectionRunService";
import ThreatIntelFeedService, {
  Service as ThreatIntelFeedServiceType,
} from "Common/Server/Services/ThreatIntelFeedService";
import SecurityCaseAPI from "Common/Server/API/SecurityCaseAPI";
import SecurityAttackCampaignAPI from "Common/Server/API/SecurityAttackCampaignAPI";
import SecurityCaseContextAPI from "Common/Server/API/SecurityCaseContextAPI";
import SecurityPlaybookRunAPI from "Common/Server/API/SecurityPlaybookRunAPI";
import SecurityCaseFeedService, {
  Service as SecurityCaseFeedServiceType,
} from "Common/Server/Services/SecurityCaseFeedService";
import SecurityCaseNoteService, {
  Service as SecurityCaseNoteServiceType,
} from "Common/Server/Services/SecurityCaseNoteService";
import SecurityCaseTaskService, {
  Service as SecurityCaseTaskServiceType,
} from "Common/Server/Services/SecurityCaseTaskService";
import SecurityCaseStepCheckService, {
  Service as SecurityCaseStepCheckServiceType,
} from "Common/Server/Services/SecurityCaseStepCheckService";
import SecurityCaseAiActionService, {
  Service as SecurityCaseAiActionServiceType,
} from "Common/Server/Services/SecurityCaseAiActionService";
import SecurityCasePullRequestService, {
  Service as SecurityCasePullRequestServiceType,
} from "Common/Server/Services/SecurityCasePullRequestService";
import DataSecurityIssuePullRequestService, {
  Service as DataSecurityIssuePullRequestServiceType,
} from "Common/Server/Services/DataSecurityIssuePullRequestService";
import SecurityDetectionService, {
  Service as SecurityDetectionServiceType,
} from "Common/Server/Services/SecurityDetectionService";
import SecurityPlaybookService, {
  Service as SecurityPlaybookServiceType,
} from "Common/Server/Services/SecurityPlaybookService";
import SecurityProtectedEntityAPI from "Common/Server/API/SecurityProtectedEntityAPI";
import SecurityUserErasureRequestAPI from "Common/Server/API/SecurityUserErasureRequestAPI";
import SecurityBlockAPI from "Common/Server/API/SecurityBlockAPI";
import SecurityAutomaticResponsePolicyAPI from "Common/Server/API/SecurityAutomaticResponsePolicyAPI";
import SecurityAutomaticResponseActionService, {
  Service as SecurityAutomaticResponseActionServiceType,
} from "Common/Server/Services/SecurityAutomaticResponseActionService";
import SecurityBlockCloudWafAPI from "Common/Server/API/SecurityBlockCloudWafAPI";
import SecurityBlockEnforcementService, {
  Service as SecurityBlockEnforcementServiceType,
} from "Common/Server/Services/SecurityBlockEnforcementService";
import SecurityBlocklistFeedAPI from "Common/Server/API/SecurityBlocklistFeedAPI";
import SecurityBlocklistFeedFetchService, {
  Service as SecurityBlocklistFeedFetchServiceType,
} from "Common/Server/Services/SecurityBlocklistFeedFetchService";
import SecurityEntityRiskService, {
  Service as SecurityEntityRiskServiceType,
} from "Common/Server/Services/SecurityEntityRiskService";
import DataStoreFindingService, {
  Service as DataStoreFindingServiceType,
} from "Common/Server/Services/DataStoreFindingService";
import DataStoreAccessService, {
  Service as DataStoreAccessServiceType,
} from "Common/Server/Services/DataStoreAccessService";
import DataStoreFeedService, {
  Service as DataStoreFeedServiceType,
} from "Common/Server/Services/DataStoreFeedService";
import DataStoreOwnerUserService, {
  Service as DataStoreOwnerUserServiceType,
} from "Common/Server/Services/DataStoreOwnerUserService";
import DataStoreOwnerTeamService, {
  Service as DataStoreOwnerTeamServiceType,
} from "Common/Server/Services/DataStoreOwnerTeamService";
import DataStoreOwnerRuleService, {
  Service as DataStoreOwnerRuleServiceType,
} from "Common/Server/Services/DataStoreOwnerRuleService";
import DataStoreLabelRuleService, {
  Service as DataStoreLabelRuleServiceType,
} from "Common/Server/Services/DataStoreLabelRuleService";
import DataSecurityFlowService, {
  Service as DataSecurityFlowServiceType,
} from "Common/Server/Services/DataSecurityFlowService";
import DataSecurityIdentityService, {
  Service as DataSecurityIdentityServiceType,
} from "Common/Server/Services/DataSecurityIdentityService";
import DataSecurityIssueService, {
  Service as DataSecurityIssueServiceType,
} from "Common/Server/Services/DataSecurityIssueService";
import DataSecurityIssueFeedService, {
  Service as DataSecurityIssueFeedServiceType,
} from "Common/Server/Services/DataSecurityIssueFeedService";
import DataSecurityAiProposalService, {
  Service as DataSecurityAiProposalServiceType,
} from "Common/Server/Services/DataSecurityAiProposalService";
import DataSecurityAiDecisionService, {
  Service as DataSecurityAiDecisionServiceType,
} from "Common/Server/Services/DataSecurityAiDecisionService";
import DataSecurityScanService, {
  Service as DataSecurityScanServiceType,
} from "Common/Server/Services/DataSecurityScanService";
import DataSecurityCheckSettingService, {
  Service as DataSecurityCheckSettingServiceType,
} from "Common/Server/Services/DataSecurityCheckSettingService";
import DataSecurityComplianceSettingService, {
  Service as DataSecurityComplianceSettingServiceType,
} from "Common/Server/Services/DataSecurityComplianceSettingService";
import DataSecurityResidencyRuleService, {
  Service as DataSecurityResidencyRuleServiceType,
} from "Common/Server/Services/DataSecurityResidencyRuleService";
import DataSecuritySettingService, {
  Service as DataSecuritySettingServiceType,
} from "Common/Server/Services/DataSecuritySettingService";
import DataAssetFeedService, {
  Service as DataAssetFeedServiceType,
} from "Common/Server/Services/DataAssetFeedService";
import DataAssetUsageService, {
  Service as DataAssetUsageServiceType,
} from "Common/Server/Services/DataAssetUsageService";
import DataCheckService, {
  Service as DataCheckServiceType,
} from "Common/Server/Services/DataCheckService";
import DataPipelineService, {
  Service as DataPipelineServiceType,
} from "Common/Server/Services/DataPipelineService";
import DataPipelineRunService, {
  Service as DataPipelineRunServiceType,
} from "Common/Server/Services/DataPipelineRunService";
import DataProductService, {
  Service as DataProductServiceType,
} from "Common/Server/Services/DataProductService";
import DataBiConnectionService, {
  Service as DataBiConnectionServiceType,
} from "Common/Server/Services/DataBiConnectionService";
import DataDashboardService, {
  Service as DataDashboardServiceType,
} from "Common/Server/Services/DataDashboardService";
import DataWarehouseJobService, {
  Service as DataWarehouseJobServiceType,
} from "Common/Server/Services/DataWarehouseJobService";
import DataReconciliationService, {
  Service as DataReconciliationServiceType,
} from "Common/Server/Services/DataReconciliationService";
import DataIssueReportService, {
  Service as DataIssueReportServiceType,
} from "Common/Server/Services/DataIssueReportService";
import DataAssetOwnerUserService, {
  Service as DataAssetOwnerUserServiceType,
} from "Common/Server/Services/DataAssetOwnerUserService";
import DataAssetOwnerTeamService, {
  Service as DataAssetOwnerTeamServiceType,
} from "Common/Server/Services/DataAssetOwnerTeamService";
import DataAssetOwnerRuleService, {
  Service as DataAssetOwnerRuleServiceType,
} from "Common/Server/Services/DataAssetOwnerRuleService";
import DataPipelineOwnerUserService, {
  Service as DataPipelineOwnerUserServiceType,
} from "Common/Server/Services/DataPipelineOwnerUserService";
import DataPipelineOwnerTeamService, {
  Service as DataPipelineOwnerTeamServiceType,
} from "Common/Server/Services/DataPipelineOwnerTeamService";
import DataPipelineOwnerRuleService, {
  Service as DataPipelineOwnerRuleServiceType,
} from "Common/Server/Services/DataPipelineOwnerRuleService";
import DataAssetLabelRuleService, {
  Service as DataAssetLabelRuleServiceType,
} from "Common/Server/Services/DataAssetLabelRuleService";
import DataObservabilitySettingService, {
  Service as DataObservabilitySettingServiceType,
} from "Common/Server/Services/DataObservabilitySettingService";
import DataAssetLineageService, {
  Service as DataAssetLineageServiceType,
} from "Common/Server/Services/DataAssetLineageService";
import DataAlertService, {
  Service as DataAlertServiceType,
} from "Common/Server/Services/DataAlertService";
import SecurityEntityCriticalityService, {
  Service as SecurityEntityCriticalityServiceType,
} from "Common/Server/Services/SecurityEntityCriticalityService";
import SecurityCasePriorityService, {
  Service as SecurityCasePriorityServiceType,
} from "Common/Server/Services/SecurityCasePriorityService";
import SecurityCaseStatusService, {
  Service as SecurityCaseStatusServiceType,
} from "Common/Server/Services/SecurityCaseStatusService";
import SecurityCaseNoteTemplateService, {
  Service as SecurityCaseNoteTemplateServiceType,
} from "Common/Server/Services/SecurityCaseNoteTemplateService";
import SecurityCaseCustomFieldService, {
  Service as SecurityCaseCustomFieldServiceType,
} from "Common/Server/Services/SecurityCaseCustomFieldService";
import LogScrubRuleService, {
  Service as LogScrubRuleServiceType,
} from "Common/Server/Services/LogScrubRuleService";
import MetricPipelineRuleService, {
  Service as MetricPipelineRuleServiceType,
} from "Common/Server/Services/MetricPipelineRuleService";
import MetricRecordingRuleService, {
  Service as MetricRecordingRuleServiceType,
} from "Common/Server/Services/MetricRecordingRuleService";
import TracePipelineService, {
  Service as TracePipelineServiceType,
} from "Common/Server/Services/TracePipelineService";
import TracePipelineProcessorService, {
  Service as TracePipelineProcessorServiceType,
} from "Common/Server/Services/TracePipelineProcessorService";
import TraceDropFilterService, {
  Service as TraceDropFilterServiceType,
} from "Common/Server/Services/TraceDropFilterService";
import TraceScrubRuleService, {
  Service as TraceScrubRuleServiceType,
} from "Common/Server/Services/TraceScrubRuleService";
import TraceRecordingRuleService, {
  Service as TraceRecordingRuleServiceType,
} from "Common/Server/Services/TraceRecordingRuleService";
import LogRecordingRuleService, {
  Service as LogRecordingRuleServiceType,
} from "Common/Server/Services/LogRecordingRuleService";
import IncidentOwnerTeamService, {
  Service as IncidentOwnerTeamServiceType,
} from "Common/Server/Services/IncidentOwnerTeamService";
import IncidentOwnerUserService, {
  Service as IncidentOwnerUserServiceType,
} from "Common/Server/Services/IncidentOwnerUserService";
import IncidentSeverityService, {
  Service as IncidentSeverityServiceType,
} from "Common/Server/Services/IncidentSeverityService";
import IncidentRoleService, {
  Service as IncidentRoleServiceType,
} from "Common/Server/Services/IncidentRoleService";
import IncidentMemberService, {
  Service as IncidentMemberServiceType,
} from "Common/Server/Services/IncidentMemberService";
import IncidentStateService, {
  Service as IncidentStateServiceType,
} from "Common/Server/Services/IncidentStateService";
import IncidentPostmortemStatusService, {
  Service as IncidentPostmortemStatusServiceType,
} from "Common/Server/Services/IncidentPostmortemStatusService";
import IncidentPostmortemCommentService, {
  Service as IncidentPostmortemCommentServiceType,
} from "Common/Server/Services/IncidentPostmortemCommentService";
import IncidentPostmortemVersionService, {
  Service as IncidentPostmortemVersionServiceType,
} from "Common/Server/Services/IncidentPostmortemVersionService";
import MonitorTestService, {
  Service as MonitorTestServiceType,
} from "Common/Server/Services/MonitorTestService";
import IncidentStateTimelineService, {
  Service as IncidentStateTimelineServiceType,
} from "Common/Server/Services/IncidentStateTimelineService";
import IncidentTemplateOwnerTeamService, {
  Service as IncidentTemplateOwnerTeamServiceType,
} from "Common/Server/Services/IncidentTemplateOwnerTeamService";
import IncidentTemplateOwnerUserService, {
  Service as IncidentTemplateOwnerUserServiceType,
} from "Common/Server/Services/IncidentTemplateOwnerUserService";
import IncidentTemplateService, {
  Service as IncidentTemplateServiceType,
} from "Common/Server/Services/IncidentTemplateService";
import FormSubmissionService, {
  Service as FormSubmissionServiceType,
} from "Common/Server/Services/FormSubmissionService";
import KubernetesClusterService, {
  Service as KubernetesClusterServiceType,
} from "Common/Server/Services/KubernetesClusterService";
import KubernetesClusterOwnerTeamService, {
  Service as KubernetesClusterOwnerTeamServiceType,
} from "Common/Server/Services/KubernetesClusterOwnerTeamService";
import KubernetesClusterOwnerUserService, {
  Service as KubernetesClusterOwnerUserServiceType,
} from "Common/Server/Services/KubernetesClusterOwnerUserService";
import ServerlessFunctionService, {
  Service as ServerlessFunctionServiceType,
} from "Common/Server/Services/ServerlessFunctionService";
import ServerlessFunctionOwnerTeamService, {
  Service as ServerlessFunctionOwnerTeamServiceType,
} from "Common/Server/Services/ServerlessFunctionOwnerTeamService";
import ServerlessFunctionOwnerUserService, {
  Service as ServerlessFunctionOwnerUserServiceType,
} from "Common/Server/Services/ServerlessFunctionOwnerUserService";
import ServerlessFunctionLabelRuleService, {
  Service as ServerlessFunctionLabelRuleServiceType,
} from "Common/Server/Services/ServerlessFunctionLabelRuleService";
import ServerlessFunctionOwnerRuleService, {
  Service as ServerlessFunctionOwnerRuleServiceType,
} from "Common/Server/Services/ServerlessFunctionOwnerRuleService";
import CloudResourceOwnerTeamService, {
  Service as CloudResourceOwnerTeamServiceType,
} from "Common/Server/Services/CloudResourceOwnerTeamService";
import CloudResourceOwnerUserService, {
  Service as CloudResourceOwnerUserServiceType,
} from "Common/Server/Services/CloudResourceOwnerUserService";
import CloudResourceLabelRuleService, {
  Service as CloudResourceLabelRuleServiceType,
} from "Common/Server/Services/CloudResourceLabelRuleService";
import CloudResourceOwnerRuleService, {
  Service as CloudResourceOwnerRuleServiceType,
} from "Common/Server/Services/CloudResourceOwnerRuleService";
import RumApplicationService, {
  Service as RumApplicationServiceType,
} from "Common/Server/Services/RumApplicationService";
import RumApplicationOwnerTeamService, {
  Service as RumApplicationOwnerTeamServiceType,
} from "Common/Server/Services/RumApplicationOwnerTeamService";
import RumApplicationOwnerUserService, {
  Service as RumApplicationOwnerUserServiceType,
} from "Common/Server/Services/RumApplicationOwnerUserService";
import RumApplicationLabelRuleService, {
  Service as RumApplicationLabelRuleServiceType,
} from "Common/Server/Services/RumApplicationLabelRuleService";
import RumApplicationOwnerRuleService, {
  Service as RumApplicationOwnerRuleServiceType,
} from "Common/Server/Services/RumApplicationOwnerRuleService";
import ServerlessFunctionInstanceService, {
  Service as ServerlessFunctionInstanceServiceType,
} from "Common/Server/Services/ServerlessFunctionInstanceService";
import CloudResourceInstanceService, {
  Service as CloudResourceInstanceServiceType,
} from "Common/Server/Services/CloudResourceInstanceService";
import CloudAppService, {
  Service as CloudAppServiceType,
} from "Common/Server/Services/CloudAppService";
import CloudAppRevisionService, {
  Service as CloudAppRevisionServiceType,
} from "Common/Server/Services/CloudAppRevisionService";
import RumApplicationClientService, {
  Service as RumApplicationClientServiceType,
} from "Common/Server/Services/RumApplicationClientService";
import RumSessionReplayViewService, {
  Service as RumSessionReplayViewServiceType,
} from "Common/Server/Services/RumSessionReplayViewService";
import RumSessionErasureRequestService, {
  Service as RumSessionErasureRequestServiceType,
} from "Common/Server/Services/RumSessionErasureRequestService";
import RumSessionPinService, {
  Service as RumSessionPinServiceType,
} from "Common/Server/Services/RumSessionPinService";
import RumProductAnalyticsSavedViewService, {
  Service as RumProductAnalyticsSavedViewServiceType,
} from "Common/Server/Services/RumProductAnalyticsSavedViewService";
import ProjectUserPreferenceService, {
  Service as ProjectUserPreferenceServiceType,
} from "Common/Server/Services/ProjectUserPreferenceService";
import ProjectMilestoneService, {
  Service as ProjectMilestoneServiceType,
} from "Common/Server/Services/ProjectMilestoneService";
import DockerHostService, {
  Service as DockerHostServiceType,
} from "Common/Server/Services/DockerHostService";
import DockerHostOwnerTeamService, {
  Service as DockerHostOwnerTeamServiceType,
} from "Common/Server/Services/DockerHostOwnerTeamService";
import DockerHostOwnerUserService, {
  Service as DockerHostOwnerUserServiceType,
} from "Common/Server/Services/DockerHostOwnerUserService";
import DockerResourceService, {
  Service as DockerResourceServiceType,
} from "Common/Server/Services/DockerResourceService";
import PodmanHostService, {
  Service as PodmanHostServiceType,
} from "Common/Server/Services/PodmanHostService";
import PodmanHostOwnerTeamService, {
  Service as PodmanHostOwnerTeamServiceType,
} from "Common/Server/Services/PodmanHostOwnerTeamService";
import PodmanHostOwnerUserService, {
  Service as PodmanHostOwnerUserServiceType,
} from "Common/Server/Services/PodmanHostOwnerUserService";
import PodmanResourceService, {
  Service as PodmanResourceServiceType,
} from "Common/Server/Services/PodmanResourceService";
import ProxmoxClusterService, {
  Service as ProxmoxClusterServiceType,
} from "Common/Server/Services/ProxmoxClusterService";
import OpenStackCloudService, {
  Service as OpenStackCloudServiceType,
} from "Common/Server/Services/OpenStackCloudService";
import OpenStackCloudConnectionTestService, {
  Service as OpenStackCloudConnectionTestServiceType,
} from "Common/Server/Services/OpenStackCloudConnectionTestService";
import OpenStackProjectUsageService, {
  Service as OpenStackProjectUsageServiceType,
} from "Common/Server/Services/OpenStackProjectUsageService";
import OpenStackBudgetService, {
  Service as OpenStackBudgetServiceType,
} from "Common/Server/Services/OpenStackBudgetService";
import OpenStackProjectNoticeDeliveryService, {
  Service as OpenStackProjectNoticeDeliveryServiceType,
} from "Common/Server/Services/OpenStackProjectNoticeDeliveryService";
import OpenStackCloudCheckService, {
  Service as OpenStackCloudCheckServiceType,
} from "Common/Server/Services/OpenStackCloudCheckService";
import VMwareVCenterService, {
  Service as VMwareVCenterServiceType,
} from "Common/Server/Services/VMwareVCenterService";
import VMwareVCenterConnectionTestService, {
  Service as VMwareVCenterConnectionTestServiceType,
} from "Common/Server/Services/VMwareVCenterConnectionTestService";
import IoTFleetService, {
  Service as IoTFleetServiceType,
} from "Common/Server/Services/IoTFleetService";
import DockerSwarmClusterService, {
  Service as DockerSwarmClusterServiceType,
} from "Common/Server/Services/DockerSwarmClusterService";
import CephClusterService, {
  Service as CephClusterServiceType,
} from "Common/Server/Services/CephClusterService";
import StorageArrayService, {
  Service as StorageArrayServiceType,
} from "Common/Server/Services/StorageArrayService";
import StorageArrayConnectionService, {
  Service as StorageArrayConnectionServiceType,
} from "Common/Server/Services/StorageArrayConnectionService";
import StorageArrayConnectionTestService, {
  Service as StorageArrayConnectionTestServiceType,
} from "Common/Server/Services/StorageArrayConnectionTestService";
import XcpNgPoolService, {
  Service as XcpNgPoolServiceType,
} from "Common/Server/Services/XcpNgPoolService";
import XcpNgConnectionService, {
  Service as XcpNgConnectionServiceType,
} from "Common/Server/Services/XcpNgConnectionService";
import XcpNgConnectionTestService, {
  Service as XcpNgConnectionTestServiceType,
} from "Common/Server/Services/XcpNgConnectionTestService";
import HostCredentialProfileService, {
  Service as HostCredentialProfileServiceType,
} from "Common/Server/Services/HostCredentialProfileService";
import HostConnectionTestService, {
  Service as HostConnectionTestServiceType,
} from "Common/Server/Services/HostConnectionTestService";
import ProxmoxClusterOwnerTeamService, {
  Service as ProxmoxClusterOwnerTeamServiceType,
} from "Common/Server/Services/ProxmoxClusterOwnerTeamService";
import OpenStackCloudOwnerTeamService, {
  Service as OpenStackCloudOwnerTeamServiceType,
} from "Common/Server/Services/OpenStackCloudOwnerTeamService";
import VMwareVCenterOwnerTeamService, {
  Service as VMwareVCenterOwnerTeamServiceType,
} from "Common/Server/Services/VMwareVCenterOwnerTeamService";
import IoTFleetOwnerTeamService, {
  Service as IoTFleetOwnerTeamServiceType,
} from "Common/Server/Services/IoTFleetOwnerTeamService";
import DockerSwarmClusterOwnerTeamService, {
  Service as DockerSwarmClusterOwnerTeamServiceType,
} from "Common/Server/Services/DockerSwarmClusterOwnerTeamService";
import ProxmoxClusterOwnerUserService, {
  Service as ProxmoxClusterOwnerUserServiceType,
} from "Common/Server/Services/ProxmoxClusterOwnerUserService";
import OpenStackCloudOwnerUserService, {
  Service as OpenStackCloudOwnerUserServiceType,
} from "Common/Server/Services/OpenStackCloudOwnerUserService";
import VMwareVCenterOwnerUserService, {
  Service as VMwareVCenterOwnerUserServiceType,
} from "Common/Server/Services/VMwareVCenterOwnerUserService";
import IoTFleetOwnerUserService, {
  Service as IoTFleetOwnerUserServiceType,
} from "Common/Server/Services/IoTFleetOwnerUserService";
import DockerSwarmClusterOwnerUserService, {
  Service as DockerSwarmClusterOwnerUserServiceType,
} from "Common/Server/Services/DockerSwarmClusterOwnerUserService";
import CephClusterOwnerTeamService, {
  Service as CephClusterOwnerTeamServiceType,
} from "Common/Server/Services/CephClusterOwnerTeamService";
import CephClusterOwnerUserService, {
  Service as CephClusterOwnerUserServiceType,
} from "Common/Server/Services/CephClusterOwnerUserService";
import StorageArrayOwnerTeamService, {
  Service as StorageArrayOwnerTeamServiceType,
} from "Common/Server/Services/StorageArrayOwnerTeamService";
import StorageArrayOwnerUserService, {
  Service as StorageArrayOwnerUserServiceType,
} from "Common/Server/Services/StorageArrayOwnerUserService";
import XcpNgPoolOwnerTeamService, {
  Service as XcpNgPoolOwnerTeamServiceType,
} from "Common/Server/Services/XcpNgPoolOwnerTeamService";
import XcpNgPoolOwnerUserService, {
  Service as XcpNgPoolOwnerUserServiceType,
} from "Common/Server/Services/XcpNgPoolOwnerUserService";
import DatabaseServerService, {
  Service as DatabaseServerServiceType,
} from "Common/Server/Services/DatabaseServerService";
import DatabaseServerEndpointService, {
  Service as DatabaseServerEndpointServiceType,
} from "Common/Server/Services/DatabaseServerEndpointService";
import DatabaseServerOwnerTeamService, {
  Service as DatabaseServerOwnerTeamServiceType,
} from "Common/Server/Services/DatabaseServerOwnerTeamService";
import DatabaseServerOwnerUserService, {
  Service as DatabaseServerOwnerUserServiceType,
} from "Common/Server/Services/DatabaseServerOwnerUserService";
import DatabaseServerLabelRuleService, {
  Service as DatabaseServerLabelRuleServiceType,
} from "Common/Server/Services/DatabaseServerLabelRuleService";
import DatabaseServerOwnerRuleService, {
  Service as DatabaseServerOwnerRuleServiceType,
} from "Common/Server/Services/DatabaseServerOwnerRuleService";
import MessageQueueService, {
  Service as MessageQueueServiceType,
} from "Common/Server/Services/MessageQueueService";
import MessageQueueOwnerTeamService, {
  Service as MessageQueueOwnerTeamServiceType,
} from "Common/Server/Services/MessageQueueOwnerTeamService";
import MessageQueueOwnerUserService, {
  Service as MessageQueueOwnerUserServiceType,
} from "Common/Server/Services/MessageQueueOwnerUserService";
import MessageQueueLabelRuleService, {
  Service as MessageQueueLabelRuleServiceType,
} from "Common/Server/Services/MessageQueueLabelRuleService";
import MessageQueueOwnerRuleService, {
  Service as MessageQueueOwnerRuleServiceType,
} from "Common/Server/Services/MessageQueueOwnerRuleService";
import HostOwnerTeamService, {
  Service as HostOwnerTeamServiceType,
} from "Common/Server/Services/HostOwnerTeamService";
import HostOwnerUserService, {
  Service as HostOwnerUserServiceType,
} from "Common/Server/Services/HostOwnerUserService";
import HostCollectorConfigService, {
  Service as HostCollectorConfigServiceType,
} from "Common/Server/Services/HostCollectorConfigService";
import HostCollectorConfigVersionService, {
  Service as HostCollectorConfigVersionServiceType,
} from "Common/Server/Services/HostCollectorConfigVersionService";
import LabelService, {
  Service as LabelServiceType,
} from "Common/Server/Services/LabelService";
import AuditLogService from "Common/Server/Services/AuditLogService";
import LogService, {
  LogService as LogServiceType,
} from "Common/Server/Services/LogService";
import SecurityEventService, {
  SecurityEventService as SecurityEventServiceType,
} from "Common/Server/Services/SecurityEventService";
import ThreatIntelIndicatorService, {
  ThreatIntelIndicatorService as ThreatIntelIndicatorServiceType,
} from "Common/Server/Services/ThreatIntelIndicatorService";
/*
 * Sibling-relative on purpose: the `Common` package specifier resolves
 * through App/node_modules, which may symlink a checkout that predates
 * this module; the relative path always resolves the sibling source this
 * branch ships with (identical to the specifier once merged).
 */
import ChangeEventService, {
  ChangeEventService as ChangeEventServiceType,
} from "../../../Common/Server/Services/ChangeEventService";

import MetricService from "Common/Server/Services/MetricService";
import MetricAPI from "Common/Server/API/MetricAPI";
import AuditLogAPI from "Common/Server/API/AuditLogAPI";
import MonitorCustomFieldService, {
  Service as MonitorCustomFieldServiceType,
} from "Common/Server/Services/MonitorCustomFieldService";
import TeamCustomFieldService, {
  Service as TeamCustomFieldServiceType,
} from "Common/Server/Services/TeamCustomFieldService";
import MonitorGroupOwnerTeamService, {
  Service as MonitorGroupOwnerTeamServiceType,
} from "Common/Server/Services/MonitorGroupOwnerTeamService";
import MonitorGroupOwnerUserService, {
  Service as MonitorGroupOwnerUserServiceType,
} from "Common/Server/Services/MonitorGroupOwnerUserService";
import MonitorGroupResourceService, {
  Service as MonitorGroupResourceServiceType,
} from "Common/Server/Services/MonitorGroupResourceService";
import MonitorOwnerTeamService, {
  Service as MonitorOwnerTeamServiceType,
} from "Common/Server/Services/MonitorOwnerTeamService";
import MonitorOwnerUserService, {
  Service as MonitorOwnerUserServiceType,
} from "Common/Server/Services/MonitorOwnerUserService";
import DashboardOwnerTeamService, {
  Service as DashboardOwnerTeamServiceType,
} from "Common/Server/Services/DashboardOwnerTeamService";
import DashboardOwnerUserService, {
  Service as DashboardOwnerUserServiceType,
} from "Common/Server/Services/DashboardOwnerUserService";
import WorkflowOwnerTeamService, {
  Service as WorkflowOwnerTeamServiceType,
} from "Common/Server/Services/WorkflowOwnerTeamService";
import WorkflowOwnerUserService, {
  Service as WorkflowOwnerUserServiceType,
} from "Common/Server/Services/WorkflowOwnerUserService";
import MonitorProbeService, {
  Service as MonitorProbeServiceType,
} from "Common/Server/Services/MonitorProbeService";
import MonitorSecretService, {
  Service as MonitorSecretServiceType,
} from "Common/Server/Services/MonitorSecretService";
import IncomingRequestSecretService, {
  Service as IncomingRequestSecretServiceType,
} from "Common/Server/Services/IncomingRequestSecretService";
import MonitorStatusService, {
  Service as MonitorStatusServiceType,
} from "Common/Server/Services/MonitorStatusService";
import MonitorTimelineStatusService, {
  Service as MonitorTimelineStatusServiceType,
} from "Common/Server/Services/MonitorStatusTimelineService";
// user override
import OnCallDutyPolicyUserOverrideAPI from "Common/Server/API/OnCallDutyPolicyUserOverrideAPI";
import OnCallDutyPolicyScheduleAPI from "Common/Server/API/OnCallDutyPolicyScheduleAPI";
import OnCallDutyPolicyCustomFieldService, {
  Service as OnCallDutyPolicyCustomFieldServiceType,
} from "Common/Server/Services/OnCallDutyPolicyCustomFieldService";
import OnCallDutyPolicyEscalationRuleScheduleService, {
  Service as OnCallDutyPolicyEscalationRuleScheduleServiceType,
} from "Common/Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";

// Incoming Call Policy
import IncomingCallPolicyService, {
  Service as IncomingCallPolicyServiceType,
} from "Common/Server/Services/IncomingCallPolicyService";
import IncomingCallPolicyEscalationRuleService, {
  Service as IncomingCallPolicyEscalationRuleServiceType,
} from "Common/Server/Services/IncomingCallPolicyEscalationRuleService";
import IncomingCallPolicyPhoneNumberService, {
  Service as IncomingCallPolicyPhoneNumberServiceType,
} from "Common/Server/Services/IncomingCallPolicyPhoneNumberService";
import IncomingCallLogService, {
  Service as IncomingCallLogServiceType,
} from "Common/Server/Services/IncomingCallLogService";
import IncomingCallLogItemService, {
  Service as IncomingCallLogItemServiceType,
} from "Common/Server/Services/IncomingCallLogItemService";
import OnCallDutyPolicyEscalationRuleService, {
  Service as OnCallDutyPolicyEscalationRuleServiceType,
} from "Common/Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyEscalationRuleTeamService, {
  Service as OnCallDutyPolicyEscalationRuleTeamServiceType,
} from "Common/Server/Services/OnCallDutyPolicyEscalationRuleTeamService";
import OnCallDutyPolicyEscalationRuleUserService, {
  Service as OnCallDutyPolicyEscalationRuleUserServiceType,
} from "Common/Server/Services/OnCallDutyPolicyEscalationRuleUserService";
import OnCallDutyPolicyExecutionLogService, {
  Service as OnCallDutyPolicyExecutionLogServiceType,
} from "Common/Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService, {
  Service as OnCallDutyPolicyExecutionLogTimelineServiceType,
} from "Common/Server/Services/OnCallDutyPolicyExecutionLogTimelineService";
import OnCallDutyPolicyScheduleLayerService, {
  Service as OnCallDutyPolicyScheduleLayerServiceType,
} from "Common/Server/Services/OnCallDutyPolicyScheduleLayerService";
import OnCallDutyPolicyScheduleLayerUserService, {
  Service as OnCallDutyPolicyScheduleLayerUserServiceType,
} from "Common/Server/Services/OnCallDutyPolicyScheduleLayerUserService";
import UserOnCallCalendarFeedService, {
  Service as UserOnCallCalendarFeedServiceType,
} from "Common/Server/Services/UserOnCallCalendarFeedService";
import McpOAuthGrantService, {
  Service as McpOAuthGrantServiceType,
} from "Common/Server/Services/McpOAuthGrantService";
import OnCallDutyPolicyScheduleCalendarFeedService, {
  Service as OnCallDutyPolicyScheduleCalendarFeedServiceType,
} from "Common/Server/Services/OnCallDutyPolicyScheduleCalendarFeedService";
import ProjectOnCallCalendarFeedService, {
  Service as ProjectOnCallCalendarFeedServiceType,
} from "Common/Server/Services/ProjectOnCallCalendarFeedService";
import ScheduledMaintenanceCalendarFeedService, {
  Service as ScheduledMaintenanceCalendarFeedServiceType,
} from "Common/Server/Services/ScheduledMaintenanceCalendarFeedService";
import ScheduledMaintenanceExternalCalendarEventService, {
  Service as ScheduledMaintenanceExternalCalendarEventServiceType,
} from "Common/Server/Services/ScheduledMaintenanceExternalCalendarEventService";
import HolidayService, {
  Service as HolidayServiceType,
} from "Common/Server/Services/HolidayService";
import UserOnCallShiftReminderService, {
  Service as UserOnCallShiftReminderServiceType,
} from "Common/Server/Services/UserOnCallShiftReminderService";
import UserOnCallShiftReminderLogService, {
  Service as UserOnCallShiftReminderLogServiceType,
} from "Common/Server/Services/UserOnCallShiftReminderLogService";
import UserNotificationEmailRollupItemService, {
  Service as UserNotificationEmailRollupItemServiceType,
} from "Common/Server/Services/UserNotificationEmailRollupItemService";
import UserNotificationEmailRollupSettingService, {
  Service as UserNotificationEmailRollupSettingServiceType,
} from "Common/Server/Services/UserNotificationEmailRollupSettingService";
import UserNotificationEmailRollupBatchService, {
  Service as UserNotificationEmailRollupBatchServiceType,
} from "Common/Server/Services/UserNotificationEmailRollupBatchService";
import ProjectCallSMSConfigService, {
  Service as ProjectCallSMSConfigServiceType,
} from "Common/Server/Services/ProjectCallSMSConfigService";
import ProjectUserProfileService, {
  Service as ProjectUserProfileServiceType,
} from "Common/Server/Services/ProjectUserProfileService";
import ProjectSmtpConfigService, {
  Service as ProjectSMTPConfigServiceType,
} from "Common/Server/Services/ProjectSmtpConfigService";
import PromoCodeService, {
  Service as PromoCodeServiceType,
} from "Common/Server/Services/PromoCodeService";
import DeletedProjectService, {
  Service as DeletedProjectServiceType,
} from "Common/Server/Services/DeletedProjectService";
import MarketplaceSubscriptionService, {
  Service as MarketplaceSubscriptionServiceType,
} from "Common/Server/Services/MarketplaceSubscriptionService";
import MarketplaceUsageReportService, {
  Service as MarketplaceUsageReportServiceType,
} from "Common/Server/Services/MarketplaceUsageReportService";
import MarketplaceChargeService, {
  Service as MarketplaceChargeServiceType,
} from "Common/Server/Services/MarketplaceChargeService";
import VercelMarketplaceInstallationService, {
  Service as VercelMarketplaceInstallationServiceType,
} from "Common/Server/Services/VercelMarketplaceInstallationService";
import VercelMarketplaceConnectionService, {
  Service as VercelMarketplaceConnectionServiceType,
} from "Common/Server/Services/VercelMarketplaceConnectionService";
import CodeRepositoryService, {
  Service as CodeRepositoryServiceType,
} from "Common/Server/Services/CodeRepositoryService";
import ResellerService, {
  Service as ResellerServiceType,
} from "Common/Server/Services/ResellerService";
import ScheduledMaintenanceCustomFieldService, {
  Service as ScheduledMaintenanceCustomFieldServiceType,
} from "Common/Server/Services/ScheduledMaintenanceCustomFieldService";
import ScheduledMaintenanceNoteTemplateService, {
  Service as ScheduledMaintenanceNoteTemplateServiceType,
} from "Common/Server/Services/ScheduledMaintenanceNoteTemplateService";
import ScheduledMaintenanceOwnerTeamService, {
  Service as ScheduledMaintenanceOwnerTeamServiceType,
} from "Common/Server/Services/ScheduledMaintenanceOwnerTeamService";
import ScheduledMaintenanceOwnerUserService, {
  Service as ScheduledMaintenanceOwnerUserServiceType,
} from "Common/Server/Services/ScheduledMaintenanceOwnerUserService";

import ScheduledMaintenanceStateService, {
  Service as ScheduledMaintenanceStateServiceType,
} from "Common/Server/Services/ScheduledMaintenanceStateService";
import ScheduledMaintenanceStateTimelineService, {
  Service as ScheduledMaintenanceStateTimelineServiceType,
} from "Common/Server/Services/ScheduledMaintenanceStateTimelineService";
import ServiceOwnerTeamService, {
  Service as ServiceOwnerTeamServiceType,
} from "Common/Server/Services/ServiceOwnerTeamService";
import ServiceOwnerUserService, {
  Service as ServiceOwnerUserServiceType,
} from "Common/Server/Services/ServiceOwnerUserService";
import ServiceService, {
  Service as ServiceServiceType,
} from "Common/Server/Services/ServiceService";

import ShortLinkService, {
  Service as ShortLinkServiceType,
} from "Common/Server/Services/ShortLinkService";
import SmsLogService, {
  Service as SmsLogServiceType,
} from "Common/Server/Services/SmsLogService";
import PushNotificationLogService, {
  Service as PushNotificationLogServiceType,
} from "Common/Server/Services/PushNotificationLogService";
import WebhookLogService, {
  Service as WebhookLogServiceType,
} from "Common/Server/Services/WebhookLogService";
import SpanService, {
  SpanService as SpanServiceType,
} from "Common/Server/Services/SpanService";
import ProfileService, {
  ProfileService as ProfileServiceType,
} from "Common/Server/Services/ProfileService";
import ProfileSampleService, {
  ProfileSampleService as ProfileSampleServiceType,
} from "Common/Server/Services/ProfileSampleService";
import NetworkFlowService, {
  NetworkFlowService as NetworkFlowServiceType,
} from "Common/Server/Services/NetworkFlowService";
import StatusPageAnnouncementAPI from "Common/Server/API/StatusPageAnnouncementAPI";
import StatusPageCustomFieldService, {
  Service as StatusPageCustomFieldServiceType,
} from "Common/Server/Services/StatusPageCustomFieldService";
import StatusPageFooterLinkService, {
  Service as StatusPageFooterLinkServiceType,
} from "Common/Server/Services/StatusPageFooterLinkService";
import StatusPageGroupService, {
  Service as StatusPageGroupServiceType,
} from "Common/Server/Services/StatusPageGroupService";
import StatusPageHeaderLinkService, {
  Service as StatusPageHeaderLinkServiceType,
} from "Common/Server/Services/StatusPageHeaderLinkService";
import StatusPageHistoryChartBarColorRuleService, {
  Service as StatusPageHistoryChartBarColorRuleServiceType,
} from "Common/Server/Services/StatusPageHistoryChartBarColorRuleService";
import StatusPageOwnerTeamService, {
  Service as StatusPageOwnerTeamServiceType,
} from "Common/Server/Services/StatusPageOwnerTeamService";
import StatusPageOwnerUserService, {
  Service as StatusPageOwnerUserServiceType,
} from "Common/Server/Services/StatusPageOwnerUserService";
import StatusPagePrivateUserService, {
  Service as StatusPagePrivateUserServiceType,
} from "Common/Server/Services/StatusPagePrivateUserService";
import StatusPageResourceService, {
  Service as StatusPageResourceServiceType,
} from "Common/Server/Services/StatusPageResourceService";
import StatusPageSSOService, {
  Service as StatusPageSSOServiceType,
} from "Common/Server/Services/StatusPageSsoService";
import StatusPageOIDCService, {
  Service as StatusPageOIDCServiceType,
} from "Common/Server/Services/StatusPageOidcService";
import DashboardPrivateUserService, {
  Service as DashboardPrivateUserServiceType,
} from "Common/Server/Services/DashboardPrivateUserService";
import DashboardSSOService, {
  Service as DashboardSSOServiceType,
} from "Common/Server/Services/DashboardSsoService";
import DashboardOIDCService, {
  Service as DashboardOIDCServiceType,
} from "Common/Server/Services/DashboardOidcService";
import FormPrivateUserService, {
  Service as FormPrivateUserServiceType,
} from "Common/Server/Services/FormPrivateUserService";
import FormSSOService, {
  Service as FormSSOServiceType,
} from "Common/Server/Services/FormSsoService";
import FormOIDCService, {
  Service as FormOIDCServiceType,
} from "Common/Server/Services/FormOidcService";
import FormPrivateUser from "Common/Models/DatabaseModels/FormPrivateUser";
import FormSSO from "Common/Models/DatabaseModels/FormSso";
import FormOIDC from "Common/Models/DatabaseModels/FormOidc";
import DashboardPrivateUser from "Common/Models/DatabaseModels/DashboardPrivateUser";
import DashboardSSO from "Common/Models/DatabaseModels/DashboardSso";
import DashboardOIDC from "Common/Models/DatabaseModels/DashboardOidc";
import TeamMemberAPI from "Common/Server/API/TeamMemberAPI";
import TeamMemberCustomFieldService, {
  Service as TeamMemberCustomFieldServiceType,
} from "Common/Server/Services/TeamMemberCustomFieldService";
import TeamPermissionService, {
  Service as TeamPermissionServiceType,
} from "Common/Server/Services/TeamPermissionService";
import CustomRoleService, {
  Service as CustomRoleServiceType,
} from "Common/Server/Services/CustomRoleService";
import CustomRolePermissionService, {
  Service as CustomRolePermissionServiceType,
} from "Common/Server/Services/CustomRolePermissionService";
import TeamCustomRoleService, {
  Service as TeamCustomRoleServiceType,
} from "Common/Server/Services/TeamCustomRoleService";
import ApiKeyCustomRoleService, {
  Service as ApiKeyCustomRoleServiceType,
} from "Common/Server/Services/ApiKeyCustomRoleService";
import TeamComplianceSettingService, {
  TeamComplianceSettingService as TeamComplianceSettingServiceType,
} from "Common/Server/Services/TeamComplianceSettingService";
import TeamService, {
  Service as TeamServiceType,
} from "Common/Server/Services/TeamService";
import TelemetryUsageBillingService, {
  Service as TelemetryUsageBillingServiceType,
} from "Common/Server/Services/TelemetryUsageBillingService";
import UserNotificationRuleService, {
  Service as UserNotificationRuleServiceType,
} from "Common/Server/Services/UserNotificationRuleService";
import UserNotificationSettingAPI from "Common/Server/API/UserNotificationSettingAPI";
import UserOnCallLogService, {
  Service as UserNotificationLogServiceType,
} from "Common/Server/Services/UserOnCallLogService";
import WorkflowLogService, {
  Service as WorkflowLogServiceType,
} from "Common/Server/Services/WorkflowLogService";
import WorkflowVersionService, {
  Service as WorkflowVersionServiceType,
} from "Common/Server/Services/WorkflowVersionService";
import WorkflowService, {
  Service as WorkflowServiceType,
} from "Common/Server/Services/WorkflowService";
import RunbookService, {
  Service as RunbookServiceType,
} from "Common/Server/Services/RunbookService";
import RunbookExecutionService, {
  Service as RunbookExecutionServiceType,
} from "Common/Server/Services/RunbookExecutionService";
import RunbookOwnerTeamService, {
  Service as RunbookOwnerTeamServiceType,
} from "Common/Server/Services/RunbookOwnerTeamService";
import RunbookOwnerUserService, {
  Service as RunbookOwnerUserServiceType,
} from "Common/Server/Services/RunbookOwnerUserService";
import RunbookRuleService, {
  Service as RunbookRuleServiceType,
} from "Common/Server/Services/RunbookRuleService";
import AutoRemediationRuleService, {
  Service as AutoRemediationRuleServiceType,
} from "Common/Server/Services/AutoRemediationRuleService";
import AutoRemediationSuggestionService, {
  Service as AutoRemediationSuggestionServiceType,
} from "Common/Server/Services/AutoRemediationSuggestionService";
import AutoRemediationDecisionService, {
  Service as AutoRemediationDecisionServiceType,
} from "Common/Server/Services/AutoRemediationDecisionService";
import RetiredApiRoute from "Common/Server/API/RetiredApiRoute";
import AIPostmortemRuleService, {
  Service as AIPostmortemRuleServiceType,
} from "Common/Server/Services/AIPostmortemRuleService";
import RunnerAPI from "Common/Server/API/RunnerAPI";
import RunnerJobService, {
  Service as RunnerJobServiceType,
} from "Common/Server/Services/RunnerJobService";
import RunnerOwnerTeamService, {
  Service as RunnerOwnerTeamServiceType,
} from "Common/Server/Services/RunnerOwnerTeamService";
import RunnerOwnerUserService, {
  Service as RunnerOwnerUserServiceType,
} from "Common/Server/Services/RunnerOwnerUserService";
import TeamOwnerTeamService, {
  Service as TeamOwnerTeamServiceType,
} from "Common/Server/Services/TeamOwnerTeamService";
import TeamOwnerUserService, {
  Service as TeamOwnerUserServiceType,
} from "Common/Server/Services/TeamOwnerUserService";
import RunbookVariableService, {
  Service as RunbookVariableServiceType,
} from "Common/Server/Services/RunbookVariableService";

import ProbeOwnerTeamService, {
  Service as ProbeOwnerTeamServiceType,
} from "Common/Server/Services/ProbeOwnerTeamService";
import GlobalProbeSnmpTrapReportService, {
  Service as GlobalProbeSnmpTrapReportServiceType,
} from "Common/Server/Services/GlobalProbeSnmpTrapReportService";

import ProbeOwnerUserService, {
  Service as ProbeOwnerUserServiceType,
} from "Common/Server/Services/ProbeOwnerUserService";

import AIAgentOwnerTeamService, {
  Service as AIAgentOwnerTeamServiceType,
} from "Common/Server/Services/AIAgentOwnerTeamService";

import AIAgentOwnerUserService, {
  Service as AIAgentOwnerUserServiceType,
} from "Common/Server/Services/AIAgentOwnerUserService";

import LlmLogService, {
  Service as LlmLogServiceType,
} from "Common/Server/Services/LlmLogService";

import ExceptionInstanceService, {
  ExceptionInstanceService as ExceptionInstanceServiceType,
} from "Common/Server/Services/ExceptionInstanceService";
import KubernetesCostAllocationService, {
  KubernetesCostAllocationService as KubernetesCostAllocationServiceType,
} from "Common/Server/Services/KubernetesCostAllocationService";
import CloudCostService from "Common/Server/Services/CloudCostService";
import CloudCostAPI from "Common/Server/API/CloudCostAPI";
import AcmeChallengeAPI from "Common/Server/API/AcmeChallengeAPI";

import FeatureSet from "Common/Server/Types/FeatureSet";
import Express, {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Log from "Common/Models/AnalyticsModels/Log";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import ThreatIntelIndicator from "Common/Models/AnalyticsModels/ThreatIntelIndicator";
import ChangeEvent from "../../../Common/Models/AnalyticsModels/ChangeEvent";
import Span from "Common/Models/AnalyticsModels/Span";
import Profile from "Common/Models/AnalyticsModels/Profile";
import ProfileSample from "Common/Models/AnalyticsModels/ProfileSample";
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import ApiKeyPermission from "Common/Models/DatabaseModels/ApiKeyPermission";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import PushNotificationLog from "Common/Models/DatabaseModels/PushNotificationLog";
import WebhookLog from "Common/Models/DatabaseModels/WebhookLog";
import WorkspaceNotificationLog from "Common/Models/DatabaseModels/WorkspaceNotificationLog";
import EmailLog from "Common/Models/DatabaseModels/EmailLog";
import ProjectSCIMLog from "Common/Models/DatabaseModels/ProjectSCIMLog";
import StatusPageSCIMLog from "Common/Models/DatabaseModels/StatusPageSCIMLog";
import EmailVerificationToken from "Common/Models/DatabaseModels/EmailVerificationToken";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DashboardPlaylist from "Common/Models/DatabaseModels/DashboardPlaylist";

import AlertCustomField from "Common/Models/DatabaseModels/AlertCustomField";
import AlertNoteTemplate from "Common/Models/DatabaseModels/AlertNoteTemplate";
import AlertOwnerTeam from "Common/Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "Common/Models/DatabaseModels/AlertOwnerUser";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import AlertStateTimeline from "Common/Models/DatabaseModels/AlertStateTimeline";

// AlertEpisode Models
import AlertEpisodeFeed from "Common/Models/DatabaseModels/AlertEpisodeFeed";
import AlertEpisodeInternalNote from "Common/Models/DatabaseModels/AlertEpisodeInternalNote";
import AlertEpisodeOwnerTeam from "Common/Models/DatabaseModels/AlertEpisodeOwnerTeam";
import AlertEpisodeOwnerUser from "Common/Models/DatabaseModels/AlertEpisodeOwnerUser";
import AlertEpisodeStateTimeline from "Common/Models/DatabaseModels/AlertEpisodeStateTimeline";
import AlertGroupingRule from "Common/Models/DatabaseModels/AlertGroupingRule";
import AlertOnCallRule from "Common/Models/DatabaseModels/AlertOnCallRule";
import AlertIncidentRule from "Common/Models/DatabaseModels/AlertIncidentRule";
import AlertOwnerRule from "Common/Models/DatabaseModels/AlertOwnerRule";
import AlertPrivacyRule from "Common/Models/DatabaseModels/AlertPrivacyRule";
import AlertLabelRule from "Common/Models/DatabaseModels/AlertLabelRule";
import AlertEpisodeOnCallRule from "Common/Models/DatabaseModels/AlertEpisodeOnCallRule";
import AlertEpisodeOwnerRule from "Common/Models/DatabaseModels/AlertEpisodeOwnerRule";
import AlertEpisodePrivacyRule from "Common/Models/DatabaseModels/AlertEpisodePrivacyRule";
import AlertEpisodeLabelRule from "Common/Models/DatabaseModels/AlertEpisodeLabelRule";
import IncidentGroupingRule from "Common/Models/DatabaseModels/IncidentGroupingRule";
import IncidentOnCallRule from "Common/Models/DatabaseModels/IncidentOnCallRule";
import IncidentOnCallRuleOwningTeam from "Common/Models/DatabaseModels/IncidentOnCallRuleOwningTeam";
import IncidentOwnerRuleOwningTeam from "Common/Models/DatabaseModels/IncidentOwnerRuleOwningTeam";
import WorkspaceNotificationRuleOwningTeam from "Common/Models/DatabaseModels/WorkspaceNotificationRuleOwningTeam";
import AlertOnCallRuleOwningTeam from "Common/Models/DatabaseModels/AlertOnCallRuleOwningTeam";
import IncidentEpisodeOnCallRuleOwningTeam from "Common/Models/DatabaseModels/IncidentEpisodeOnCallRuleOwningTeam";
import AlertEpisodeOnCallRuleOwningTeam from "Common/Models/DatabaseModels/AlertEpisodeOnCallRuleOwningTeam";
import IncidentOwnerRule from "Common/Models/DatabaseModels/IncidentOwnerRule";
import IncidentPrivacyRule from "Common/Models/DatabaseModels/IncidentPrivacyRule";
import IncidentLabelRule from "Common/Models/DatabaseModels/IncidentLabelRule";

import MonitorOwnerRule from "Common/Models/DatabaseModels/MonitorOwnerRule";
import MonitorLabelRule from "Common/Models/DatabaseModels/MonitorLabelRule";
import DashboardOwnerRule from "Common/Models/DatabaseModels/DashboardOwnerRule";
import DashboardLabelRule from "Common/Models/DatabaseModels/DashboardLabelRule";
import WorkflowOwnerRule from "Common/Models/DatabaseModels/WorkflowOwnerRule";
import WorkflowLabelRule from "Common/Models/DatabaseModels/WorkflowLabelRule";
import StatusPageOwnerRule from "Common/Models/DatabaseModels/StatusPageOwnerRule";
import StatusPageLabelRule from "Common/Models/DatabaseModels/StatusPageLabelRule";
import StatusPageMonitorRule from "Common/Models/DatabaseModels/StatusPageMonitorRule";
import StatusPageMonitorGroupRule from "Common/Models/DatabaseModels/StatusPageMonitorGroupRule";
import HostOwnerRule from "Common/Models/DatabaseModels/HostOwnerRule";
import HostLabelRule from "Common/Models/DatabaseModels/HostLabelRule";
import ServiceOwnerRule from "Common/Models/DatabaseModels/ServiceOwnerRule";
import ServiceLabelRule from "Common/Models/DatabaseModels/ServiceLabelRule";
import DockerHostOwnerRule from "Common/Models/DatabaseModels/DockerHostOwnerRule";
import DockerHostLabelRule from "Common/Models/DatabaseModels/DockerHostLabelRule";
import PodmanHostOwnerRule from "Common/Models/DatabaseModels/PodmanHostOwnerRule";
import PodmanHostLabelRule from "Common/Models/DatabaseModels/PodmanHostLabelRule";
import KubernetesClusterOwnerRule from "Common/Models/DatabaseModels/KubernetesClusterOwnerRule";
import KubernetesClusterLabelRule from "Common/Models/DatabaseModels/KubernetesClusterLabelRule";
import ProxmoxClusterOwnerRule from "Common/Models/DatabaseModels/ProxmoxClusterOwnerRule";
import OpenStackCloudOwnerRule from "Common/Models/DatabaseModels/OpenStackCloudOwnerRule";
import VMwareVCenterOwnerRule from "Common/Models/DatabaseModels/VMwareVCenterOwnerRule";
import IoTFleetOwnerRule from "Common/Models/DatabaseModels/IoTFleetOwnerRule";
import DockerSwarmClusterOwnerRule from "Common/Models/DatabaseModels/DockerSwarmClusterOwnerRule";
import ProxmoxClusterLabelRule from "Common/Models/DatabaseModels/ProxmoxClusterLabelRule";
import OpenStackCloudLabelRule from "Common/Models/DatabaseModels/OpenStackCloudLabelRule";
import VMwareVCenterLabelRule from "Common/Models/DatabaseModels/VMwareVCenterLabelRule";
import VMwareHealthSetting from "Common/Models/DatabaseModels/VMwareHealthSetting";
import VMwareHealthRuleOverride from "Common/Models/DatabaseModels/VMwareHealthRuleOverride";
import IoTFleetLabelRule from "Common/Models/DatabaseModels/IoTFleetLabelRule";
import DockerSwarmClusterLabelRule from "Common/Models/DatabaseModels/DockerSwarmClusterLabelRule";
import CephClusterOwnerRule from "Common/Models/DatabaseModels/CephClusterOwnerRule";
import CephClusterLabelRule from "Common/Models/DatabaseModels/CephClusterLabelRule";
import StorageArrayOwnerRule from "Common/Models/DatabaseModels/StorageArrayOwnerRule";
import StorageArrayLabelRule from "Common/Models/DatabaseModels/StorageArrayLabelRule";
import XcpNgPoolOwnerRule from "Common/Models/DatabaseModels/XcpNgPoolOwnerRule";
import XcpNgPoolLabelRule from "Common/Models/DatabaseModels/XcpNgPoolLabelRule";
import RunbookOwnerRule from "Common/Models/DatabaseModels/RunbookOwnerRule";
import RunbookLabelRule from "Common/Models/DatabaseModels/RunbookLabelRule";
import ScheduledMaintenanceOwnerRule from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerRule";
import ScheduledMaintenanceLabelRule from "Common/Models/DatabaseModels/ScheduledMaintenanceLabelRule";
import IncidentEpisodeOnCallRule from "Common/Models/DatabaseModels/IncidentEpisodeOnCallRule";
import IncidentEpisodeOwnerRule from "Common/Models/DatabaseModels/IncidentEpisodeOwnerRule";
import IncidentEpisodePrivacyRule from "Common/Models/DatabaseModels/IncidentEpisodePrivacyRule";
import IncidentEpisodeLabelRule from "Common/Models/DatabaseModels/IncidentEpisodeLabelRule";
import IncidentSla from "Common/Models/DatabaseModels/IncidentSla";
import IncidentSlaRule from "Common/Models/DatabaseModels/IncidentSlaRule";
import IncidentMeasurement from "Common/Models/DatabaseModels/IncidentMeasurement";
import IncidentMeasurementValue from "Common/Models/DatabaseModels/IncidentMeasurementValue";
import AlertMeasurement from "Common/Models/DatabaseModels/AlertMeasurement";
import AlertMeasurementValue from "Common/Models/DatabaseModels/AlertMeasurementValue";
import ScheduledMaintenanceMeasurement from "Common/Models/DatabaseModels/ScheduledMaintenanceMeasurement";
import ScheduledMaintenanceMeasurementValue from "Common/Models/DatabaseModels/ScheduledMaintenanceMeasurementValue";
import LlmCostBudget from "Common/Models/DatabaseModels/LlmCostBudget";
import LlmModelPrice from "Common/Models/DatabaseModels/LlmModelPrice";
import ServiceLevelObjectiveOwnerUser from "Common/Models/DatabaseModels/ServiceLevelObjectiveOwnerUser";
import ServiceLevelObjectiveOwnerTeam from "Common/Models/DatabaseModels/ServiceLevelObjectiveOwnerTeam";
import ServiceLevelObjectiveMonitorRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveMonitorRule";
import ServiceLevelObjectiveFeed from "Common/Models/DatabaseModels/ServiceLevelObjectiveFeed";
import ServiceLevelObjectiveOwnerRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveOwnerRule";
import ServiceLevelObjectiveLabelRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveLabelRule";
import SloHistory from "Common/Models/AnalyticsModels/SloHistory";
import IncidentReminderRule from "Common/Models/DatabaseModels/IncidentReminderRule";
import PublicNoteApprovalStep from "Common/Models/DatabaseModels/PublicNoteApprovalStep";
import AlertReminderRule from "Common/Models/DatabaseModels/AlertReminderRule";
import ScheduledMaintenanceReminderRule from "Common/Models/DatabaseModels/ScheduledMaintenanceReminderRule";

// IncidentEpisode Models
import IncidentEpisodeFeed from "Common/Models/DatabaseModels/IncidentEpisodeFeed";
import IncidentEpisodeInternalNote from "Common/Models/DatabaseModels/IncidentEpisodeInternalNote";
import IncidentAlert from "Common/Models/DatabaseModels/IncidentAlert";
import IncidentEpisodeOwnerTeam from "Common/Models/DatabaseModels/IncidentEpisodeOwnerTeam";
import IncidentEpisodeOwnerUser from "Common/Models/DatabaseModels/IncidentEpisodeOwnerUser";
import IncidentEpisodeStateTimeline from "Common/Models/DatabaseModels/IncidentEpisodeStateTimeline";
import IncidentEpisodeRoleMember from "Common/Models/DatabaseModels/IncidentEpisodeRoleMember";

import IncidentCustomField from "Common/Models/DatabaseModels/IncidentCustomField";
import IncidentNoteTemplate from "Common/Models/DatabaseModels/IncidentNoteTemplate";
import IncidentPostmortemTemplate from "Common/Models/DatabaseModels/IncidentPostmortemTemplate";
import IncidentOwnerTeam from "Common/Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "Common/Models/DatabaseModels/IncidentOwnerUser";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentRole from "Common/Models/DatabaseModels/IncidentRole";
import IncidentMember from "Common/Models/DatabaseModels/IncidentMember";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import IncidentPostmortemStatus from "Common/Models/DatabaseModels/IncidentPostmortemStatus";
import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";
import IncidentPostmortemVersion from "Common/Models/DatabaseModels/IncidentPostmortemVersion";
import IncidentStateTimeline from "Common/Models/DatabaseModels/IncidentStateTimeline";
import IncidentTemplate from "Common/Models/DatabaseModels/IncidentTemplate";
import FormSubmission from "Common/Models/DatabaseModels/FormSubmission";
import IncidentTemplateOwnerTeam from "Common/Models/DatabaseModels/IncidentTemplateOwnerTeam";
import IncidentTemplateOwnerUser from "Common/Models/DatabaseModels/IncidentTemplateOwnerUser";

import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import KubernetesClusterOwnerTeam from "Common/Models/DatabaseModels/KubernetesClusterOwnerTeam";
import KubernetesClusterOwnerUser from "Common/Models/DatabaseModels/KubernetesClusterOwnerUser";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import ServerlessFunctionOwnerTeam from "Common/Models/DatabaseModels/ServerlessFunctionOwnerTeam";
import ServerlessFunctionOwnerUser from "Common/Models/DatabaseModels/ServerlessFunctionOwnerUser";
import ServerlessFunctionLabelRule from "Common/Models/DatabaseModels/ServerlessFunctionLabelRule";
import ServerlessFunctionOwnerRule from "Common/Models/DatabaseModels/ServerlessFunctionOwnerRule";
import CloudResourceOwnerTeam from "Common/Models/DatabaseModels/CloudResourceOwnerTeam";
import CloudResourceOwnerUser from "Common/Models/DatabaseModels/CloudResourceOwnerUser";
import CloudResourceLabelRule from "Common/Models/DatabaseModels/CloudResourceLabelRule";
import CloudResourceOwnerRule from "Common/Models/DatabaseModels/CloudResourceOwnerRule";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import RumApplicationOwnerTeam from "Common/Models/DatabaseModels/RumApplicationOwnerTeam";
import RumApplicationOwnerUser from "Common/Models/DatabaseModels/RumApplicationOwnerUser";
import RumApplicationLabelRule from "Common/Models/DatabaseModels/RumApplicationLabelRule";
import RumApplicationOwnerRule from "Common/Models/DatabaseModels/RumApplicationOwnerRule";
import ServerlessFunctionInstance from "Common/Models/DatabaseModels/ServerlessFunctionInstance";
import CloudResourceInstance from "Common/Models/DatabaseModels/CloudResourceInstance";
import CloudApp from "Common/Models/DatabaseModels/CloudApp";
import CloudAppRevision from "Common/Models/DatabaseModels/CloudAppRevision";
import RumApplicationClient from "Common/Models/DatabaseModels/RumApplicationClient";
import RumSessionReplayView from "Common/Models/DatabaseModels/RumSessionReplayView";
import RumSessionErasureRequest from "Common/Models/DatabaseModels/RumSessionErasureRequest";
import RumSessionPin from "Common/Models/DatabaseModels/RumSessionPin";
import RumProductAnalyticsSavedView from "Common/Models/DatabaseModels/RumProductAnalyticsSavedView";
import ProjectMilestone from "Common/Models/DatabaseModels/ProjectMilestone";
import ProjectUserPreference from "Common/Models/DatabaseModels/ProjectUserPreference";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerHostOwnerTeam from "Common/Models/DatabaseModels/DockerHostOwnerTeam";
import DockerHostOwnerUser from "Common/Models/DatabaseModels/DockerHostOwnerUser";
import DockerResource from "Common/Models/DatabaseModels/DockerResource";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import PodmanHostOwnerTeam from "Common/Models/DatabaseModels/PodmanHostOwnerTeam";
import PodmanHostOwnerUser from "Common/Models/DatabaseModels/PodmanHostOwnerUser";
import PodmanResource from "Common/Models/DatabaseModels/PodmanResource";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import OpenStackCloudConnectionTest from "Common/Models/DatabaseModels/OpenStackCloudConnectionTest";
import OpenStackProjectUsage from "Common/Models/DatabaseModels/OpenStackProjectUsage";
import OpenStackBudget from "Common/Models/DatabaseModels/OpenStackBudget";
import OpenStackProjectNoticeDelivery from "Common/Models/DatabaseModels/OpenStackProjectNoticeDelivery";
import OpenStackCloudCheck from "Common/Models/DatabaseModels/OpenStackCloudCheck";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import VMwareVCenterConnectionTest from "Common/Models/DatabaseModels/VMwareVCenterConnectionTest";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import ProxmoxClusterOwnerTeam from "Common/Models/DatabaseModels/ProxmoxClusterOwnerTeam";
import OpenStackCloudOwnerTeam from "Common/Models/DatabaseModels/OpenStackCloudOwnerTeam";
import VMwareVCenterOwnerTeam from "Common/Models/DatabaseModels/VMwareVCenterOwnerTeam";
import IoTFleetOwnerTeam from "Common/Models/DatabaseModels/IoTFleetOwnerTeam";
import DockerSwarmClusterOwnerTeam from "Common/Models/DatabaseModels/DockerSwarmClusterOwnerTeam";
import ProxmoxClusterOwnerUser from "Common/Models/DatabaseModels/ProxmoxClusterOwnerUser";
import OpenStackCloudOwnerUser from "Common/Models/DatabaseModels/OpenStackCloudOwnerUser";
import VMwareVCenterOwnerUser from "Common/Models/DatabaseModels/VMwareVCenterOwnerUser";
import IoTFleetOwnerUser from "Common/Models/DatabaseModels/IoTFleetOwnerUser";
import DockerSwarmClusterOwnerUser from "Common/Models/DatabaseModels/DockerSwarmClusterOwnerUser";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import CephClusterOwnerTeam from "Common/Models/DatabaseModels/CephClusterOwnerTeam";
import CephClusterOwnerUser from "Common/Models/DatabaseModels/CephClusterOwnerUser";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import StorageArrayConnection from "Common/Models/DatabaseModels/StorageArrayConnection";
import StorageArrayConnectionTest from "Common/Models/DatabaseModels/StorageArrayConnectionTest";
import StorageArrayOwnerTeam from "Common/Models/DatabaseModels/StorageArrayOwnerTeam";
import StorageArrayOwnerUser from "Common/Models/DatabaseModels/StorageArrayOwnerUser";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import XcpNgConnection from "Common/Models/DatabaseModels/XcpNgConnection";
import XcpNgConnectionTest from "Common/Models/DatabaseModels/XcpNgConnectionTest";
import HostCredentialProfile from "Common/Models/DatabaseModels/HostCredentialProfile";
import HostConnectionTest from "Common/Models/DatabaseModels/HostConnectionTest";
import XcpNgPoolOwnerTeam from "Common/Models/DatabaseModels/XcpNgPoolOwnerTeam";
import XcpNgPoolOwnerUser from "Common/Models/DatabaseModels/XcpNgPoolOwnerUser";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DatabaseServerEndpoint from "Common/Models/DatabaseModels/DatabaseServerEndpoint";
import DatabaseServerOwnerTeam from "Common/Models/DatabaseModels/DatabaseServerOwnerTeam";
import DatabaseServerOwnerUser from "Common/Models/DatabaseModels/DatabaseServerOwnerUser";
import DatabaseServerLabelRule from "Common/Models/DatabaseModels/DatabaseServerLabelRule";
import DatabaseServerOwnerRule from "Common/Models/DatabaseModels/DatabaseServerOwnerRule";
import MessageQueue from "Common/Models/DatabaseModels/MessageQueue";
import MessageQueueOwnerTeam from "Common/Models/DatabaseModels/MessageQueueOwnerTeam";
import MessageQueueOwnerUser from "Common/Models/DatabaseModels/MessageQueueOwnerUser";
import MessageQueueLabelRule from "Common/Models/DatabaseModels/MessageQueueLabelRule";
import MessageQueueOwnerRule from "Common/Models/DatabaseModels/MessageQueueOwnerRule";
import HostOwnerTeam from "Common/Models/DatabaseModels/HostOwnerTeam";
import HostOwnerUser from "Common/Models/DatabaseModels/HostOwnerUser";
import HostCollectorConfig from "Common/Models/DatabaseModels/HostCollectorConfig";
import HostCollectorConfigVersion from "Common/Models/DatabaseModels/HostCollectorConfigVersion";
import Label from "Common/Models/DatabaseModels/Label";
import MonitorCustomField from "Common/Models/DatabaseModels/MonitorCustomField";
import TeamCustomField from "Common/Models/DatabaseModels/TeamCustomField";
import MonitorGroupOwnerTeam from "Common/Models/DatabaseModels/MonitorGroupOwnerTeam";
import MonitorGroupOwnerUser from "Common/Models/DatabaseModels/MonitorGroupOwnerUser";
import MonitorGroupResource from "Common/Models/DatabaseModels/MonitorGroupResource";
import MonitorOwnerTeam from "Common/Models/DatabaseModels/MonitorOwnerTeam";
import MonitorOwnerUser from "Common/Models/DatabaseModels/MonitorOwnerUser";
import DashboardOwnerTeam from "Common/Models/DatabaseModels/DashboardOwnerTeam";
import DashboardOwnerUser from "Common/Models/DatabaseModels/DashboardOwnerUser";
import WorkflowOwnerTeam from "Common/Models/DatabaseModels/WorkflowOwnerTeam";
import WorkflowOwnerUser from "Common/Models/DatabaseModels/WorkflowOwnerUser";
import MonitorProbe from "Common/Models/DatabaseModels/MonitorProbe";
import MonitorSecret from "Common/Models/DatabaseModels/MonitorSecret";
import IncomingRequestSecret from "Common/Models/DatabaseModels/IncomingRequestSecret";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import MonitorTimelineStatus from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import OnCallDutyPolicyCustomField from "Common/Models/DatabaseModels/OnCallDutyPolicyCustomField";
import OnCallDutyPolicyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";

// Incoming Call Policy Models
import IncomingCallPolicy from "Common/Models/DatabaseModels/IncomingCallPolicy";
import IncomingCallPolicyEscalationRule from "Common/Models/DatabaseModels/IncomingCallPolicyEscalationRule";
import IncomingCallPolicyPhoneNumber from "Common/Models/DatabaseModels/IncomingCallPolicyPhoneNumber";
import IncomingCallLog from "Common/Models/DatabaseModels/IncomingCallLog";
import IncomingCallLogItem from "Common/Models/DatabaseModels/IncomingCallLogItem";
import OnCallDutyPolicyEscalationRuleSchedule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleTeam from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import OnCallDutyPolicyEscalationRuleUser from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLogTimeline";
import UserOnCallCalendarFeed from "Common/Models/DatabaseModels/UserOnCallCalendarFeed";
import McpOAuthGrant from "Common/Models/DatabaseModels/McpOAuthGrant";
import OnCallDutyPolicyScheduleCalendarFeed from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleCalendarFeed";
import ProjectOnCallCalendarFeed from "Common/Models/DatabaseModels/ProjectOnCallCalendarFeed";
import ScheduledMaintenanceCalendarFeed from "Common/Models/DatabaseModels/ScheduledMaintenanceCalendarFeed";
import ScheduledMaintenanceExternalCalendarEvent from "Common/Models/DatabaseModels/ScheduledMaintenanceExternalCalendarEvent";
import Holiday from "Common/Models/DatabaseModels/Holiday";
import UserOnCallShiftReminder from "Common/Models/DatabaseModels/UserOnCallShiftReminder";
import UserOnCallShiftReminderLog from "Common/Models/DatabaseModels/UserOnCallShiftReminderLog";
import UserNotificationEmailRollupItem from "Common/Models/DatabaseModels/UserNotificationEmailRollupItem";
import UserNotificationEmailRollupSetting from "Common/Models/DatabaseModels/UserNotificationEmailRollupSetting";
import UserNotificationEmailRollupBatch from "Common/Models/DatabaseModels/UserNotificationEmailRollupBatch";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import ProjectSmtpConfig from "Common/Models/DatabaseModels/ProjectSmtpConfig";
import ProjectUserProfile from "Common/Models/DatabaseModels/ProjectUserProfile";
import PromoCode from "Common/Models/DatabaseModels/PromoCode";
import DeletedProject from "Common/Models/DatabaseModels/DeletedProject";
import MarketplaceSubscription from "Common/Models/DatabaseModels/MarketplaceSubscription";
import MarketplaceUsageReport from "Common/Models/DatabaseModels/MarketplaceUsageReport";
import MarketplaceCharge from "Common/Models/DatabaseModels/MarketplaceCharge";
import VercelMarketplaceInstallation from "Common/Models/DatabaseModels/VercelMarketplaceInstallation";
import VercelMarketplaceConnection from "Common/Models/DatabaseModels/VercelMarketplaceConnection";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import Reseller from "Common/Models/DatabaseModels/Reseller";
import ScheduledMaintenanceCustomField from "Common/Models/DatabaseModels/ScheduledMaintenanceCustomField";
import ScheduledMaintenanceNoteTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceNoteTemplate";
import ScheduledMaintenanceOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerTeam";
import ScheduledMaintenanceOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerUser";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "Common/Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import Service from "Common/Models/DatabaseModels/Service";
import ServiceOwnerTeam from "Common/Models/DatabaseModels/ServiceOwnerTeam";
import ServiceOwnerUser from "Common/Models/DatabaseModels/ServiceOwnerUser";
import ShortLink from "Common/Models/DatabaseModels/ShortLink";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
// Custom Fields API
import StatusPageCustomField from "Common/Models/DatabaseModels/StatusPageCustomField";
import StatusPageFooterLink from "Common/Models/DatabaseModels/StatusPageFooterLink";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageHeaderLink from "Common/Models/DatabaseModels/StatusPageHeaderLink";
import TelemetryIngestionKey from "Common/Models/DatabaseModels/TelemetryIngestionKey";
import TelemetryIngestionKeyRefusal from "Common/Models/DatabaseModels/TelemetryIngestionKeyRefusal";
import TelemetryIngestionTeamLabelBudget from "Common/Models/DatabaseModels/TelemetryIngestionTeamLabelBudget";
import TelemetrySourceMap from "Common/Models/DatabaseModels/TelemetrySourceMap";
import TelemetryDsym from "Common/Models/DatabaseModels/TelemetryDsym";
import IoTDeviceCredential from "Common/Models/DatabaseModels/IoTDeviceCredential";
import StatusPageHistoryChartBarColorRule from "Common/Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import StatusPageOwnerTeam from "Common/Models/DatabaseModels/StatusPageOwnerTeam";
import StatusPageOwnerUser from "Common/Models/DatabaseModels/StatusPageOwnerUser";
import StatusPagePrivateUser from "Common/Models/DatabaseModels/StatusPagePrivateUser";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import StatusPageSSO from "Common/Models/DatabaseModels/StatusPageSso";
import StatusPageOIDC from "Common/Models/DatabaseModels/StatusPageOidc";
import Team from "Common/Models/DatabaseModels/Team";
import TeamMemberCustomField from "Common/Models/DatabaseModels/TeamMemberCustomField";
import TeamPermission from "Common/Models/DatabaseModels/TeamPermission";
import CustomRole from "Common/Models/DatabaseModels/CustomRole";
import CustomRolePermission from "Common/Models/DatabaseModels/CustomRolePermission";
import TeamCustomRole from "Common/Models/DatabaseModels/TeamCustomRole";
import ApiKeyCustomRole from "Common/Models/DatabaseModels/ApiKeyCustomRole";
import TeamComplianceSetting from "Common/Models/DatabaseModels/TeamComplianceSetting";
import TelemetryUsageBilling from "Common/Models/DatabaseModels/TelemetryUsageBilling";
import UserNotificationRule from "Common/Models/DatabaseModels/UserNotificationRule";
import UserOnCallLog from "Common/Models/DatabaseModels/UserOnCallLog";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import WorkflowVersion from "Common/Models/DatabaseModels/WorkflowVersion";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import RunbookOwnerTeam from "Common/Models/DatabaseModels/RunbookOwnerTeam";
import RunbookOwnerUser from "Common/Models/DatabaseModels/RunbookOwnerUser";
import RunbookRule from "Common/Models/DatabaseModels/RunbookRule";
import AutoRemediationRule from "Common/Models/DatabaseModels/AutoRemediationRule";
import AutoRemediationSuggestion from "Common/Models/DatabaseModels/AutoRemediationSuggestion";
import AutoRemediationDecision from "Common/Models/DatabaseModels/AutoRemediationDecision";
import AIPostmortemRule from "Common/Models/DatabaseModels/AIPostmortemRule";
import RunnerJob from "Common/Models/DatabaseModels/RunnerJob";
import RunnerOwnerTeam from "Common/Models/DatabaseModels/RunnerOwnerTeam";
import RunnerOwnerUser from "Common/Models/DatabaseModels/RunnerOwnerUser";
import TeamOwnerTeam from "Common/Models/DatabaseModels/TeamOwnerTeam";
import TeamOwnerUser from "Common/Models/DatabaseModels/TeamOwnerUser";
import RunbookVariable from "Common/Models/DatabaseModels/RunbookVariable";
import ProbeOwnerTeam from "Common/Models/DatabaseModels/ProbeOwnerTeam";
import GlobalProbeSnmpTrapReport from "Common/Models/DatabaseModels/GlobalProbeSnmpTrapReport";
import ProbeOwnerUser from "Common/Models/DatabaseModels/ProbeOwnerUser";
import AIAgentOwnerTeam from "Common/Models/DatabaseModels/AIAgentOwnerTeam";
import AIAgentOwnerUser from "Common/Models/DatabaseModels/AIAgentOwnerUser";
import LlmLog from "Common/Models/DatabaseModels/LlmLog";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import KubernetesCostAllocation from "Common/Models/AnalyticsModels/KubernetesCostAllocation";
import WorkspaceNotificationLogService, {
  Service as WorkspaceNotificationLogServiceType,
} from "Common/Server/Services/WorkspaceNotificationLogService";

// scheduled maintenance template
import ScheduledMaintenanceTemplateAPI from "Common/Server/API/ScheduledMaintenanceTemplateAPI";
import ScheduledMaintenanceTemplateOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerTeam";
import ScheduledMaintenanceTemplateOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplateOwnerUser";
import ScheduledMaintenanceTemplateOwnerTeamService, {
  Service as ScheduledMaintenanceTemplateOwnerTeamServiceType,
} from "Common/Server/Services/ScheduledMaintenanceTemplateOwnerTeamService";
import ScheduledMaintenanceTemplateOwnerUserService, {
  Service as ScheduledMaintenanceTemplateOwnerUserServiceType,
} from "Common/Server/Services/ScheduledMaintenanceTemplateOwnerUserService";
import TableView from "Common/Models/DatabaseModels/TableView";
import LogSavedView from "Common/Models/DatabaseModels/LogSavedView";
import MetricSavedView from "Common/Models/DatabaseModels/MetricSavedView";
import TraceSavedView from "Common/Models/DatabaseModels/TraceSavedView";
import ExceptionSavedView from "Common/Models/DatabaseModels/ExceptionSavedView";
import LogPipeline from "Common/Models/DatabaseModels/LogPipeline";
import LogPipelineProcessor from "Common/Models/DatabaseModels/LogPipelineProcessor";
import LogDropFilter from "Common/Models/DatabaseModels/LogDropFilter";
import SecurityEventConnectionRun from "Common/Models/DatabaseModels/SecurityEventConnectionRun";
import ThreatIntelFeed from "Common/Models/DatabaseModels/ThreatIntelFeed";
import SecurityLogSource from "Common/Models/DatabaseModels/SecurityLogSource";
import SecurityTelemetrySource from "Common/Models/DatabaseModels/SecurityTelemetrySource";
import AuditLogExport from "Common/Models/DatabaseModels/AuditLogExport";
import BackupSetting from "Common/Models/DatabaseModels/BackupSetting";
import BackupRun from "Common/Models/DatabaseModels/BackupRun";
import SecurityCaseFeed from "Common/Models/DatabaseModels/SecurityCaseFeed";
import SecurityCaseNote from "Common/Models/DatabaseModels/SecurityCaseNote";
import SecurityCaseTask from "Common/Models/DatabaseModels/SecurityCaseTask";
import SecurityCaseStepCheck from "Common/Models/DatabaseModels/SecurityCaseStepCheck";
import SecurityCaseAiAction from "Common/Models/DatabaseModels/SecurityCaseAiAction";
import SecurityCasePullRequest from "Common/Models/DatabaseModels/SecurityCasePullRequest";
import DataSecurityIssuePullRequest from "Common/Models/DatabaseModels/DataSecurityIssuePullRequest";
import SecurityDetection from "Common/Models/DatabaseModels/SecurityDetection";
import SecurityPlaybook from "Common/Models/DatabaseModels/SecurityPlaybook";
import SecurityBlockEnforcement from "Common/Models/DatabaseModels/SecurityBlockEnforcement";
import SecurityAutomaticResponseAction from "Common/Models/DatabaseModels/SecurityAutomaticResponseAction";
import SecurityBlocklistFeedFetch from "Common/Models/DatabaseModels/SecurityBlocklistFeedFetch";
import SecurityEntityRisk from "Common/Models/DatabaseModels/SecurityEntityRisk";
import DataSecurityAPI from "Common/Server/API/DataSecurityAPI";
import DataObservabilityAPI from "Common/Server/API/DataObservabilityAPI";
import DataStoreFinding from "Common/Models/DatabaseModels/DataStoreFinding";
import DataStoreAccess from "Common/Models/DatabaseModels/DataStoreAccess";
import DataStoreFeed from "Common/Models/DatabaseModels/DataStoreFeed";
import DataStoreOwnerUser from "Common/Models/DatabaseModels/DataStoreOwnerUser";
import DataStoreOwnerTeam from "Common/Models/DatabaseModels/DataStoreOwnerTeam";
import DataStoreOwnerRule from "Common/Models/DatabaseModels/DataStoreOwnerRule";
import DataStoreLabelRule from "Common/Models/DatabaseModels/DataStoreLabelRule";
import DataSecurityFlow from "Common/Models/DatabaseModels/DataSecurityFlow";
import DataSecurityIdentity from "Common/Models/DatabaseModels/DataSecurityIdentity";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import DataSecurityIssueFeed from "Common/Models/DatabaseModels/DataSecurityIssueFeed";
import DataSecurityAiProposal from "Common/Models/DatabaseModels/DataSecurityAiProposal";
import DataSecurityAiDecision from "Common/Models/DatabaseModels/DataSecurityAiDecision";
import DataSecurityScan from "Common/Models/DatabaseModels/DataSecurityScan";
import DataSecurityCheckSetting from "Common/Models/DatabaseModels/DataSecurityCheckSetting";
import DataSecurityComplianceSetting from "Common/Models/DatabaseModels/DataSecurityComplianceSetting";
import DataSecurityResidencyRule from "Common/Models/DatabaseModels/DataSecurityResidencyRule";
import DataSecuritySetting from "Common/Models/DatabaseModels/DataSecuritySetting";
import DataAssetFeed from "Common/Models/DatabaseModels/DataAssetFeed";
import DataAssetUsage from "Common/Models/DatabaseModels/DataAssetUsage";
import DataCheck from "Common/Models/DatabaseModels/DataCheck";
import DataPipeline from "Common/Models/DatabaseModels/DataPipeline";
import DataPipelineRun from "Common/Models/DatabaseModels/DataPipelineRun";
import DataProduct from "Common/Models/DatabaseModels/DataProduct";
import DataBiConnection from "Common/Models/DatabaseModels/DataBiConnection";
import DataDashboard from "Common/Models/DatabaseModels/DataDashboard";
import DataWarehouseJob from "Common/Models/DatabaseModels/DataWarehouseJob";
import DataReconciliation from "Common/Models/DatabaseModels/DataReconciliation";
import DataIssueReport from "Common/Models/DatabaseModels/DataIssueReport";
import DataAssetOwnerUser from "Common/Models/DatabaseModels/DataAssetOwnerUser";
import DataAssetOwnerTeam from "Common/Models/DatabaseModels/DataAssetOwnerTeam";
import DataAssetOwnerRule from "Common/Models/DatabaseModels/DataAssetOwnerRule";
import DataPipelineOwnerUser from "Common/Models/DatabaseModels/DataPipelineOwnerUser";
import DataPipelineOwnerTeam from "Common/Models/DatabaseModels/DataPipelineOwnerTeam";
import DataPipelineOwnerRule from "Common/Models/DatabaseModels/DataPipelineOwnerRule";
import DataAssetLabelRule from "Common/Models/DatabaseModels/DataAssetLabelRule";
import DataObservabilitySetting from "Common/Models/DatabaseModels/DataObservabilitySetting";
import DataAssetLineage from "Common/Models/DatabaseModels/DataAssetLineage";
import DataAlert from "Common/Models/DatabaseModels/DataAlert";
import SecurityEntityCriticality from "Common/Models/DatabaseModels/SecurityEntityCriticality";
import SecurityCasePriority from "Common/Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseStatus from "Common/Models/DatabaseModels/SecurityCaseStatus";
import SecurityCaseNoteTemplate from "Common/Models/DatabaseModels/SecurityCaseNoteTemplate";
import SecurityCaseCustomField from "Common/Models/DatabaseModels/SecurityCaseCustomField";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import MetricPipelineRule from "Common/Models/DatabaseModels/MetricPipelineRule";
import MetricRecordingRule from "Common/Models/DatabaseModels/MetricRecordingRule";
import TracePipeline from "Common/Models/DatabaseModels/TracePipeline";
import TracePipelineProcessor from "Common/Models/DatabaseModels/TracePipelineProcessor";
import TraceDropFilter from "Common/Models/DatabaseModels/TraceDropFilter";
import TraceScrubRule from "Common/Models/DatabaseModels/TraceScrubRule";
import TraceRecordingRule from "Common/Models/DatabaseModels/TraceRecordingRule";
import LogRecordingRule from "Common/Models/DatabaseModels/LogRecordingRule";

import IncidentFeed from "Common/Models/DatabaseModels/IncidentFeed";
import AlertFeed from "Common/Models/DatabaseModels/AlertFeed";
import ScheduledMaintenanceFeed from "Common/Models/DatabaseModels/ScheduledMaintenanceFeed";

import IncidentFeedService, {
  Service as IncidentFeedServiceType,
} from "Common/Server/Services/IncidentFeedService";

import AlertFeedService, {
  Service as AlertFeedServiceType,
} from "Common/Server/Services/AlertFeedService";

import ScheduledMaintenanceFeedService, {
  Service as ScheduledMaintenanceFeedServiceType,
} from "Common/Server/Services/ScheduledMaintenanceFeedService";

import SlackAPI from "Common/Server/API/SlackAPI";
import MicrosoftTeamsAPI from "Common/Server/API/MicrosoftTeamsAPI";
import MattermostAPI from "Common/Server/API/MattermostAPI";
import MatrixAPI from "Common/Server/API/MatrixAPI";
import GitHubAPI from "Common/Server/API/GitHubAPI";
import VideoCallOAuthAPI from "Common/Server/API/VideoCallOAuthAPI";

import WorkspaceProjectAuthToken from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceProjectAuthTokenService, {
  Service as WorkspaceProjectAuthTokenServiceType,
} from "Common/Server/Services/WorkspaceProjectAuthTokenService";

import WorkspaceUserAuthToken from "Common/Models/DatabaseModels/WorkspaceUserAuthToken";

import WorkspaceUserAuthTokenService, {
  Service as WorkspaceUserAuthTokenServiceType,
} from "Common/Server/Services/WorkspaceUserAuthTokenService";

import WorkspaceSetting from "Common/Models/DatabaseModels/WorkspaceSetting";
import WorkspaceSettingService, {
  Service as WorkspaceSettingServiceType,
} from "Common/Server/Services/WorkspaceSettingService";

import MonitorFeed from "Common/Models/DatabaseModels/MonitorFeed";
import MonitorFeedService, {
  Service as MonitorFeedServiceType,
} from "Common/Server/Services/MonitorFeedService";
import KubernetesClusterFeed from "Common/Models/DatabaseModels/KubernetesClusterFeed";
import KubernetesClusterFeedService, {
  Service as KubernetesClusterFeedServiceType,
} from "Common/Server/Services/KubernetesClusterFeedService";
import DockerHostFeed from "Common/Models/DatabaseModels/DockerHostFeed";
import DockerHostFeedService, {
  Service as DockerHostFeedServiceType,
} from "Common/Server/Services/DockerHostFeedService";
import DockerSwarmClusterFeed from "Common/Models/DatabaseModels/DockerSwarmClusterFeed";
import DockerSwarmClusterFeedService, {
  Service as DockerSwarmClusterFeedServiceType,
} from "Common/Server/Services/DockerSwarmClusterFeedService";
import CephClusterFeed from "Common/Models/DatabaseModels/CephClusterFeed";
import CephClusterFeedService, {
  Service as CephClusterFeedServiceType,
} from "Common/Server/Services/CephClusterFeedService";
import StorageArrayFeed from "Common/Models/DatabaseModels/StorageArrayFeed";
import StorageArrayFeedService, {
  Service as StorageArrayFeedServiceType,
} from "Common/Server/Services/StorageArrayFeedService";
import XcpNgPoolFeed from "Common/Models/DatabaseModels/XcpNgPoolFeed";
import XcpNgPoolFeedService, {
  Service as XcpNgPoolFeedServiceType,
} from "Common/Server/Services/XcpNgPoolFeedService";
import DatabaseServerFeed from "Common/Models/DatabaseModels/DatabaseServerFeed";
import DatabaseServerFeedService, {
  Service as DatabaseServerFeedServiceType,
} from "Common/Server/Services/DatabaseServerFeedService";
import PodmanHostFeed from "Common/Models/DatabaseModels/PodmanHostFeed";
import PodmanHostFeedService, {
  Service as PodmanHostFeedServiceType,
} from "Common/Server/Services/PodmanHostFeedService";
import ProxmoxClusterFeed from "Common/Models/DatabaseModels/ProxmoxClusterFeed";
import OpenStackCloudFeed from "Common/Models/DatabaseModels/OpenStackCloudFeed";
import ProxmoxClusterFeedService, {
  Service as ProxmoxClusterFeedServiceType,
} from "Common/Server/Services/ProxmoxClusterFeedService";
import OpenStackCloudFeedService, {
  Service as OpenStackCloudFeedServiceType,
} from "Common/Server/Services/OpenStackCloudFeedService";
import VMwareVCenterFeed from "Common/Models/DatabaseModels/VMwareVCenterFeed";
import VMwareVCenterFeedService, {
  Service as VMwareVCenterFeedServiceType,
} from "Common/Server/Services/VMwareVCenterFeedService";
import HostFeed from "Common/Models/DatabaseModels/HostFeed";
import HostFeedService, {
  Service as HostFeedServiceType,
} from "Common/Server/Services/HostFeedService";
import CloudResourceFeed from "Common/Models/DatabaseModels/CloudResourceFeed";
import CloudAccountFeed from "Common/Models/DatabaseModels/CloudAccountFeed";
import CloudAccountFeedService, {
  Service as CloudAccountFeedServiceType,
} from "Common/Server/Services/CloudAccountFeedService";
import CloudRequiredTagAPI from "Common/Server/API/CloudRequiredTagAPI";
import CloudTagCoverageDay from "Common/Models/DatabaseModels/CloudTagCoverageDay";
import CloudTagCoverageDayService, {
  Service as CloudTagCoverageDayServiceType,
} from "Common/Server/Services/CloudTagCoverageDayService";
import CloudTagFinding from "Common/Models/DatabaseModels/CloudTagFinding";
import CloudTagFindingService, {
  Service as CloudTagFindingServiceType,
} from "Common/Server/Services/CloudTagFindingService";
import CloudTagSetting from "Common/Models/DatabaseModels/CloudTagSetting";
import CloudTagSettingService, {
  Service as CloudTagSettingServiceType,
} from "Common/Server/Services/CloudTagSettingService";
import CloudCommitment from "Common/Models/DatabaseModels/CloudCommitment";
import CloudCommitmentService, {
  Service as CloudCommitmentServiceType,
} from "Common/Server/Services/CloudCommitmentService";
import CloudCostSetting from "Common/Models/DatabaseModels/CloudCostSetting";
import CloudCostSettingService, {
  Service as CloudCostSettingServiceType,
} from "Common/Server/Services/CloudCostSettingService";
import CloudCostRecommendation from "Common/Models/DatabaseModels/CloudCostRecommendation";
import CloudCostRecommendationService, {
  Service as CloudCostRecommendationServiceType,
} from "Common/Server/Services/CloudCostRecommendationService";
import CloudOffHoursSchedule from "Common/Models/DatabaseModels/CloudOffHoursSchedule";
import CloudOffHoursScheduleService, {
  Service as CloudOffHoursScheduleServiceType,
} from "Common/Server/Services/CloudOffHoursScheduleService";
import CloudSavingsAPI from "Common/Server/API/CloudSavingsAPI";
import CloudResourceFeedService, {
  Service as CloudResourceFeedServiceType,
} from "Common/Server/Services/CloudResourceFeedService";
import ServiceFeed from "Common/Models/DatabaseModels/ServiceFeed";
import ServiceFeedService, {
  Service as ServiceFeedServiceType,
} from "Common/Server/Services/ServiceFeedService";
import ServiceAINote from "Common/Models/DatabaseModels/ServiceAINote";
import ServiceAINoteService, {
  Service as ServiceAINoteServiceType,
} from "Common/Server/Services/ServiceAINoteService";
import ServiceKnowledgeAPI from "Common/Server/API/ServiceKnowledgeAPI";

// MetricType.
import MetricTypeService, {
  Service as MetricTypeServiceType,
} from "Common/Server/Services/MetricTypeService";
import MetricType from "Common/Models/DatabaseModels/MetricType";

import OnCallDutyPolicyAPI from "Common/Server/API/OnCallDutyPolicyAPI";
import OnCallReadinessAPI from "Common/Server/API/OnCallReadinessAPI";
import SharedNamesAPI from "Common/Server/API/SharedNamesAPI";
import UniqueNamesAPI from "Common/Server/API/UniqueNamesAPI";
import OnCallTestPageAPI from "Common/Server/API/OnCallTestPageAPI";
import PagingLadderAPI from "Common/Server/API/PagingLadderAPI";
import WhoIsToldAPI from "Common/Server/API/WhoIsToldAPI";
import WhoWasToldAPI from "Common/Server/API/WhoWasToldAPI";
import SetupHealthAPI from "Common/Server/API/SetupHealthAPI";
import ProjectCanSendAPI from "Common/Server/API/ProjectCanSendAPI";
import ProjectServerImpactAPI from "Common/Server/API/ProjectServerImpactAPI";
import SecurityTrustedProxiesAPI from "Common/Server/API/SecurityTrustedProxiesAPI";
import UsedByAPI from "Common/Server/API/UsedByAPI";
import WelcomeChecklistAPI from "Common/Server/API/WelcomeChecklistAPI";
import GuidedSetupRunAPI from "Common/Server/API/GuidedSetupRunAPI";
import MemberOnboardingAPI from "Common/Server/API/MemberOnboardingAPI";
import ProjectProductsAPI from "Common/Server/API/ProjectProductsAPI";
import TelemetryUsageAPI from "Common/Server/API/TelemetryUsageAPI";
import ProductFeedbackAPI from "Common/Server/API/ProductFeedbackAPI";
import TelemetryIngestionBudgetAPI from "Common/Server/API/TelemetryIngestionBudgetAPI";
import ToolImportAPI from "Common/Server/API/ToolImportAPI";
import NetworkDeviceDiscoveryImportAPI from "Common/Server/API/NetworkDeviceDiscoveryImportAPI";
import MonitorTemplateChangeAPI from "Common/Server/API/MonitorTemplateChangeAPI";
import NetworkDeviceDiscoveryScanRunAPI from "Common/Server/API/NetworkDeviceDiscoveryScanRunAPI";
import NetworkDeviceNamingAPI from "Common/Server/API/NetworkDeviceNamingAPI";
import NetworkDiscoveredDeviceAPI from "Common/Server/API/NetworkDiscoveredDeviceAPI";
import NetworkDeviceRefreshAPI from "Common/Server/API/NetworkDeviceRefreshAPI";
import NetworkEmptySitesAPI from "Common/Server/API/NetworkEmptySitesAPI";
import NetworkDeviceWatchingMonitorsAPI from "Common/Server/API/NetworkDeviceWatchingMonitorsAPI";
import NetworkDeviceUntiedMonitorsAPI from "Common/Server/API/NetworkDeviceUntiedMonitorsAPI";
import OnCallCalendarAPI from "Common/Server/API/OnCallCalendarAPI";
import ScheduledMaintenanceCalendarAPI from "Common/Server/API/ScheduledMaintenanceCalendarAPI";
import ScheduledMaintenanceExternalCalendarAPI from "Common/Server/API/ScheduledMaintenanceExternalCalendarAPI";
import HolidayCalendarAPI from "Common/Server/API/HolidayCalendarAPI";
import OnCallScheduleTimelineAPI from "Common/Server/API/OnCallScheduleTimelineAPI";
import WorkspaceChannelLinkAPI from "Common/Server/API/WorkspaceChannelLinkAPI";
import WorkspaceChannelMembersAPI from "Common/Server/API/WorkspaceChannelMembersAPI";
import FormFollowUpRecordAPI from "Common/Server/API/FormFollowUpRecordAPI";
import WorkspaceAskToConnectAPI from "Common/Server/API/WorkspaceAskToConnectAPI";
import OnCallPagePassOnAPI from "Common/Server/API/OnCallPagePassOnAPI";
import UserNotificationMethodAdminAPI from "Common/Server/API/UserNotificationMethodAdminAPI";

import OnCallDutyPolicyFeed from "Common/Models/DatabaseModels/OnCallDutyPolicyFeed";
import OnCallDutyPolicyFeedService, {
  Service as OnCallDutyPolicyFeedServiceType,
} from "Common/Server/Services/OnCallDutyPolicyFeedService";

import OnCallDutyPolicyOwnerTeam from "Common/Models/DatabaseModels/OnCallDutyPolicyOwnerTeam";
import OnCallDutyPolicyOwnerTeamService, {
  Service as OnCallDutyPolicyOwnerTeamServiceType,
} from "Common/Server/Services/OnCallDutyPolicyOwnerTeamService";

import OnCallDutyPolicyOwnerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyOwnerUser";
import OnCallDutyPolicyOwnerUserService, {
  Service as OnCallDutyPolicyOwnerUserServiceType,
} from "Common/Server/Services/OnCallDutyPolicyOwnerUserService";

import OnCallDutyPolicyScheduleOwnerTeam from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleOwnerTeam";
import OnCallDutyPolicyScheduleOwnerTeamService, {
  Service as OnCallDutyPolicyScheduleOwnerTeamServiceType,
} from "Common/Server/Services/OnCallDutyPolicyScheduleOwnerTeamService";

import OnCallDutyPolicyScheduleOwnerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleOwnerUser";
import OnCallDutyPolicyScheduleOwnerUserService, {
  Service as OnCallDutyPolicyScheduleOwnerUserServiceType,
} from "Common/Server/Services/OnCallDutyPolicyScheduleOwnerUserService";

import OnCallDutyPolicyLabelRule from "Common/Models/DatabaseModels/OnCallDutyPolicyLabelRule";
import OnCallDutyPolicyLabelRuleService, {
  Service as OnCallDutyPolicyLabelRuleServiceType,
} from "Common/Server/Services/OnCallDutyPolicyLabelRuleService";

import OnCallDutyPolicyOwnerRule from "Common/Models/DatabaseModels/OnCallDutyPolicyOwnerRule";
import OnCallDutyPolicyOwnerRuleService, {
  Service as OnCallDutyPolicyOwnerRuleServiceType,
} from "Common/Server/Services/OnCallDutyPolicyOwnerRuleService";

import OnCallDutyPolicyScheduleLabelRule from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLabelRule";
import OnCallDutyPolicyScheduleLabelRuleService, {
  Service as OnCallDutyPolicyScheduleLabelRuleServiceType,
} from "Common/Server/Services/OnCallDutyPolicyScheduleLabelRuleService";

import OnCallDutyPolicyScheduleOwnerRule from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleOwnerRule";
import OnCallDutyPolicyScheduleOwnerRuleService, {
  Service as OnCallDutyPolicyScheduleOwnerRuleServiceType,
} from "Common/Server/Services/OnCallDutyPolicyScheduleOwnerRuleService";

import IncomingCallPolicyOwnerTeam from "Common/Models/DatabaseModels/IncomingCallPolicyOwnerTeam";
import IncomingCallPolicyOwnerTeamService, {
  Service as IncomingCallPolicyOwnerTeamServiceType,
} from "Common/Server/Services/IncomingCallPolicyOwnerTeamService";

import IncomingCallPolicyOwnerUser from "Common/Models/DatabaseModels/IncomingCallPolicyOwnerUser";
import IncomingCallPolicyOwnerUserService, {
  Service as IncomingCallPolicyOwnerUserServiceType,
} from "Common/Server/Services/IncomingCallPolicyOwnerUserService";

import IncomingCallPolicyLabelRule from "Common/Models/DatabaseModels/IncomingCallPolicyLabelRule";
import IncomingCallPolicyLabelRuleService, {
  Service as IncomingCallPolicyLabelRuleServiceType,
} from "Common/Server/Services/IncomingCallPolicyLabelRuleService";

import IncomingCallPolicyOwnerRule from "Common/Models/DatabaseModels/IncomingCallPolicyOwnerRule";
import IncomingCallPolicyOwnerRuleService, {
  Service as IncomingCallPolicyOwnerRuleServiceType,
} from "Common/Server/Services/IncomingCallPolicyOwnerRuleService";
import MonitorLog from "Common/Models/AnalyticsModels/MonitorLog";
import MonitorLogService, {
  Service as MonitorLogServiceType,
} from "Common/Server/Services/MonitorLogService";

//OnCallDutyPolicyTimeLog: its table's routes, and User On-Call Time's (#12444).
import OnCallDutyPolicyTimeLogAPI from "Common/Server/API/OnCallDutyPolicyTimeLogAPI";

// statu spage announcement templates
import StatusPageAnnouncementTemplate from "Common/Models/DatabaseModels/StatusPageAnnouncementTemplate";
import StatusPageAnnouncementTemplateService, {
  Service as StatusPageAnnouncementTemplateServiceType,
} from "Common/Server/Services/StatusPageAnnouncementTemplateService";

// status page subscriber notification templates
import StatusPageSubscriberNotificationTemplate from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationTemplateService, {
  Service as StatusPageSubscriberNotificationTemplateServiceType,
} from "Common/Server/Services/StatusPageSubscriberNotificationTemplateService";

// status page subscriber notification template status page (linking table)
import StatusPageSubscriberNotificationTemplateStatusPage from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplateStatusPage";
import StatusPageSubscriberNotificationTemplateStatusPageService, {
  Service as StatusPageSubscriberNotificationTemplateStatusPageServiceType,
} from "Common/Server/Services/StatusPageSubscriberNotificationTemplateStatusPageService";

// ProjectSCIM
import ProjectSCIM from "Common/Models/DatabaseModels/ProjectSCIM";
import ProjectSCIMService, {
  Service as ProjectSCIMServiceType,
} from "Common/Server/Services/ProjectSCIMService";

// StatusPageSCIM
import StatusPageSCIM from "Common/Models/DatabaseModels/StatusPageSCIM";
import StatusPageSCIMService, {
  Service as StatusPageSCIMServiceType,
} from "Common/Server/Services/StatusPageSCIMService";

// NetworkDevice
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkDeviceService, {
  Service as NetworkDeviceServiceType,
} from "Common/Server/Services/NetworkDeviceService";

// NetworkInterface
import NetworkInterface from "Common/Models/DatabaseModels/NetworkInterface";
import NetworkInterfaceService, {
  Service as NetworkInterfaceServiceType,
} from "Common/Server/Services/NetworkInterfaceService";

// NetworkDeviceOwnerUser
import NetworkDeviceOwnerUser from "Common/Models/DatabaseModels/NetworkDeviceOwnerUser";
import NetworkDeviceOwnerUserService, {
  Service as NetworkDeviceOwnerUserServiceType,
} from "Common/Server/Services/NetworkDeviceOwnerUserService";

// NetworkDeviceOwnerTeam
import NetworkDeviceOwnerTeam from "Common/Models/DatabaseModels/NetworkDeviceOwnerTeam";
import NetworkDeviceOwnerTeamService, {
  Service as NetworkDeviceOwnerTeamServiceType,
} from "Common/Server/Services/NetworkDeviceOwnerTeamService";

// NetworkSiteOwnerUser and NetworkSiteOwnerTeam (#10188)
import NetworkSiteOwnerUser from "Common/Models/DatabaseModels/NetworkSiteOwnerUser";
import NetworkSiteOwnerUserService, {
  Service as NetworkSiteOwnerUserServiceType,
} from "Common/Server/Services/NetworkSiteOwnerUserService";
import NetworkSiteOwnerTeam from "Common/Models/DatabaseModels/NetworkSiteOwnerTeam";
import NetworkSiteOwnerTeamService, {
  Service as NetworkSiteOwnerTeamServiceType,
} from "Common/Server/Services/NetworkSiteOwnerTeamService";

// NetworkDeviceOwnerRule
import NetworkDeviceOwnerRule from "Common/Models/DatabaseModels/NetworkDeviceOwnerRule";
import NetworkDeviceOwnerRuleService, {
  Service as NetworkDeviceOwnerRuleServiceType,
} from "Common/Server/Services/NetworkDeviceOwnerRuleService";

// NetworkDeviceLabelRule
import NetworkDeviceLabelRule from "Common/Models/DatabaseModels/NetworkDeviceLabelRule";
import NetworkDeviceLabelRuleService, {
  Service as NetworkDeviceLabelRuleServiceType,
} from "Common/Server/Services/NetworkDeviceLabelRuleService";

// NetworkDeviceAutoImportRule
import NetworkDeviceAutoImportRule from "Common/Models/DatabaseModels/NetworkDeviceAutoImportRule";
import NetworkDeviceAutoImportRuleService, {
  Service as NetworkDeviceAutoImportRuleServiceType,
} from "Common/Server/Services/NetworkDeviceAutoImportRuleService";

// NetworkDeviceRole
import NetworkDeviceRole from "Common/Models/DatabaseModels/NetworkDeviceRole";
import NetworkDeviceRoleService, {
  Service as NetworkDeviceRoleServiceType,
} from "Common/Server/Services/NetworkDeviceRoleService";

// NetworkSnmpCredentialProfile
import NetworkSnmpCredentialProfile from "Common/Models/DatabaseModels/NetworkSnmpCredentialProfile";
import NetworkSnmpCredentialProfileService, {
  Service as NetworkSnmpCredentialProfileServiceType,
} from "Common/Server/Services/NetworkSnmpCredentialProfileService";

// NetworkAlertPolicy
import NetworkAlertPolicy from "Common/Models/DatabaseModels/NetworkAlertPolicy";
import NetworkAlertPolicyService, {
  Service as NetworkAlertPolicyServiceType,
} from "Common/Server/Services/NetworkAlertPolicyService";

// NetworkDeviceOidTemplate
import NetworkDeviceOidTemplate from "Common/Models/DatabaseModels/NetworkDeviceOidTemplate";
import NetworkDeviceOidTemplateService, {
  Service as NetworkDeviceOidTemplateServiceType,
} from "Common/Server/Services/NetworkDeviceOidTemplateService";

// NetworkDeviceDiscoveryScan
import NetworkDeviceDiscoveryScan from "Common/Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import NetworkDeviceDiscoveryScanService, {
  Service as NetworkDeviceDiscoveryScanServiceType,
} from "Common/Server/Services/NetworkDeviceDiscoveryScanService";

// NetworkDeviceDiagnostic
import NetworkDeviceDiagnostic from "Common/Models/DatabaseModels/NetworkDeviceDiagnostic";
import NetworkDeviceDiagnosticService, {
  Service as NetworkDeviceDiagnosticServiceType,
} from "Common/Server/Services/NetworkDeviceDiagnosticService";

// NetworkSite
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import NetworkSiteService, {
  Service as NetworkSiteServiceType,
} from "Common/Server/Services/NetworkSiteService";

// NetworkEndpoint
import NetworkEndpoint from "Common/Models/DatabaseModels/NetworkEndpoint";
import NetworkEndpointService, {
  Service as NetworkEndpointServiceType,
} from "Common/Server/Services/NetworkEndpointService";

// NetworkSiteType
import NetworkSiteType from "Common/Models/DatabaseModels/NetworkSiteType";
import NetworkSiteTypeService, {
  Service as NetworkSiteTypeServiceType,
} from "Common/Server/Services/NetworkSiteTypeService";

// RecommendationDismissal
import RecommendationDismissal from "Common/Models/DatabaseModels/RecommendationDismissal";
import RecommendationDismissalService, {
  Service as RecommendationDismissalServiceType,
} from "Common/Server/Services/RecommendationDismissalService";

// NetworkSiteStatusTimeline
import NetworkSiteStatusTimeline from "Common/Models/DatabaseModels/NetworkSiteStatusTimeline";
import NetworkSiteStatusTimelineService, {
  Service as NetworkSiteStatusTimelineServiceType,
} from "Common/Server/Services/NetworkSiteStatusTimelineService";

// NetworkSiteLink
import NetworkSiteLink from "Common/Models/DatabaseModels/NetworkSiteLink";
import NetworkSiteLinkService, {
  Service as NetworkSiteLinkServiceType,
} from "Common/Server/Services/NetworkSiteLinkService";

// NetworkDeviceLink
import NetworkDeviceLink from "Common/Models/DatabaseModels/NetworkDeviceLink";
import NetworkDeviceLinkService, {
  Service as NetworkDeviceLinkServiceType,
} from "Common/Server/Services/NetworkDeviceLinkService";

// NetworkDeviceLinkRule
import NetworkDeviceLinkRule from "Common/Models/DatabaseModels/NetworkDeviceLinkRule";
import NetworkDeviceLinkRuleService, {
  Service as NetworkDeviceLinkRuleServiceType,
} from "Common/Server/Services/NetworkDeviceLinkRuleService";

// NetworkTopologySuppression
import NetworkTopologySuppression from "Common/Models/DatabaseModels/NetworkTopologySuppression";
import NetworkTopologySuppressionService, {
  Service as NetworkTopologySuppressionServiceType,
} from "Common/Server/Services/NetworkTopologySuppressionService";

// NetworkSiteAssignmentRule
import NetworkSiteAssignmentRule from "Common/Models/DatabaseModels/NetworkSiteAssignmentRule";
import NetworkSiteAssignmentRuleService, {
  Service as NetworkSiteAssignmentRuleServiceType,
} from "Common/Server/Services/NetworkSiteAssignmentRuleService";

// NetworkDeviceNamingRule
import NetworkDeviceNamingRule from "Common/Models/DatabaseModels/NetworkDeviceNamingRule";
import NetworkDeviceNamingRuleService, {
  Service as NetworkDeviceNamingRuleServiceType,
} from "Common/Server/Services/NetworkDeviceNamingRuleService";

// NetworkAddressName
import NetworkAddressName from "Common/Models/DatabaseModels/NetworkAddressName";
import NetworkAddressNameService, {
  Service as NetworkAddressNameServiceType,
} from "Common/Server/Services/NetworkAddressNameService";

// Open API Spec
import OpenAPI from "Common/Server/API/OpenAPI";

const BaseAPIFeatureSet: FeatureSet = {
  init: async (): Promise<void> => {
    const app: ExpressApplication = Express.getExpressApp();

    const APP_NAME: string = "api";

    /*
     * The Runbook Agent became the Runner, and its CRUD paths moved with it.
     * Those paths are a public contract — anything scripted against
     * /api/runbook-agent would break on deploy — so the old prefixes are
     * rewritten onto the new ones here, ahead of every route that could match
     * them. Rewriting rather than redirecting keeps it a single request, which
     * matters for the POST-bodied endpoints this API is mostly made of.
     *
     * Prefix-anchored and boundary-checked: "/runbook-agent-job" must not be
     * caught by the "/runbook-agent" rule and rewritten to "/runner-job" by
     * accident, so longer prefixes are listed first and a match must be
     * followed by "/" or the end of the path.
     */
    const LEGACY_PATH_REWRITES: ReadonlyArray<[string, string]> = [
      ["/runbook-agent-owner-team", "/runner-owner-team"],
      ["/runbook-agent-owner-user", "/runner-owner-user"],
      ["/runbook-agent-job", "/runner-job"],
      ["/runbook-agent", "/runner"],
    ];

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      (
        req: ExpressRequest,
        _res: ExpressResponse,
        next: NextFunction,
      ): void => {
        for (const [legacy, current] of LEGACY_PATH_REWRITES) {
          if (
            req.url === legacy ||
            req.url.startsWith(`${legacy}/`) ||
            req.url.startsWith(`${legacy}?`)
          ) {
            req.url = current + req.url.slice(legacy.length);
            break;
          }
        }

        next();
      },
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AcmeChallengeAPI().getRouter(),
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, OpenAPI.getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<MonitorLog, MonitorLogServiceType>(
        MonitorLog,
        MonitorLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<AlertState, AlertStateServiceType>(
        AlertState,
        AlertStateService,
      ).getRouter(),
    );

    // Inventory: the estate catalog, its relationship graph and its custom fields.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<InventoryItem, InventoryItemServiceType>(
        InventoryItem,
        InventoryItemServiceInstance,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        InventoryItemRelationship,
        InventoryItemRelationshipServiceType
      >(
        InventoryItemRelationship,
        InventoryItemRelationshipServiceInstance,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        InventoryItemCustomField,
        InventoryItemCustomFieldServiceType
      >(
        InventoryItemCustomField,
        InventoryItemCustomFieldServiceInstance,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        ServiceCustomField,
        ServiceCustomFieldServiceType
      >(ServiceCustomField, ServiceCustomFieldServiceInstance).getRouter(),
    );

    /*
     * The Inventory Overview's counts and "Recently added" rows. Safe beside
     * the InventoryItem CRUD router: the only single-segment routes BaseAPI
     * registers under `/inventory-item` are PUT and DELETE `/:id`, so a POST
     * to `/overview` is never mistaken for an item id.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new InventoryOverviewAPI().getRouter(),
    );

    // What the Inventory list's Cluster, Host and Datacenter chips offer (#11470).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new InventoryPlacementOptionsAPI().getRouter(),
    );

    // Project SCIM
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProjectSCIM, ProjectSCIMServiceType>(
        ProjectSCIM,
        ProjectSCIMService,
      ).getRouter(),
    );

    // Status Page SCIM
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageSCIM, StatusPageSCIMServiceType>(
        StatusPageSCIM,
        StatusPageSCIMService,
      ).getRouter(),
    );

    // status page announcement templates
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        StatusPageAnnouncementTemplate,
        StatusPageAnnouncementTemplateServiceType
      >(
        StatusPageAnnouncementTemplate,
        StatusPageAnnouncementTemplateService,
      ).getRouter(),
    );

    // status page subscriber notification templates
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        StatusPageSubscriberNotificationTemplate,
        StatusPageSubscriberNotificationTemplateServiceType
      >(
        StatusPageSubscriberNotificationTemplate,
        StatusPageSubscriberNotificationTemplateService,
      ).getRouter(),
    );

    // status page subscriber notification template status page (linking table)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        StatusPageSubscriberNotificationTemplateStatusPage,
        StatusPageSubscriberNotificationTemplateStatusPageServiceType
      >(
        StatusPageSubscriberNotificationTemplateStatusPage,
        StatusPageSubscriberNotificationTemplateStatusPageService,
      ).getRouter(),
    );

    // OnCallDutyPolicyTimeLogAPI: the CRUD routes, and minutes on call by person (#12444).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new OnCallDutyPolicyTimeLogAPI().getRouter(),
    );

    // on-call policy owner user.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyOwnerUser,
        OnCallDutyPolicyOwnerUserServiceType
      >(
        OnCallDutyPolicyOwnerUser,
        OnCallDutyPolicyOwnerUserService,
      ).getRouter(),
    );

    // on-call policy owner team.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyOwnerTeam,
        OnCallDutyPolicyOwnerTeamServiceType
      >(
        OnCallDutyPolicyOwnerTeam,
        OnCallDutyPolicyOwnerTeamService,
      ).getRouter(),
    );

    // on-call schedule owner user.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyScheduleOwnerUser,
        OnCallDutyPolicyScheduleOwnerUserServiceType
      >(
        OnCallDutyPolicyScheduleOwnerUser,
        OnCallDutyPolicyScheduleOwnerUserService,
      ).getRouter(),
    );

    // on-call schedule owner team.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyScheduleOwnerTeam,
        OnCallDutyPolicyScheduleOwnerTeamServiceType
      >(
        OnCallDutyPolicyScheduleOwnerTeam,
        OnCallDutyPolicyScheduleOwnerTeamService,
      ).getRouter(),
    );

    // on-call policy label rule.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyLabelRule,
        OnCallDutyPolicyLabelRuleServiceType
      >(
        OnCallDutyPolicyLabelRule,
        OnCallDutyPolicyLabelRuleService,
      ).getRouter(),
    );

    // on-call policy owner rule.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyOwnerRule,
        OnCallDutyPolicyOwnerRuleServiceType
      >(
        OnCallDutyPolicyOwnerRule,
        OnCallDutyPolicyOwnerRuleService,
      ).getRouter(),
    );

    // on-call schedule label rule.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyScheduleLabelRule,
        OnCallDutyPolicyScheduleLabelRuleServiceType
      >(
        OnCallDutyPolicyScheduleLabelRule,
        OnCallDutyPolicyScheduleLabelRuleService,
      ).getRouter(),
    );

    // on-call schedule owner rule.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyScheduleOwnerRule,
        OnCallDutyPolicyScheduleOwnerRuleServiceType
      >(
        OnCallDutyPolicyScheduleOwnerRule,
        OnCallDutyPolicyScheduleOwnerRuleService,
      ).getRouter(),
    );

    // incoming call policy owner user.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncomingCallPolicyOwnerUser,
        IncomingCallPolicyOwnerUserServiceType
      >(
        IncomingCallPolicyOwnerUser,
        IncomingCallPolicyOwnerUserService,
      ).getRouter(),
    );

    // incoming call policy owner team.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncomingCallPolicyOwnerTeam,
        IncomingCallPolicyOwnerTeamServiceType
      >(
        IncomingCallPolicyOwnerTeam,
        IncomingCallPolicyOwnerTeamService,
      ).getRouter(),
    );

    // incoming call policy label rule.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncomingCallPolicyLabelRule,
        IncomingCallPolicyLabelRuleServiceType
      >(
        IncomingCallPolicyLabelRule,
        IncomingCallPolicyLabelRuleService,
      ).getRouter(),
    );

    // incoming call policy owner rule.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncomingCallPolicyOwnerRule,
        IncomingCallPolicyOwnerRuleServiceType
      >(
        IncomingCallPolicyOwnerRule,
        IncomingCallPolicyOwnerRuleService,
      ).getRouter(),
    );

    // on-call policy feed.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OnCallDutyPolicyFeed, OnCallDutyPolicyFeedServiceType>(
        OnCallDutyPolicyFeed,
        OnCallDutyPolicyFeedService,
      ).getRouter(),
    );

    // monitor feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorFeed, MonitorFeedServiceType>(
        MonitorFeed,
        MonitorFeedService,
      ).getRouter(),
    );

    // Kubernetes cluster feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<KubernetesClusterFeed, KubernetesClusterFeedServiceType>(
        KubernetesClusterFeed,
        KubernetesClusterFeedService,
      ).getRouter(),
    );

    // Docker host feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerHostFeed, DockerHostFeedServiceType>(
        DockerHostFeed,
        DockerHostFeedService,
      ).getRouter(),
    );

    // Docker Swarm cluster feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerSwarmClusterFeed, DockerSwarmClusterFeedServiceType>(
        DockerSwarmClusterFeed,
        DockerSwarmClusterFeedService,
      ).getRouter(),
    );

    // Ceph cluster feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CephClusterFeed, CephClusterFeedServiceType>(
        CephClusterFeed,
        CephClusterFeedService,
      ).getRouter(),
    );

    // Storage array feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StorageArrayFeed, StorageArrayFeedServiceType>(
        StorageArrayFeed,
        StorageArrayFeedService,
      ).getRouter(),
    );

    // XCP-ng pool feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<XcpNgPoolFeed, XcpNgPoolFeedServiceType>(
        XcpNgPoolFeed,
        XcpNgPoolFeedService,
      ).getRouter(),
    );

    // Database server feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DatabaseServerFeed, DatabaseServerFeedServiceType>(
        DatabaseServerFeed,
        DatabaseServerFeedService,
      ).getRouter(),
    );

    // Podman host feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PodmanHostFeed, PodmanHostFeedServiceType>(
        PodmanHostFeed,
        PodmanHostFeedService,
      ).getRouter(),
    );

    // Proxmox cluster feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProxmoxClusterFeed, ProxmoxClusterFeedServiceType>(
        ProxmoxClusterFeed,
        ProxmoxClusterFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackCloudFeed, OpenStackCloudFeedServiceType>(
        OpenStackCloudFeed,
        OpenStackCloudFeedService,
      ).getRouter(),
    );

    // VMware vCenter feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<VMwareVCenterFeed, VMwareVCenterFeedServiceType>(
        VMwareVCenterFeed,
        VMwareVCenterFeedService,
      ).getRouter(),
    );

    // host feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<HostFeed, HostFeedServiceType>(
        HostFeed,
        HostFeedService,
      ).getRouter(),
    );

    // cloud resource feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudResourceFeed, CloudResourceFeedServiceType>(
        CloudResourceFeed,
        CloudResourceFeedService,
      ).getRouter(),
    );

    // service feed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ServiceFeed, ServiceFeedServiceType>(
        ServiceFeed,
        ServiceFeedService,
      ).getRouter(),
    );

    // What a service's team tells OneUptime AI about it (#7672).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ServiceAINote, ServiceAINoteServiceType>(
        ServiceAINote,
        ServiceAINoteService,
      ).getRouter(),
    );

    /*
     * What OneUptime AI learned about a service (ServiceKnowledgeAPI,
     * #7672): its recurring failures, read with the viewer's permissions.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ServiceKnowledgeAPI);

    // MetricType
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MetricType, MetricTypeServiceType>(
        MetricType,
        MetricTypeService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorTest, MonitorTestServiceType>(
        MonitorTest,
        MonitorTestService,
      ).getRouter(),
    );

    //service provider setting
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WorkspaceSetting, WorkspaceSettingServiceType>(
        WorkspaceSetting,
        WorkspaceSettingService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentFeed, IncidentFeedServiceType>(
        IncidentFeed,
        IncidentFeedService,
      ).getRouter(),
    );

    // user override, and where the caller may add one (add-access)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new OnCallDutyPolicyUserOverrideAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertFeed, AlertFeedServiceType>(
        AlertFeed,
        AlertFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceFeed,
        ScheduledMaintenanceFeedServiceType
      >(ScheduledMaintenanceFeed, ScheduledMaintenanceFeedService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertNoteTemplate, AlertNoteTemplateServiceType>(
        AlertNoteTemplate,
        AlertNoteTemplateService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        WorkspaceProjectAuthToken,
        WorkspaceProjectAuthTokenServiceType
      >(
        WorkspaceProjectAuthToken,
        WorkspaceProjectAuthTokenService,
      ).getRouter(),
    );

    // user auth token
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WorkspaceUserAuthToken, WorkspaceUserAuthTokenServiceType>(
        WorkspaceUserAuthToken,
        WorkspaceUserAuthTokenService,
      ).getRouter(),
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new AlertAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<AlertSeverity, AlertSeverityServiceType>(
        AlertSeverity,
        AlertSeverityService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertOwnerTeam, AlertOwnerTeamServiceType>(
        AlertOwnerTeam,
        AlertOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertOwnerUser, AlertOwnerUserServiceType>(
        AlertOwnerUser,
        AlertOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        AlertCustomField,
        AlertCustomFieldServiceType
      >(AlertCustomField, AlertCustomFieldService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AlertInternalNoteAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertStateTimeline, AlertStateTimelineServiceType>(
        AlertStateTimeline,
        AlertStateTimelineService,
      ).getRouter(),
    );

    // AlertEpisode Routes
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AlertEpisodeAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertEpisodeFeed, AlertEpisodeFeedServiceType>(
        AlertEpisodeFeed,
        AlertEpisodeFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        AlertEpisodeInternalNote,
        AlertEpisodeInternalNoteServiceType
      >(AlertEpisodeInternalNote, AlertEpisodeInternalNoteService).getRouter(),
    );

    // The CRUD routes, and adding several alerts to an episode at once.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AlertEpisodeMemberAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertEpisodeOwnerTeam, AlertEpisodeOwnerTeamServiceType>(
        AlertEpisodeOwnerTeam,
        AlertEpisodeOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertEpisodeOwnerUser, AlertEpisodeOwnerUserServiceType>(
        AlertEpisodeOwnerUser,
        AlertEpisodeOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        AlertEpisodeStateTimeline,
        AlertEpisodeStateTimelineServiceType
      >(
        AlertEpisodeStateTimeline,
        AlertEpisodeStateTimelineService,
      ).getRouter(),
    );

    // IncidentEpisode Routes
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new IncidentEpisodeAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentEpisodeFeed, IncidentEpisodeFeedServiceType>(
        IncidentEpisodeFeed,
        IncidentEpisodeFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeInternalNote,
        IncidentEpisodeInternalNoteServiceType
      >(
        IncidentEpisodeInternalNote,
        IncidentEpisodeInternalNoteService,
      ).getRouter(),
    );

    // The CRUD routes, and adding several incidents to an episode at once.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new IncidentEpisodeMemberAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentAlert, IncidentAlertServiceType>(
        IncidentAlert,
        IncidentAlertService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeOwnerTeam,
        IncidentEpisodeOwnerTeamServiceType
      >(IncidentEpisodeOwnerTeam, IncidentEpisodeOwnerTeamService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeOwnerUser,
        IncidentEpisodeOwnerUserServiceType
      >(IncidentEpisodeOwnerUser, IncidentEpisodeOwnerUserService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeStateTimeline,
        IncidentEpisodeStateTimelineServiceType
      >(
        IncidentEpisodeStateTimeline,
        IncidentEpisodeStateTimelineService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeRoleMember,
        IncidentEpisodeRoleMemberServiceType
      >(
        IncidentEpisodeRoleMember,
        IncidentEpisodeRoleMemberService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertGroupingRule, AlertGroupingRuleServiceType>(
        AlertGroupingRule,
        AlertGroupingRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentGroupingRule, IncidentGroupingRuleServiceType>(
        IncidentGroupingRule,
        IncidentGroupingRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertOnCallRule, AlertOnCallRuleServiceType>(
        AlertOnCallRule,
        AlertOnCallRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertIncidentRule, AlertIncidentRuleServiceType>(
        AlertIncidentRule,
        AlertIncidentRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentOnCallRule, IncidentOnCallRuleServiceType>(
        IncidentOnCallRule,
        IncidentOnCallRuleService,
      ).getRouter(),
    );

    /*
     * The teams that own a rule: only they, and the project's owners and
     * admins, change or delete a rule that has any (TeamOwnedRulePermission).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentOnCallRuleOwningTeam,
        IncidentOnCallRuleOwningTeamServiceType
      >(
        IncidentOnCallRuleOwningTeam,
        IncidentOnCallRuleOwningTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentOwnerRuleOwningTeam,
        IncidentOwnerRuleOwningTeamServiceType
      >(
        IncidentOwnerRuleOwningTeam,
        IncidentOwnerRuleOwningTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        WorkspaceNotificationRuleOwningTeam,
        WorkspaceNotificationRuleOwningTeamServiceType
      >(
        WorkspaceNotificationRuleOwningTeam,
        WorkspaceNotificationRuleOwningTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        AlertOnCallRuleOwningTeam,
        AlertOnCallRuleOwningTeamServiceType
      >(
        AlertOnCallRuleOwningTeam,
        AlertOnCallRuleOwningTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeOnCallRuleOwningTeam,
        IncidentEpisodeOnCallRuleOwningTeamServiceType
      >(
        IncidentEpisodeOnCallRuleOwningTeam,
        IncidentEpisodeOnCallRuleOwningTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        AlertEpisodeOnCallRuleOwningTeam,
        AlertEpisodeOnCallRuleOwningTeamServiceType
      >(
        AlertEpisodeOnCallRuleOwningTeam,
        AlertEpisodeOnCallRuleOwningTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertOwnerRule, AlertOwnerRuleServiceType>(
        AlertOwnerRule,
        AlertOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertPrivacyRule, AlertPrivacyRuleServiceType>(
        AlertPrivacyRule,
        AlertPrivacyRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentOwnerRule, IncidentOwnerRuleServiceType>(
        IncidentOwnerRule,
        IncidentOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentPrivacyRule, IncidentPrivacyRuleServiceType>(
        IncidentPrivacyRule,
        IncidentPrivacyRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertEpisodeOnCallRule, AlertEpisodeOnCallRuleServiceType>(
        AlertEpisodeOnCallRule,
        AlertEpisodeOnCallRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeOnCallRule,
        IncidentEpisodeOnCallRuleServiceType
      >(
        IncidentEpisodeOnCallRule,
        IncidentEpisodeOnCallRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertEpisodeOwnerRule, AlertEpisodeOwnerRuleServiceType>(
        AlertEpisodeOwnerRule,
        AlertEpisodeOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertEpisodePrivacyRule, AlertEpisodePrivacyRuleServiceType>(
        AlertEpisodePrivacyRule,
        AlertEpisodePrivacyRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeOwnerRule,
        IncidentEpisodeOwnerRuleServiceType
      >(IncidentEpisodeOwnerRule, IncidentEpisodeOwnerRuleService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodePrivacyRule,
        IncidentEpisodePrivacyRuleServiceType
      >(
        IncidentEpisodePrivacyRule,
        IncidentEpisodePrivacyRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertLabelRule, AlertLabelRuleServiceType>(
        AlertLabelRule,
        AlertLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentLabelRule, IncidentLabelRuleServiceType>(
        IncidentLabelRule,
        IncidentLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorOwnerRule, MonitorOwnerRuleServiceType>(
        MonitorOwnerRule,
        MonitorOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorLabelRule, MonitorLabelRuleServiceType>(
        MonitorLabelRule,
        MonitorLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DashboardOwnerRule, DashboardOwnerRuleServiceType>(
        DashboardOwnerRule,
        DashboardOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DashboardLabelRule, DashboardLabelRuleServiceType>(
        DashboardLabelRule,
        DashboardLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WorkflowOwnerRule, WorkflowOwnerRuleServiceType>(
        WorkflowOwnerRule,
        WorkflowOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WorkflowLabelRule, WorkflowLabelRuleServiceType>(
        WorkflowLabelRule,
        WorkflowLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageOwnerRule, StatusPageOwnerRuleServiceType>(
        StatusPageOwnerRule,
        StatusPageOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageLabelRule, StatusPageLabelRuleServiceType>(
        StatusPageLabelRule,
        StatusPageLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageMonitorRule, StatusPageMonitorRuleServiceType>(
        StatusPageMonitorRule,
        StatusPageMonitorRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        StatusPageMonitorGroupRule,
        StatusPageMonitorGroupRuleServiceType
      >(
        StatusPageMonitorGroupRule,
        StatusPageMonitorGroupRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<HostOwnerRule, HostOwnerRuleServiceType>(
        HostOwnerRule,
        HostOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<HostLabelRule, HostLabelRuleServiceType>(
        HostLabelRule,
        HostLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ServiceOwnerRule, ServiceOwnerRuleServiceType>(
        ServiceOwnerRule,
        ServiceOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ServiceLabelRule, ServiceLabelRuleServiceType>(
        ServiceLabelRule,
        ServiceLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerHostOwnerRule, DockerHostOwnerRuleServiceType>(
        DockerHostOwnerRule,
        DockerHostOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerHostLabelRule, DockerHostLabelRuleServiceType>(
        DockerHostLabelRule,
        DockerHostLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PodmanHostOwnerRule, PodmanHostOwnerRuleServiceType>(
        PodmanHostOwnerRule,
        PodmanHostOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PodmanHostLabelRule, PodmanHostLabelRuleServiceType>(
        PodmanHostLabelRule,
        PodmanHostLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        KubernetesClusterOwnerRule,
        KubernetesClusterOwnerRuleServiceType
      >(
        KubernetesClusterOwnerRule,
        KubernetesClusterOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        KubernetesClusterLabelRule,
        KubernetesClusterLabelRuleServiceType
      >(
        KubernetesClusterLabelRule,
        KubernetesClusterLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProxmoxClusterOwnerRule, ProxmoxClusterOwnerRuleServiceType>(
        ProxmoxClusterOwnerRule,
        ProxmoxClusterOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackCloudOwnerRule, OpenStackCloudOwnerRuleServiceType>(
        OpenStackCloudOwnerRule,
        OpenStackCloudOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<VMwareVCenterOwnerRule, VMwareVCenterOwnerRuleServiceType>(
        VMwareVCenterOwnerRule,
        VMwareVCenterOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IoTFleetOwnerRule, IoTFleetOwnerRuleServiceType>(
        IoTFleetOwnerRule,
        IoTFleetOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DockerSwarmClusterOwnerRule,
        DockerSwarmClusterOwnerRuleServiceType
      >(
        DockerSwarmClusterOwnerRule,
        DockerSwarmClusterOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProxmoxClusterLabelRule, ProxmoxClusterLabelRuleServiceType>(
        ProxmoxClusterLabelRule,
        ProxmoxClusterLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackCloudLabelRule, OpenStackCloudLabelRuleServiceType>(
        OpenStackCloudLabelRule,
        OpenStackCloudLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<VMwareVCenterLabelRule, VMwareVCenterLabelRuleServiceType>(
        VMwareVCenterLabelRule,
        VMwareVCenterLabelRuleService,
      ).getRouter(),
    );

    // Where a project's VMware health rules mark a part as needing attention.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<VMwareHealthSetting, VMwareHealthSettingServiceType>(
        VMwareHealthSetting,
        VMwareHealthSettingService,
      ).getRouter(),
    );

    // A vCenter's, cluster's, host's or VM's own health rules (#11469).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        VMwareHealthRuleOverride,
        VMwareHealthRuleOverrideServiceType
      >(VMwareHealthRuleOverride, VMwareHealthRuleOverrideService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IoTFleetLabelRule, IoTFleetLabelRuleServiceType>(
        IoTFleetLabelRule,
        IoTFleetLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DockerSwarmClusterLabelRule,
        DockerSwarmClusterLabelRuleServiceType
      >(
        DockerSwarmClusterLabelRule,
        DockerSwarmClusterLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CephClusterOwnerRule, CephClusterOwnerRuleServiceType>(
        CephClusterOwnerRule,
        CephClusterOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CephClusterLabelRule, CephClusterLabelRuleServiceType>(
        CephClusterLabelRule,
        CephClusterLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StorageArrayOwnerRule, StorageArrayOwnerRuleServiceType>(
        StorageArrayOwnerRule,
        StorageArrayOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StorageArrayLabelRule, StorageArrayLabelRuleServiceType>(
        StorageArrayLabelRule,
        StorageArrayLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<XcpNgPoolOwnerRule, XcpNgPoolOwnerRuleServiceType>(
        XcpNgPoolOwnerRule,
        XcpNgPoolOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<XcpNgPoolLabelRule, XcpNgPoolLabelRuleServiceType>(
        XcpNgPoolLabelRule,
        XcpNgPoolLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DatabaseServerOwnerRule, DatabaseServerOwnerRuleServiceType>(
        DatabaseServerOwnerRule,
        DatabaseServerOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DatabaseServerLabelRule, DatabaseServerLabelRuleServiceType>(
        DatabaseServerLabelRule,
        DatabaseServerLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MessageQueueOwnerRule, MessageQueueOwnerRuleServiceType>(
        MessageQueueOwnerRule,
        MessageQueueOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MessageQueueLabelRule, MessageQueueLabelRuleServiceType>(
        MessageQueueLabelRule,
        MessageQueueLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunbookOwnerRule, RunbookOwnerRuleServiceType>(
        RunbookOwnerRule,
        RunbookOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunbookLabelRule, RunbookLabelRuleServiceType>(
        RunbookLabelRule,
        RunbookLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceOwnerRule,
        ScheduledMaintenanceOwnerRuleServiceType
      >(
        ScheduledMaintenanceOwnerRule,
        ScheduledMaintenanceOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceLabelRule,
        ScheduledMaintenanceLabelRuleServiceType
      >(
        ScheduledMaintenanceLabelRule,
        ScheduledMaintenanceLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertEpisodeLabelRule, AlertEpisodeLabelRuleServiceType>(
        AlertEpisodeLabelRule,
        AlertEpisodeLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentEpisodeLabelRule,
        IncidentEpisodeLabelRuleServiceType
      >(IncidentEpisodeLabelRule, IncidentEpisodeLabelRuleService).getRouter(),
    );

    // IncidentSla
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentSla, IncidentSlaServiceType>(
        IncidentSla,
        IncidentSlaService,
      ).getRouter(),
    );

    // IncidentSlaRule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentSlaRule, IncidentSlaRuleServiceType>(
        IncidentSlaRule,
        IncidentSlaRuleService,
      ).getRouter(),
    );

    // IncidentMeasurement
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentMeasurement, IncidentMeasurementServiceType>(
        IncidentMeasurement,
        IncidentMeasurementService,
      ).getRouter(),
    );

    // IncidentMeasurementValue
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentMeasurementValue,
        IncidentMeasurementValueServiceType
      >(IncidentMeasurementValue, IncidentMeasurementValueService).getRouter(),
    );

    // AlertMeasurement
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertMeasurement, AlertMeasurementServiceType>(
        AlertMeasurement,
        AlertMeasurementService,
      ).getRouter(),
    );

    // AlertMeasurementValue
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertMeasurementValue, AlertMeasurementValueServiceType>(
        AlertMeasurementValue,
        AlertMeasurementValueService,
      ).getRouter(),
    );

    // ScheduledMaintenanceMeasurement
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceMeasurement,
        ScheduledMaintenanceMeasurementServiceType
      >(
        ScheduledMaintenanceMeasurement,
        ScheduledMaintenanceMeasurementService,
      ).getRouter(),
    );

    // ScheduledMaintenanceMeasurementValue
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceMeasurementValue,
        ScheduledMaintenanceMeasurementValueServiceType
      >(
        ScheduledMaintenanceMeasurementValue,
        ScheduledMaintenanceMeasurementValueService,
      ).getRouter(),
    );

    // ServiceLevelObjective
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      // Its CRUD, and the release check a rollout asks (ServiceLevelObjectiveAPI).
      new ServiceLevelObjectiveAPI().getRouter(),
    );

    // ServiceLevelObjectiveBurnRateRule, and "Add recommended rules"
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ServiceLevelObjectiveBurnRateRuleAPI().getRouter(),
    );

    // ServiceLevelObjectiveErrorBudgetPolicyTier, and "Use the recommended policy"
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ServiceLevelObjectiveErrorBudgetPolicyTierAPI().getRouter(),
    );

    // LlmCostBudget
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<LlmCostBudget, LlmCostBudgetServiceType>(
        LlmCostBudget,
        LlmCostBudgetService,
      ).getRouter(),
    );

    // AI / LLM connections: provider accounts and company AI tools.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new LlmObservabilityConnectionAPI().getRouter(),
    );

    // Cloud connections: AWS, Azure and Google Cloud accounts read on a schedule.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudConnectionAPI().getRouter(),
    );

    // Cloud accounts: AWS accounts, Azure subscriptions and Google Cloud projects.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudAccountAPI().getRouter(),
    );

    // A cloud account's feed: its Cloud AI agent and what OneUptime AI may do there.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudAccountFeed, CloudAccountFeedServiceType>(
        CloudAccountFeed,
        CloudAccountFeedService,
      ).getRouter(),
    );

    /*
     * Budgets for what the connected clouds cost, and their alerts: a
     * budget's page and the forecasts of any scope too (#11008).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudBudgetAPI().getRouter(),
    );

    // The connected clouds' commitments and what they cover: read only.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudCommitment, CloudCommitmentServiceType>(
        CloudCommitment,
        CloudCommitmentService,
      ).getRouter(),
    );

    // How Cloud shows a project's costs, and when its commitments alert.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudCostSetting, CloudCostSettingServiceType>(
        CloudCostSetting,
        CloudCostSettingService,
      ).getRouter(),
    );

    /*
     * Cost views and their groups: the spend sorted into teams, products
     * and cost centers, read through /cloud-cost-view/:id/allocation and
     * /cloud-cost-group/:id/spend; and the custom line items added to it.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudCostViewAPI().getRouter(),
    );

    // Scheduled cloud cost reports, with Preview and Send Me a Copy (#11009).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudCostReportAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudCostGroupAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudCostLineItem, CloudCostLineItemServiceType>(
        CloudCostLineItem,
        CloudCostLineItemService,
      ).getRouter(),
    );

    /*
     * Required tags (#11012): the tags the clouds' resources must carry,
     * how the project is told about a new resource without one, the new
     * resources found, and each account's daily count. The last two are
     * the watcher's: read only.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudRequiredTagAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudTagSetting, CloudTagSettingServiceType>(
        CloudTagSetting,
        CloudTagSettingService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudTagFinding, CloudTagFindingServiceType>(
        CloudTagFinding,
        CloudTagFindingService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudTagCoverageDay, CloudTagCoverageDayServiceType>(
        CloudTagCoverageDay,
        CloudTagCoverageDayService,
      ).getRouter(),
    );

    // The ways to spend less in the connected cloud accounts: read only.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudCostRecommendation, CloudCostRecommendationServiceType>(
        CloudCostRecommendation,
        CloudCostRecommendationService,
      ).getRouter(),
    );

    /*
     * The changes OneUptime proposes and makes for savings (#11010): read
     * here, and asked for, approved, dismissed and undone through the
     * savings routes; written only by those and the workers.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudSavingsAPI().getRouter(),
    );

    // Off-hours schedules that stop non-production resources (#11010).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudOffHoursSchedule, CloudOffHoursScheduleServiceType>(
        CloudOffHoursSchedule,
        CloudOffHoursScheduleService,
      ).getRouter(),
    );

    // Network controller connections: Meraki organizations read on a schedule.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new NetworkControllerConnectionAPI().getRouter(),
    );

    /*
     * Device management connections: Esper tenants whose Android devices
     * are imported into Inventory on a schedule, and the devices and apps
     * they import (read-only: written by the reads).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new DeviceManagementConnectionAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ManagedDevice, ManagedDeviceServiceType>(
        ManagedDevice,
        ManagedDeviceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ManagedDeviceApp, ManagedDeviceAppServiceType>(
        ManagedDeviceApp,
        ManagedDeviceAppService,
      ).getRouter(),
    );

    // External MCP servers OneUptime AI may use, and their connection test.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ExternalMcpServerAPI().getRouter(),
    );

    // A Project Admin's word that a server's tool only reads (#11081).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ExternalMcpToolReadOnlyMark,
        ExternalMcpToolReadOnlyMarkServiceType
      >(
        ExternalMcpToolReadOnlyMark,
        ExternalMcpToolReadOnlyMarkService,
      ).getRouter(),
    );

    // LlmModelPrice
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<LlmModelPrice, LlmModelPriceServiceType>(
        LlmModelPrice,
        LlmModelPriceService,
      ).getRouter(),
    );

    // ServiceLevelObjectiveOwnerUser
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServiceLevelObjectiveOwnerUser,
        ServiceLevelObjectiveOwnerUserServiceType
      >(
        ServiceLevelObjectiveOwnerUser,
        ServiceLevelObjectiveOwnerUserService,
      ).getRouter(),
    );

    // ServiceLevelObjectiveOwnerTeam
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServiceLevelObjectiveOwnerTeam,
        ServiceLevelObjectiveOwnerTeamServiceType
      >(
        ServiceLevelObjectiveOwnerTeam,
        ServiceLevelObjectiveOwnerTeamService,
      ).getRouter(),
    );

    // ServiceLevelObjectiveMonitorRule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServiceLevelObjectiveMonitorRule,
        ServiceLevelObjectiveMonitorRuleServiceType
      >(
        ServiceLevelObjectiveMonitorRule,
        ServiceLevelObjectiveMonitorRuleService,
      ).getRouter(),
    );

    // ServiceLevelObjectiveFeed
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServiceLevelObjectiveFeed,
        ServiceLevelObjectiveFeedServiceType
      >(
        ServiceLevelObjectiveFeed,
        ServiceLevelObjectiveFeedService,
      ).getRouter(),
    );

    // ServiceLevelObjectiveOwnerRule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServiceLevelObjectiveOwnerRule,
        ServiceLevelObjectiveOwnerRuleServiceType
      >(
        ServiceLevelObjectiveOwnerRule,
        ServiceLevelObjectiveOwnerRuleService,
      ).getRouter(),
    );

    // ServiceLevelObjectiveLabelRule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServiceLevelObjectiveLabelRule,
        ServiceLevelObjectiveLabelRuleServiceType
      >(
        ServiceLevelObjectiveLabelRule,
        ServiceLevelObjectiveLabelRuleService,
      ).getRouter(),
    );

    // SloHistory (ClickHouse — SLO evaluation history for charts)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<SloHistory, SloHistoryServiceType>(
        SloHistory,
        SloHistoryService,
      ).getRouter(),
    );

    // IncidentReminderRule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentReminderRule, IncidentReminderRuleServiceType>(
        IncidentReminderRule,
        IncidentReminderRuleService,
      ).getRouter(),
    );

    // PublicNoteApprovalStep: who approves public notes before they are published.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PublicNoteApprovalStep, PublicNoteApprovalStepServiceType>(
        PublicNoteApprovalStep,
        PublicNoteApprovalStepService,
      ).getRouter(),
    );

    // AlertReminderRule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertReminderRule, AlertReminderRuleServiceType>(
        AlertReminderRule,
        AlertReminderRuleService,
      ).getRouter(),
    );

    // ScheduledMaintenanceReminderRule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceReminderRule,
        ScheduledMaintenanceReminderRuleServiceType
      >(
        ScheduledMaintenanceReminderRule,
        ScheduledMaintenanceReminderRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<ExceptionInstance, ExceptionInstanceServiceType>(
        ExceptionInstance,
        ExceptionInstanceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<
        KubernetesCostAllocation,
        KubernetesCostAllocationServiceType
      >(KubernetesCostAllocation, KubernetesCostAllocationService).getRouter(),
    );

    /*
     * Cloud costs: the analytics reads, and a breakdown and a FOCUS export
     * of their own (#11009).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CloudCostAPI(CloudCostService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new TelemetryExceptionAPI().getRouter(),
    );

    // An exception's activity timeline, read as the exception is.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        TelemetryExceptionActivity,
        TelemetryExceptionActivityServiceType
      >(
        TelemetryExceptionActivity,
        TelemetryExceptionActivityService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new KubernetesResourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ProxmoxResourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new OpenStackResourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new VMwareResourceAPI().getRouter(),
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new IoTDeviceAPI().getRouter());

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new IoTDeviceAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new DockerSwarmResourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CephResourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new StorageArrayResourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new XcpNgResourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<KubernetesContainer, KubernetesContainerServiceType>(
        KubernetesContainer,
        KubernetesContainerService,
      ).getRouter(),
    );

    /*
     * scheduled maintenance template: its CRUD, and whether an event made
     * from it on the status pages picked notifies anyone (#9920).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ScheduledMaintenanceTemplateAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceTemplateOwnerTeam,
        ScheduledMaintenanceTemplateOwnerTeamServiceType
      >(
        ScheduledMaintenanceTemplateOwnerTeam,
        ScheduledMaintenanceTemplateOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceTemplateOwnerUser,
        ScheduledMaintenanceTemplateOwnerUserServiceType
      >(
        ScheduledMaintenanceTemplateOwnerUser,
        ScheduledMaintenanceTemplateOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<Log, LogServiceType>(Log, LogService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<SecurityEvent, SecurityEventServiceType>(
        SecurityEvent,
        SecurityEventService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<
        ThreatIntelIndicator,
        ThreatIntelIndicatorServiceType
      >(ThreatIntelIndicator, ThreatIntelIndicatorService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<ChangeEvent, ChangeEventServiceType>(
        ChangeEvent,
        ChangeEventService,
      ).getRouter(),
    );

    // Its reads, and the names of the records an entry's changes name (#10470).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AuditLogAPI(AuditLogService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<Dashboard, DashboardServiceType>(
        Dashboard,
        DashboardService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DashboardPlaylist, DashboardPlaylistServiceType>(
        DashboardPlaylist,
        DashboardPlaylistService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new MetricAPI(MetricService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TelemetryIngestionKey, TelemetryIngestionKeyServiceType>(
        TelemetryIngestionKey,
        TelemetryIngestionKeyService,
      ).getRouter(),
    );

    // What each key was refused, read-only: the ingest endpoints write it.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        TelemetryIngestionKeyRefusal,
        TelemetryIngestionKeyRefusalServiceType
      >(
        TelemetryIngestionKeyRefusal,
        TelemetryIngestionKeyRefusalService,
      ).getRouter(),
    );

    // A team's or a label's ingestion budget inside the project (#6386).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        TelemetryIngestionTeamLabelBudget,
        TelemetryIngestionTeamLabelBudgetServiceType
      >(
        TelemetryIngestionTeamLabelBudget,
        TelemetryIngestionTeamLabelBudgetService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TelemetrySourceMap, TelemetrySourceMapServiceType>(
        TelemetrySourceMap,
        TelemetrySourceMapService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TelemetryDsym, TelemetryDsymServiceType>(
        TelemetryDsym,
        TelemetryDsymService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IoTDeviceCredential, IoTDeviceCredentialServiceType>(
        IoTDeviceCredential,
        IoTDeviceCredentialService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<Span, SpanServiceType>(
        Span,
        SpanService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<Profile, ProfileServiceType>(
        Profile,
        ProfileService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<ProfileSample, ProfileSampleServiceType>(
        ProfileSample,
        ProfileSampleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAnalyticsAPI<NetworkFlow, NetworkFlowServiceType>(
        NetworkFlow,
        NetworkFlowService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TelemetryUsageBilling, TelemetryUsageBillingServiceType>(
        TelemetryUsageBilling,
        TelemetryUsageBillingService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ShortLink, ShortLinkServiceType>(
        ShortLink,
        ShortLinkService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        StatusPageHistoryChartBarColorRule,
        StatusPageHistoryChartBarColorRuleServiceType
      >(
        StatusPageHistoryChartBarColorRule,
        StatusPageHistoryChartBarColorRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorProbe, MonitorProbeServiceType>(
        MonitorProbe,
        MonitorProbeService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProbeOwnerUser, ProbeOwnerUserServiceType>(
        ProbeOwnerUser,
        ProbeOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProbeOwnerTeam, ProbeOwnerTeamServiceType>(
        ProbeOwnerTeam,
        ProbeOwnerTeamService,
      ).getRouter(),
    );

    /*
     * A project's share of a global probe's SNMP trap receiver report
     * (#11173): read on its devices' pages, written only by OneUptime.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        GlobalProbeSnmpTrapReport,
        GlobalProbeSnmpTrapReportServiceType
      >(
        GlobalProbeSnmpTrapReport,
        GlobalProbeSnmpTrapReportService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorSecret, MonitorSecretServiceType>(
        MonitorSecret,
        MonitorSecretService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncomingRequestSecret, IncomingRequestSecretServiceType>(
        IncomingRequestSecret,
        IncomingRequestSecretService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new StatusPageAnnouncementAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<Team, TeamServiceType>(Team, TeamService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorGroupOwnerUser, MonitorGroupOwnerUserServiceType>(
        MonitorGroupOwnerUser,
        MonitorGroupOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<Service, ServiceServiceType>(
        Service,
        ServiceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ServiceOwnerTeam, ServiceOwnerTeamServiceType>(
        ServiceOwnerTeam,
        ServiceOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ServiceOwnerUser, ServiceOwnerUserServiceType>(
        ServiceOwnerUser,
        ServiceOwnerUserService,
      ).getRouter(),
    );

    // on-call schedules, and saving the changes to their layers at once (save-layers)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new OnCallDutyPolicyScheduleAPI().getRouter(),
    );

    // A schedule's layers, and moving one to another's place (move).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyScheduleLayer,
        OnCallDutyPolicyScheduleLayerServiceType
      >(
        OnCallDutyPolicyScheduleLayer,
        OnCallDutyPolicyScheduleLayerService,
      ).getRouter(),
    );

    // A layer's people, and moving one to another's turn (move).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyScheduleLayerUser,
        OnCallDutyPolicyScheduleLayerUserServiceType
      >(
        OnCallDutyPolicyScheduleLayerUser,
        OnCallDutyPolicyScheduleLayerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorGroupOwnerTeam, MonitorGroupOwnerTeamServiceType>(
        MonitorGroupOwnerTeam,
        MonitorGroupOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProjectCallSMSConfig, ProjectCallSMSConfigServiceType>(
        ProjectCallSMSConfig,
        ProjectCallSMSConfigService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProjectUserProfile, ProjectUserProfileServiceType>(
        ProjectUserProfile,
        ProjectUserProfileService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorGroupResource, MonitorGroupResourceServiceType>(
        MonitorGroupResource,
        MonitorGroupResourceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new TeamMemberAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        TeamMemberCustomField,
        TeamMemberCustomFieldServiceType
      >(TeamMemberCustomField, TeamMemberCustomFieldService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TeamPermission, TeamPermissionServiceType>(
        TeamPermission,
        TeamPermissionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CustomRole, CustomRoleServiceType>(
        CustomRole,
        CustomRoleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CustomRolePermission, CustomRolePermissionServiceType>(
        CustomRolePermission,
        CustomRolePermissionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TeamCustomRole, TeamCustomRoleServiceType>(
        TeamCustomRole,
        TeamCustomRoleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ApiKeyCustomRole, ApiKeyCustomRoleServiceType>(
        ApiKeyCustomRole,
        ApiKeyCustomRoleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TeamComplianceSetting, TeamComplianceSettingServiceType>(
        TeamComplianceSetting,
        TeamComplianceSettingService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<MonitorStatus, MonitorStatusServiceType>(
        MonitorStatus,
        MonitorStatusService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TableView, TableViewServiceType>(
        TableView,
        TableViewService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<LogSavedView, LogSavedViewServiceType>(
        LogSavedView,
        LogSavedViewService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MetricSavedView, MetricSavedViewServiceType>(
        MetricSavedView,
        MetricSavedViewService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TraceSavedView, TraceSavedViewServiceType>(
        TraceSavedView,
        TraceSavedViewService,
      ).getRouter(),
    );

    // The exceptions list's saved views, as the traces explorer keeps its own.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ExceptionSavedView, ExceptionSavedViewServiceType>(
        ExceptionSavedView,
        ExceptionSavedViewService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<LogPipeline, LogPipelineServiceType>(
        LogPipeline,
        LogPipelineService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<LogPipelineProcessor, LogPipelineProcessorServiceType>(
        LogPipelineProcessor,
        LogPipelineProcessorService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      // A write with an API key says what the filter takes (#10436).
      new DropFilterAPI<LogDropFilter, LogDropFilterServiceType>(
        LogDropFilter,
        LogDropFilterService,
        "log",
      ).getRouter(),
    );

    // Detection rules' CRUD, drafting one with OneUptime AI, and running one on past events.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new DetectionRuleAPI().getRouter(),
    );

    // What each detection rule skips (Security Events > Rule Exceptions).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DetectionRuleException, DetectionRuleExceptionServiceType>(
        DetectionRuleException,
        DetectionRuleExceptionService,
      ).getRouter(),
    );

    // Lists the rules match against, and importing values into one (Security Events > Watchlists).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityWatchlistAPI().getRouter(),
    );

    // The values of the watchlists a team keeps.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityWatchlistItem, SecurityWatchlistItemServiceType>(
        SecurityWatchlistItem,
        SecurityWatchlistItemService,
      ).getRouter(),
    );

    // Searches over security events, saved and scheduled (Security Events > Hunts).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityHunt, SecurityHuntServiceType>(
        SecurityHunt,
        SecurityHuntService,
      ).getRouter(),
    );

    // Each scheduled run of a hunt, as its page's Run History lists them; written by OneUptime alone.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityHuntRun, SecurityHuntRunServiceType>(
        SecurityHuntRun,
        SecurityHuntRunService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ThreatIntelFeed, ThreatIntelFeedServiceType>(
        ThreatIntelFeed,
        ThreatIntelFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityEventConnectionAPI().getRouter(),
    );

    // Where security events are sent, and "Your logs" as a source.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityEventDestinationAPI().getRouter(),
    );

    /*
     * Where the audit log is exported. The exports are enterprise
     * configuration: creating or changing one needs the Enterprise Edition
     * (EditionPermission), and the exporter and its test route are ee/'s.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AuditLogExport, AuditLogExportServiceType>(
        AuditLogExport,
        AuditLogExportService,
      ).getRouter(),
    );

    /*
     * The instance's backups (Admin Dashboard > Settings > Backups): their
     * settings, and each backup and restore. Master admins only; the
     * settings are enterprise configuration (EditionPermission), and only
     * OneUptime writes a run - backing up, restoring and deleting are the
     * Enterprise Edition's routes (ee/Server/Backup).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<BackupSetting, BackupSettingServiceType>(
        BackupSetting,
        BackupSettingService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<BackupRun, BackupRunServiceType>(
        BackupRun,
        BackupRunService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityLogSource, SecurityLogSourceServiceType>(
        SecurityLogSource,
        SecurityLogSourceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityTelemetrySource, SecurityTelemetrySourceServiceType>(
        SecurityTelemetrySource,
        SecurityTelemetrySourceService,
      ).getRouter(),
    );

    // Security cases and playbooks: the SOAR half of the Security product.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityCaseAPI().getRouter(),
    );

    // Web attacks grouped by the address that sent them: the Campaigns page.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityAttackCampaignAPI().getRouter(),
    );

    // A case's Story and Impact: the case as the rest of OneUptime tells it.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityCaseContextAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityCaseFeed, SecurityCaseFeedServiceType>(
        SecurityCaseFeed,
        SecurityCaseFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityCaseNote, SecurityCaseNoteServiceType>(
        SecurityCaseNote,
        SecurityCaseNoteService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityCaseTask, SecurityCaseTaskServiceType>(
        SecurityCaseTask,
        SecurityCaseTaskService,
      ).getRouter(),
    );

    /*
     * What OneUptime found when it checked a case's Response Plan steps
     * (#10340): read by the case's own readers, for the Response Plan card.
     * Its lists let nobody create, change or delete one: only the step
     * checks write them.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityCaseStepCheck, SecurityCaseStepCheckServiceType>(
        SecurityCaseStepCheck,
        SecurityCaseStepCheckService,
      ).getRouter(),
    );

    /*
     * What OneUptime AI did, asked a person about or left to a person on a
     * case it works (#10352), and why: read by the case's own readers, as
     * the API Reference offers it. Its lists let nobody create, change or
     * delete one: only OneUptime AI writes them, and a person approves,
     * declines or undoes an action through the case's own routes.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityCaseAiAction, SecurityCaseAiActionServiceType>(
        SecurityCaseAiAction,
        SecurityCaseAiActionService,
      ).getRouter(),
    );

    /*
     * A person's own pull request, linked to a case's Fix step (#10604):
     * linked and taken off by whoever works the case, read by the case's
     * readers. What it says of the pull request is OneUptime's to write.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityCasePullRequest, SecurityCasePullRequestServiceType>(
        SecurityCasePullRequest,
        SecurityCasePullRequestService,
      ).getRouter(),
    );

    /*
     * A person's own pull request, linked to a Data Security issue as its
     * fix (#10831): linked and taken off by who may change the issue, read
     * by its readers - the issue's Linked pull requests. What it says of
     * the pull request, and how production proved it, is OneUptime's.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DataSecurityIssuePullRequest,
        DataSecurityIssuePullRequestServiceType
      >(
        DataSecurityIssuePullRequest,
        DataSecurityIssuePullRequestService,
      ).getRouter(),
    );

    // A case's evidence, and the route its files download through.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityCaseEvidenceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityDetection, SecurityDetectionServiceType>(
        SecurityDetection,
        SecurityDetectionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityPlaybook, SecurityPlaybookServiceType>(
        SecurityPlaybook,
        SecurityPlaybookService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityPlaybookRunAPI().getRouter(),
    );

    // Protected entities' CRUD, with what OneUptime protects by itself.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityProtectedEntityAPI().getRouter(),
    );

    // The blocklist's CRUD, with its check and where it is enforced (#10338).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityBlockAPI().getRouter(),
    );

    // Automatic response policies, their page's overview, and what each did (#10350).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityAutomaticResponsePolicyAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        SecurityAutomaticResponseAction,
        SecurityAutomaticResponseActionServiceType
      >(
        SecurityAutomaticResponseAction,
        SecurityAutomaticResponseActionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        SecurityBlockEnforcement,
        SecurityBlockEnforcementServiceType
      >(SecurityBlockEnforcement, SecurityBlockEnforcementService).getRouter(),
    );

    // The cloud WAFs that enforce the blocklist, with their set-up and removal (#10344).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityBlockCloudWafAPI().getRouter(),
    );

    /*
     * Blocklist feeds (#10345): their CRUD, the rotation and revocation of
     * their secrets, and the feeds firewalls read
     * (/blocklist-feed/:feedId/..., no UserMiddleware - the secret is the
     * credential), with every fetch of them.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityBlocklistFeedAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        SecurityBlocklistFeedFetch,
        SecurityBlocklistFeedFetchServiceType
      >(
        SecurityBlocklistFeedFetch,
        SecurityBlocklistFeedFetchService,
      ).getRouter(),
    );

    /*
     * Data Security (DSPM): stores and what was found in them, who can
     * reach them, where their data goes, issues, scans, and the project's
     * own data types, checks, residency rules, owners and settings.
     */
    // Data stores' CRUD, with the Overview, compliance and action routes.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new DataSecurityAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataStoreFinding, DataStoreFindingServiceType>(
        DataStoreFinding,
        DataStoreFindingService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataStoreAccess, DataStoreAccessServiceType>(
        DataStoreAccess,
        DataStoreAccessService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataStoreFeed, DataStoreFeedServiceType>(
        DataStoreFeed,
        DataStoreFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataStoreOwnerUser, DataStoreOwnerUserServiceType>(
        DataStoreOwnerUser,
        DataStoreOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataStoreOwnerTeam, DataStoreOwnerTeamServiceType>(
        DataStoreOwnerTeam,
        DataStoreOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataStoreOwnerRule, DataStoreOwnerRuleServiceType>(
        DataStoreOwnerRule,
        DataStoreOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataStoreLabelRule, DataStoreLabelRuleServiceType>(
        DataStoreLabelRule,
        DataStoreLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataSecurityFlow, DataSecurityFlowServiceType>(
        DataSecurityFlow,
        DataSecurityFlowService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataSecurityIdentity, DataSecurityIdentityServiceType>(
        DataSecurityIdentity,
        DataSecurityIdentityService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataSecurityIssue, DataSecurityIssueServiceType>(
        DataSecurityIssue,
        DataSecurityIssueService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataSecurityIssueFeed, DataSecurityIssueFeedServiceType>(
        DataSecurityIssueFeed,
        DataSecurityIssueFeedService,
      ).getRouter(),
    );

    // What OneUptime AI proposes for a Data Security issue, and why it did or did not act (#10364): read here, acted on through DataSecurityAPI.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataSecurityAiProposal, DataSecurityAiProposalServiceType>(
        DataSecurityAiProposal,
        DataSecurityAiProposalService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataSecurityAiDecision, DataSecurityAiDecisionServiceType>(
        DataSecurityAiDecision,
        DataSecurityAiDecisionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataSecurityScan, DataSecurityScanServiceType>(
        DataSecurityScan,
        DataSecurityScanService,
      ).getRouter(),
    );

    // The project's own data types' CRUD, with Describe It (#10371).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new DataSecurityCustomDataTypeAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DataSecurityCheckSetting,
        DataSecurityCheckSettingServiceType
      >(DataSecurityCheckSetting, DataSecurityCheckSettingService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DataSecurityComplianceSetting,
        DataSecurityComplianceSettingServiceType
      >(
        DataSecurityComplianceSetting,
        DataSecurityComplianceSettingService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DataSecurityResidencyRule,
        DataSecurityResidencyRuleServiceType
      >(
        DataSecurityResidencyRule,
        DataSecurityResidencyRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataSecuritySetting, DataSecuritySettingServiceType>(
        DataSecuritySetting,
        DataSecuritySettingService,
      ).getRouter(),
    );

    // Data Observability: the tables of connected stores (with the product's own routes) and their timelines.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new DataObservabilityAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataAssetFeed, DataAssetFeedServiceType>(
        DataAssetFeed,
        DataAssetFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataAssetUsage, DataAssetUsageServiceType>(
        DataAssetUsage,
        DataAssetUsageService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataCheck, DataCheckServiceType>(
        DataCheck,
        DataCheckService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataPipeline, DataPipelineServiceType>(
        DataPipeline,
        DataPipelineService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataPipelineRun, DataPipelineRunServiceType>(
        DataPipelineRun,
        DataPipelineRunService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataProduct, DataProductServiceType>(
        DataProduct,
        DataProductService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataBiConnection, DataBiConnectionServiceType>(
        DataBiConnection,
        DataBiConnectionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataDashboard, DataDashboardServiceType>(
        DataDashboard,
        DataDashboardService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataWarehouseJob, DataWarehouseJobServiceType>(
        DataWarehouseJob,
        DataWarehouseJobService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataReconciliation, DataReconciliationServiceType>(
        DataReconciliation,
        DataReconciliationService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataIssueReport, DataIssueReportServiceType>(
        DataIssueReport,
        DataIssueReportService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataAssetOwnerUser, DataAssetOwnerUserServiceType>(
        DataAssetOwnerUser,
        DataAssetOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataAssetOwnerTeam, DataAssetOwnerTeamServiceType>(
        DataAssetOwnerTeam,
        DataAssetOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataAssetOwnerRule, DataAssetOwnerRuleServiceType>(
        DataAssetOwnerRule,
        DataAssetOwnerRuleService,
      ).getRouter(),
    );

    // A data pipeline's owners (#6551), as a table's are kept.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataPipelineOwnerUser, DataPipelineOwnerUserServiceType>(
        DataPipelineOwnerUser,
        DataPipelineOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataPipelineOwnerTeam, DataPipelineOwnerTeamServiceType>(
        DataPipelineOwnerTeam,
        DataPipelineOwnerTeamService,
      ).getRouter(),
    );

    // Owner rules that name a pipeline's owners (#9527).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataPipelineOwnerRule, DataPipelineOwnerRuleServiceType>(
        DataPipelineOwnerRule,
        DataPipelineOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataAssetLabelRule, DataAssetLabelRuleServiceType>(
        DataAssetLabelRule,
        DataAssetLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DataObservabilitySetting,
        DataObservabilitySettingServiceType
      >(DataObservabilitySetting, DataObservabilitySettingService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataAssetLineage, DataAssetLineageServiceType>(
        DataAssetLineage,
        DataAssetLineageService,
      ).getRouter(),
    );

    // What each data alert is about, and the alert it is a consequence of.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DataAlert, DataAlertServiceType>(
        DataAlert,
        DataAlertService,
      ).getRouter(),
    );

    // Each user's, host's and address's risk, and how much each matters.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityEntityRisk, SecurityEntityRiskServiceType>(
        SecurityEntityRisk,
        SecurityEntityRiskService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        SecurityEntityCriticality,
        SecurityEntityCriticalityServiceType
      >(
        SecurityEntityCriticality,
        SecurityEntityCriticalityService,
      ).getRouter(),
    );

    // A project's own case priorities and statuses (Security Events > Settings).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityCasePriority, SecurityCasePriorityServiceType>(
        SecurityCasePriority,
        SecurityCasePriorityService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SecurityCaseStatus, SecurityCaseStatusServiceType>(
        SecurityCaseStatus,
        SecurityCaseStatusService,
      ).getRouter(),
    );

    /*
     * A project's own note templates and custom fields for its cases
     * (Security Events > Settings).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        SecurityCaseNoteTemplate,
        SecurityCaseNoteTemplateServiceType
      >(SecurityCaseNoteTemplate, SecurityCaseNoteTemplateService).getRouter(),
    );

    // A definition table: it answers the option editor's option-usage too.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        SecurityCaseCustomField,
        SecurityCaseCustomFieldServiceType
      >(SecurityCaseCustomField, SecurityCaseCustomFieldService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        SecurityEventConnectionRun,
        SecurityEventConnectionRunServiceType
      >(
        SecurityEventConnectionRun,
        SecurityEventConnectionRunService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<LogScrubRule, LogScrubRuleServiceType>(
        LogScrubRule,
        LogScrubRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MetricPipelineRule, MetricPipelineRuleServiceType>(
        MetricPipelineRule,
        MetricPipelineRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MetricRecordingRule, MetricRecordingRuleServiceType>(
        MetricRecordingRule,
        MetricRecordingRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TracePipeline, TracePipelineServiceType>(
        TracePipeline,
        TracePipelineService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TracePipelineProcessor, TracePipelineProcessorServiceType>(
        TracePipelineProcessor,
        TracePipelineProcessorService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      // A write with an API key says what the filter takes (#10436).
      new DropFilterAPI<TraceDropFilter, TraceDropFilterServiceType>(
        TraceDropFilter,
        TraceDropFilterService,
        "trace",
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TraceScrubRule, TraceScrubRuleServiceType>(
        TraceScrubRule,
        TraceScrubRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TraceRecordingRule, TraceRecordingRuleServiceType>(
        TraceRecordingRule,
        TraceRecordingRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<LogRecordingRule, LogRecordingRuleServiceType>(
        LogRecordingRule,
        LogRecordingRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<IncidentState, IncidentStateServiceType>(
        IncidentState,
        IncidentStateService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<
        IncidentPostmortemStatus,
        IncidentPostmortemStatusServiceType
      >(IncidentPostmortemStatus, IncidentPostmortemStatusService).getRouter(),
    );

    // A postmortem's comments and its earlier versions (#12073, #12076).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentPostmortemComment,
        IncidentPostmortemCommentServiceType
      >(
        IncidentPostmortemComment,
        IncidentPostmortemCommentService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentPostmortemVersion,
        IncidentPostmortemVersionServiceType
      >(
        IncidentPostmortemVersion,
        IncidentPostmortemVersionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<
        ScheduledMaintenanceState,
        ScheduledMaintenanceStateServiceType
      >(
        ScheduledMaintenanceState,
        ScheduledMaintenanceStateService,
      ).getRouter(),
    );

    // A status page's resources, and moving one to another's place (move).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageResource, StatusPageResourceServiceType>(
        StatusPageResource,
        StatusPageResourceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<Workflow, WorkflowServiceType>(
        Workflow,
        WorkflowService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new WorkflowVariableAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WorkflowLog, WorkflowLogServiceType>(
        WorkflowLog,
        WorkflowLogService,
      ).getRouter(),
    );

    // A workflow's versions: read only, written by WorkflowService's saves.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WorkflowVersion, WorkflowVersionServiceType>(
        WorkflowVersion,
        WorkflowVersionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<Runbook, RunbookServiceType>(
        Runbook,
        RunbookService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunbookExecution, RunbookExecutionServiceType>(
        RunbookExecution,
        RunbookExecutionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunbookRule, RunbookRuleServiceType>(
        RunbookRule,
        RunbookRuleService,
      ).getRouter(),
    );

    /*
     * Auto-remediation — approve/dismiss action routes. Mounted before the
     * generic AutoRemediationSuggestion CRUD router so these action routes
     * win the match.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AutoRemediationAPI);
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, UnifiedApprovalAPI);
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ClosedLoopOverviewAPI);
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, CanaryGateAPI);
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AiFirstResponderAPI);

    /*
     * What a scrub rule being written or turned on would take away from the
     * monitors, dashboards, saved views, recording rules, SLOs and Security
     * Events that read what it hides (#10433).
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ScrubRuleReadersAPI);

    /*
     * The IP Address scrub rules that keep Security Events from naming an
     * attacker's address, and Hash Instead, which switches one to Hash
     * (#10396).
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ScrubRuleAddressesAPI);

    /*
     * How many values each scrub rule changed in the last week, by service
     * and version, for the scrub rule lists (#10366).
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ScrubRuleValueCountsAPI);

    /*
     * What a drop or sample filter being written or turned on would take
     * from Security Events, monitors, dashboards, saved views, recording
     * rules and SLOs (#10436).
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, DropFilterImpactAPI);

    /*
     * Cluster AI access — readiness checklist + "test access" for a
     * Kubernetes cluster's AI page. Mounted before the KubernetesCluster
     * CRUD router so these action routes win the match.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, KubernetesClusterAiAccessAPI);

    /*
     * Resource AI access — readiness checklist, "test connection", agent
     * reset and insights for the AI pages of every resource a resource AI
     * agent serves (Docker, Podman, Docker Swarm, Proxmox, VMware, Ceph,
     * database servers, hosts). Mounted before those resources' CRUD
     * routers so these action routes win the match.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ResourceAiAccessAPI);

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AutoRemediationRule, AutoRemediationRuleServiceType>(
        AutoRemediationRule,
        AutoRemediationRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        AutoRemediationSuggestion,
        AutoRemediationSuggestionServiceType
      >(
        AutoRemediationSuggestion,
        AutoRemediationSuggestionService,
      ).getRouter(),
    );

    // Read-only: the rule engine writes these (AutoRemediationDecisionRecorder).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AutoRemediationDecision, AutoRemediationDecisionServiceType>(
        AutoRemediationDecision,
        AutoRemediationDecisionService,
      ).getRouter(),
    );

    /*
     * Investigation rules are AI rules now (the AI Rule resource above, at
     * /auto-remediation-rule): their old route answers 410 Gone with what
     * to use instead (RetiredApiRoute).
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, RetiredApiRoute.getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AIPostmortemRule, AIPostmortemRuleServiceType>(
        AIPostmortemRule,
        AIPostmortemRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunbookOwnerTeam, RunbookOwnerTeamServiceType>(
        RunbookOwnerTeam,
        RunbookOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunbookOwnerUser, RunbookOwnerUserServiceType>(
        RunbookOwnerUser,
        RunbookOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      // The Runner CRUD routes, and the global Runners every project sees.
      new RunnerAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunnerJob, RunnerJobServiceType>(
        RunnerJob,
        RunnerJobService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunnerOwnerTeam, RunnerOwnerTeamServiceType>(
        RunnerOwnerTeam,
        RunnerOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunnerOwnerUser, RunnerOwnerUserServiceType>(
        RunnerOwnerUser,
        RunnerOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TeamOwnerTeam, TeamOwnerTeamServiceType>(
        TeamOwnerTeam,
        TeamOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<TeamOwnerUser, TeamOwnerUserServiceType>(
        TeamOwnerUser,
        TeamOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RunbookVariable, RunbookVariableServiceType>(
        RunbookVariable,
        RunbookVariableService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      // The domains, and check-txt, which verifies one (DomainAPI).
      new DomainAPI().getRouter(),
    );

    // A status page's groups, and moving one to another's place (move).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageGroup, StatusPageGroupServiceType>(
        StatusPageGroup,
        StatusPageGroupService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentStateTimeline, IncidentStateTimelineServiceType>(
        IncidentStateTimeline,
        IncidentStateTimelineService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceStateTimeline,
        ScheduledMaintenanceStateTimelineServiceType
      >(
        ScheduledMaintenanceStateTimeline,
        ScheduledMaintenanceStateTimelineService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPagePrivateUser, StatusPagePrivateUserServiceType>(
        StatusPagePrivateUser,
        StatusPagePrivateUserService,
      ).getRouter(),
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new IncidentAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ScheduledMaintenanceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      // The keys, and reset-key, which makes a key a new one (ApiKeyAPI).
      new ApiKeyAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ApiKeyPermission, ApiKeyPermissionServiceType>(
        ApiKeyPermission,
        ApiKeyPermissionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageHeaderLink, StatusPageHeaderLinkServiceType>(
        StatusPageHeaderLink,
        StatusPageHeaderLinkService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<UserNotificationRule, UserNotificationRuleServiceType>(
        UserNotificationRule,
        UserNotificationRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageFooterLink, StatusPageFooterLinkServiceType>(
        StatusPageFooterLink,
        StatusPageFooterLinkService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ApiKeyPermission, ApiKeyPermissionServiceType>(
        ApiKeyPermission,
        ApiKeyPermissionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<IncidentSeverity, IncidentSeverityServiceType>(
        IncidentSeverity,
        IncidentSeverityService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<IncidentRole, IncidentRoleServiceType>(
        IncidentRole,
        IncidentRoleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentMember, IncidentMemberServiceType>(
        IncidentMember,
        IncidentMemberService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentOwnerUser, IncidentOwnerUserServiceType>(
        IncidentOwnerUser,
        IncidentOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentOwnerTeam, IncidentOwnerTeamServiceType>(
        IncidentOwnerTeam,
        IncidentOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentTemplate, IncidentTemplateServiceType>(
        IncidentTemplate,
        IncidentTemplateService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new MonitorTemplateAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncidentNoteTemplate, IncidentNoteTemplateServiceType>(
        IncidentNoteTemplate,
        IncidentNoteTemplateService,
      ).getRouter(),
    );

    /*
     * Form's CRUD routes plus the public routes its shareable link uses
     * (/form/public/...), in one router - mounted once, since a second
     * router for the model would shadow the first.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new FormAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<FormSubmission, FormSubmissionServiceType>(
        FormSubmission,
        FormSubmissionService,
      ).getRouter(),
    );

    /*
     * A form's own domains, with Check now, Order SSL, Reissue SSL and the
     * Status column's certificates (the routes its page calls on the domain
     * are the form API's, above).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new FormDomainAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentPostmortemTemplate,
        IncidentPostmortemTemplateServiceType
      >(
        IncidentPostmortemTemplate,
        IncidentPostmortemTemplateService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceNoteTemplate,
        ScheduledMaintenanceNoteTemplateServiceType
      >(
        ScheduledMaintenanceNoteTemplate,
        ScheduledMaintenanceNoteTemplateService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentTemplateOwnerTeam,
        IncidentTemplateOwnerTeamServiceType
      >(
        IncidentTemplateOwnerTeam,
        IncidentTemplateOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncidentTemplateOwnerUser,
        IncidentTemplateOwnerUserServiceType
      >(
        IncidentTemplateOwnerUser,
        IncidentTemplateOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorOwnerUser, MonitorOwnerUserServiceType>(
        MonitorOwnerUser,
        MonitorOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorOwnerTeam, MonitorOwnerTeamServiceType>(
        MonitorOwnerTeam,
        MonitorOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DashboardOwnerUser, DashboardOwnerUserServiceType>(
        DashboardOwnerUser,
        DashboardOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DashboardOwnerTeam, DashboardOwnerTeamServiceType>(
        DashboardOwnerTeam,
        DashboardOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WorkflowOwnerUser, WorkflowOwnerUserServiceType>(
        WorkflowOwnerUser,
        WorkflowOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WorkflowOwnerTeam, WorkflowOwnerTeamServiceType>(
        WorkflowOwnerTeam,
        WorkflowOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceOwnerUser,
        ScheduledMaintenanceOwnerUserServiceType
      >(
        ScheduledMaintenanceOwnerUser,
        ScheduledMaintenanceOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceOwnerTeam,
        ScheduledMaintenanceOwnerTeamServiceType
      >(
        ScheduledMaintenanceOwnerTeam,
        ScheduledMaintenanceOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageOwnerUser, StatusPageOwnerUserServiceType>(
        StatusPageOwnerUser,
        StatusPageOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageOwnerTeam, StatusPageOwnerTeamServiceType>(
        StatusPageOwnerTeam,
        StatusPageOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ArchivableValueAPI<Label, LabelServiceType>(
        Label,
        LabelService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<KubernetesCluster, KubernetesClusterServiceType>(
        KubernetesCluster,
        KubernetesClusterService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        KubernetesClusterOwnerTeam,
        KubernetesClusterOwnerTeamServiceType
      >(
        KubernetesClusterOwnerTeam,
        KubernetesClusterOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        KubernetesClusterOwnerUser,
        KubernetesClusterOwnerUserServiceType
      >(
        KubernetesClusterOwnerUser,
        KubernetesClusterOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ServerlessFunction, ServerlessFunctionServiceType>(
        ServerlessFunction,
        ServerlessFunctionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServerlessFunctionOwnerTeam,
        ServerlessFunctionOwnerTeamServiceType
      >(
        ServerlessFunctionOwnerTeam,
        ServerlessFunctionOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServerlessFunctionOwnerUser,
        ServerlessFunctionOwnerUserServiceType
      >(
        ServerlessFunctionOwnerUser,
        ServerlessFunctionOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServerlessFunctionLabelRule,
        ServerlessFunctionLabelRuleServiceType
      >(
        ServerlessFunctionLabelRule,
        ServerlessFunctionLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServerlessFunctionOwnerRule,
        ServerlessFunctionOwnerRuleServiceType
      >(
        ServerlessFunctionOwnerRule,
        ServerlessFunctionOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      // The CRUD routes, and App Platforms' summary (#12437).
      new CloudResourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudResourceOwnerTeam, CloudResourceOwnerTeamServiceType>(
        CloudResourceOwnerTeam,
        CloudResourceOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudResourceOwnerUser, CloudResourceOwnerUserServiceType>(
        CloudResourceOwnerUser,
        CloudResourceOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudResourceLabelRule, CloudResourceLabelRuleServiceType>(
        CloudResourceLabelRule,
        CloudResourceLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudResourceOwnerRule, CloudResourceOwnerRuleServiceType>(
        CloudResourceOwnerRule,
        CloudResourceOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RumApplication, RumApplicationServiceType>(
        RumApplication,
        RumApplicationService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RumApplicationOwnerTeam, RumApplicationOwnerTeamServiceType>(
        RumApplicationOwnerTeam,
        RumApplicationOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RumApplicationOwnerUser, RumApplicationOwnerUserServiceType>(
        RumApplicationOwnerUser,
        RumApplicationOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RumApplicationLabelRule, RumApplicationLabelRuleServiceType>(
        RumApplicationLabelRule,
        RumApplicationLabelRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RumApplicationOwnerRule, RumApplicationOwnerRuleServiceType>(
        RumApplicationOwnerRule,
        RumApplicationOwnerRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ServerlessFunctionInstance,
        ServerlessFunctionInstanceServiceType
      >(
        ServerlessFunctionInstance,
        ServerlessFunctionInstanceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudResourceInstance, CloudResourceInstanceServiceType>(
        CloudResourceInstance,
        CloudResourceInstanceService,
      ).getRouter(),
    );

    // An App Platforms environment's apps and their revisions: read-only.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudApp, CloudAppServiceType>(
        CloudApp,
        CloudAppService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CloudAppRevision, CloudAppRevisionServiceType>(
        CloudAppRevision,
        CloudAppRevisionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RumApplicationClient, RumApplicationClientServiceType>(
        RumApplicationClient,
        RumApplicationClientService,
      ).getRouter(),
    );

    /*
     * Session replay control tables. The recordings themselves are never
     * reachable through generic CRUD - they live in ClickHouse behind a
     * bespoke endpoint that enforces the separate "watch" permission.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RumSessionReplayView, RumSessionReplayViewServiceType>(
        RumSessionReplayView,
        RumSessionReplayViewService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        RumSessionErasureRequest,
        RumSessionErasureRequestServiceType
      >(RumSessionErasureRequest, RumSessionErasureRequestService).getRouter(),
    );

    /*
     * Erasing one person from Security Events' user vault (#10908), and how
     * far each open request has got (#11232).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new SecurityUserErasureRequestAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RumSessionPin, RumSessionPinServiceType>(
        RumSessionPin,
        RumSessionPinService,
      ).getRouter(),
    );

    // Saved funnels and retention tables (issue #6630).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        RumProductAnalyticsSavedView,
        RumProductAnalyticsSavedViewServiceType
      >(
        RumProductAnalyticsSavedView,
        RumProductAnalyticsSavedViewService,
      ).getRouter(),
    );

    /*
     * A project's activation milestones (issue #6830): read by its members
     * (the Welcome checklist, Setup health) and the Admin Dashboard; written
     * only by the server.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProjectMilestone, ProjectMilestoneServiceType>(
        ProjectMilestone,
        ProjectMilestoneService,
      ).getRouter(),
    );

    /*
     * What a person chose for themselves in a project (issue #6814): the
     * products they pinned. Root-only: nobody reads or writes a row through
     * these routes; ProjectProductsAPI reads and writes the caller's own.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProjectUserPreference, ProjectUserPreferenceServiceType>(
        ProjectUserPreference,
        ProjectUserPreferenceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerHost, DockerHostServiceType>(
        DockerHost,
        DockerHostService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerHostOwnerTeam, DockerHostOwnerTeamServiceType>(
        DockerHostOwnerTeam,
        DockerHostOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerHostOwnerUser, DockerHostOwnerUserServiceType>(
        DockerHostOwnerUser,
        DockerHostOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerResource, DockerResourceServiceType>(
        DockerResource,
        DockerResourceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PodmanHost, PodmanHostServiceType>(
        PodmanHost,
        PodmanHostService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PodmanHostOwnerTeam, PodmanHostOwnerTeamServiceType>(
        PodmanHostOwnerTeam,
        PodmanHostOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PodmanHostOwnerUser, PodmanHostOwnerUserServiceType>(
        PodmanHostOwnerUser,
        PodmanHostOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PodmanResource, PodmanResourceServiceType>(
        PodmanResource,
        PodmanResourceService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProxmoxCluster, ProxmoxClusterServiceType>(
        ProxmoxCluster,
        ProxmoxClusterService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackCloud, OpenStackCloudServiceType>(
        OpenStackCloud,
        OpenStackCloudService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OpenStackCloudConnectionTest,
        OpenStackCloudConnectionTestServiceType
      >(
        OpenStackCloudConnectionTest,
        OpenStackCloudConnectionTestService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackProjectUsage, OpenStackProjectUsageServiceType>(
        OpenStackProjectUsage,
        OpenStackProjectUsageService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new OpenStackProjectNoticeAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OpenStackProjectNoticeDelivery,
        OpenStackProjectNoticeDeliveryServiceType
      >(
        OpenStackProjectNoticeDelivery,
        OpenStackProjectNoticeDeliveryService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackBudget, OpenStackBudgetServiceType>(
        OpenStackBudget,
        OpenStackBudgetService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackCloudCheck, OpenStackCloudCheckServiceType>(
        OpenStackCloudCheck,
        OpenStackCloudCheckService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<VMwareVCenter, VMwareVCenterServiceType>(
        VMwareVCenter,
        VMwareVCenterService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        VMwareVCenterConnectionTest,
        VMwareVCenterConnectionTestServiceType
      >(
        VMwareVCenterConnectionTest,
        VMwareVCenterConnectionTestService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IoTFleet, IoTFleetServiceType>(
        IoTFleet,
        IoTFleetService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DockerSwarmCluster, DockerSwarmClusterServiceType>(
        DockerSwarmCluster,
        DockerSwarmClusterService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProxmoxClusterOwnerTeam, ProxmoxClusterOwnerTeamServiceType>(
        ProxmoxClusterOwnerTeam,
        ProxmoxClusterOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackCloudOwnerTeam, OpenStackCloudOwnerTeamServiceType>(
        OpenStackCloudOwnerTeam,
        OpenStackCloudOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<VMwareVCenterOwnerTeam, VMwareVCenterOwnerTeamServiceType>(
        VMwareVCenterOwnerTeam,
        VMwareVCenterOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IoTFleetOwnerTeam, IoTFleetOwnerTeamServiceType>(
        IoTFleetOwnerTeam,
        IoTFleetOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DockerSwarmClusterOwnerTeam,
        DockerSwarmClusterOwnerTeamServiceType
      >(
        DockerSwarmClusterOwnerTeam,
        DockerSwarmClusterOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProxmoxClusterOwnerUser, ProxmoxClusterOwnerUserServiceType>(
        ProxmoxClusterOwnerUser,
        ProxmoxClusterOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<OpenStackCloudOwnerUser, OpenStackCloudOwnerUserServiceType>(
        OpenStackCloudOwnerUser,
        OpenStackCloudOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<VMwareVCenterOwnerUser, VMwareVCenterOwnerUserServiceType>(
        VMwareVCenterOwnerUser,
        VMwareVCenterOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IoTFleetOwnerUser, IoTFleetOwnerUserServiceType>(
        IoTFleetOwnerUser,
        IoTFleetOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        DockerSwarmClusterOwnerUser,
        DockerSwarmClusterOwnerUserServiceType
      >(
        DockerSwarmClusterOwnerUser,
        DockerSwarmClusterOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CephCluster, CephClusterServiceType>(
        CephCluster,
        CephClusterService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CephClusterOwnerTeam, CephClusterOwnerTeamServiceType>(
        CephClusterOwnerTeam,
        CephClusterOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CephClusterOwnerUser, CephClusterOwnerUserServiceType>(
        CephClusterOwnerUser,
        CephClusterOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StorageArray, StorageArrayServiceType>(
        StorageArray,
        StorageArrayService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StorageArrayConnection, StorageArrayConnectionServiceType>(
        StorageArrayConnection,
        StorageArrayConnectionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        StorageArrayConnectionTest,
        StorageArrayConnectionTestServiceType
      >(
        StorageArrayConnectionTest,
        StorageArrayConnectionTestService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StorageArrayOwnerTeam, StorageArrayOwnerTeamServiceType>(
        StorageArrayOwnerTeam,
        StorageArrayOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StorageArrayOwnerUser, StorageArrayOwnerUserServiceType>(
        StorageArrayOwnerUser,
        StorageArrayOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<XcpNgPool, XcpNgPoolServiceType>(
        XcpNgPool,
        XcpNgPoolService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<XcpNgConnection, XcpNgConnectionServiceType>(
        XcpNgConnection,
        XcpNgConnectionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<XcpNgConnectionTest, XcpNgConnectionTestServiceType>(
        XcpNgConnectionTest,
        XcpNgConnectionTestService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<HostCredentialProfile, HostCredentialProfileServiceType>(
        HostCredentialProfile,
        HostCredentialProfileService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<HostConnectionTest, HostConnectionTestServiceType>(
        HostConnectionTest,
        HostConnectionTestService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<XcpNgPoolOwnerTeam, XcpNgPoolOwnerTeamServiceType>(
        XcpNgPoolOwnerTeam,
        XcpNgPoolOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<XcpNgPoolOwnerUser, XcpNgPoolOwnerUserServiceType>(
        XcpNgPoolOwnerUser,
        XcpNgPoolOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DatabaseServer, DatabaseServerServiceType>(
        DatabaseServer,
        DatabaseServerService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DatabaseServerEndpoint, DatabaseServerEndpointServiceType>(
        DatabaseServerEndpoint,
        DatabaseServerEndpointService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DatabaseServerOwnerTeam, DatabaseServerOwnerTeamServiceType>(
        DatabaseServerOwnerTeam,
        DatabaseServerOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DatabaseServerOwnerUser, DatabaseServerOwnerUserServiceType>(
        DatabaseServerOwnerUser,
        DatabaseServerOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MessageQueue, MessageQueueServiceType>(
        MessageQueue,
        MessageQueueService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MessageQueueOwnerTeam, MessageQueueOwnerTeamServiceType>(
        MessageQueueOwnerTeam,
        MessageQueueOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MessageQueueOwnerUser, MessageQueueOwnerUserServiceType>(
        MessageQueueOwnerUser,
        MessageQueueOwnerUserService,
      ).getRouter(),
    );

    // The hosts' CRUD routes and the Hosts list's Needs attention read.
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new HostAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<HostOwnerTeam, HostOwnerTeamServiceType>(
        HostOwnerTeam,
        HostOwnerTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<HostOwnerUser, HostOwnerUserServiceType>(
        HostOwnerUser,
        HostOwnerUserService,
      ).getRouter(),
    );

    /*
     * Log sessions (#9806): every app's logs from an Android device for a
     * while, asked for and cancelled here, and their lines downloaded as a
     * file (#9966); the device moves them on through the Android agent's
     * own route (Telemetry, AndroidAgentLogSessions).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new HostLogSessionAPI().getRouter(),
    );

    /*
     * Collector Configs (Hosts > Collector Configs): the config OneUptime
     * sends to the hosts it manages, checked on every save, and the versions
     * every save makes - written only by the config's service, so their
     * router only reads.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<HostCollectorConfig, HostCollectorConfigServiceType>(
        HostCollectorConfig,
        HostCollectorConfigService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        HostCollectorConfigVersion,
        HostCollectorConfigVersionServiceType
      >(
        HostCollectorConfigVersion,
        HostCollectorConfigVersionService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<EmailVerificationToken, EmailVerificationTokenServiceType>(
        EmailVerificationToken,
        EmailVerificationTokenService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<UserOnCallLog, UserNotificationLogServiceType>(
        UserOnCallLog,
        UserOnCallLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserNotificationSettingAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        OnCallDutyPolicyCustomField,
        OnCallDutyPolicyCustomFieldServiceType
      >(
        OnCallDutyPolicyCustomField,
        OnCallDutyPolicyCustomFieldService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProjectSmtpConfig, ProjectSMTPConfigServiceType>(
        ProjectSmtpConfig,
        ProjectSmtpConfigService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<SmsLog, SmsLogServiceType>(SmsLog, SmsLogService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new WhatsAppLogAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new TelegramLogAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PushNotificationLog, PushNotificationLogServiceType>(
        PushNotificationLog,
        PushNotificationLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<WebhookLog, WebhookLogServiceType>(
        WebhookLog,
        WebhookLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        WorkspaceNotificationLog,
        WorkspaceNotificationLogServiceType
      >(WorkspaceNotificationLog, WorkspaceNotificationLogService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<EmailLog, EmailLogServiceType>(
        EmailLog,
        EmailLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<ProjectSCIMLog, ProjectSCIMLogServiceType>(
        ProjectSCIMLog,
        ProjectSCIMLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageSCIMLog, StatusPageSCIMLogServiceType>(
        StatusPageSCIMLog,
        StatusPageSCIMLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<Reseller, ResellerServiceType>(
        Reseller,
        ResellerService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CallLog, CallLogServiceType>(
        CallLog,
        CallLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageSSO, StatusPageSSOServiceType>(
        StatusPageSSO,
        StatusPageSSOService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<StatusPageOIDC, StatusPageOIDCServiceType>(
        StatusPageOIDC,
        StatusPageOIDCService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MonitorTimelineStatus, MonitorTimelineStatusServiceType>(
        MonitorTimelineStatus,
        MonitorTimelineStatusService,
      ).getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new ShortLinkAPI().getRouter());
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new MonitorAPI().getRouter());
    /*
     * The Affected Resources picker's one search across every kind of
     * resource (issue #5341). Its own path, beside no CRUD router: nothing
     * else answers under `/affected-resources`.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AffectedResourceSearchAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new StatusPageAPI().getRouter(),
    );

    // OnCallDutyPolicyAPI
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new OnCallDutyPolicyAPI().getRouter(),
    );

    // IncomingCallPolicy
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncomingCallPolicy, IncomingCallPolicyServiceType>(
        IncomingCallPolicy,
        IncomingCallPolicyService,
      ).getRouter(),
    );

    // IncomingCallPolicyEscalationRule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncomingCallPolicyEscalationRule,
        IncomingCallPolicyEscalationRuleServiceType
      >(
        IncomingCallPolicyEscalationRule,
        IncomingCallPolicyEscalationRuleService,
      ).getRouter(),
    );

    // IncomingCallPolicyPhoneNumber (read-only through model permissions)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        IncomingCallPolicyPhoneNumber,
        IncomingCallPolicyPhoneNumberServiceType
      >(
        IncomingCallPolicyPhoneNumber,
        IncomingCallPolicyPhoneNumberService,
      ).getRouter(),
    );

    // IncomingCallLog
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncomingCallLog, IncomingCallLogServiceType>(
        IncomingCallLog,
        IncomingCallLogService,
      ).getRouter(),
    );

    // IncomingCallLogItem
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<IncomingCallLogItem, IncomingCallLogItemServiceType>(
        IncomingCallLogItem,
        IncomingCallLogItemService,
      ).getRouter(),
    );

    /*
     * On-call responder readiness — "can this person actually be paged?" for a
     * policy, the whole project, or one user. A bare router, not a
     * `new ...().getRouter()`, because it inherits from no CRUD model; see the
     * header of OnCallReadinessAPI.ts for why extending BaseAPI (as
     * TeamComplianceAPI does) would re-register a whole model's routes as dead
     * code.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, OnCallReadinessAPI);

    /*
     * Which teams, on-call policies and on-call schedules of a project share
     * a name (SharedNamesAPI, #9746), for their lists to mark. A bare router
     * for the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, SharedNamesAPI);

    /*
     * Names that repeat in a project (UniqueNamesAPI, #10761): whether a
     * name a form takes is another record's, for the form to warn, and the
     * names a project holds twice, for Project Settings to list beside
     * Require Unique Names. A bare router for the same reason as
     * OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, UniqueNamesAPI);

    /*
     * Test pages (OnCallTestPageAPI): send a test page to yourself, a member
     * or an on-call policy, see what it will send first and what became of
     * it after. A bare router for the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, OnCallTestPageAPI);

    /*
     * How to reach me (PagingLadderAPI, #6820): save a paging ladder as a
     * person's on-call rules, in every card of the grid, in one request. A
     * bare router for the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, PagingLadderAPI);

    /*
     * Who is told when a monitor goes down (WhoIsToldAPI): the chain from a
     * monitor to the people it reaches, and every break in it. A bare
     * router for the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, WhoIsToldAPI);

    /*
     * Who was told about an incident or an alert, as it happened
     * (WhoWasToldAPI, #7075): its on-call pages and notifications, by
     * person and channel, as the reader may read them. A bare router for
     * the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, WhoWasToldAPI);

    /*
     * Setup health (SetupHealthAPI, #6812): what is misconfigured in the
     * project, each finding with its fix, and the counts Home says. A bare
     * router for the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, SetupHealthAPI);

    /*
     * Whether a page can reach this project's people by email, SMS and call
     * (ProjectCanSendAPI, #7151, #6880): three yes-or-noes for any member,
     * never why. A bare router for the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ProjectCanSendAPI);

    /*
     * Whether this server is behind on storing telemetry, sending
     * notifications or checking monitors, and since when
     * (ProjectServerImpactAPI, #12798): three answers for any member, never
     * which datastore or queue. A bare router for the same reason as
     * OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ProjectServerImpactAPI);

    /*
     * What Security Events trusts as a proxy without being told
     * (SecurityTrustedProxiesAPI, #10546): the edges the project connected
     * and its own application load balancers, for Trusted Proxies to show.
     * A bare router for the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, SecurityTrustedProxiesAPI);

    /*
     * What refers to a record (UsedByAPI, #6813): the status pages that
     * show a monitor, the policies that page a schedule, the monitors that
     * watch a service, and the rest, read with the caller's permissions. A
     * bare router for the same reason as OnCallReadinessAPI.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, UsedByAPI);

    /*
     * The Welcome checklist on Home (issue #6803): the project's goals and
     * its checklist, with each step ticked on what works, for the person
     * asking. A bare router for the same reason as OnCallReadinessAPI: it
     * is no model's CRUD, and the service reads and writes as root, so its
     * own checks are the gate.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, WelcomeChecklistAPI);

    /*
     * A guided setup's run, kept on the server (#7253): one per project,
     * person and setup, so another device opens the setup where the person
     * left it. A bare router as WelcomeChecklistAPI is: each route serves
     * the caller's own run, and the service reads and writes as root.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, GuidedSetupRunAPI);

    /*
     * Guided member onboarding (issue #11797): project-level step modes and
     * custom team instructions, plus each member's completion/deferral state.
     * A bare router as WelcomeChecklistAPI and ProjectProductsAPI are.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, MemberOnboardingAPI);

    /*
     * Asking people how things went (issue #6832): the question at the end
     * of a guided setup, Give feedback, Was this clear? and the first-week
     * check-in, kept on this server for its master admins (Admin Dashboard
     * > Feedback). A bare router for the same reason as OnCallReadinessAPI:
     * ProductFeedback has no CRUD API, and the service writes as root, so
     * the router's own checks are the gate.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ProductFeedbackAPI);

    /*
     * A project's products (issue #6814): the ones it hides, the ones the
     * person asking pinned, what is in use and the plan each needs, in one
     * answer; and the routes that show and hide a product and keep a
     * person's pins. A bare router for the same reason as
     * WelcomeChecklistAPI: no model's CRUD, and the service reads and
     * writes as root, so its own checks are the gate.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ProjectProductsAPI);

    /*
     * Telemetry usage (Project Settings > Telemetry & APM > Usage, and the
     * Admin Dashboard's Telemetry Usage): read from the staged usage rows,
     * with billing on or off. A bare router for the same reason as
     * OnCallReadinessAPI: TelemetryUsageBilling's CRUD routes are mounted on
     * their own, with the other models'.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, TelemetryUsageAPI);

    /*
     * Telemetry ingestion budgets, read: a project's for the Usage page and
     * the explorers' banner, any project's for the Admin Dashboard.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, TelemetryIngestionBudgetAPI);

    /*
     * Import from another tool (Project Settings > Advanced > Import from
     * another tool). A bare router for the same reason as OnCallReadinessAPI: its
     * runs are internal rows with no CRUD API, so the router's own checks
     * are the whole gate.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, ToolImportAPI);

    /*
     * Importing a discovery scan's hosts as network devices (Network >
     * Discovery > Review Results). A bare router for the same reason as
     * ToolImportAPI: its imports are internal rows with no CRUD API, so the
     * router's own checks are the whole gate, and the import itself acts
     * as the person who asked for it.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      NetworkDeviceDiscoveryImportAPI,
    );

    /*
     * Changing many monitors' template (a template's Linked Monitors, the
     * Monitors list's Link to Template, a template's Delete that clears its
     * criteria first: issues #11260, #11266). A bare router for the same
     * reason as the discovery import's: its changes are internal rows with
     * no CRUD API, so the router's own checks are the whole gate, and the
     * change itself acts as the person who asked for it.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, MonitorTemplateChangeAPI);

    /*
     * Running a discovery scan again, on demand (Network > Discovery > Run
     * Again, issue #10334). A bare router beside the scan's CRUD API, which
     * claims no `/:id/run` path: the run is written as root, so its own
     * check of who may edit scans is the gate.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      NetworkDeviceDiscoveryScanRunAPI,
    );

    /*
     * Naming rules (Network > Settings > Naming Rules, issue #6619): what an
     * import names each host, and the devices that do not follow the rules,
     * renamed after a preview. A bare router for the same reason as the
     * import's: a plan reads every device and rule as root, so its own
     * checks are the gate.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, NetworkDeviceNamingAPI);

    /*
     * The Discovered Devices list (Network > Discovered Devices): every
     * device switches and controllers saw, searched and paged in the
     * database, hidden from the map and shown on it again in bulk. A bare
     * router: the list reads three tables at once, so there is no one
     * model's CRUD API to extend, and its own checks are the gate.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, NetworkDiscoveredDeviceAPI);

    /*
     * Refresh: a network device read again now - by its probe, and by the
     * Meraki connection that describes it (NetworkDeviceRefreshAPI).
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, NetworkDeviceRefreshAPI);

    /*
     * The Network Device monitors watching a device, for its Overview and
     * Monitors pages (NetworkDeviceWatchingMonitorsAPI, issue #8101): read
     * by the device through MonitorNetworkDevice, not by listing every
     * Network Device monitor of the project in the browser.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      NetworkDeviceWatchingMonitorsAPI,
    );

    /*
     * The monitors that check a device's address but are tied to no
     * device, for its Monitors card (NetworkDeviceUntiedMonitorsAPI, issue
     * #9903): each with what its probes see at the address, so the card
     * offers a one-click tie or says why not.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, NetworkDeviceUntiedMonitorsAPI);

    /*
     * On-call calendar feeds. The custom router carries the public
     * capability routes (/on-call-calendar/user|schedule|project/:token/...,
     * no UserMiddleware -- the token in the path is the credential) and the
     * session routes the settings pages and the mobile app use (/feed/*,
     * /schedule-feed/*, /project-feed/*, /my-shifts). A bare router for the
     * same reason OnCallReadinessAPI is one. The five generic CRUD routers
     * below serve the settings columns; every token column has read [] so
     * CRUD can never return one.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, OnCallCalendarAPI);

    /*
     * The team's calendar link for scheduled maintenance: the public
     * capability route (/scheduled-maintenance-calendar/project/:token/...,
     * no UserMiddleware - the token in the path is the credential) and the
     * session routes the Subscribe dialog uses (/project-feed/*). Its CRUD
     * router below serves the link's on / off switch; the token columns
     * have read [] so CRUD never returns one.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      ScheduledMaintenanceCalendarAPI,
    );

    /*
     * The schedule timeline: every schedule the caller can read, side by
     * side over a week or a month (/on-call-schedule-timeline). Session-only;
     * it reads through the same schedule-level shift cache as the feeds.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, OnCallScheduleTimelineAPI);

    /*
     * The links behind a record's Open in Slack, Open in Microsoft Teams or
     * Open in Mattermost button
     * (/workspace-channel-link/<record type>/<id>). Session-only; the
     * record is read with the caller's own permissions first.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, WorkspaceChannelLinkAPI);

    /*
     * Who is in a record's own channel, and adding people to it from its
     * page (/workspace-channel-members/<record type>/<id>, .../add). The
     * record is read with the caller's own permissions first; adding
     * needs permission to edit it.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, WorkspaceChannelMembersAPI);

    /*
     * A form submission's follow-up on the page of the record it created
     * (/form-follow-up/<record type>/<id>, .../reply, .../people): read with
     * the caller's own permissions on the record and its private notes;
     * replying and changing who follows needs permission to edit it.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, FormFollowUpRecordAPI);

    /*
     * Asking every member of the project to connect their Slack or
     * Microsoft Teams account, by direct message
     * (/workspace-ask-to-connect/<workspace type>). For project owners and
     * admins.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, WorkspaceAskToConnectAPI);

    /*
     * "Can't take it? Escalate" for the signed-in person's own pages about
     * a record (/on-call-page/pass-on/<record type>/<id>), from a record's
     * page in the Dashboard and from the mobile app.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, OnCallPagePassOnAPI);

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<UserOnCallCalendarFeed, UserOnCallCalendarFeedServiceType>(
        UserOnCallCalendarFeed,
        UserOnCallCalendarFeedService,
      ).getRouter(),
    );

    /*
     * The MCP clients members have connected by signing in
     * (/mcp-client-authorization). Mounted so that a member can list and
     * revoke their own, and an administrator everybody's; the model's create
     * and update lists are empty, so reading and deleting are all the CRUD
     * router will do. A grant is only ever MADE by the consent endpoint
     * (FeatureSet/MCP/OAuth/ConsentEndpoint).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<McpOAuthGrant, McpOAuthGrantServiceType>(
        McpOAuthGrant,
        McpOAuthGrantService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyScheduleCalendarFeed,
        OnCallDutyPolicyScheduleCalendarFeedServiceType
      >(
        OnCallDutyPolicyScheduleCalendarFeed,
        OnCallDutyPolicyScheduleCalendarFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ProjectOnCallCalendarFeed,
        ProjectOnCallCalendarFeedServiceType
      >(
        ProjectOnCallCalendarFeed,
        ProjectOnCallCalendarFeedService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceCalendarFeed,
        ScheduledMaintenanceCalendarFeedServiceType
      >(
        ScheduledMaintenanceCalendarFeed,
        ScheduledMaintenanceCalendarFeedService,
      ).getRouter(),
    );

    /*
     * Calendars from outside the project, drawn on the maintenance
     * calendar (Calendar Settings): their CRUD routes and Read now
     * (/scheduled-maintenance-external-calendar/:id/read-now). Their link is
     * write-only (read [] on the column). Their events are written by the
     * Workers alone - every write list is empty - and this router serves the
     * calendar page's reads of them.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ScheduledMaintenanceExternalCalendarAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        ScheduledMaintenanceExternalCalendarEvent,
        ScheduledMaintenanceExternalCalendarEventServiceType
      >(
        ScheduledMaintenanceExternalCalendarEvent,
        ScheduledMaintenanceExternalCalendarEventService,
      ).getRouter(),
    );

    /*
     * Holiday calendars (#12639): the days a schedule layer can be off on,
     * and an on-call rule can leave out of its working hours - their CRUD
     * routes and Read now (/holiday-calendar/:id/read-now) - and their
     * holidays. The calendar's link is write-only (read [] on the column).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new HolidayCalendarAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<Holiday, HolidayServiceType>(
        Holiday,
        HolidayService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<UserOnCallShiftReminder, UserOnCallShiftReminderServiceType>(
        UserOnCallShiftReminder,
        UserOnCallShiftReminderService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        UserOnCallShiftReminderLog,
        UserOnCallShiftReminderLogServiceType
      >(
        UserOnCallShiftReminderLog,
        UserOnCallShiftReminderLogService,
      ).getRouter(),
    );

    /*
     * The owner-email rollup queue and its claim ledger. Both routers deny
     * every operation - the models' table access lists are empty, because
     * they are mail-delivery bookkeeping and not a user-facing resource.
     * They are mounted anyway so the models stay addressable like every
     * other tenant model, exactly as UserOnCallShiftReminderLog above is.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        UserNotificationEmailRollupItem,
        UserNotificationEmailRollupItemServiceType
      >(
        UserNotificationEmailRollupItem,
        UserNotificationEmailRollupItemService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        UserNotificationEmailRollupBatch,
        UserNotificationEmailRollupBatchServiceType
      >(
        UserNotificationEmailRollupBatch,
        UserNotificationEmailRollupBatchService,
      ).getRouter(),
    );

    /*
     * Unlike the two rollup tables above, this one is genuinely used by a
     * person: the User Settings > Email Preferences page reads and writes it
     * through this router to turn burst rollup off for themselves. Its
     * access control is Permission.CurrentUser scoped by
     * @CurrentUserCanAccessRecordBy("userId"), so a member can only ever see
     * or change their own row.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        UserNotificationEmailRollupSetting,
        UserNotificationEmailRollupSettingServiceType
      >(
        UserNotificationEmailRollupSetting,
        UserNotificationEmailRollupSettingService,
      ).getRouter(),
    );

    /*
     * Administrative management of another member's notification methods —
     * add, remove, re-send a verification code. A bare router for the same
     * reason as the one above: it inherits from no CRUD model, and the seven
     * method models it acts on stay scoped to their owners, so this router
     * carries its own authorisation rather than borrowing theirs. See the
     * header of UserNotificationMethodAdminAPI.ts.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, UserNotificationMethodAdminAPI);

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new WorkspaceNotificationRuleAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new WorkspaceUserGroupAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new VideoCallConnectionAPI().getRouter(),
    );
    /*
     * Incident calls, with their transcripts and what OneUptime AI read in
     * them (IncidentVideoCallAPI).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new IncidentVideoCallAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AlertVideoCall, AlertVideoCallServiceType>(
        AlertVideoCall,
        AlertVideoCallService,
      ).getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new WorkspaceNotificationSummaryAPI().getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new FileAPI().getRouter());
    /*
     * The files records' File and Multiple files custom fields hold, to the
     * people who may read the records (CustomFieldFileAPI).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldFileAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new MonitorGroupAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new StatusPageDomainAPI().getRouter(),
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new DashboardAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new DashboardDomainAPI().getRouter(),
    );

    /*
     * Who signs in to a dashboard's public link when it asks its visitors
     * to (#10250): its private users, and its SAML and OIDC single sign-on.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DashboardPrivateUser, DashboardPrivateUserServiceType>(
        DashboardPrivateUser,
        DashboardPrivateUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DashboardSSO, DashboardSSOServiceType>(
        DashboardSSO,
        DashboardSSOService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DashboardOIDC, DashboardOIDCServiceType>(
        DashboardOIDC,
        DashboardOIDCService,
      ).getRouter(),
    );

    /*
     * Who signs in to a form's public link when it asks its visitors to
     * (#10249): its private users, and its SAML and OIDC single sign-on.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<FormPrivateUser, FormPrivateUserServiceType>(
        FormPrivateUser,
        FormPrivateUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<FormSSO, FormSSOServiceType>(
        FormSSO,
        FormSSOService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<FormOIDC, FormOIDCServiceType>(
        FormOIDC,
        FormOIDCService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ProjectSsoAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ProjectOidcAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<GlobalSso, GlobalSsoServiceType>(
        GlobalSso,
        GlobalSsoService,
      ).getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<GlobalOidc, GlobalOidcServiceType>(
        GlobalOidc,
        GlobalOidcService,
      ).getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<GlobalSsoProject, GlobalSsoProjectServiceType>(
        GlobalSsoProject,
        GlobalSsoProjectService,
      ).getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<GlobalOidcProject, GlobalOidcProjectServiceType>(
        GlobalOidcProject,
        GlobalOidcProjectService,
      ).getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ResellerPlanAPI().getRouter(),
    );
    /*
     * Enterprise API routers from the Enterprise Edition module (ee/): the
     * license client (activate / refresh), team compliance status, and - only
     * on the hosted oneuptime.com (billing enabled) - the license server with
     * its instance usage, and the cloud marketplaces' and Vercel
     * Marketplace's routes (landing pages, webhooks, the provider API Vercel
     * calls, the purchase page's routes). The Community Edition mounts none
     * of them.
     */
    const enterpriseApiRouters: Array<ExpressRouter> =
      EnterpriseEdition.getModule()?.getApiRouters() || [];

    for (const enterpriseApiRouter of enterpriseApiRouters) {
      app.use(`/${APP_NAME.toLocaleLowerCase()}`, enterpriseApiRouter);
    }

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new OpenSourceDeploymentAPI().getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new SlackAPI().getRouter());
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new MattermostAPI().getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new MatrixAPI().getRouter());
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new MicrosoftTeamsAPI().getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new GitHubAPI().getRouter());
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new VideoCallOAuthAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new GlobalConfigAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserNotificationLogTimelineAPI().getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new UserCallAPI().getRouter());
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserTotpAuthAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserTwoFactorBackupCodeAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserWebAuthnAPI().getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new UserEmailAPI().getRouter());
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new UserSMSAPI().getRouter());
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserIncomingCallNumberAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserWhatsAppAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserTelegramAPI().getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new UserSlackAPI().getRouter());
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserMicrosoftTeamsAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserMattermostAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new UserWebhookAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomNotificationChannelAPI().getRouter(),
    );
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new UserPushAPI().getRouter());
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new ProbeAPI().getRouter());
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new AIAgentAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AIAgentOwnerUser, AIAgentOwnerUserServiceType>(
        AIAgentOwnerUser,
        AIAgentOwnerUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AIAgentOwnerTeam, AIAgentOwnerTeamServiceType>(
        AIAgentOwnerTeam,
        AIAgentOwnerTeamService,
      ).getRouter(),
    );

    // AI Agent Task
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AIAgentTaskAPI().getRouter(),
    );

    // AI Agent Task Log
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AIAgentTaskLogAPI().getRouter(),
    );

    // AI Agent Task Pull Request
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AIAgentTaskPullRequestAPI().getRouter(),
    );

    // AI Agent Data API (for AI Agent to fetch data)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AIAgentDataAPI().getRouter(),
    );

    // The agent worker's protocol for GitHub-triggered runs.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AIAgentGitHubAPI().getRouter(),
    );

    // The agent worker's protocol for requests from Code.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AIAgentCodeTaskAPI().getRouter(),
    );

    // The code agent's production telemetry tools, run by the server.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new AIAgentTelemetryAPI().getRouter(),
    );

    // Code: repositories, their tasks, and asking AI in them.
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new CodeTaskAPI().getRouter());

    // Code: connecting repositories on GitLab, Forgejo, Gitea or a Git server.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CodeRepositoryConnectionAPI().getRouter(),
    );

    // Code: webhooks for GitLab, Forgejo, and Gitea repositories.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CodeHostWebhookAPI().getRouter(),
    );

    // Code Fix Runs (dashboard reads of CodeFix AIRuns + their event trails)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CodeFixRunAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new LlmProviderAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new DataSourceAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<LlmLog, LlmLogServiceType>(LlmLog, LlmLogService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new StatusPageSubscriberAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BillingPaymentMethodAPI().getRouter(),
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new ProjectAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BillingInvoiceAPI().getRouter(),
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new BillingAPI().getRouter());

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ScheduledMaintenancePublicNoteAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ScheduledMaintenanceInternalNoteAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new IncidentPublicNoteAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new IncidentEpisodePublicNoteAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new IncidentInternalNoteAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new IncidentPostmortemActionItemAPI().getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        ScheduledMaintenanceCustomField,
        ScheduledMaintenanceCustomFieldServiceType
      >(
        ScheduledMaintenanceCustomField,
        ScheduledMaintenanceCustomFieldService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyEscalationRuleUser,
        OnCallDutyPolicyEscalationRuleUserServiceType
      >(
        OnCallDutyPolicyEscalationRuleUser,
        OnCallDutyPolicyEscalationRuleUserService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyEscalationRuleTeam,
        OnCallDutyPolicyEscalationRuleTeamServiceType
      >(
        OnCallDutyPolicyEscalationRuleTeam,
        OnCallDutyPolicyEscalationRuleTeamService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyEscalationRuleSchedule,
        OnCallDutyPolicyEscalationRuleScheduleServiceType
      >(
        OnCallDutyPolicyEscalationRuleSchedule,
        OnCallDutyPolicyEscalationRuleScheduleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyExecutionLog,
        OnCallDutyPolicyExecutionLogServiceType
      >(
        OnCallDutyPolicyExecutionLog,
        OnCallDutyPolicyExecutionLogService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<PromoCode, PromoCodeServiceType>(
        PromoCode,
        PromoCodeService,
      ).getRouter(),
    );

    /*
     * Read/list of deleted projects for customer outreach
     * (empty table ACLs — master admin only).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<DeletedProject, DeletedProjectServiceType>(
        DeletedProject,
        DeletedProjectService,
      ).getRouter(),
    );

    // Marketplace purchases, the usage reported for them and their balance top-ups: master admin only (empty table ACLs).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MarketplaceSubscription, MarketplaceSubscriptionServiceType>(
        MarketplaceSubscription,
        MarketplaceSubscriptionService,
      ).getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MarketplaceUsageReport, MarketplaceUsageReportServiceType>(
        MarketplaceUsageReport,
        MarketplaceUsageReportService,
      ).getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<MarketplaceCharge, MarketplaceChargeServiceType>(
        MarketplaceCharge,
        MarketplaceChargeService,
      ).getRouter(),
    );
    // Vercel Marketplace installations and their connected Vercel projects: master admin only too.
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        VercelMarketplaceInstallation,
        VercelMarketplaceInstallationServiceType
      >(
        VercelMarketplaceInstallation,
        VercelMarketplaceInstallationService,
      ).getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        VercelMarketplaceConnection,
        VercelMarketplaceConnectionServiceType
      >(
        VercelMarketplaceConnection,
        VercelMarketplaceConnectionService,
      ).getRouter(),
    );

    // Code Repository
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<CodeRepository, CodeRepositoryServiceType>(
        CodeRepository,
        CodeRepositoryService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyExecutionLogTimeline,
        OnCallDutyPolicyExecutionLogTimelineServiceType
      >(
        OnCallDutyPolicyExecutionLogTimeline,
        OnCallDutyPolicyExecutionLogTimelineService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        IncidentCustomField,
        IncidentCustomFieldServiceType
      >(IncidentCustomField, IncidentCustomFieldService).getRouter(),
    );

    // An on-call policy's escalation rules, and moving one to another's place (move).
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        OnCallDutyPolicyEscalationRule,
        OnCallDutyPolicyEscalationRuleServiceType
      >(
        OnCallDutyPolicyEscalationRule,
        OnCallDutyPolicyEscalationRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        MonitorCustomField,
        MonitorCustomFieldServiceType
      >(MonitorCustomField, MonitorCustomFieldService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<TeamCustomField, TeamCustomFieldServiceType>(
        TeamCustomField,
        TeamCustomFieldService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new CustomFieldDefinitionAPI<
        StatusPageCustomField,
        StatusPageCustomFieldServiceType
      >(StatusPageCustomField, StatusPageCustomFieldService).getRouter(),
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, NotificationAPI);

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AIBillingAPI);

    // AI Observability Chat
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AIChatAPI);

    /*
     * Ask AI's setup actions, one call each, outside the chat: the MCP
     * server's outcome-level tools (#7241).
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, SetupActionAPI);

    /*
     * Ask AI's Data Security actions, one call each, outside the chat: the
     * MCP server's scrub, judge, accept, owners, rule and response tools
     * (#10378).
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, DataSecurityActionAPI);

    // AI code-fix readiness — the gates a code-fix run passes, project-wide
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AIReadinessAPI);

    // What a project's AI used today, against its own daily AI limits
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AIDailyUsageAPI);

    // AI SRE — live incident investigation panel data
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AIInvestigationAPI);

    // The AI section of the Incidents and Alerts menus: AI Insights and Logs.
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, IncidentAlertAiActivityAPI);

    // The AI section of the telemetry products' menus: readiness and Logs.
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, TelemetryAiAPI);

    // AI SRE — the shared conversation in the investigation box
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AIInvestigationConversationAPI);

    /*
     * AI Insights — human verdict/resolve actions + live triage
     * panel data. Mounted before the generic AIInsight CRUD router
     * so these action routes win the match.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, AIInsightAPI);

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AIConversation, AIConversationServiceType>(
        AIConversation,
        AIConversationService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AIConversationMessage, AIConversationMessageServiceType>(
        AIConversationMessage,
        AIConversationMessageService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AIRun, AIRunServiceType>(AIRun, AIRunService).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AIInsight, AIInsightServiceType>(
        AIInsight,
        AIInsightService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<AIRunEvent, AIRunEventServiceType>(
        AIRunEvent,
        AIRunEventService,
      ).getRouter(),
    );

    /*
     * The session replay health endpoint reports which recorder build this
     * deployment publishes. The manifest reader lives in the BrowserRecorder
     * feature set, which Common cannot import, so the read service takes it
     * through a provider seam registered here, where both sides are known.
     */
    SessionReplayReadService.setPublishedRecorderVersionProvider(
      getRecorderVersion,
    );

    app.use(`/${APP_NAME.toLocaleLowerCase()}`, TelemetryAPI);

    // The Prometheus HTTP API over the project's metrics: PromQL (#6796).
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, PrometheusAPI);

    // The Loki HTTP API over the project's logs: LogQL (#7700).
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, LokiAPI);

    //attach api's
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new UserAPI().getRouter());

    // network device
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDevice, NetworkDeviceServiceType>(
        NetworkDevice,
        NetworkDeviceService,
      ).getRouter(),
    );

    // network interface
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkInterface, NetworkInterfaceServiceType>(
        NetworkInterface,
        NetworkInterfaceService,
      ).getRouter(),
    );

    // network device owner user
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceOwnerUser, NetworkDeviceOwnerUserServiceType>(
        NetworkDeviceOwnerUser,
        NetworkDeviceOwnerUserService,
      ).getRouter(),
    );

    // network device owner team
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceOwnerTeam, NetworkDeviceOwnerTeamServiceType>(
        NetworkDeviceOwnerTeam,
        NetworkDeviceOwnerTeamService,
      ).getRouter(),
    );

    // network site owner user
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkSiteOwnerUser, NetworkSiteOwnerUserServiceType>(
        NetworkSiteOwnerUser,
        NetworkSiteOwnerUserService,
      ).getRouter(),
    );

    // network site owner team
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkSiteOwnerTeam, NetworkSiteOwnerTeamServiceType>(
        NetworkSiteOwnerTeam,
        NetworkSiteOwnerTeamService,
      ).getRouter(),
    );

    // network device owner rule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceOwnerRule, NetworkDeviceOwnerRuleServiceType>(
        NetworkDeviceOwnerRule,
        NetworkDeviceOwnerRuleService,
      ).getRouter(),
    );

    // network device label rule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceLabelRule, NetworkDeviceLabelRuleServiceType>(
        NetworkDeviceLabelRule,
        NetworkDeviceLabelRuleService,
      ).getRouter(),
    );

    // network device auto import rule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        NetworkDeviceAutoImportRule,
        NetworkDeviceAutoImportRuleServiceType
      >(
        NetworkDeviceAutoImportRule,
        NetworkDeviceAutoImportRuleService,
      ).getRouter(),
    );

    // network device role
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceRole, NetworkDeviceRoleServiceType>(
        NetworkDeviceRole,
        NetworkDeviceRoleService,
      ).getRouter(),
    );

    // network snmp credential profile
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        NetworkSnmpCredentialProfile,
        NetworkSnmpCredentialProfileServiceType
      >(
        NetworkSnmpCredentialProfile,
        NetworkSnmpCredentialProfileService,
      ).getRouter(),
    );

    // network alert policy
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkAlertPolicy, NetworkAlertPolicyServiceType>(
        NetworkAlertPolicy,
        NetworkAlertPolicyService,
      ).getRouter(),
    );

    // network device oid collection template
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        NetworkDeviceOidTemplate,
        NetworkDeviceOidTemplateServiceType
      >(NetworkDeviceOidTemplate, NetworkDeviceOidTemplateService).getRouter(),
    );

    // network device discovery scan
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        NetworkDeviceDiscoveryScan,
        NetworkDeviceDiscoveryScanServiceType
      >(
        NetworkDeviceDiscoveryScan,
        NetworkDeviceDiscoveryScanService,
      ).getRouter(),
    );

    // network device diagnostic (on-demand ping / traceroute)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceDiagnostic, NetworkDeviceDiagnosticServiceType>(
        NetworkDeviceDiagnostic,
        NetworkDeviceDiagnosticService,
      ).getRouter(),
    );

    // packet captures run on the project's probes (start, stop, download)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new PacketCaptureAPI().getRouter(),
    );

    // network site
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkSite, NetworkSiteServiceType>(
        NetworkSite,
        NetworkSiteService,
      ).getRouter(),
    );

    // network endpoint
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkEndpoint, NetworkEndpointServiceType>(
        NetworkEndpoint,
        NetworkEndpointService,
      ).getRouter(),
    );

    // network site type
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkSiteType, NetworkSiteTypeServiceType>(
        NetworkSiteType,
        NetworkSiteTypeService,
      ).getRouter(),
    );

    // network address name (what the Traffic pages call an address or subnet)
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkAddressName, NetworkAddressNameServiceType>(
        NetworkAddressName,
        NetworkAddressNameService,
      ).getRouter(),
    );

    // recommendation dismissal
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<RecommendationDismissal, RecommendationDismissalServiceType>(
        RecommendationDismissal,
        RecommendationDismissalService,
      ).getRouter(),
    );

    // network site status timeline
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        NetworkSiteStatusTimeline,
        NetworkSiteStatusTimelineServiceType
      >(
        NetworkSiteStatusTimeline,
        NetworkSiteStatusTimelineService,
      ).getRouter(),
    );

    // network site link
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkSiteLink, NetworkSiteLinkServiceType>(
        NetworkSiteLink,
        NetworkSiteLinkService,
      ).getRouter(),
    );

    // network device link
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceLink, NetworkDeviceLinkServiceType>(
        NetworkDeviceLink,
        NetworkDeviceLinkService,
      ).getRouter(),
    );

    // network device link rule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceLinkRule, NetworkDeviceLinkRuleServiceType>(
        NetworkDeviceLinkRule,
        NetworkDeviceLinkRuleService,
      ).getRouter(),
    );

    // network topology suppression
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        NetworkTopologySuppression,
        NetworkTopologySuppressionServiceType
      >(
        NetworkTopologySuppression,
        NetworkTopologySuppressionService,
      ).getRouter(),
    );

    // network site assignment rule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<
        NetworkSiteAssignmentRule,
        NetworkSiteAssignmentRuleServiceType
      >(
        NetworkSiteAssignmentRule,
        NetworkSiteAssignmentRuleService,
      ).getRouter(),
    );

    // network device naming rule
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new BaseAPI<NetworkDeviceNamingRule, NetworkDeviceNamingRuleServiceType>(
        NetworkDeviceNamingRule,
        NetworkDeviceNamingRuleService,
      ).getRouter(),
    );

    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new NetworkDeviceTopologyAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new NetworkSiteHierarchyAPI().getRouter(),
    );
    /*
     * Fleet-wide counts for the device strip, the site strip and the network
     * overview. Mounted after both CRUD routers, and safe there: BaseAPI
     * claims no `/summary` or `/overview` path on either model.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new NetworkSummaryAPI().getRouter(),
    );
    /*
     * The Sites page's Delete Empty Sites (NetworkEmptySitesAPI, #10188).
     * Mounted after the site CRUD router, and safe there: BaseAPI claims no
     * `/empty-sites` or `/delete-empty-sites` path on it.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, NetworkEmptySitesAPI);
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new NetworkTrafficAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new NetworkLatencyMatrixAPI().getRouter(),
    );
    /*
     * "Run now" for the network automation rules. Mounted after both rule
     * models' CRUD routers; BaseAPI claims no `/:id/run` path, so the two
     * sub-routes here are reached rather than swallowed.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new NetworkRuleRunAPI().getRouter(),
    );
    // "Run now" for label, owner, privacy and status page monitor rules.
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new RuleRunAPI().getRouter());
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ServiceDependencyTimeseriesAPI().getRouter(),
    );
    /*
     * The Queues topology: how messages flow between services and queues,
     * read from spans (POST /telemetry/message-queues/topology, which no
     * CRUD router claims).
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new MessageQueueTopologyAPI().getRouter(),
    );
    /*
     * When OneUptime itself was not receiving data, for the availability
     * charts (issue #2825). No model owns /receiving-gaps.
     */
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ReceivingGapsAPI().getRouter(),
    );
    app.use(
      `/${APP_NAME.toLocaleLowerCase()}`,
      new ServiceOperationalStatusAPI().getRouter(),
    );
    /*
     * The Topology maps (Service Map, Infrastructure and the detail drawer).
     * Mounted after the InventoryItem / InventoryItemRelationship CRUD
     * routers; every path is under /telemetry/topology, which no CRUD router
     * claims.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, new TopologyAPI().getRouter());
    /*
     * Batched notification-bell counts for the Dashboard header (#11751):
     * POST /api/dashboard/header-counts runs all permitted counts in parallel
     * in a single HTTP request.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, DashboardHeaderCountsAPI);
    /*
     * Home's open work in one request (#12710): POST
     * /api/dashboard/home-overview reads the parts and totals it names, each
     * as its list reads it, with the reader's own permissions.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, DashboardHomeOverviewAPI);
    /*
     * The signed-in person's permission snapshots (#13705): GET
     * /api/permission-snapshot, which the Dashboard and the mobile app ask
     * when an answer's header says one of theirs is out of date - the
     * headers carry only the hashes, which never grow.
     */
    app.use(`/${APP_NAME.toLocaleLowerCase()}`, PermissionSnapshotAPI);
  },
};

export default BaseAPIFeatureSet;

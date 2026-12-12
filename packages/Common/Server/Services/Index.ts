import AccessTokenService from "./AccessTokenService";
import AcmeCertificateService from "./AcmeCertificateService";
// import LogService from './LogService';
import AnalyticsDatabaseService from "./AnalyticsDatabaseService";
import ApiKeyCustomRoleService from "./ApiKeyCustomRoleService";
import ApiKeyPermissionService from "./ApiKeyPermissionService";
// API Keys
import ApiKeyService from "./ApiKeyService";
import BaseService from "./BaseService";
import BillingInvoiceService from "./BillingInvoiceService";
import BillingPaymentMethodsService from "./BillingPaymentMethodService";
import BillingService from "./BillingService";
import CallLogService from "./CallLogService";
import CallService from "./CallService";
import DataMigrationService from "./DataMigrationService";
import MigrationFailureService from "./MigrationFailureService";
import MigrationRunService from "./MigrationRunService";
import ClickhouseSchemaSyncService from "./ClickhouseSchemaSyncService";
import InstanceHealthLogService from "./InstanceHealthLogService";
import InstanceCapacitySampleService from "./InstanceCapacitySampleService";
import InstanceHealthFindingPeriodService from "./InstanceHealthFindingPeriodService";
import InstanceHealthCheckRunService from "./InstanceHealthCheckRunService";
import InstanceChangeEventService from "./InstanceChangeEventService";
import ServerEmailLogService from "./ServerEmailLogService";
import ProductFeedbackService from "./ProductFeedbackService";
import InstanceReceivingPeriodService from "./InstanceReceivingPeriodService";
import InstanceIngestLossPeriodService from "./InstanceIngestLossPeriodService";
import InstanceTokenSigningKeyService from "./InstanceTokenSigningKeyService";
import InstanceSamlSigningKeyService from "./InstanceSamlSigningKeyService";
import InstanceVapidKeyService from "./InstanceVapidKeyService";
import InstanceEncryptionKeyCheckService from "./InstanceEncryptionKeyCheckService";
import DomainService from "./DomainService";
import EmailLogService from "./EmailLogService";
import EmailVerificationTokenService from "./EmailVerificationTokenService";
import FileService from "./FileService";
import ShownImageService from "./ShownImageService";
import IncidentCustomFieldService from "./IncidentCustomFieldService";
import IncidentOnCallRuleService from "./IncidentOnCallRuleService";
import IncidentOnCallRuleOwningTeamService from "./IncidentOnCallRuleOwningTeamService";
import IncidentPrivacyRuleService from "./IncidentPrivacyRuleService";
import IncidentPostmortemTemplateService from "./IncidentPostmortemTemplateService";
import IncidentPostmortemStatusService from "./IncidentPostmortemStatusService";
import IncidentNoteTemplateService from "./IncidentNoteTemplateService";
import IncidentLabelRuleService from "./IncidentLabelRuleService";
import IncidentGroupingRuleService from "./IncidentGroupingRuleService";
import FormService from "./FormService";
import FormSubmissionService from "./FormSubmissionService";
import FormSubmissionFollowerService from "./FormSubmissionFollowerService";
import FormSubmissionMessageService from "./FormSubmissionMessageService";
import FormDomainService from "./FormDomainService";
import FormPrivateUserService from "./FormPrivateUserService";
import FormPrivateUserSessionService from "./FormPrivateUserSessionService";
import IncidentTemplateService from "./IncidentTemplateService";
import IncidentTemplateOwnerTeamService from "./IncidentTemplateOwnerTeamService";
import IncidentTemplateOwnerUserService from "./IncidentTemplateOwnerUserService";
import IncidentInternalNoteService from "./IncidentInternalNoteService";
import IncidentPostmortemActionItemService from "./IncidentPostmortemActionItemService";
import IncidentPostmortemDocumentService from "./IncidentPostmortemDocumentService";
import IncidentPostmortemCommentService from "./IncidentPostmortemCommentService";
import IncidentPostmortemVersionService from "./IncidentPostmortemVersionService";
import IncidentOwnerTeamService from "./IncidentOwnerTeamService";
import IncidentOwnerRuleService from "./IncidentOwnerRuleService";
import IncidentOwnerRuleOwningTeamService from "./IncidentOwnerRuleOwningTeamService";
import IncidentOwnerUserService from "./IncidentOwnerUserService";
import IncidentRoleService from "./IncidentRoleService";
import IncidentMemberService from "./IncidentMemberService";
import IncidentPublicNoteService from "./IncidentPublicNoteService";
// Incidents
import IncidentService from "./IncidentService";
import IncidentSeverityService from "./IncidentSeverityService";
import IncidentStateService from "./IncidentStateService";
import IncidentStateTimelineService from "./IncidentStateTimelineService";
//Labels.
import LabelService from "./LabelService";
import KubernetesClusterService from "./KubernetesClusterService";
import KubernetesClusterOwnerRuleService from "./KubernetesClusterOwnerRuleService";
import KubernetesClusterOwnerUserService from "./KubernetesClusterOwnerUserService";
import KubernetesClusterOwnerTeamService from "./KubernetesClusterOwnerTeamService";
import KubernetesClusterLabelRuleService from "./KubernetesClusterLabelRuleService";
import DockerHostService from "./DockerHostService";
import DockerHostOwnerRuleService from "./DockerHostOwnerRuleService";
import DockerHostOwnerUserService from "./DockerHostOwnerUserService";
import DockerHostOwnerTeamService from "./DockerHostOwnerTeamService";
import DockerHostLabelRuleService from "./DockerHostLabelRuleService";
import NetworkDeviceService from "./NetworkDeviceService";
import NetworkDeviceOwnerTeamService from "./NetworkDeviceOwnerTeamService";
import NetworkDeviceOwnerUserService from "./NetworkDeviceOwnerUserService";
import NetworkDeviceOwnerRuleService from "./NetworkDeviceOwnerRuleService";
import NetworkDeviceLabelRuleService from "./NetworkDeviceLabelRuleService";
import NetworkDeviceAutoImportRuleService from "./NetworkDeviceAutoImportRuleService";
import NetworkDeviceOidTemplateService from "./NetworkDeviceOidTemplateService";
import NetworkDeviceRoleService from "./NetworkDeviceRoleService";
import NetworkAlertPolicyService from "./NetworkAlertPolicyService";
import NetworkSnmpCredentialProfileService from "./NetworkSnmpCredentialProfileService";
import NetworkDeviceDiscoveryScanService from "./NetworkDeviceDiscoveryScanService";
import NetworkDeviceDiagnosticService from "./NetworkDeviceDiagnosticService";
import PacketCaptureService from "./PacketCaptureService";
import NetworkInterfaceService from "./NetworkInterfaceService";
import NetworkSiteService from "./NetworkSiteService";
import NetworkSiteOwnerTeamService from "./NetworkSiteOwnerTeamService";
import NetworkSiteOwnerUserService from "./NetworkSiteOwnerUserService";
import NetworkSiteTypeService from "./NetworkSiteTypeService";
import NetworkEndpointService from "./NetworkEndpointService";
import NetworkSiteStatusTimelineService from "./NetworkSiteStatusTimelineService";
import NetworkSiteLinkService from "./NetworkSiteLinkService";
import NetworkDeviceLinkService from "./NetworkDeviceLinkService";
import NetworkDeviceLinkRuleService from "./NetworkDeviceLinkRuleService";
import NetworkTopologySuppressionService from "./NetworkTopologySuppressionService";
import NetworkSiteAssignmentRuleService from "./NetworkSiteAssignmentRuleService";
import NetworkDeviceNamingRuleService from "./NetworkDeviceNamingRuleService";
import NetworkControllerConnectionService from "./NetworkControllerConnectionService";
import DeviceManagementConnectionService from "./DeviceManagementConnectionService";
import ManagedDeviceService from "./ManagedDeviceService";
import ManagedDeviceAppService from "./ManagedDeviceAppService";
import NetworkAddressNameService from "./NetworkAddressNameService";
import PodmanHostService from "./PodmanHostService";
import PodmanHostOwnerRuleService from "./PodmanHostOwnerRuleService";
import PodmanHostOwnerUserService from "./PodmanHostOwnerUserService";
import PodmanHostOwnerTeamService from "./PodmanHostOwnerTeamService";
import PodmanHostLabelRuleService from "./PodmanHostLabelRuleService";
import ProxmoxClusterService from "./ProxmoxClusterService";
import OpenStackCloudService from "./OpenStackCloudService";
import OpenStackCloudConnectionTestService from "./OpenStackCloudConnectionTestService";
import OpenStackProjectUsageService from "./OpenStackProjectUsageService";
import OpenStackBudgetService from "./OpenStackBudgetService";
import OpenStackProjectNoticeService from "./OpenStackProjectNoticeService";
import OpenStackProjectNoticeDeliveryService from "./OpenStackProjectNoticeDeliveryService";
import OpenStackCloudCheckService from "./OpenStackCloudCheckService";
import DockerSwarmClusterService from "./DockerSwarmClusterService";
import CephClusterService from "./CephClusterService";
import ProxmoxResourceService from "./ProxmoxResourceService";
import OpenStackResourceService from "./OpenStackResourceService";
import DockerSwarmResourceService from "./DockerSwarmResourceService";
import CephResourceService from "./CephResourceService";
import StorageArrayService from "./StorageArrayService";
import StorageArrayResourceService from "./StorageArrayResourceService";
import StorageArrayConnectionService from "./StorageArrayConnectionService";
import StorageArrayConnectionTestService from "./StorageArrayConnectionTestService";
import ProxmoxClusterLabelRuleService from "./ProxmoxClusterLabelRuleService";
import OpenStackCloudLabelRuleService from "./OpenStackCloudLabelRuleService";
import DockerSwarmClusterLabelRuleService from "./DockerSwarmClusterLabelRuleService";
import ProxmoxClusterOwnerRuleService from "./ProxmoxClusterOwnerRuleService";
import OpenStackCloudOwnerRuleService from "./OpenStackCloudOwnerRuleService";
import DockerSwarmClusterOwnerRuleService from "./DockerSwarmClusterOwnerRuleService";
import ProxmoxClusterOwnerTeamService from "./ProxmoxClusterOwnerTeamService";
import OpenStackCloudOwnerTeamService from "./OpenStackCloudOwnerTeamService";
import DockerSwarmClusterOwnerTeamService from "./DockerSwarmClusterOwnerTeamService";
import ProxmoxClusterOwnerUserService from "./ProxmoxClusterOwnerUserService";
import OpenStackCloudOwnerUserService from "./OpenStackCloudOwnerUserService";
import DockerSwarmClusterOwnerUserService from "./DockerSwarmClusterOwnerUserService";
import CephClusterLabelRuleService from "./CephClusterLabelRuleService";
import CephClusterOwnerRuleService from "./CephClusterOwnerRuleService";
import CephClusterOwnerTeamService from "./CephClusterOwnerTeamService";
import VMwareVCenterService from "./VMwareVCenterService";
import VMwareResourceService from "./VMwareResourceService";
import VMwareVCenterLabelRuleService from "./VMwareVCenterLabelRuleService";
import VMwareHealthSettingService from "./VMwareHealthSettingService";
import VMwareHealthRuleOverrideService from "./VMwareHealthRuleOverrideService";
import VMwareVCenterOwnerRuleService from "./VMwareVCenterOwnerRuleService";
import VMwareVCenterOwnerTeamService from "./VMwareVCenterOwnerTeamService";
import VMwareVCenterOwnerUserService from "./VMwareVCenterOwnerUserService";
import VMwareVCenterConnectionTestService from "./VMwareVCenterConnectionTestService";
import CephClusterOwnerUserService from "./CephClusterOwnerUserService";
import StorageArrayLabelRuleService from "./StorageArrayLabelRuleService";
import StorageArrayOwnerRuleService from "./StorageArrayOwnerRuleService";
import StorageArrayOwnerTeamService from "./StorageArrayOwnerTeamService";
import StorageArrayOwnerUserService from "./StorageArrayOwnerUserService";
import XcpNgPoolService from "./XcpNgPoolService";
import XcpNgResourceService from "./XcpNgResourceService";
import XcpNgPoolLabelRuleService from "./XcpNgPoolLabelRuleService";
import XcpNgPoolOwnerRuleService from "./XcpNgPoolOwnerRuleService";
import XcpNgPoolOwnerTeamService from "./XcpNgPoolOwnerTeamService";
import XcpNgPoolOwnerUserService from "./XcpNgPoolOwnerUserService";
import XcpNgConnectionService from "./XcpNgConnectionService";
import XcpNgConnectionTestService from "./XcpNgConnectionTestService";
import HostCredentialProfileService from "./HostCredentialProfileService";
import HostConnectionTestService from "./HostConnectionTestService";
import DatabaseServerService from "./DatabaseServerService";
import DatabaseServerEndpointService from "./DatabaseServerEndpointService";
import DatabaseServerLabelRuleService from "./DatabaseServerLabelRuleService";
import DatabaseServerOwnerRuleService from "./DatabaseServerOwnerRuleService";
import DatabaseServerOwnerTeamService from "./DatabaseServerOwnerTeamService";
import DatabaseServerOwnerUserService from "./DatabaseServerOwnerUserService";
import MessageQueueService from "./MessageQueueService";
import MessageQueueLabelRuleService from "./MessageQueueLabelRuleService";
import MessageQueueOwnerRuleService from "./MessageQueueOwnerRuleService";
import MessageQueueOwnerTeamService from "./MessageQueueOwnerTeamService";
import MessageQueueOwnerUserService from "./MessageQueueOwnerUserService";
import LlmLogService from "./LlmLogService";
import LlmProviderService from "./LlmProviderService";
import DataSourceService from "./DataSourceService";
import AuditLogService from "./AuditLogService";
import LogService from "./LogService";
import SecurityEventService from "./SecurityEventService";
import SecurityEventLateArrivalService from "./SecurityEventLateArrivalService";
import ChangeEventService from "./ChangeEventService";
import MailService from "./MailService";
import MetricService from "./MetricService";
import MetricItemAggMV1mService from "./MetricItemAggMV1mService";
import MetricItemAggMV1mByHostV2Service from "./MetricItemAggMV1mByHostV2Service";
import MetricItemAggMV1mByServiceService from "./MetricItemAggMV1mByServiceService";
import MetricItemAggMV1mByK8sClusterService from "./MetricItemAggMV1mByK8sClusterService";
import MetricItemAggMV1mByContainerService from "./MetricItemAggMV1mByContainerService";
import MutableMetricService from "./MutableMetricService";
import MetricBaselineService from "./MetricBaselineService";
import SpanCountBaselineService from "./SpanCountBaselineService";
import LogCountBaselineService from "./LogCountBaselineService";
import MonitorCustomFieldService from "./MonitorCustomFieldService";
import MonitorLabelRuleService from "./MonitorLabelRuleService";
import MonitorTemplateService from "./MonitorTemplateService";
import MonitorGroupOwnerTeamService from "./MonitorGroupOwnerTeamService";
import MonitorGroupOwnerUserService from "./MonitorGroupOwnerUserService";
import MonitorGroupResourceService from "./MonitorGroupResourceService";
import MonitorGroupService from "./MonitorGroupService";
import MonitorOwnerTeamService from "./MonitorOwnerTeamService";
import MonitorOwnerRuleService from "./MonitorOwnerRuleService";
import MonitorOwnerUserService from "./MonitorOwnerUserService";
import MonitorProbeService from "./MonitorProbeService";
import MonitorNetworkDeviceService from "./MonitorNetworkDeviceService";
import MonitorSecretService from "./MonitorSecretService";
import IncomingRequestSecretService from "./IncomingRequestSecretService";
import RunbookOwnerRuleService from "./RunbookOwnerRuleService";
import RunbookOwnerUserService from "./RunbookOwnerUserService";
import RunbookOwnerTeamService from "./RunbookOwnerTeamService";
import RunbookLabelRuleService from "./RunbookLabelRuleService";
import RunbookVariableService from "./RunbookVariableService";
import AIInsightService from "./AIInsightService";
import AIRunRecordingService from "./AIRunRecordingService";
/*
 * OneUptime AI's history, purged by age (#12205): the runs before the chats,
 * so a chat's runs - with their steps - go a batch at a time first, and the
 * chat, with only its messages, after them.
 */
import AIRunService from "./AIRunService";
import AIConversationService from "./AIConversationService";

// Monitors
import MonitorService from "./MonitorService";
import MonitorFeedService from "./MonitorFeedService";
import KubernetesClusterFeedService from "./KubernetesClusterFeedService";
import DockerHostFeedService from "./DockerHostFeedService";
import DockerSwarmClusterFeedService from "./DockerSwarmClusterFeedService";
import CephClusterFeedService from "./CephClusterFeedService";
import StorageArrayFeedService from "./StorageArrayFeedService";
import XcpNgPoolFeedService from "./XcpNgPoolFeedService";
import DatabaseServerFeedService from "./DatabaseServerFeedService";
import PodmanHostFeedService from "./PodmanHostFeedService";
import ProxmoxClusterFeedService from "./ProxmoxClusterFeedService";
import OpenStackCloudFeedService from "./OpenStackCloudFeedService";
import VMwareVCenterFeedService from "./VMwareVCenterFeedService";
import HostFeedService from "./HostFeedService";
import CloudResourceFeedService from "./CloudResourceFeedService";
import ServiceFeedService from "./ServiceFeedService";
import ServiceAINoteService from "./ServiceAINoteService";
import MonitorStatusService from "./MonitorStatusService";
import MonitorStatusTimelineService from "./MonitorStatusTimelineService";
import NotificationService from "./NotificationService";
import OnCallDutyPolicyCustomFieldService from "./OnCallDutyPolicyCustomFieldService";
import OnCallDutyPolicyOwnerRuleService from "./OnCallDutyPolicyOwnerRuleService";
import OnCallDutyPolicyOwnerUserService from "./OnCallDutyPolicyOwnerUserService";
import OnCallDutyPolicyOwnerTeamService from "./OnCallDutyPolicyOwnerTeamService";
import OnCallDutyPolicyLabelRuleService from "./OnCallDutyPolicyLabelRuleService";
import OnCallDutyPolicyFeedService from "./OnCallDutyPolicyFeedService";
import OnCallDutyPolicyEscalationRuleScheduleService from "./OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyEscalationRuleService from "./OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyEscalationRuleTeamService from "./OnCallDutyPolicyEscalationRuleTeamService";
import OnCallDutyPolicyEscalationRuleUserService from "./OnCallDutyPolicyEscalationRuleUserService";
import OnCallDutyPolicyExecutionLogService from "./OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyExecutionLogTimelineService from "./OnCallDutyPolicyExecutionLogTimelineService";
import OnCallDutyPolicyScheduleLayerService from "./OnCallDutyPolicyScheduleLayerService";
import OnCallDutyPolicyScheduleOwnerRuleService from "./OnCallDutyPolicyScheduleOwnerRuleService";
import OnCallDutyPolicyScheduleOwnerUserService from "./OnCallDutyPolicyScheduleOwnerUserService";
import OnCallDutyPolicyScheduleOwnerTeamService from "./OnCallDutyPolicyScheduleOwnerTeamService";
import OnCallDutyPolicyScheduleLabelRuleService from "./OnCallDutyPolicyScheduleLabelRuleService";
import OnCallDutyPolicyScheduleLayerUserService from "./OnCallDutyPolicyScheduleLayerUserService";
import OnCallDutyPolicyScheduleService from "./OnCallDutyPolicyScheduleService";
// On-call calendar feeds and shift reminders
import UserOnCallCalendarFeedService from "./UserOnCallCalendarFeedService";
import OnCallDutyPolicyScheduleCalendarFeedService from "./OnCallDutyPolicyScheduleCalendarFeedService";
import ProjectOnCallCalendarFeedService from "./ProjectOnCallCalendarFeedService";
// The team's calendar link for scheduled maintenance
import ScheduledMaintenanceCalendarFeedService from "./ScheduledMaintenanceCalendarFeedService";
import ScheduledMaintenanceExternalCalendarService from "./ScheduledMaintenanceExternalCalendarService";
import HolidayCalendarService from "./HolidayCalendarService";
import HolidayService from "./HolidayService";
import ScheduledMaintenanceExternalCalendarEventService from "./ScheduledMaintenanceExternalCalendarEventService";
import UserOnCallShiftReminderService from "./UserOnCallShiftReminderService";
import UserOnCallShiftReminderLogService from "./UserOnCallShiftReminderLogService";
// On-Call Duty
import OnCallDutyPolicyService from "./OnCallDutyPolicyService";
import ProbeService from "./ProbeService";
import ProbeOwnerTeamService from "./ProbeOwnerTeamService";
import GlobalProbeSnmpTrapReportService from "./GlobalProbeSnmpTrapReportService";
import ProbeOwnerUserService from "./ProbeOwnerUserService";
import AIAgentService from "./AIAgentService";
import AIAgentOwnerUserService from "./AIAgentOwnerUserService";
import AIAgentOwnerTeamService from "./AIAgentOwnerTeamService";
import AIAgentTaskPullRequestService from "./AIAgentTaskPullRequestService";
import ProjectCallSMSConfigService from "./ProjectCallSMSConfigService";
import ProjectService from "./ProjectService";
import ProjectUserProfileService from "./ProjectUserProfileService";
import ProfileService from "./ProfileService";
import ProfileSampleService from "./ProfileSampleService";
import ProfileStackService from "./ProfileStackService";
import RumSessionService from "./RumSessionService";
import RumApplicationLabelRuleService from "./RumApplicationLabelRuleService";
import RumApplicationOwnerRuleService from "./RumApplicationOwnerRuleService";
import RumApplicationOwnerUserService from "./RumApplicationOwnerUserService";
import RumApplicationOwnerTeamService from "./RumApplicationOwnerTeamService";
import RumSessionChunkService from "./RumSessionChunkService";
import RumProductAnalyticsSessionService from "./RumProductAnalyticsSessionService";
import RumProductAnalyticsUserService from "./RumProductAnalyticsUserService";
import RumProductAnalyticsEventService from "./RumProductAnalyticsEventService";
import RumSessionReplayViewService from "./RumSessionReplayViewService";
import RumSessionErasureRequestService from "./RumSessionErasureRequestService";
import RumSessionPinService from "./RumSessionPinService";
// Project SMTP Config.
import ProjectSmtpConfigService from "./ProjectSmtpConfigService";
import ProjectSsoService from "./ProjectSsoService";
import ProjectOidcService from "./ProjectOidcService";
import GlobalSsoService from "./GlobalSsoService";
import GlobalOidcService from "./GlobalOidcService";
import GlobalSsoProjectService from "./GlobalSsoProjectService";
import GlobalOidcProjectService from "./GlobalOidcProjectService";
import PromoCodeService from "./PromoCodeService";
import EnterpriseLicenseService from "./EnterpriseLicenseService";
import EnterpriseLicenseInstanceService from "./EnterpriseLicenseInstanceService";
import EnterpriseLicenseAccessLinkService from "./EnterpriseLicenseAccessLinkService";
import EnterpriseLicenseActivityService from "./EnterpriseLicenseActivityService";
import OpenSourceDeploymentService from "./OpenSourceDeploymentService";
import MarketplaceSubscriptionService from "./MarketplaceSubscriptionService";
import MarketplaceUsageReportService from "./MarketplaceUsageReportService";
import MarketplaceChargeService from "./MarketplaceChargeService";
import VercelMarketplaceInstallationService from "./VercelMarketplaceInstallationService";
import VercelMarketplaceConnectionService from "./VercelMarketplaceConnectionService";
import RecommendationDismissalService from "./RecommendationDismissalService";
import ResellerPlanService from "./ResellerPlanService";
import ResellerService from "./ResellerService";
import ScheduledMaintenanceCustomFieldService from "./ScheduledMaintenanceCustomFieldService";
import ScheduledMaintenanceNoteTemplateService from "./ScheduledMaintenanceNoteTemplateService";
import ScheduledMaintenanceLabelRuleService from "./ScheduledMaintenanceLabelRuleService";
import ScheduledMaintenanceInternalNoteService from "./ScheduledMaintenanceInternalNoteService";
import ScheduledMaintenanceOwnerTeamService from "./ScheduledMaintenanceOwnerTeamService";
import ScheduledMaintenanceOwnerRuleService from "./ScheduledMaintenanceOwnerRuleService";
import ScheduledMaintenanceOwnerUserService from "./ScheduledMaintenanceOwnerUserService";
import ScheduledMaintenancePublicNoteService from "./ScheduledMaintenancePublicNoteService";
// ScheduledMaintenances
import ScheduledMaintenanceService from "./ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "./ScheduledMaintenanceStateService";
import ScheduledMaintenanceStateTimelineService from "./ScheduledMaintenanceStateTimelineService";
import ServiceOwnerTeamService from "./ServiceOwnerTeamService";
import ServiceOwnerRuleService from "./ServiceOwnerRuleService";
import ServiceLabelRuleService from "./ServiceLabelRuleService";
import ServiceOwnerUserService from "./ServiceOwnerUserService";
import ServiceService from "./ServiceService";
import ShortLinkService from "./ShortLinkService";
// SMS Log Service
import SmsLogService from "./SmsLogService";
import WhatsAppLogService from "./WhatsAppLogService";
import TelegramLogService from "./TelegramLogService";
import SmsService from "./SmsService";
import TelegramService from "./TelegramService";
import SpanService from "./SpanService";
import StatusPageAnnouncementService from "./StatusPageAnnouncementService";
import StatusPageLabelRuleService from "./StatusPageLabelRuleService";
import StatusPageAnnouncementTemplateService from "./StatusPageAnnouncementTemplateService";
import StatusPageCustomFieldService from "./StatusPageCustomFieldService";
import DashboardDomainService from "./DashboardDomainService";
import DashboardOwnerRuleService from "./DashboardOwnerRuleService";
import DashboardOwnerUserService from "./DashboardOwnerUserService";
import DashboardOwnerTeamService from "./DashboardOwnerTeamService";
import DashboardLabelRuleService from "./DashboardLabelRuleService";
import DashboardService from "./DashboardService";
import DashboardPlaylistService from "./DashboardPlaylistService";
import DashboardPrivateUserService from "./DashboardPrivateUserService";
import DashboardPrivateUserSessionService from "./DashboardPrivateUserSessionService";
import StatusPageDomainService from "./StatusPageDomainService";
import StatusPageFooterLinkService from "./StatusPageFooterLinkService";
import StatusPageGroupService from "./StatusPageGroupService";
import StatusPageHeaderLinkService from "./StatusPageHeaderLinkService";
import StatusPageHistoryChartBarColorRuleService from "./StatusPageHistoryChartBarColorRuleService";
import StatusPageOwnerTeamService from "./StatusPageOwnerTeamService";
import StatusPageOwnerRuleService from "./StatusPageOwnerRuleService";
import StatusPageOwnerUserService from "./StatusPageOwnerUserService";
import StatusPagePrivateUserService from "./StatusPagePrivateUserService";
import StatusPagePrivateUserSessionService from "./StatusPagePrivateUserSessionService";
import StatusPageResourceService from "./StatusPageResourceService";
import StatusPageMonitorRuleService from "./StatusPageMonitorRuleService";
import StatusPageMonitorGroupRuleService from "./StatusPageMonitorGroupRuleService";
// Status Page
import StatusPageService from "./StatusPageService";
import StatusPageSsoService from "./StatusPageSsoService";
import StatusPageOidcService from "./StatusPageOidcService";
import StatusPageSubscriberService from "./StatusPageSubscriberService";
import StatusPageSubscriberNotificationTemplateService from "./StatusPageSubscriberNotificationTemplateService";
import StatusPageSubscriberNotificationTemplateStatusPageService from "./StatusPageSubscriberNotificationTemplateStatusPageService";
import TeamMemberService from "./TeamMemberService";
import TeamMemberCustomFieldService from "./TeamMemberCustomFieldService";
import TeamPermissionService from "./TeamPermissionService";
import CustomRoleService from "./CustomRoleService";
import CustomRolePermissionService from "./CustomRolePermissionService";
import TeamCustomRoleService from "./TeamCustomRoleService";
import TeamComplianceSettingService from "./TeamComplianceSettingService";
// Team
import TeamService from "./TeamService";
import UsageBillingService from "./TelemetryUsageBillingService";
import UserCallService from "./UserCallService";
import UserEmailService from "./UserEmailService";
import UserNotificationRuleService from "./UserNotificationRuleService";
import UserNotificationSettingService from "./UserNotificationSettingService";
import UserOnCallLogService from "./UserOnCallLogService";
import UserOnCallLogTimelineService from "./UserOnCallLogTimelineService";
import UserService from "./UserService";
import UserSessionService from "./UserSessionService";
import UserProjectSsoConsentService from "./UserProjectSsoConsentService";
import UserProjectSsoIdentityService from "./UserProjectSsoIdentityService";
import UserTotpAuthService from "./UserTotpAuthService";
import UserTwoFactorBackupCodeService from "./UserTwoFactorBackupCodeService";
import UserWebAuthnService from "./UserWebAuthnService";
import UserSmsService from "./UserSmsService";
import UserIncomingCallNumberService from "./UserIncomingCallNumberService";
import UserWhatsAppService from "./UserWhatsAppService";
import UserTelegramService from "./UserTelegramService";
import UserSlackService from "./UserSlackService";
import UserMicrosoftTeamsService from "./UserMicrosoftTeamsService";
import UserMattermostService from "./UserMattermostService";
import WorkflowLogService from "./WorkflowLogService";
import WorkflowOwnerRuleService from "./WorkflowOwnerRuleService";
import WorkflowOwnerUserService from "./WorkflowOwnerUserService";
import WorkflowOwnerTeamService from "./WorkflowOwnerTeamService";
import WorkflowLabelRuleService from "./WorkflowLabelRuleService";
// Workflows.
import WorkflowService from "./WorkflowService";
import WorkflowVariablesService from "./WorkflowVariableService";
import WorkflowVersionService from "./WorkflowVersionService";
import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import TelemetryExceptionService from "./TelemetryExceptionService";
import TelemetrySourceMapService from "./TelemetrySourceMapService";
import TelemetrySourceMapContentService from "./TelemetrySourceMapContentService";
import TelemetryDsymService from "./TelemetryDsymService";
import InventoryItemService from "./InventoryItemService";
import InventoryItemCustomFieldService from "./InventoryItemCustomFieldService";
import InventoryItemRelationshipService from "./InventoryItemRelationshipService";
import ServiceCustomFieldService from "./ServiceCustomFieldService";
import ExceptionInstanceService from "./ExceptionInstanceService";
import KubernetesCostAllocationService from "./KubernetesCostAllocationService";
import CloudCostService from "./CloudCostService";
import ScheduledMaintenanceTemplateService from "./ScheduledMaintenanceTemplateService";
import ScheduledMaintenanceTemplateOwnerTeamService from "./ScheduledMaintenanceTemplateOwnerTeamService";
import ScheduledMaintenanceTemplateOwnerUserService from "./ScheduledMaintenanceTemplateOwnerUserService";

// Alert Services
import AlertStateService from "./AlertStateService";
import AlertOnCallRuleService from "./AlertOnCallRuleService";
import AlertOnCallRuleOwningTeamService from "./AlertOnCallRuleOwningTeamService";
import AlertIncidentRuleService from "./AlertIncidentRuleService";
import AlertPrivacyRuleService from "./AlertPrivacyRuleService";
import AlertLabelRuleService from "./AlertLabelRuleService";
import AlertService from "./AlertService";
import AlertCustomFieldService from "./AlertCustomFieldService";
import AlertStateTimelineService from "./AlertStateTimelineService";
import AlertInternalNoteService from "./AlertInternalNoteService";
import AlertOwnerTeamService from "./AlertOwnerTeamService";
import AlertOwnerRuleService from "./AlertOwnerRuleService";
import AlertOwnerUserService from "./AlertOwnerUserService";
import AlertSeverityService from "./AlertSeverityService";
import DetectionRuleService from "./DetectionRuleService";
import DetectionRuleExceptionService from "./DetectionRuleExceptionService";
import SecurityWatchlistService from "./SecurityWatchlistService";
import SecurityWatchlistItemService from "./SecurityWatchlistItemService";
import SecurityHuntService from "./SecurityHuntService";
import SecurityHuntRunService from "./SecurityHuntRunService";
import SecurityEventConnectionService from "./SecurityEventConnectionService";
import SecurityEventConnectionRunService from "./SecurityEventConnectionRunService";
import SecurityEventDestinationService from "./SecurityEventDestinationService";
import AuditLogExportService from "./AuditLogExportService";
import BackupSettingService from "./BackupSettingService";
import BackupRunService from "./BackupRunService";
import SecurityLogSourceService from "./SecurityLogSourceService";
import SecurityTelemetrySourceService from "./SecurityTelemetrySourceService";
import ThreatIntelFeedService from "./ThreatIntelFeedService";
import ThreatIntelIndicatorService from "./ThreatIntelIndicatorService";
import SecurityAddressVaultService from "./SecurityAddressVaultService";
import SecurityUserVaultService from "./SecurityUserVaultService";
import ScrubRuleValueCountService from "./ScrubRuleValueCountService";
import SecurityCaseService from "./SecurityCaseService";
import SecurityCaseFeedService from "./SecurityCaseFeedService";
import SecurityCaseNoteService from "./SecurityCaseNoteService";
import SecurityCaseTaskService from "./SecurityCaseTaskService";
import SecurityCaseStepCheckService from "./SecurityCaseStepCheckService";
import SecurityCasePullRequestService from "./SecurityCasePullRequestService";
import DataSecurityIssuePullRequestService from "./DataSecurityIssuePullRequestService";
import SecurityCaseAiActionService from "./SecurityCaseAiActionService";
import SecurityCaseEvidenceService from "./SecurityCaseEvidenceService";
import SecurityCasePriorityService from "./SecurityCasePriorityService";
import SecurityCaseStatusService from "./SecurityCaseStatusService";
import SecurityCaseNoteTemplateService from "./SecurityCaseNoteTemplateService";
import SecurityCaseCustomFieldService from "./SecurityCaseCustomFieldService";
import SecurityDetectionService from "./SecurityDetectionService";
import SecurityPlaybookService from "./SecurityPlaybookService";
import SecurityAutomaticResponsePolicyService from "./SecurityAutomaticResponsePolicyService";
import TelemetryIngestionKeyService from "./TelemetryIngestionKeyService";
import LogPipelineService from "./LogPipelineService";
import TracePipelineService from "./TracePipelineService";
import SecurityPlaybookRunService from "./SecurityPlaybookRunService";
import DataBiConnectionService from "./DataBiConnectionService";
import DataDashboardService from "./DataDashboardService";
import DataStoreService from "./DataStoreService";
import DataWarehouseJobService from "./DataWarehouseJobService";
import DataStoreFindingService from "./DataStoreFindingService";
import DataStoreAccessService from "./DataStoreAccessService";
import DataSecurityIdentityService from "./DataSecurityIdentityService";
import DataStoreFeedService from "./DataStoreFeedService";
import DataStoreOwnerUserService from "./DataStoreOwnerUserService";
import DataStoreOwnerTeamService from "./DataStoreOwnerTeamService";
import DataStoreOwnerRuleService from "./DataStoreOwnerRuleService";
import DataStoreLabelRuleService from "./DataStoreLabelRuleService";
import DataSecurityFlowService from "./DataSecurityFlowService";
import DataSecurityIssueService from "./DataSecurityIssueService";
import DataSecurityIssueFeedService from "./DataSecurityIssueFeedService";
import DataSecurityIssueGroupService from "./DataSecurityIssueGroupService";
import DataSecurityAiProposalService from "./DataSecurityAiProposalService";
import DataSecurityAiDecisionService from "./DataSecurityAiDecisionService";
import DataSecurityScanService from "./DataSecurityScanService";
import DataSecurityCustomDataTypeService from "./DataSecurityCustomDataTypeService";
import DataSecurityCheckSettingService from "./DataSecurityCheckSettingService";
import DataSecurityComplianceSettingService from "./DataSecurityComplianceSettingService";
import DataSecurityResidencyRuleService from "./DataSecurityResidencyRuleService";
import DataSecuritySettingService from "./DataSecuritySettingService";
import DataAssetService from "./DataAssetService";
import DataAssetFeedService from "./DataAssetFeedService";
import DataAssetUsageService from "./DataAssetUsageService";
import DataCheckService from "./DataCheckService";
import DataPipelineService from "./DataPipelineService";
import DataPipelineRunService from "./DataPipelineRunService";
import DataProductService from "./DataProductService";
import DataReconciliationService from "./DataReconciliationService";
import DataIssueReportService from "./DataIssueReportService";
import DataAssetOwnerUserService from "./DataAssetOwnerUserService";
import DataAssetOwnerTeamService from "./DataAssetOwnerTeamService";
import DataAssetOwnerRuleService from "./DataAssetOwnerRuleService";
import DataPipelineOwnerUserService from "./DataPipelineOwnerUserService";
import DataPipelineOwnerTeamService from "./DataPipelineOwnerTeamService";
import DataPipelineOwnerRuleService from "./DataPipelineOwnerRuleService";
import DataAssetLabelRuleService from "./DataAssetLabelRuleService";
import DataObservabilitySettingService from "./DataObservabilitySettingService";
import DataAssetLineageService from "./DataAssetLineageService";
import DataAlertService from "./DataAlertService";
import SecurityProtectedEntityService from "./SecurityProtectedEntityService";
import SecurityUserErasureRequestService from "./SecurityUserErasureRequestService";
import SecurityBlockService from "./SecurityBlockService";
import SecurityBlockEnforcementService from "./SecurityBlockEnforcementService";
import SecurityBlocklistFeedService from "./SecurityBlocklistFeedService";
import SecurityBlocklistFeedFetchService from "./SecurityBlocklistFeedFetchService";
import SecurityEntityRiskService from "./SecurityEntityRiskService";
import SecurityEntityCriticalityService from "./SecurityEntityCriticalityService";
import AlertNoteTemplateService from "./AlertNoteTemplateService";

// AlertEpisode Services
import AlertEpisodeService from "./AlertEpisodeService";
import AlertEpisodeOnCallRuleService from "./AlertEpisodeOnCallRuleService";
import AlertEpisodeOnCallRuleOwningTeamService from "./AlertEpisodeOnCallRuleOwningTeamService";
import AlertEpisodePrivacyRuleService from "./AlertEpisodePrivacyRuleService";
import AlertEpisodeLabelRuleService from "./AlertEpisodeLabelRuleService";
import AlertEpisodeFeedService from "./AlertEpisodeFeedService";
import AlertEpisodeInternalNoteService from "./AlertEpisodeInternalNoteService";
import AlertEpisodeMemberService from "./AlertEpisodeMemberService";
import AlertEpisodeOwnerTeamService from "./AlertEpisodeOwnerTeamService";
import AlertEpisodeOwnerRuleService from "./AlertEpisodeOwnerRuleService";
import AlertEpisodeOwnerUserService from "./AlertEpisodeOwnerUserService";
import AlertEpisodeStateTimelineService from "./AlertEpisodeStateTimelineService";

// IncidentEpisode Services
import IncidentEpisodeService from "./IncidentEpisodeService";
import IncidentEpisodeOnCallRuleService from "./IncidentEpisodeOnCallRuleService";
import IncidentEpisodeOnCallRuleOwningTeamService from "./IncidentEpisodeOnCallRuleOwningTeamService";
import IncidentEpisodePrivacyRuleService from "./IncidentEpisodePrivacyRuleService";
import IncidentEpisodeLabelRuleService from "./IncidentEpisodeLabelRuleService";
import IncidentEpisodeFeedService from "./IncidentEpisodeFeedService";
import IncidentEpisodeInternalNoteService from "./IncidentEpisodeInternalNoteService";
import IncidentEpisodeMemberService from "./IncidentEpisodeMemberService";
import IncidentAlertService from "./IncidentAlertService";
import IncidentEpisodeRoleMemberService from "./IncidentEpisodeRoleMemberService";
import IncidentEpisodeOwnerTeamService from "./IncidentEpisodeOwnerTeamService";
import IncidentEpisodeOwnerRuleService from "./IncidentEpisodeOwnerRuleService";
import IncidentEpisodeOwnerUserService from "./IncidentEpisodeOwnerUserService";
import IncidentEpisodeStateTimelineService from "./IncidentEpisodeStateTimelineService";
import IncidentEpisodePublicNoteService from "./IncidentEpisodePublicNoteService";
import AlertGroupingRuleService from "./AlertGroupingRuleService";
import IncidentSlaRuleService from "./IncidentSlaRuleService";
import IncidentMeasurementService from "./IncidentMeasurementService";
import IncidentMeasurementValueService from "./IncidentMeasurementValueService";
import AlertMeasurementService from "./AlertMeasurementService";
import AlertMeasurementValueService from "./AlertMeasurementValueService";
import ScheduledMaintenanceMeasurementService from "./ScheduledMaintenanceMeasurementService";
import ScheduledMaintenanceMeasurementValueService from "./ScheduledMaintenanceMeasurementValueService";
import IncidentSlaService from "./IncidentSlaService";
import ServiceLevelObjectiveService from "./ServiceLevelObjectiveService";
import ServiceLevelObjectiveBurnRateRuleService from "./ServiceLevelObjectiveBurnRateRuleService";
import ServiceLevelObjectiveErrorBudgetPolicyTierService from "./ServiceLevelObjectiveErrorBudgetPolicyTierService";
import LlmCostBudgetService from "./LlmCostBudgetService";
import LlmObservabilityConnectionService from "./LlmObservabilityConnectionService";
import ExternalMcpServerService from "./ExternalMcpServerService";
import ExternalMcpToolReadOnlyMarkService from "./ExternalMcpToolReadOnlyMarkService";
import LlmModelPriceService from "./LlmModelPriceService";
import ServiceLevelObjectiveOwnerUserService from "./ServiceLevelObjectiveOwnerUserService";
import ServiceLevelObjectiveOwnerTeamService from "./ServiceLevelObjectiveOwnerTeamService";
import ServiceLevelObjectiveMonitorRuleService from "./ServiceLevelObjectiveMonitorRuleService";
import ServiceLevelObjectiveFeedService from "./ServiceLevelObjectiveFeedService";
import ServiceLevelObjectiveOwnerRuleService from "./ServiceLevelObjectiveOwnerRuleService";
import ServiceLevelObjectiveLabelRuleService from "./ServiceLevelObjectiveLabelRuleService";
import SloHistoryService from "./SloHistoryService";
import IncidentReminderRuleService from "./IncidentReminderRuleService";
import PublicNoteApprovalStepService from "./PublicNoteApprovalStepService";
import PublicNoteApprovalRequestService from "./PublicNoteApprovalRequestService";
import AlertReminderRuleService from "./AlertReminderRuleService";
import ScheduledMaintenanceReminderRuleService from "./ScheduledMaintenanceReminderRuleService";

import TableViewService from "./TableViewService";
import ScheduledMaintenanceFeedService from "./ScheduledMaintenanceFeedService";
import AlertFeedService from "./AlertFeedService";
import IncidentFeedService from "./IncidentFeedService";

import MonitorTestService from "./MonitorTestService";
import WorkspaceProjectAuthTokenService from "./WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "./WorkspaceUserAuthTokenService";
import WorkspaceSettingService from "./WorkspaceSettingService";
import WorkspaceNotificationRuleService from "./WorkspaceNotificationRuleService";
import WorkspaceNotificationRuleOwningTeamService from "./WorkspaceNotificationRuleOwningTeamService";
import VideoCallConnectionService from "./VideoCallConnectionService";
import IncidentVideoCallService from "./IncidentVideoCallService";
import AlertVideoCallService from "./AlertVideoCallService";
import WorkspaceNotificationLogService from "./WorkspaceNotificationLogService";
import WorkspaceLiveMessageService from "./WorkspaceLiveMessageService";
import WorkspacePublicNoteApprovalMessageService from "./WorkspacePublicNoteApprovalMessageService";
import WorkspaceHomeChoiceService from "./WorkspaceHomeChoiceService";
import GuidedSetupRunService from "./GuidedSetupRunService";
import OwnerNotificationDeliveryService from "./OwnerNotificationDeliveryService";
import WorkspaceNotificationSummaryService from "./WorkspaceNotificationSummaryService";
import WorkspaceUserGroupService from "./WorkspaceUserGroupService";
import WorkspaceUserNotificationService from "./WorkspaceUserNotificationService";
import OnCallDutyPolicyUserOverrideService from "./OnCallDutyPolicyUserOverrideService";

import MonitorLogService from "./MonitorLogService";
import NetworkFlowService from "./NetworkFlowService";
import NetworkTrafficUsageService from "./NetworkTrafficUsageService";

import OnCallDutyPolicyTimeLogService from "./OnCallDutyPolicyTimeLogService";
import ProjectSCIMLogService from "./ProjectSCIMLogService";
import ProjectSCIMUserService from "./ProjectSCIMUserService";
import StatusPageSCIMLogService from "./StatusPageSCIMLogService";
import DeletedProjectService from "./DeletedProjectService";
import CodeRepositoryService from "./CodeRepositoryService";
import CodeRepositoryConnectionService from "./CodeRepositoryConnectionService";
import CodeRepositoryMintedTokenService from "./CodeRepositoryMintedTokenService";
import WebhookLogService from "./WebhookLogService";
import HostLabelRuleService from "./HostLabelRuleService";
import HostOwnerRuleService from "./HostOwnerRuleService";
import HostOwnerTeamService from "./HostOwnerTeamService";
import HostOwnerUserService from "./HostOwnerUserService";
import HostLogSessionService from "./HostLogSessionService";
import HostCollectorConfigService from "./HostCollectorConfigService";
import HostCollectorConfigVersionService from "./HostCollectorConfigVersionService";
import IncomingCallPolicyService from "./IncomingCallPolicyService";
import IncomingCallLogService from "./IncomingCallLogService";
import IncomingCallPolicyPhoneNumberService from "./IncomingCallPolicyPhoneNumberService";
import PushNotificationLogService from "./PushNotificationLogService";
import RunnerOwnerTeamService from "./RunnerOwnerTeamService";
import RunnerOwnerUserService from "./RunnerOwnerUserService";
import TeamOwnerTeamService from "./TeamOwnerTeamService";
import TeamOwnerUserService from "./TeamOwnerUserService";
import CloudAccountService from "./CloudAccountService";
import CloudAccountFeedService from "./CloudAccountFeedService";
import CloudBudgetService from "./CloudBudgetService";
import CloudCommitmentService from "./CloudCommitmentService";
import CloudCostGroupService from "./CloudCostGroupService";
import CloudCostLineItemService from "./CloudCostLineItemService";
import CloudCostViewService from "./CloudCostViewService";
import CloudRequiredTagService from "./CloudRequiredTagService";
import CloudTagCoverageDayService from "./CloudTagCoverageDayService";
import CloudTagFindingService from "./CloudTagFindingService";
import CloudTagSettingService from "./CloudTagSettingService";
import CloudCostRecommendationService from "./CloudCostRecommendationService";
import CloudCostSettingService from "./CloudCostSettingService";
import CloudCostReportService from "./CloudCostReportService";
import CloudOffHoursScheduleService from "./CloudOffHoursScheduleService";
import CloudSavingsActionService from "./CloudSavingsActionService";
import CloudConnectionService from "./CloudConnectionService";
import CloudResourceLabelRuleService from "./CloudResourceLabelRuleService";
import CloudResourceOwnerRuleService from "./CloudResourceOwnerRuleService";
import CloudResourceOwnerTeamService from "./CloudResourceOwnerTeamService";
import CloudResourceOwnerUserService from "./CloudResourceOwnerUserService";
import ServerlessFunctionLabelRuleService from "./ServerlessFunctionLabelRuleService";
import ServerlessFunctionOwnerRuleService from "./ServerlessFunctionOwnerRuleService";
import ServerlessFunctionOwnerTeamService from "./ServerlessFunctionOwnerTeamService";
import ServerlessFunctionOwnerUserService from "./ServerlessFunctionOwnerUserService";
import IncomingCallPolicyEscalationRuleService from "./IncomingCallPolicyEscalationRuleService";
import IncomingCallPolicyLabelRuleService from "./IncomingCallPolicyLabelRuleService";
import IncomingCallPolicyOwnerRuleService from "./IncomingCallPolicyOwnerRuleService";
import IncomingCallPolicyOwnerTeamService from "./IncomingCallPolicyOwnerTeamService";
import IncomingCallPolicyOwnerUserService from "./IncomingCallPolicyOwnerUserService";
import IoTFleetLabelRuleService from "./IoTFleetLabelRuleService";
import IoTFleetOwnerRuleService from "./IoTFleetOwnerRuleService";
import IoTFleetOwnerTeamService from "./IoTFleetOwnerTeamService";
import IoTFleetOwnerUserService from "./IoTFleetOwnerUserService";
import UserNotificationEmailRollupItemService from "./UserNotificationEmailRollupItemService";
import UserNotificationEmailRollupBatchService from "./UserNotificationEmailRollupBatchService";
import UserNotificationEmailRollupSettingService from "./UserNotificationEmailRollupSettingService";
import McpOAuthClientService from "./McpOAuthClientService";
import McpOAuthGrantService from "./McpOAuthGrantService";
import McpOAuthTokenService from "./McpOAuthTokenService";

const services: Array<BaseService> = [
  OnCallDutyPolicyTimeLogService,
  OnCallDutyPolicyOwnerRuleService,
  OnCallDutyPolicyOwnerUserService,
  OnCallDutyPolicyOwnerTeamService,
  OnCallDutyPolicyLabelRuleService,
  OnCallDutyPolicyFeedService,
  AcmeCertificateService,
  DeletedProjectService,
  PromoCodeService,
  EnterpriseLicenseService,
  EnterpriseLicenseInstanceService,
  EnterpriseLicenseAccessLinkService,
  EnterpriseLicenseActivityService,
  OpenSourceDeploymentService,
  MarketplaceSubscriptionService,
  MarketplaceUsageReportService,
  MarketplaceChargeService,
  VercelMarketplaceInstallationService,
  VercelMarketplaceConnectionService,

  ResellerService,
  ResellerPlanService,
  RecommendationDismissalService,
  // Import all services in current folder here.
  AccessTokenService,
  ApiKeyPermissionService,
  ApiKeyCustomRoleService,
  ApiKeyService,

  BillingInvoiceService,
  BillingPaymentMethodsService,
  BillingService,

  CallLogService,
  CallService,

  DataMigrationService,
  MigrationFailureService,
  MigrationRunService,
  ClickhouseSchemaSyncService,
  InstanceHealthLogService,
  InstanceCapacitySampleService,
  InstanceHealthFindingPeriodService,
  InstanceHealthCheckRunService,
  InstanceChangeEventService,
  ServerEmailLogService,
  ProductFeedbackService,
  InstanceReceivingPeriodService,
  InstanceIngestLossPeriodService,
  InstanceTokenSigningKeyService,
  InstanceSamlSigningKeyService,
  InstanceVapidKeyService,
  InstanceEncryptionKeyCheckService,
  DomainService,

  EmailLogService,
  EmailVerificationTokenService,

  FileService,
  // Which records show each inline image (#11478).
  ShownImageService,

  IncidentCustomFieldService,
  IncidentOnCallRuleService,
  IncidentOnCallRuleOwningTeamService,
  IncidentPrivacyRuleService,
  IncidentPostmortemTemplateService,
  IncidentPostmortemStatusService,
  IncidentNoteTemplateService,
  IncidentLabelRuleService,
  IncidentGroupingRuleService,
  IncidentTemplateService,
  IncidentTemplateOwnerTeamService,
  IncidentTemplateOwnerUserService,
  FormService,
  FormSubmissionService,
  FormSubmissionFollowerService,
  FormSubmissionMessageService,
  FormDomainService,
  FormPrivateUserService,
  /*
   * Its sessions are purged 30 days after they lapse (#10792): the
   * hard-delete jobs read only this list.
   */
  FormPrivateUserSessionService,
  IncidentInternalNoteService,
  IncidentPostmortemActionItemService,
  IncidentPostmortemDocumentService,
  IncidentPostmortemCommentService,
  IncidentPostmortemVersionService,
  IncidentOwnerTeamService,
  IncidentOwnerRuleService,
  IncidentOwnerRuleOwningTeamService,
  IncidentOwnerUserService,
  IncidentRoleService,
  IncidentMemberService,
  IncidentPublicNoteService,
  IncidentService,
  IncidentSeverityService,
  IncidentStateService,
  IncidentStateTimelineService,
  IncidentFeedService,

  LabelService,
  KubernetesClusterService,
  KubernetesClusterOwnerRuleService,
  KubernetesClusterOwnerUserService,
  KubernetesClusterOwnerTeamService,
  KubernetesClusterLabelRuleService,
  DockerHostService,
  DockerHostOwnerRuleService,
  DockerHostOwnerUserService,
  DockerHostOwnerTeamService,
  DockerHostLabelRuleService,
  NetworkDeviceService,
  NetworkDeviceOwnerTeamService,
  NetworkDeviceOwnerUserService,
  NetworkDeviceOwnerRuleService,
  NetworkDeviceLabelRuleService,
  NetworkDeviceAutoImportRuleService,
  NetworkDeviceOidTemplateService,
  NetworkDeviceRoleService,
  NetworkAlertPolicyService,
  NetworkSnmpCredentialProfileService,
  NetworkDeviceDiscoveryScanService,
  NetworkDeviceDiagnosticService,
  PacketCaptureService,
  NetworkInterfaceService,
  NetworkSiteService,
  NetworkSiteOwnerTeamService,
  NetworkSiteOwnerUserService,
  NetworkSiteTypeService,
  NetworkEndpointService,
  NetworkSiteStatusTimelineService,
  NetworkSiteLinkService,
  NetworkDeviceLinkService,
  NetworkDeviceLinkRuleService,
  NetworkTopologySuppressionService,
  NetworkSiteAssignmentRuleService,
  NetworkDeviceNamingRuleService,
  NetworkControllerConnectionService,
  DeviceManagementConnectionService,
  ManagedDeviceService,
  ManagedDeviceAppService,
  NetworkAddressNameService,
  PodmanHostService,
  PodmanHostOwnerRuleService,
  PodmanHostOwnerUserService,
  PodmanHostOwnerTeamService,
  PodmanHostLabelRuleService,
  ProxmoxClusterService,
  OpenStackCloudService,
  OpenStackCloudConnectionTestService,
  OpenStackProjectUsageService,
  OpenStackBudgetService,
  OpenStackProjectNoticeService,
  OpenStackProjectNoticeDeliveryService,
  OpenStackCloudCheckService,
  DockerSwarmClusterService,
  CephClusterService,
  ProxmoxResourceService,
  OpenStackResourceService,
  DockerSwarmResourceService,
  CephResourceService,
  StorageArrayService,
  StorageArrayResourceService,
  StorageArrayConnectionService,
  StorageArrayConnectionTestService,
  ProxmoxClusterLabelRuleService,
  OpenStackCloudLabelRuleService,
  DockerSwarmClusterLabelRuleService,
  ProxmoxClusterOwnerRuleService,
  OpenStackCloudOwnerRuleService,
  DockerSwarmClusterOwnerRuleService,
  ProxmoxClusterOwnerTeamService,
  OpenStackCloudOwnerTeamService,
  DockerSwarmClusterOwnerTeamService,
  ProxmoxClusterOwnerUserService,
  OpenStackCloudOwnerUserService,
  DockerSwarmClusterOwnerUserService,
  CephClusterLabelRuleService,
  CephClusterOwnerRuleService,
  CephClusterOwnerTeamService,
  CephClusterOwnerUserService,
  StorageArrayLabelRuleService,
  StorageArrayOwnerRuleService,
  StorageArrayOwnerTeamService,
  StorageArrayOwnerUserService,
  XcpNgPoolService,
  XcpNgResourceService,
  XcpNgPoolLabelRuleService,
  XcpNgPoolOwnerRuleService,
  XcpNgPoolOwnerTeamService,
  XcpNgPoolOwnerUserService,
  XcpNgConnectionService,
  XcpNgConnectionTestService,
  HostCredentialProfileService,
  HostConnectionTestService,
  VMwareVCenterService,
  VMwareResourceService,
  VMwareVCenterLabelRuleService,
  VMwareHealthSettingService,
  VMwareHealthRuleOverrideService,
  VMwareVCenterOwnerRuleService,
  VMwareVCenterOwnerTeamService,
  VMwareVCenterOwnerUserService,
  VMwareVCenterConnectionTestService,
  DatabaseServerService,
  DatabaseServerEndpointService,
  DatabaseServerLabelRuleService,
  DatabaseServerOwnerRuleService,
  DatabaseServerOwnerTeamService,
  DatabaseServerOwnerUserService,
  MessageQueueService,
  MessageQueueLabelRuleService,
  MessageQueueOwnerRuleService,
  MessageQueueOwnerTeamService,
  MessageQueueOwnerUserService,
  /*
   * AI Logs are purged after 30 days on OneUptime Cloud (#10828): the
   * hard-delete jobs read only this list.
   */
  LlmLogService,
  LlmProviderService,
  DataSourceService,

  MailService,
  MonitorCustomFieldService,
  MonitorLabelRuleService,
  MonitorTemplateService,
  MonitorOwnerTeamService,
  MonitorOwnerRuleService,
  MonitorOwnerUserService,
  MonitorProbeService,
  MonitorNetworkDeviceService,
  MonitorService,
  MonitorStatusService,
  MonitorStatusTimelineService,
  MonitorSecretService,
  IncomingRequestSecretService,
  RunbookOwnerRuleService,
  RunbookOwnerUserService,
  RunbookOwnerTeamService,
  RunbookLabelRuleService,
  RunbookVariableService,
  AIInsightService,
  AIRunRecordingService,
  AIRunService,
  AIConversationService,
  MonitorFeedService,
  KubernetesClusterFeedService,
  DockerHostFeedService,
  DockerSwarmClusterFeedService,
  CephClusterFeedService,
  StorageArrayFeedService,
  XcpNgPoolFeedService,
  DatabaseServerFeedService,
  PodmanHostFeedService,
  ProxmoxClusterFeedService,
  OpenStackCloudFeedService,
  VMwareVCenterFeedService,
  HostFeedService,
  CloudResourceFeedService,
  ServiceFeedService,
  ServiceAINoteService,

  NotificationService,

  OnCallDutyPolicyCustomFieldService,
  OnCallDutyPolicyEscalationRuleService,
  OnCallDutyPolicyEscalationRuleTeamService,
  OnCallDutyPolicyEscalationRuleUserService,
  OnCallDutyPolicyExecutionLogService,
  OnCallDutyPolicyExecutionLogTimelineService,
  OnCallDutyPolicyService,
  OnCallDutyPolicyUserOverrideService,

  ProjectService,
  ProjectSmtpConfigService,
  ProbeService,
  ProbeOwnerTeamService,
  GlobalProbeSnmpTrapReportService,
  ProbeOwnerUserService,
  AIAgentService,
  AIAgentOwnerUserService,
  AIAgentOwnerTeamService,
  AIAgentTaskPullRequestService,
  ProjectSsoService,
  ProjectOidcService,
  GlobalSsoService,
  GlobalOidcService,
  GlobalSsoProjectService,
  GlobalOidcProjectService,

  ScheduledMaintenanceCustomFieldService,
  ScheduledMaintenanceNoteTemplateService,
  ScheduledMaintenanceLabelRuleService,
  ScheduledMaintenanceInternalNoteService,
  ScheduledMaintenanceOwnerTeamService,
  ScheduledMaintenanceOwnerRuleService,
  ScheduledMaintenanceOwnerUserService,
  ScheduledMaintenancePublicNoteService,
  ScheduledMaintenanceService,
  ScheduledMaintenanceStateService,
  ScheduledMaintenanceStateTimelineService,
  ScheduledMaintenanceFeedService,

  ShortLinkService,
  SmsLogService,
  WhatsAppLogService,
  TelegramLogService,
  SmsService,
  TelegramService,

  StatusPageAnnouncementService,
  StatusPageLabelRuleService,
  StatusPageAnnouncementTemplateService,
  StatusPageCustomFieldService,
  DashboardDomainService,
  DashboardOwnerRuleService,
  DashboardOwnerUserService,
  DashboardOwnerTeamService,
  DashboardLabelRuleService,
  DashboardService,
  DashboardPlaylistService,
  DashboardPrivateUserService,
  // Purged 30 days after they lapse, as FormPrivateUserSessionService (#10792).
  DashboardPrivateUserSessionService,
  StatusPageDomainService,
  StatusPageFooterLinkService,
  StatusPageGroupService,
  StatusPageHeaderLinkService,
  StatusPageOwnerTeamService,
  StatusPageOwnerRuleService,
  StatusPageOwnerUserService,
  StatusPagePrivateUserService,
  StatusPagePrivateUserSessionService,
  StatusPageResourceService,
  StatusPageMonitorRuleService,
  StatusPageMonitorGroupRuleService,
  StatusPageService,
  StatusPageSsoService,
  StatusPageOidcService,
  StatusPageSubscriberService,
  StatusPageSubscriberNotificationTemplateService,
  StatusPageSubscriberNotificationTemplateStatusPageService,
  StatusPageHistoryChartBarColorRuleService,

  TeamMemberService,
  TeamMemberCustomFieldService,
  TeamPermissionService,
  CustomRoleService,
  CustomRolePermissionService,
  TeamCustomRoleService,
  TeamComplianceSettingService,
  TeamService,

  UserService,
  UserSessionService,
  UserProjectSsoConsentService,
  UserProjectSsoIdentityService,
  UserCallService,
  UserEmailService,
  UserNotificationRuleService,
  UserNotificationSettingService,
  UserOnCallLogService,
  UserOnCallLogTimelineService,
  UserSmsService,
  UserIncomingCallNumberService,
  UserWhatsAppService,
  UserTelegramService,
  UserSlackService,
  UserMicrosoftTeamsService,
  UserMattermostService,
  UserTotpAuthService,
  UserTwoFactorBackupCodeService,
  UserWebAuthnService,

  WorkflowLogService,
  WorkflowOwnerRuleService,
  WorkflowOwnerUserService,
  WorkflowOwnerTeamService,
  WorkflowLabelRuleService,
  WorkflowService,
  WorkflowVariablesService,
  WorkflowVersionService,

  // Monitor Group Service
  MonitorGroupService,
  MonitorGroupResourceService,
  MonitorGroupOwnerUserService,
  MonitorGroupOwnerTeamService,

  // On Call Duty Policy Schedule
  OnCallDutyPolicyScheduleService,
  OnCallDutyPolicyScheduleOwnerRuleService,
  OnCallDutyPolicyScheduleOwnerUserService,
  OnCallDutyPolicyScheduleOwnerTeamService,
  OnCallDutyPolicyScheduleLabelRuleService,
  OnCallDutyPolicyScheduleLayerUserService,
  // On-call calendar feeds and shift reminders
  UserOnCallCalendarFeedService,
  OnCallDutyPolicyScheduleCalendarFeedService,
  ProjectOnCallCalendarFeedService,
  ScheduledMaintenanceCalendarFeedService,
  ScheduledMaintenanceExternalCalendarService,
  ScheduledMaintenanceExternalCalendarEventService,
  HolidayCalendarService,
  HolidayService,
  UserOnCallShiftReminderService,
  UserOnCallShiftReminderLogService,
  OnCallDutyPolicyScheduleLayerService,
  OnCallDutyPolicyEscalationRuleScheduleService,

  UsageBillingService,
  ProjectCallSMSConfigService,
  ProjectUserProfileService,

  ServiceService,
  ServiceLabelRuleService,
  ServiceOwnerTeamService,
  ServiceOwnerRuleService,
  ServiceOwnerUserService,

  TelemetryExceptionService,
  TelemetrySourceMapService,
  TelemetrySourceMapContentService,
  TelemetryDsymService,
  InventoryItemService,
  InventoryItemCustomFieldService,
  InventoryItemRelationshipService,
  ServiceCustomFieldService,

  // scheduled maintenance templates
  ScheduledMaintenanceTemplateService,
  ScheduledMaintenanceTemplateOwnerTeamService,
  ScheduledMaintenanceTemplateOwnerUserService,

  AlertStateService,
  AlertOnCallRuleService,
  AlertOnCallRuleOwningTeamService,
  AlertIncidentRuleService,
  AlertPrivacyRuleService,
  AlertLabelRuleService,
  AlertService,
  AlertCustomFieldService,
  AlertStateTimelineService,
  AlertInternalNoteService,
  AlertOwnerTeamService,
  AlertOwnerRuleService,
  AlertOwnerUserService,
  AlertSeverityService,
  DetectionRuleService,
  DetectionRuleExceptionService,
  SecurityWatchlistService,
  SecurityWatchlistItemService,
  SecurityHuntService,
  SecurityHuntRunService,
  SecurityEventConnectionService,
  SecurityEventConnectionRunService,
  SecurityEventDestinationService,
  AuditLogExportService,
  BackupSettingService,
  BackupRunService,
  SecurityLogSourceService,
  SecurityTelemetrySourceService,
  ThreatIntelFeedService,
  SecurityCaseService,
  SecurityCaseFeedService,
  SecurityCaseNoteService,
  SecurityCaseTaskService,
  SecurityCaseStepCheckService,
  SecurityCasePullRequestService,
  DataSecurityIssuePullRequestService,
  SecurityCaseAiActionService,
  SecurityCaseEvidenceService,
  SecurityCasePriorityService,
  SecurityCaseStatusService,
  SecurityCaseNoteTemplateService,
  SecurityCaseCustomFieldService,
  SecurityDetectionService,
  SecurityPlaybookService,
  SecurityPlaybookRunService,

  // Data Security (DSPM)
  DataBiConnectionService,
  DataDashboardService,
  DataStoreService,
  DataWarehouseJobService,
  DataStoreFindingService,
  DataStoreAccessService,
  DataSecurityIdentityService,
  DataStoreFeedService,
  DataStoreOwnerUserService,
  DataStoreOwnerTeamService,
  DataStoreOwnerRuleService,
  DataStoreLabelRuleService,
  DataSecurityFlowService,
  DataSecurityIssueService,
  DataSecurityIssueFeedService,
  DataSecurityIssueGroupService,
  DataSecurityAiProposalService,
  DataSecurityAiDecisionService,
  DataSecurityScanService,
  DataSecurityCustomDataTypeService,
  DataSecurityCheckSettingService,
  DataSecurityComplianceSettingService,
  DataSecurityResidencyRuleService,
  DataSecuritySettingService,
  DataAssetService,
  DataAssetFeedService,
  DataAssetUsageService,
  DataCheckService,
  DataPipelineService,
  DataPipelineRunService,
  DataProductService,
  DataReconciliationService,
  DataIssueReportService,
  DataAssetOwnerUserService,
  DataAssetOwnerTeamService,
  DataAssetOwnerRuleService,
  DataPipelineOwnerUserService,
  DataPipelineOwnerTeamService,
  DataPipelineOwnerRuleService,
  DataAssetLabelRuleService,
  DataObservabilitySettingService,
  DataAssetLineageService,
  DataAlertService,
  SecurityProtectedEntityService,
  SecurityUserErasureRequestService,
  SecurityBlockService,
  SecurityBlockEnforcementService,
  SecurityBlocklistFeedService,
  SecurityBlocklistFeedFetchService,
  SecurityEntityRiskService,
  SecurityEntityCriticalityService,
  AlertNoteTemplateService,
  AlertFeedService,

  // AlertEpisode Services
  AlertEpisodeService,
  AlertEpisodeOnCallRuleService,
  AlertEpisodeOnCallRuleOwningTeamService,
  AlertEpisodePrivacyRuleService,
  AlertEpisodeLabelRuleService,
  AlertEpisodeFeedService,
  AlertEpisodeInternalNoteService,
  AlertEpisodeMemberService,
  AlertEpisodeOwnerTeamService,
  AlertEpisodeOwnerRuleService,
  AlertEpisodeOwnerUserService,
  AlertEpisodeStateTimelineService,

  // IncidentEpisode Services
  IncidentEpisodeService,
  IncidentEpisodeOnCallRuleService,
  IncidentEpisodeOnCallRuleOwningTeamService,
  IncidentEpisodePrivacyRuleService,
  IncidentEpisodeLabelRuleService,
  IncidentEpisodeFeedService,
  IncidentEpisodeInternalNoteService,
  IncidentEpisodeMemberService,
  IncidentAlertService,
  IncidentEpisodeRoleMemberService,
  IncidentEpisodeOwnerTeamService,
  IncidentEpisodeOwnerRuleService,
  IncidentEpisodeOwnerUserService,
  IncidentEpisodeStateTimelineService,
  IncidentEpisodePublicNoteService,
  AlertGroupingRuleService,
  IncidentSlaRuleService,
  IncidentMeasurementService,
  IncidentMeasurementValueService,
  AlertMeasurementService,
  AlertMeasurementValueService,
  ScheduledMaintenanceMeasurementService,
  ScheduledMaintenanceMeasurementValueService,
  IncidentSlaService,
  ServiceLevelObjectiveService,
  ServiceLevelObjectiveBurnRateRuleService,
  ServiceLevelObjectiveErrorBudgetPolicyTierService,
  LlmCostBudgetService,
  LlmObservabilityConnectionService,
  ExternalMcpServerService,
  ExternalMcpToolReadOnlyMarkService,
  LlmModelPriceService,
  ServiceLevelObjectiveOwnerUserService,
  ServiceLevelObjectiveOwnerTeamService,
  ServiceLevelObjectiveMonitorRuleService,
  ServiceLevelObjectiveFeedService,
  ServiceLevelObjectiveOwnerRuleService,
  ServiceLevelObjectiveLabelRuleService,
  IncidentReminderRuleService,
  PublicNoteApprovalStepService,
  PublicNoteApprovalRequestService,
  AlertReminderRuleService,
  ScheduledMaintenanceReminderRuleService,

  TableViewService,
  MonitorTestService,

  WorkspaceProjectAuthTokenService,
  WorkspaceUserAuthTokenService,
  WorkspaceSettingService,
  WorkspaceNotificationRuleService,
  WorkspaceNotificationRuleOwningTeamService,
  VideoCallConnectionService,
  IncidentVideoCallService,
  AlertVideoCallService,
  WorkspaceNotificationLogService,
  WorkspaceLiveMessageService,
  WorkspacePublicNoteApprovalMessageService,
  WorkspaceHomeChoiceService,
  GuidedSetupRunService,
  OwnerNotificationDeliveryService,
  WorkspaceNotificationSummaryService,
  WorkspaceUserGroupService,
  WorkspaceUserNotificationService,

  ProjectSCIMLogService,
  ProjectSCIMUserService,
  StatusPageSCIMLogService,

  // Session replay control tables (the recordings themselves are in ClickHouse).
  RumSessionReplayViewService,
  RumApplicationLabelRuleService,
  RumApplicationOwnerRuleService,
  RumApplicationOwnerUserService,
  RumApplicationOwnerTeamService,
  RumSessionErasureRequestService,
  RumSessionPinService,

  /*
   * Workflow-enabled models whose services had never been registered here,
   * so their components showed up in the editor palette but threw
   * "Component <id> not found" at execution time. Kept together because
   * none of these families has an existing entry to sit next to.
   */
  CloudAccountService,
  CloudAccountFeedService,
  CloudBudgetService,
  CloudCommitmentService,
  CloudCostViewService,
  CloudCostGroupService,
  CloudCostLineItemService,
  CloudRequiredTagService,
  CloudTagCoverageDayService,
  CloudTagFindingService,
  CloudTagSettingService,
  CloudCostRecommendationService,
  CloudCostSettingService,
  CloudCostReportService,
  CloudOffHoursScheduleService,
  CloudSavingsActionService,
  CloudConnectionService,
  CloudResourceLabelRuleService,
  CloudResourceOwnerRuleService,
  CloudResourceOwnerTeamService,
  CloudResourceOwnerUserService,
  CodeRepositoryService,
  CodeRepositoryConnectionService,
  CodeRepositoryMintedTokenService,
  HostLabelRuleService,
  HostOwnerRuleService,
  HostOwnerTeamService,
  HostOwnerUserService,
  HostLogSessionService,
  HostCollectorConfigService,
  HostCollectorConfigVersionService,
  IncomingCallPolicyService,
  IncomingCallPolicyPhoneNumberService,
  IncomingCallPolicyEscalationRuleService,
  IncomingCallPolicyLabelRuleService,
  IncomingCallPolicyOwnerRuleService,
  IncomingCallPolicyOwnerTeamService,
  IncomingCallPolicyOwnerUserService,
  IncomingCallLogService,
  IoTFleetLabelRuleService,
  IoTFleetOwnerRuleService,
  IoTFleetOwnerTeamService,
  IoTFleetOwnerUserService,
  PushNotificationLogService,
  RunnerOwnerTeamService,
  RunnerOwnerUserService,
  TeamOwnerTeamService,
  TeamOwnerUserService,
  ServerlessFunctionLabelRuleService,
  ServerlessFunctionOwnerRuleService,
  ServerlessFunctionOwnerTeamService,
  ServerlessFunctionOwnerUserService,
  WebhookLogService,
  UserNotificationEmailRollupItemService,
  UserNotificationEmailRollupBatchService,
  UserNotificationEmailRollupSettingService,
  McpOAuthClientService,
  McpOAuthGrantService,
  McpOAuthTokenService,
  /*
   * Kinds a project's Require Unique Names holds (#10761), which its list of
   * the names a project holds twice walks this registry for: they were never
   * registered, so neither was their soft-deleted rows' purge.
   */
  SecurityAutomaticResponsePolicyService,
  TelemetryIngestionKeyService,
  LogPipelineService,
  TracePipelineService,
];

export const AnalyticsServices: Array<
  AnalyticsDatabaseService<AnalyticsBaseModel>
> = [
  LogService,
  SpanService,
  MetricService,
  MutableMetricService,
  SloHistoryService,
  /*
   * Materialized-view target tables. The auto-create flow runs
   * `CREATE TABLE IF NOT EXISTS` for these, idempotent with the legacy
   * DataMigrations that also create them. Both kept for backward compat.
   */
  MetricItemAggMV1mService,
  MetricItemAggMV1mByHostV2Service,
  MetricItemAggMV1mByServiceService,
  MetricItemAggMV1mByK8sClusterService,
  MetricItemAggMV1mByContainerService,
  MetricBaselineService,
  /*
   * Span/log volume baselines for the count anomaly criteria. Same MV
   * target pattern as MetricBaselineService.
   */
  SpanCountBaselineService,
  LogCountBaselineService,
  ExceptionInstanceService,
  KubernetesCostAllocationService,
  CloudCostService,
  MonitorLogService,
  NetworkFlowService,
  NetworkTrafficUsageService,
  ProfileService,
  ProfileSampleService,
  /*
   * Each profile stack's frames, stored once a project (#12234). Here so
   * boot creates its table, and the telemetry-writer tier can write it: the
   * model is kept out of the AnalyticsModels registry, and only the profile
   * reads read it.
   */
  ProfileStackService,
  /*
   * Session replay. THIS is the array boot-time createTables() iterates —
   * omitting it here means the tables are silently never created, however
   * correctly the models are registered elsewhere.
   */
  RumSessionService,
  RumSessionChunkService,
  /*
   * Product analytics (issue #6444). After RumSessionService: their views
   * read RumSessionV1, and every table is created before any view is.
   */
  RumProductAnalyticsSessionService,
  RumProductAnalyticsUserService,
  RumProductAnalyticsEventService,
  AuditLogService,
  SecurityEventService,
  /*
   * Events that arrived more than a day late (#10491): its view reads
   * SecurityEventItemV1, and every table is created before any view is.
   */
  SecurityEventLateArrivalService,
  ThreatIntelIndicatorService,
  /*
   * Security Events' address vault (#10395). Here only so boot creates its
   * table: the service refuses every generic read, and the model is kept
   * out of the AnalyticsModels registry, so no API, MCP tool, export or
   * live update is ever built for it.
   */
  SecurityAddressVaultService,
  /*
   * Security Events' user vault (#10632), the address vault's twin. Here
   * only so boot creates its table, on the same terms: every generic read
   * refused, and the model kept out of the AnalyticsModels registry.
   */
  SecurityUserVaultService,
  /*
   * How many values each scrub rule changed, by service and version, an
   * hour a row (#10366). Here so boot creates its table: the model is kept
   * out of the AnalyticsModels registry, and its rows are read through the
   * scrub rule lists' own route.
   */
  ScrubRuleValueCountService,
  ChangeEventService,
];

export default services;

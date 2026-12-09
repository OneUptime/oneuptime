import NormalizeMonitoringInterval from "./NormalizeMonitoringInterval";
import AddAggregationTemporalityToMetric from "./AddAggregationTemporalityToMetric";
import AddAttributeColumnToSpanAndLog from "./AddAttributesColumnToSpanAndLog";
import AddDefaultGlobalConfig from "./AddDefaultGlobalConfig";
import AddDowntimeMonitorStatusToStatusPage from "./AddDowntimeMonitorStatusToStatusPage";
import AddDurationColumnToSpanTable from "./AddDurationColumnToSpanTable";
import AddEndDateToIncidentStateTimeline from "./AddEndDateToIncidentStateTimeline";
import AddEndDateToMonitorStatusTimeline from "./AddEndDateToMonitorStatusTimeline";
import AddEndDateToMonitorStatusTimelineWhereEndDateIsMissing from "./AddEndDateToMonitorStatusTimelineWhereEndDateIsMissing";
import AddEndDateToScheduledEventsStateTimeline from "./AddEndDateToScheduledEventsStateTimeline";
import AddEndedState from "./AddEndedState";
import AddIsMonotonicToMetric from "./AddIsMonotonicToMetric";
import AddMonitoringDatesToMonitor from "./AddMonitoringDatesToMonitors";
import AddOwnerInfoToProjects from "./AddOwnerInfoToProject";
import AddPointTypeToMetric from "./AddPointTypeToMetric";
import AddPostedAtToPublicNotes from "./AddPostedAtToPublicNotes";
import AddSecretKeyToIncomingRequestMonitor from "./AddSecretKeyToIncomingRequestMonitor";
import AddStartDateToIncidentStateTimeline from "./AddStartDateToIncidentStateTimeline";
import AddStartDateToMonitorStatusTimeline from "./AddStartDateToMonitorStatusTimeline";
import AddStartDateToScheduledEventsStateTimeline from "./AddStartDateToScheduledEventsStateTimeline";
import AddTelemetryServiceColor from "./AddTelemetryServiceColor";
import AddUnitColumnToMetricsTable from "./AddUnitColumnToMetricsTable";
import ChangeLogSeverityColumnTypeFromTextToNumber from "./ChangeLogSeverityColumnTypeFromTextToNumber";
import ChangeMetricColumnTypeToDecimal from "./ChangeMetricColumnTypesToDecimal";
import ConvertAnalyticsTablesToCluster from "./ConvertAnalyticsTablesToCluster";
import DataMigrationBase from "./DataMigrationBase";
import GenerateNewCertsForStatusPage from "./GenerateNewCertsForStatusPage";
import MigrateDefaultUserNotificationRule from "./MigrateDefaultUserNotificationRule";
import MigrateDefaultUserNotificationSetting from "./MigrateDefaultUserSettingNotification";
import MigrateToMeteredSubscription from "./MigrateToMeteredSubscription";
import MoveEnableSubscribersToEnableEmailSubscribersOnStatusPage from "./MoveEnableSubscribersToEnableEmailSubscribersOnStatusPage";
import MoveGreenlockCertsToAcmeCerts from "./MoveGreenlockCertsToAcmeCerts";
import RemoveCanFromPermissions from "./RemoveCanFromPermissions";
import UpdateActiveMonitorCountToBillingProvider from "./UpdateActiveMonitorCountToBillingProvider";
import UpdateGlobalConfigFromEnv from "./UpdateGlobalCongfigFromEnv";
import MigrateServiceLanguageToTechStack from "./MigrateServiceLanguageToTechStack";
import DeleteOldTelemetryTable from "./DeleteOldTelelmetryTable";
import MoveTelemetryServiceTokenToTelemetryIngestionKey from "./MoveTelemetryServiceTokenToTelemetryIngestionKey";
import AddDefaultAlertSeverityAndStateToExistingProjects from "./AddDefaultAlertSeverityAndStateToExistingProjects";
import RefreshDefaultUserNotificationSetting from "./RefreshUserNotificationSetting";
import AddServiceTypeColumnToMetricsTable from "./AddServiceTypeColumnToMetricTable";
import AddServiceTypeColumnToTelemetryTables from "./AddServiceTypeColumnToTelemetryTables";
import AddIsSubscriptionConfirmedToSubscribers from "./AddIsSubscriptionConfirmedToSubscribers";
import AddIncidentNumber from "./AddIncidentNumber";
import RenameRuleTypeInUserNotificationRule from "./RenameRuleTypeInUserNotificationRule";
import AddSubscriberFooterTextToStatusPage from "./AddSubscriberFooterTextToStatusPage";
import AddAlertNumber from "./AddAlertNumber";
import AddScheduledMaintenanceNumber from "./AddScheduledMaintenanceNumber";

import UpdateRemiderDateInScheduledEvents from "./UpdateRemiderDateInScheduledEvents";
import AddAttributesColumnToTelemetryAttribute from "./AddAttributesColumnToTelemetryAttribute";
import DeleteAllTelemetryAttributes from "./DeleteAllTelemetryAttributes";
import DropDescriptionAndUnitColumnFromMetrics from "./DropDescriptionAndUnitColumnFromMetrics";
import RefreshOnCallSchedulesToAddCurrentUserOnRoster from "./RefreshOnCallSchedulesToAddCurrentUserOnRoster";
import AddOnCallNotificationForUsers from "./AddOnCallNotificationForUsers";
import StartOnCallUserTimeLog from "./StartOnCallUserTimeLog";
import LowercaseDomains from "./LowercaseDomains";
import AddAttributeKeysColumnToTelemetryTables from "./AddAttributeKeysColumnToTelemetryTables";
import AddDefaultIncidentRolesToExistingProjects from "./AddDefaultIncidentRolesToExistingProjects";
import AddDefaultIconsToIncidentRoles from "./AddDefaultIconsToIncidentRoles";
import UpdateObserverRoleToAllowMultipleUsers from "./UpdateObserverRoleToAllowMultipleUsers";
import AddColumnsToExceptionInstance from "./AddColumnsToExceptionInstance";
import AddTraceIdAndSpanIdToMetricTable from "./AddTraceIdAndSpanIdToMetricTable";
import AddIsRootSpanToSpanTable from "./AddIsRootSpanToSpanTable";
import AddHistogramProjectionToSpanTable from "./AddHistogramProjectionToSpanTable";
import AddExponentialHistogramAndSummaryColumnsToMetric from "./AddExponentialHistogramAndSummaryColumnsToMetric";
import ChangeExplicitBoundsToFloat64 from "./ChangeExplicitBoundsToFloat64";
import AddMetricMinuteAggregateMaterializedView from "./AddMetricMinuteAggregateMaterializedView";
import RebuildMetricMinuteAggregateMaterializedView from "./RebuildMetricMinuteAggregateMaterializedView";
import AddAttributeKeysSkipIndexToTelemetryTables from "./AddAttributeKeysSkipIndexToTelemetryTables";
import AddMetricMinuteAggregateByHostMaterializedView from "./AddMetricMinuteAggregateByHostMaterializedView";
import AddMetricBaselineHourlyMV from "./AddMetricBaselineHourlyMV";
import AddIdAndTimestampsToMVTargetTables from "./AddIdAndTimestampsToMVTargetTables";
import ExtendMetricBaselineHourlyTTL from "./ExtendMetricBaselineHourlyTTL";
import AddTelemetryStorageCompression from "./AddTelemetryStorageCompression";
import MigrateTelemetryToV3PrimaryEntityId from "./MigrateTelemetryToV3PrimaryEntityId";
import AddTtlOnlyDropPartsToTelemetryV3 from "./AddTtlOnlyDropPartsToTelemetryV3";
import DropTtlOnlyDropPartsFromMixedRetentionTables from "./DropTtlOnlyDropPartsFromMixedRetentionTables";
import RoundTtlToDayOnMixedRetentionTables from "./RoundTtlToDayOnMixedRetentionTables";
import AddGorillaCodecToMetricValues from "./AddGorillaCodecToMetricValues";
import AddUInt64TimestampsToTelemetryV3 from "./AddUInt64TimestampsToTelemetryV3";
import AddUInt64ToRemainingTelemetryColumns from "./AddUInt64ToRemainingTelemetryColumns";
import DropUpdatedAtFromTelemetryTables from "./DropUpdatedAtFromTelemetryTables";
import AddEntityKeysToTelemetryTables from "./AddEntityKeysToTelemetryTables";
import AddScalarEntityKeysToTelemetryTables from "./AddScalarEntityKeysToTelemetryTables";
import MaterializeEntityKeysIndexOnTelemetryTables from "./MaterializeEntityKeysIndexOnTelemetryTables";
import AddZstdCodecToTelemetryIdColumns from "./AddZstdCodecToTelemetryIdColumns";
import AddTelemetryV3ColumnCodecs from "./AddTelemetryV3ColumnCodecs";
import RebuildMetricBaselineHourlyWithBFloat16Quantiles from "./RebuildMetricBaselineHourlyWithBFloat16Quantiles";
import AddDedupWindowToTelemetryTables from "./AddDedupWindowToTelemetryTables";
import DropUnusedTelemetryTables from "./DropUnusedTelemetryTables";
import RebuildMetricAggTablesMissingPrimaryEntityId from "./RebuildMetricAggTablesMissingPrimaryEntityId";
import DropPreclusteredAnalyticsBackupTables from "./DropPreclusteredAnalyticsBackupTables";
import AddAttributeKeysToExceptionInstance from "./AddAttributeKeysToExceptionInstance";
import AddMutableMetricTable from "./AddMutableMetricTable";
import AddInstanceIdToGlobalConfig from "./AddInstanceIdToGlobalConfig";
import AddMetricEntityMinuteAggregateMaterializedViews from "./AddMetricEntityMinuteAggregateMaterializedViews";
import CloseOrphanedMonitorStatusTimelineRows from "./CloseOrphanedMonitorStatusTimelineRows";
import MigrateMetricAggregatesToStrictSchema from "./MigrateMetricAggregatesToStrictSchema";
import AddInterfaceIndexColumnsToNetworkFlow from "./AddInterfaceIndexColumnsToNetworkFlow";
import AddShipmentColumnsToKubernetesCostAllocation from "./AddShipmentColumnsToKubernetesCostAllocation";
import AddRightSizingColumnsToKubernetesCostAllocation from "./AddRightSizingColumnsToKubernetesCostAllocation";
import MoveNetworkDeviceMonitorCollectionToDevices from "./MoveNetworkDeviceMonitorCollectionToDevices";
import BackfillNetworkSiteTypes from "./BackfillNetworkSiteTypes";
import BackfillNetworkDeviceRoles from "./BackfillNetworkDeviceRoles";
import AddSessionIdToTelemetryTables from "./AddSessionIdToTelemetryTables";
import AddScheduledMaintenanceTemplateOwnerPermissions from "./AddScheduledMaintenanceTemplateOwnerPermissions";
import RepairEpisodeNotificationRuleSeverity from "./RepairEpisodeNotificationRuleSeverity";
import BackfillMonitorBackedDeviceStatus from "./BackfillMonitorBackedDeviceStatus";
import AddShiftReminderNotificationSettingsForUsers from "./AddShiftReminderNotificationSettingsForUsers";
import BackfillNetworkSiteTypeParents from "./BackfillNetworkSiteTypeParents";
import BackfillMonitorBackedDeviceReachability from "./BackfillMonitorBackedDeviceReachability";
import NormalizeNetworkDeviceMonitoringMethod from "./NormalizeNetworkDeviceMonitoringMethod";
import AddSessionReplayEngagementColumns from "./AddSessionReplayEngagementColumns";
import AddSessionReplayCustomSignalColumns from "./AddSessionReplayCustomSignalColumns";
import AddSessionReplayVisitorIdColumn from "./AddSessionReplayVisitorIdColumn";
import RepairHashedStringEnvelopeSecrets from "./RepairHashedStringEnvelopeSecrets";
import EncryptProjectCallSMSConfigTwilioAuthToken from "./EncryptProjectCallSMSConfigTwilioAuthToken";
import MoveGoogleSecOpsConnectionsToSecurityEventConnections from "./MoveGoogleSecOpsConnectionsToSecurityEventConnections";
import BackfillAuditLogRootResource from "./BackfillAuditLogRootResource";
import MaterializeAttributeValuesIndex from "./MaterializeAttributeValuesIndex";
import RemoveChatAccountLinksNotMadeBySignIn from "./RemoveChatAccountLinksNotMadeBySignIn";
import RemoveNotificationSettingsOfNonMembers from "./RemoveNotificationSettingsOfNonMembers";
import MoveHuntressConnectionsToWorkflows from "./MoveHuntressConnectionsToWorkflows";
import DropLegacyHuntressTables from "./DropLegacyHuntressTables";
import RecordContainerPercentMetricUnits from "./RecordContainerPercentMetricUnits";
import MoveRunbookSecretsAndCredentialsToVariables from "./MoveRunbookSecretsAndCredentialsToVariables";
import RemoveRunbookCredentials from "./RemoveRunbookCredentials";
import RecordApproversAskedAboutWaitingPublicNotes from "./RecordApproversAskedAboutWaitingPublicNotes";
import RestoreNamespaceMetricMonitorTotals from "./RestoreNamespaceMetricMonitorTotals";
import MoveMonitorsOffRetiredCloudMetrics from "./MoveMonitorsOffRetiredCloudMetrics";
import MoveChartsAndSlosOffRetiredCloudMetrics from "./MoveChartsAndSlosOffRetiredCloudMetrics";
import RedactLatestIncomingRequests from "./RedactLatestIncomingRequests";
import ClearMonitorGroupOnMonitorStatusPageResources from "./ClearMonitorGroupOnMonitorStatusPageResources";
import RestampDevicesOfMonitorsNotChecked from "./RestampDevicesOfMonitorsNotChecked";
import RedactPersonalDataInProductAnalyticsPages from "./RedactPersonalDataInProductAnalyticsPages";
import ReadHashRoutesInProductAnalyticsEntryPages from "./ReadHashRoutesInProductAnalyticsEntryPages";
import ScrubProductAnalyticsAddresses from "./ScrubProductAnalyticsAddresses";
import BackfillProductAnalyticsFromKeptSessions from "./BackfillProductAnalyticsFromKeptSessions";
import KeepProductAnalyticsForTheLongestRetention from "./KeepProductAnalyticsForTheLongestRetention";
import ReadWebAppVersionsInProductAnalyticsSessions from "./ReadWebAppVersionsInProductAnalyticsSessions";
import ScrubSessionReplayAddresses from "./ScrubSessionReplayAddresses";
import EncryptUploadedCertificateKeys from "./EncryptUploadedCertificateKeys";
import AddCustomCertificateExpiresAt from "./AddCustomCertificateExpiresAt";
import EncryptLetsEncryptKeys from "./EncryptLetsEncryptKeys";
import AddAuditLogMcpClientColumns from "./AddAuditLogMcpClientColumns";
import MaterializeAttributeMapKeysIndex from "./MaterializeAttributeMapKeysIndex";
import BackfillIncidentCallTranscriptSignInAccount from "./BackfillIncidentCallTranscriptSignInAccount";
import BackfillSecurityCaseNextStepCheckAt from "./BackfillSecurityCaseNextStepCheckAt";
import AddSecurityCaseStepRegressedNotificationSettingsForUsers from "./AddSecurityCaseStepRegressedNotificationSettingsForUsers";
import AddSecurityCaseAiHandOffNotificationSettingsForUsers from "./AddSecurityCaseAiHandOffNotificationSettingsForUsers";
import RequireTokenToAcknowledgeOnCallPages from "./RequireTokenToAcknowledgeOnCallPages";
import KeepManagedDeviceCheckInMonitorsOnAndroid from "./KeepManagedDeviceCheckInMonitorsOnAndroid";
import BackfillProjectMilestones from "./BackfillProjectMilestones";
import AddNetworkTrafficUsageUplinkHealthColumns from "./AddNetworkTrafficUsageUplinkHealthColumns";
import FillSyntheticMonitorBrowsersAndScreenSizes from "./FillSyntheticMonitorBrowsersAndScreenSizes";
import BackfillLabelNameSortKeys from "./BackfillLabelNameSortKeys";
import BackfillFirstPagedAt from "./BackfillFirstPagedAt";
import AddAuditLogWorkflowColumns from "./AddAuditLogWorkflowColumns";
import AddAuditLogWorkflowRunAsColumns from "./AddAuditLogWorkflowRunAsColumns";
import CopyAuditLogWorkflowRunAsGiverColumns from "./CopyAuditLogWorkflowRunAsGiverColumns";
import RedactDataSecurityIssueExplanationLogs from "./RedactDataSecurityIssueExplanationLogs";
import MaterializeSecurityEventCreatedAtIndex from "./MaterializeSecurityEventCreatedAtIndex";
import UpgradeLibraryRuleCopies from "./UpgradeLibraryRuleCopies";
import UpgradeLibraryRuleCopiesForHashedAddresses from "./UpgradeLibraryRuleCopiesForHashedAddresses";
import AddSensitiveFileRuleToScannersPolicies from "./AddSensitiveFileRuleToScannersPolicies";
import MetricScrubRulesMatchTheirPatternType from "./MetricScrubRulesMatchTheirPatternType";
import MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType from "./MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType";
import ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType from "./ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType";
import RepairScheduleLayerRestrictionTypes from "./RepairScheduleLayerRestrictionTypes";
import MoveWeeklyWindowsOntoTheirDays from "./MoveWeeklyWindowsOntoTheirDays";
import MoveWorkingAndActiveHoursOntoTheirDays from "./MoveWorkingAndActiveHoursOntoTheirDays";
import ArchiveHostsRegisteredFromNonHostTelemetry from "./ArchiveHostsRegisteredFromNonHostTelemetry";
import ScopeTemplateDashboardVariablesToTheirResources from "./ScopeTemplateDashboardVariablesToTheirResources";
import GroupHostsDashboardChartsByHost from "./GroupHostsDashboardChartsByHost";
import RecordPoliciesMonitorsWereLetGoFrom from "./RecordPoliciesMonitorsWereLetGoFrom";
import RemoveNotificationSettingsOfFormerMembers from "./RemoveNotificationSettingsOfFormerMembers";
import NotifyOwnersOfStoppedApiKeysAndScim from "./NotifyOwnersOfStoppedApiKeysAndScim";
import RepairGoogleSecOpsDetectionSeverity from "./RepairGoogleSecOpsDetectionSeverity";
import ScheduleRemindersMissedByReminderRuleLookup from "./ScheduleRemindersMissedByReminderRuleLookup";
import RepairKubernetesDashboardClusterCpuTile from "./RepairKubernetesDashboardClusterCpuTile";
import BackfillStatusPageSubscriberUnsubscribeColumns from "./BackfillStatusPageSubscriberUnsubscribeColumns";
import BackfillIncidentCustomFieldVariableKeys from "./BackfillIncidentCustomFieldVariableKeys";
import AcceptPendingTeamInvitationsOfProjectMembers from "./AcceptPendingTeamInvitationsOfProjectMembers";
import AddIncomingCallMissedNotificationSettingsForUsers from "./AddIncomingCallMissedNotificationSettingsForUsers";
import NormalizeListOrder from "./NormalizeListOrder";
import RewriteMeasurementPointsInTheirUnit from "./RewriteMeasurementPointsInTheirUnit";
import SetFileVisibilityFromPublishedRecords from "./SetFileVisibilityFromPublishedRecords";
import SetWorkspaceSummaryTimezones from "./SetWorkspaceSummaryTimezones";
import AddTelemetryServiceMetricsPermissions from "./AddTelemetryServiceMetricsPermissions";
import HideImagesOfPrivateIncidents from "./HideImagesOfPrivateIncidents";
import HideImagesOfHiddenRecordNotes from "./HideImagesOfHiddenRecordNotes";
import HideImagesOfScheduledAnnouncements from "./HideImagesOfScheduledAnnouncements";
import RemoveProjectAccessOfFormerMembers from "./RemoveProjectAccessOfFormerMembers";
import AddMissingIdsToMonitorSteps from "./AddMissingIdsToMonitorSteps";
import BindInfrastructureMonitorSteps from "./BindInfrastructureMonitorSteps";
import MoveRunbookApprovalsBeforeTheirSteps from "./MoveRunbookApprovalsBeforeTheirSteps";
import AddSecurityCaseNotificationSettingsForUsers from "./AddSecurityCaseNotificationSettingsForUsers";
import AddSecurityCaseTargetAndTaskNotificationSettingsForUsers from "./AddSecurityCaseTargetAndTaskNotificationSettingsForUsers";
import AddSecurityHuntNotificationSettingsForUsers from "./AddSecurityHuntNotificationSettingsForUsers";
import AddUserIdToExceptionInstance from "./AddUserIdToExceptionInstance";
import AddIncidentSlaBreachedNotificationSettingsForUsers from "./AddIncidentSlaBreachedNotificationSettingsForUsers";
import RewriteFeedAttachmentLinks from "./RewriteFeedAttachmentLinks";
import AddProcessColumnsToSecurityEvent from "./AddProcessColumnsToSecurityEvent";
import AddTagsColumnToCloudCost from "./AddTagsColumnToCloudCost";
import AddAmortizedAndNetCostColumnsToCloudCost from "./AddAmortizedAndNetCostColumnsToCloudCost";
import AddRequestColumnsToSecurityEvent from "./AddRequestColumnsToSecurityEvent";
import AddDefaultPostmortemStatusesToExistingProjects from "./AddDefaultPostmortemStatusesToExistingProjects";
import AddIsEntrySpanToSpanTable from "./AddIsEntrySpanToSpanTable";
import RecordMonitoringOffOnStatusTimelines from "./RecordMonitoringOffOnStatusTimelines";
import SettleOnCallNotificationsStuckBeforeUpgrade from "./SettleOnCallNotificationsStuckBeforeUpgrade";
import EncryptGlobalConfigCredentials from "./EncryptGlobalConfigCredentials";
import HashMasterApiKey from "./HashMasterApiKey";
import HashProjectApiKeys from "./HashProjectApiKeys";
import BackfillNetworkEndpointCoarseLastSeenAt from "./BackfillNetworkEndpointCoarseLastSeenAt";
import ResolveWhatMonitorsTurnedOffWouldHaveResolved from "./ResolveWhatMonitorsTurnedOffWouldHaveResolved";
import BackfillMonitorFirstMeasuredAt from "./BackfillMonitorFirstMeasuredAt";
import BackfillMonitorFirstMeasuredAtForUptimeHistory from "./BackfillMonitorFirstMeasuredAtForUptimeHistory";
import EncryptProjectCredentials from "./EncryptProjectCredentials";
import HashPresentedKeysForLookup from "./HashPresentedKeysForLookup";
import SwitchOffRulesLimitedOnlyToDeletedRecords from "./SwitchOffRulesLimitedOnlyToDeletedRecords";
import EncryptWebhookAddresses from "./EncryptWebhookAddresses";
import EncryptSnmpCredentials from "./EncryptSnmpCredentials";
import MoveLegacySnmpV3AuthToColumns from "./MoveLegacySnmpV3AuthToColumns";
import MaskWebhookAddressesInLogs from "./MaskWebhookAddressesInLogs";
import RestoreCutMicrosoftTeamsChatIds from "./RestoreCutMicrosoftTeamsChatIds";
import BackfillNetworkDeviceManufacturer from "./BackfillNetworkDeviceManufacturer";
import NoteTestPagesAcknowledgedBeforeFirstSteps from "./NoteTestPagesAcknowledgedBeforeFirstSteps";
import BackfillTelemetryMilestonesFromClickhouse from "./BackfillTelemetryMilestonesFromClickhouse";
import BackfillDataObservabilityAttentionColumns from "./BackfillDataObservabilityAttentionColumns";
import LinkMonitorsToTheirNetworkDevices from "./LinkMonitorsToTheirNetworkDevices";
import WithholdAuditRecordNamesInSecurityEvents from "./WithholdAuditRecordNamesInSecurityEvents";
import RestoreContainerAppRequestMonitorTotals from "./RestoreContainerAppRequestMonitorTotals";
import DeleteStatusPageResourcesThatShowNothing from "./DeleteStatusPageResourcesThatShowNothing";
import EndOnCallTimeLogsOfDeletedPolicies from "./EndOnCallTimeLogsOfDeletedPolicies";
import WorkOutMonitorsPausedByIncidents from "./WorkOutMonitorsPausedByIncidents";
import LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime from "./LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime";
import RecordWhatPausedMonitorsOnStatusTimelines from "./RecordWhatPausedMonitorsOnStatusTimelines";
import AddSensitiveFileServedToRecommendedRules from "./AddSensitiveFileServedToRecommendedRules";
import MergeBackExceptionsSplitByFailedLookups from "./MergeBackExceptionsSplitByFailedLookups";
import AddMonitorStepIdToMetricTable from "./AddMonitorStepIdToMetricTable";
import LeaveStaleMarkersOutOfMetricRollups from "./LeaveStaleMarkersOutOfMetricRollups";
import ClearServiceOnProviderLlmCostBudgets from "./ClearServiceOnProviderLlmCostBudgets";
import SwitchNextOnCallTo24HourShiftReminder from "./SwitchNextOnCallTo24HourShiftReminder";
import UnpinDayPartitionsFromLongestRetention from "./UnpinDayPartitionsFromLongestRetention";
import UnpinMonthPartitionsFromLongestRetention from "./UnpinMonthPartitionsFromLongestRetention";
import DropReplacedHistogramProjections from "./DropReplacedHistogramProjections";
import RoundTtlToDayOnNetworkTrafficTables from "./RoundTtlToDayOnNetworkTrafficTables";
import MaterializeSecurityScanArrivalIndexes from "./MaterializeSecurityScanArrivalIndexes";
import DefaultAttributeKeysToMapKeys from "./DefaultAttributeKeysToMapKeys";
import AddIconsToNetworkDeviceRoles from "./AddIconsToNetworkDeviceRoles";
import DropTraceByIdAndExceptionGroupProjections from "./DropTraceByIdAndExceptionGroupProjections";
import TightenRumSessionIdBloomFilter from "./TightenRumSessionIdBloomFilter";
import LetLightweightDeletesRebuildProjections from "./LetLightweightDeletesRebuildProjections";
import SetMeasuredCodecsOnTelemetryColumns from "./SetMeasuredCodecsOnTelemetryColumns";
import BackfillInventoryCoarseLastSeenAt from "./BackfillInventoryCoarseLastSeenAt";

// This is the order in which the migrations will be run. Add new migrations to the end of the array.

const DataMigrations: Array<DataMigrationBase> = [
  new MigrateDefaultUserNotificationRule(),
  new AddOwnerInfoToProjects(),
  new MigrateDefaultUserNotificationSetting(),
  new MigrateToMeteredSubscription(),
  new UpdateActiveMonitorCountToBillingProvider(),
  new AddMonitoringDatesToMonitor(),
  new AddEndedState(),
  new AddDefaultGlobalConfig(),
  new UpdateGlobalConfigFromEnv(),
  new AddPostedAtToPublicNotes(),
  new MoveEnableSubscribersToEnableEmailSubscribersOnStatusPage(),
  new AddDowntimeMonitorStatusToStatusPage(),
  new AddEndDateToMonitorStatusTimeline(),
  new AddEndDateToScheduledEventsStateTimeline(),
  new AddEndDateToIncidentStateTimeline(),
  new AddStartDateToIncidentStateTimeline(),
  new AddStartDateToMonitorStatusTimeline(),
  new AddStartDateToScheduledEventsStateTimeline(),
  new AddDurationColumnToSpanTable(),
  new ChangeLogSeverityColumnTypeFromTextToNumber(),
  new AddAttributeColumnToSpanAndLog(),
  new AddSecretKeyToIncomingRequestMonitor(),
  new AddTelemetryServiceColor(),
  new MoveGreenlockCertsToAcmeCerts(),
  new GenerateNewCertsForStatusPage(),
  new AddEndDateToMonitorStatusTimelineWhereEndDateIsMissing(),
  new RemoveCanFromPermissions(),
  new AddUnitColumnToMetricsTable(),
  new ChangeMetricColumnTypeToDecimal(),
  new AddAggregationTemporalityToMetric(),
  new AddPointTypeToMetric(),
  new AddIsMonotonicToMetric(),
  new MigrateServiceLanguageToTechStack(),
  new DeleteOldTelemetryTable(),
  new MoveTelemetryServiceTokenToTelemetryIngestionKey(),
  new AddDefaultAlertSeverityAndStateToExistingProjects(),
  new RefreshDefaultUserNotificationSetting(),
  new AddServiceTypeColumnToMetricsTable(),
  new AddIsSubscriptionConfirmedToSubscribers(),
  new AddIncidentNumber(),
  new RenameRuleTypeInUserNotificationRule(),
  new AddSubscriberFooterTextToStatusPage(),
  new AddAlertNumber(),
  new AddScheduledMaintenanceNumber(),
  new UpdateRemiderDateInScheduledEvents(),
  new AddAttributesColumnToTelemetryAttribute(),
  new DeleteAllTelemetryAttributes(),
  new DropDescriptionAndUnitColumnFromMetrics(),
  new RefreshOnCallSchedulesToAddCurrentUserOnRoster(),
  new AddOnCallNotificationForUsers(),
  new StartOnCallUserTimeLog(),
  new LowercaseDomains(),
  new AddAttributeKeysColumnToTelemetryTables(),
  new AddDefaultIncidentRolesToExistingProjects(),
  new AddDefaultIconsToIncidentRoles(),
  new UpdateObserverRoleToAllowMultipleUsers(),
  new AddColumnsToExceptionInstance(),
  new AddTraceIdAndSpanIdToMetricTable(),
  new AddIsRootSpanToSpanTable(),
  new AddHistogramProjectionToSpanTable(),
  new AddExponentialHistogramAndSummaryColumnsToMetric(),
  new ChangeExplicitBoundsToFloat64(),
  new AddMetricMinuteAggregateMaterializedView(),
  new RebuildMetricMinuteAggregateMaterializedView(),
  new AddAttributeKeysSkipIndexToTelemetryTables(),
  new AddMetricMinuteAggregateByHostMaterializedView(),
  new AddMetricBaselineHourlyMV(),
  new AddIdAndTimestampsToMVTargetTables(),
  new ExtendMetricBaselineHourlyTTL(),
  new AddServiceTypeColumnToTelemetryTables(),
  new AddTelemetryStorageCompression(),
  new MigrateTelemetryToV3PrimaryEntityId(),
  new AddTtlOnlyDropPartsToTelemetryV3(),
  new AddGorillaCodecToMetricValues(),
  new AddUInt64TimestampsToTelemetryV3(),
  new AddUInt64ToRemainingTelemetryColumns(),
  new DropUpdatedAtFromTelemetryTables(),
  new AddEntityKeysToTelemetryTables(),
  /*
   * ClickHouse storage hardening — ordering constraints:
   *   - All of these need the V3 tables (MigrateTelemetryToV3PrimaryEntityId)
   *     and the MV-target _id columns (AddIdAndTimestampsToMVTargetTables).
   *   - MaterializeEntityKeysIndexOnTelemetryTables needs idx_entity_keys
   *     (AddEntityKeysToTelemetryTables, directly above).
   *   - AddZstdCodecToTelemetryIdColumns runs before the baseline rebuild so
   *     it never touches the table that one drops and recreates.
   *
   * There is deliberately NO V2 -> V3 historical data copy in this chain:
   * the cut is forward-only and operators carry history forward manually
   * if they want it (App/FeatureSet/Docs/Content/en/installation/upgrading.md ('Upgrading from OneUptime 10 → 11')).
   */
  new AddScalarEntityKeysToTelemetryTables(),
  new MaterializeEntityKeysIndexOnTelemetryTables(),
  new AddZstdCodecToTelemetryIdColumns(),
  new AddTelemetryV3ColumnCodecs(),
  new RebuildMetricBaselineHourlyWithBFloat16Quantiles(),
  new AddDedupWindowToTelemetryTables(),
  /*
   * Ordered after MigrateTelemetryToV3PrimaryEntityId: the pre-V3 tables
   * must already be superseded (never the live generation) when they are
   * dropped. Operators who want the optional V2 history copy rename the
   * tables to `…_backup` BEFORE upgrading (see the v11 upgrade guide).
   */
  new DropUnusedTelemetryTables(),
  /*
   * Repairs MetricItemAggMV1m / MetricBaselineHourly on installs that
   * drifted across the V3 cut and never gained `primaryEntityId` (the
   * earlier rebuild guards key off proxy signals, not the column itself).
   * Gated on the real column, so it is a clean no-op on healthy installs.
   * Ordered last: it depends only on the current models, and the targets
   * must already be the live V3 generation by the time it runs.
   */
  new RebuildMetricAggTablesMissingPrimaryEntityId(),
  /*
   * Reclaims the `<table>_preclustered` ClickHouse backups left by a single-node
   * -> cluster conversion (the boot schema-sync renames the legacy table aside
   * before swapping in the Distributed wrapper). Telemetry history is forward-only
   * across the conversion, so the abandoned backups are dropped to free their
   * disk rather than left as a standing "un-backfilled history" warning. A clean
   * no-op on installs that never converted. Ordered right before the conversion
   * migration; both run after every schema migration is already in place.
   */
  new AddAttributeKeysToExceptionInstance(),
  new DropPreclusteredAnalyticsBackupTables(),
  new AddMutableMetricTable(),
  /*
   * Backfills GlobalConfig.instanceId — the unique, auto-generated identifier
   * for this OneUptime install. New installs get one from
   * AddDefaultGlobalConfig; this covers installs created before the column
   * existed. No-op when already set.
   */
  new AddInstanceIdToGlobalConfig(),
  /*
   * Cluster conversion. Runs only when CLICKHOUSE_CLUSTER_NAME is set (a no-op
   * otherwise) and after every legacy ClickHouse migration has been baselined,
   * so the analytics tables are at their current model schema before being
   * converted in place to the sharded + replicated (Distributed over local
   * ReplicatedMergeTree) layout. Must stay after every legacy (baselined)
   * ClickHouse migration; only cluster-correct migrations that depend on the
   * converted layout (like the rollup backfill below) may follow it.
   */
  new ConvertAnalyticsTablesToCluster(),
  /*
   * Backfills the per-entity (service / k8s cluster / container) metric
   * minute rollups from MetricItemV3. Table + MV creation is owned by the
   * models + boot schema-sync (which runs before migrations), so this can
   * safely assume the raw table and the model definitions exist. Fully
   * cluster-correct (ON CLUSTER DDL, local-table TRUNCATE, cluster MV
   * recreation) and ordered AFTER the cluster conversion so the MV layer
   * has already been reconciled to the clustered layout before this drops,
   * backfills and re-attaches the per-entity rollup triggers.
   */
  new AddMetricEntityMinuteAggregateMaterializedViews(),
  /*
   * Closes the MonitorStatusTimeline rows orphaned with `endsAt = NULL` by the
   * concurrent double-INSERT race (67,498 rows across 410 monitors / 124
   * projects). These orphans are what render as months of phantom downtime on
   * status page uptime reports, because the timeline query applies no lower date
   * bound to open rows. Batched, restartable and idempotent.
   */
  new CloseOrphanedMonitorStatusTimelineRows(),
  /*
   * ClickHouse 26.7 enforces AggregatingMergeTree semantics at CREATE time.
   * Remove meaningless synthetic dimensions from metric aggregate targets,
   * turn retentionDate into a max SimpleAggregateFunction measure, and retire
   * the temporary allow_dimensions_outside_sorting_key compatibility setting.
   * Ordered last because it is cluster-aware and depends on the final
   * model-owned metric target tables/materialized views.
   */
  new MigrateMetricAggregatesToStrictSchema(),
  /*
   * Adds inputInterfaceIndex / outputInterfaceIndex to NetworkFlow so flow
   * records can be attributed to the interfaces they crossed. Existing
   * rows read back 0 ("unknown"). Idempotent: skips columns that exist.
   */
  new AddInterfaceIndexColumnsToNetworkFlow(),
  /*
   * Device-owned polling: copies collection options (interface walks,
   * endpoint collection, health OIDs) from Network Device monitor steps
   * onto the referenced devices, and deletes those monitors' MonitorProbe
   * rows so probes stop executing them. Idempotent: union/merge writes and
   * already-deleted rows are no-ops on re-run.
   */
  new MoveNetworkDeviceMonitorCollectionToDevices(),
  /*
   * Site types became a per-project lookup table (NetworkSiteType) instead of a
   * hardcoded enum. Seeds the default types into every existing project and
   * points each site's networkSiteTypeId at the type matching its legacy
   * siteType string (creating a type for any string the project has no match
   * for). This is the only code that reads the deprecated NetworkSite.siteType
   * column, which a follow-up PR drops. Idempotent: only sites still missing a
   * networkSiteTypeId are touched.
   */
  new BackfillNetworkSiteTypes(),
  /*
   * Adds shipmentId / shipmentChunk to KubernetesCostAllocation so the cost
   * ingest can tell one agent delivery of a window from another, instead of
   * dropping every request after the first on clusters whose hourly rows
   * exceed the agent's batch size. Existing rows read back "" / 0 and keep
   * the original whole-window behaviour. Idempotent: skips columns that
   * exist.
   */
  new AddShipmentColumnsToKubernetesCostAllocation(),
  /*
   * Adds cpuCoreLimitAverage / ramBytesLimitAverage / ramBytesUsageMax so
   * right-sizing has limits and a true memory peak to work from, rather than
   * only the window averages the cost engine reports. Existing rows read
   * back 0, which consumers must treat as "unknown". Idempotent: skips
   * columns that exist.
   */
  new AddRightSizingColumnsToKubernetesCostAllocation(),
  /*
   * Adds the sessionId correlation column to Log / Span / ExceptionInstance
   * so a session replay can be joined to the telemetry it produced.
   * Metadata-only, no backfill: historical rows read "" by design. Skips a
   * table whose model does not declare the column rather than throwing,
   * because a throw here halts every migration after it.
   */
  new AddSessionIdToTelemetryTables(),
  /*
   * Backfills grants onto the two ScheduledMaintenanceTemplate owner Create
   * permissions, whose enum values used to collide with their non-template
   * counterparts. Copies rather than renames, so no existing grant changes
   * meaning; block rows are copied too so a deliberate denial does not become
   * silent access.
   */
  new AddScheduledMaintenanceTemplateOwnerPermissions(),
  /*
   * Repairs the episode notification rules that were created with a NULL severity and so
   * matched nothing the on-call path ever queried — the reason users who relied on the
   * auto-created defaults received no alert-episode or incident-episode pages at all.
   * Fans each NULL row out into one row per severity in its project (preserving the
   * notification method and notifyAfterMinutes) and removes the original, which is both
   * unreachable by the severity-filtered count query and invisible on the two episode
   * rule pages. Idempotent and restartable, so a re-run is a clean no-op.
   */
  new RepairEpisodeNotificationRuleSeverity(),
  /*
   * Stamps the bound monitor's current status onto monitor-backed network
   * devices that never got one. Until the binding itself started stamping,
   * the column was only ever written by a monitor's next status CHANGE — so
   * a ping-only device bound to a monitor that was already Up sat on
   * "Pending" indefinitely (OneUptime/oneuptime#3392). Idempotent: the stamp
   * is re-derived from the binding and only written when it disagrees.
   */
  new BackfillMonitorBackedDeviceStatus(),
  /*
   * Backfills the two on-call shift-reminder notification settings ("before
   * my shift starts", "my upcoming shift is reassigned") for every existing
   * project member. sendUserNotification sends nothing without a settings
   * row and the defaults are only written on project join, so without this
   * a pre-existing user's configured reminder lead times would silently
   * never fire. Idempotent count-then-create per (user, project, event).
   */
  new AddShiftReminderNotificationSettingsForUsers(),
  /*
   * Device roles became a per-project lookup table (NetworkDeviceRole) instead
   * of a fixed union with the label, the shape and the core-layer flag
   * hardcoded in three modules. Seeds the default roles into every existing
   * project and points each device's networkDeviceRoleId at the role matching
   * its legacy deviceRole string (creating a role for any key the project has
   * no match for). This is the only code that reads the deprecated
   * NetworkDevice.deviceRole column, which a follow-up PR drops. Idempotent:
   * only devices still missing a networkDeviceRoleId are touched, and an empty
   * legacy value is skipped because it never meant a role in the first place.
   */
  new BackfillNetworkDeviceRoles(),
  /*
   * Replaces Network Site Type's ambiguous numeric hierarchy position with an
   * explicit parent. Existing site trees supply the relationship when they
   * agree; unused seeded defaults use the same hierarchy as new projects.
   * Conflicting legacy layouts are logged and left for explicit admin choice.
   */
  new BackfillNetworkSiteTypeParents(),
  /*
   * Keeps `isReachable` on monitor-backed network devices in line with the
   * bound monitor (the device list's summary tiles and Status facet count
   * and filter on that column alone, so those devices read "Pending" there
   * whatever their monitor said) and clears the poll residue a device
   * switched over from SNMP still carried. Walks every monitor-backed
   * device, bound or not, in id-ordered pages. Idempotent: the reset writes
   * NULLs and the re-stamp is re-derived from the binding.
   */
  new BackfillMonitorBackedDeviceReachability(),
  /*
   * Ping-first polling renamed the probe-polled monitoring method from "SNMP"
   * to "Probe": the assigned probe pings every device it is given and walks
   * it over SNMP only when credentials exist. Every runtime reader already
   * parses NULL, "", "SNMP" and anything unrecognised as Probe, so nothing
   * misbehaves on the old rows — this makes the column SAY what it means,
   * for the raw SQL that filters on it (claimDevicesForPolling, the device
   * facets) and for anyone reading the table. Monitor-backed devices are
   * left monitor-backed (a "monitor" spelling is normalised to "Monitor");
   * none is converted to Probe, because their probeId was never set.
   * Id-paged over the whole fleet, idempotent: canonical rows are untouched.
   */
  new NormalizeNetworkDeviceMonitoringMethod(),
  /*
   * Session replay engagement columns: tags, identity-gated traits, click
   * and custom-event counters, first-error offset and active time on the
   * header table, click and custom-event counters on the chunk table.
   * Metadata-only ADD COLUMN IF NOT EXISTS with 0 / {} defaults; boot
   * schema-sync performs the same add on clusters, so this is recorded
   * rather than run there.
   */
  new AddSessionReplayEngagementColumns(),
  /*
   * Session replay visitor id: the recorder-minted per-browser anonymous id
   * on the header table, so an application's sessions can be grouped by
   * visitor when its pages never call identify(). Metadata-only ADD COLUMN
   * IF NOT EXISTS with a "" default; boot schema-sync performs the same add
   * on clusters, so this is recorded rather than run there.
   */
  new AddSessionReplayVisitorIdColumn(),
  /*
   * Issue #3807: secrets typed into dashboard Password fields (TAXII feed
   * tokens, data source and runner credentials, webhook signing secrets)
   * were stored inside a '{"_type":"HashedString","value":...}' envelope.
   * Rewrites each envelope to the string it holds, in SQL, so ciphertexts
   * move untouched. Idempotent.
   */
  new RepairHashedStringEnvelopeSecrets(),
  /*
   * Google SecOps moved into Security Event Connections: copies each
   * GoogleSecOpsConnection (same _id and poller state, key re-encrypted as the
   * connection's secrets) and its most recent 500 runs, then disables the
   * legacy row so an old pod stops polling it. The legacy tables stay.
   * Idempotent.
   */
  new MoveGoogleSecOpsConnectionsToSecurityEventConnections(),
  /*
   * AuditLog rows gained a root-resource pointer (rootResourceType /
   * rootResourceId) so a resource's audit page can list its children's
   * history - the SLO page shows its burn-rate rules, monitor rules and
   * owners. Rows written before the columns existed point at nothing and
   * would disappear from those pages; this points each at itself, which is
   * what current code writes for a top-level resource. Async ON CLUSTER
   * mutation over NULL pointers only, so it is idempotent.
   */
  new BackfillAuditLogRootResource(),
  /*
   * Google SecOps custom YARA-L rules carry their severity in the rule's
   * meta labels (detection[].ruleLabels), which the normalizer did not
   * read, so their detections were imported as Unknown. Re-grades those
   * rows from the payload kept in their attributes, exactly as the fixed
   * normalizer grades a new import. Async ON CLUSTER mutation over Unknown
   * Google SecOps findings only, so it is idempotent.
   */
  new RepairGoogleSecOpsDetectionSeverity(),
  /*
   * monitoringInterval was never validated, so rows accumulated holding a
   * human cadence ("5m", "Every 5 minutes") instead of a cron expression.
   * cron-parser threw on those and the claim query silently fell back to a
   * 1-minute schedule, so a monitor asking for 5 minutes was probed 4x more
   * often than requested. The scheduler now reads those values correctly on
   * its own; this rewrites the COLUMN so the stored value matches what the
   * dashboard shows and a future read path cannot reintroduce the bug.
   * Skips NULL/blank (legitimate - Manual monitors) and leaves genuinely
   * unreadable values alone, naming them in a log instead.
   */
  new NormalizeMonitoringInterval(),
  /*
   * Issue #4030: from 13.0.3 every read of an incident, alert or scheduled
   * maintenance reminder rule by isEnabled failed in Postgres, so subjects
   * opened or re-evaluated since then were left with no
   * nextReminderNotificationAt, and the reminder workers never pick up a
   * NULL. For each project with an enabled rule, re-matches the rule for its
   * open subjects that have NO timestamp, as a rule edit would, paging
   * through all of them. Subjects that already have one keep it (their
   * overdue reminder goes out on the worker's next tick). Idempotent: a
   * scheduled subject is no longer NULL. Runs once, so subjects opened by
   * pre-fix pods while the rollout is still in progress, after the pass has
   * walked their project, are not covered (the migrate Job runs while pods
   * roll with migrate.hook: false, pre-upgrade with true); re-saving any
   * reminder rule of that kind in the project, or editing the subject's
   * labels or enableReminders (or severity, for incidents and alerts), runs
   * the same refresh for them.
   */
  new ScheduleRemindersMissedByReminderRuleLookup(),
  /*
   * The Kubernetes dashboard template's "Cluster CPU (cores in use)" tile
   * summed the k8s.node.cpu.usage gauge over every node, scrape and bucket,
   * so it read hundreds of cores on a small cluster once the agent chart
   * started emitting that metric. The template now ships the busiest node's
   * peak (Max). Rewrites the tile on dashboards already created from the
   * template, matching its exact title, metric and Sum only; a tile the user
   * renamed or re-aggregated is left alone. Compare-and-set per dashboard, so
   * a concurrent save wins. Idempotent.
   */
  new RepairKubernetesDashboardClusterCpuTile(),
  /*
   * Issue #4035: gives every status page subscriber that existed before the
   * upgrade the token its unsubscribe link carries, and marks the ones a
   * teammate added (they have a creator) as added by the team. Walks the
   * table in primary key order, a batch at a time, outside the schema
   * migrations' transactions, so the table stays usable while it runs;
   * senders give a subscriber it has not reached yet a token of its own.
   * Idempotent: it only fills what is still empty.
   */
  new BackfillStatusPageSubscriberUnsubscribeColumns(),
  /*
   * Issue #4035: gives a template key to every incident custom field without
   * one. The schema migration that added the key gave one to every field
   * that existed then, but a pod still on the previous version can create a
   * field while the new version rolls out, and only a create assigns a key.
   * Idempotent: it only fills an empty key.
   */
  new BackfillIncidentCustomFieldVariableKeys(),
  /*
   * Accepting a project invitation is per project, not per team: a member of
   * a project added to another of its teams no longer gets an invitation for
   * it. Accepts the invitations left over from before for people who are
   * already in that project, and refreshes their cached permissions.
   * Invitations of people who have not joined are left pending. Idempotent.
   */
  new AcceptPendingTeamInvitationsOfProjectMembers(),
  /*
   * Clears ttl_only_drop_parts on the metric tables and on LogItemV3, which
   * AddTtlOnlyDropPartsToTelemetryV3 and the models used to set: a metric
   * partition mixes telemetry retention with monitor retention, and a log
   * partition mixes it with the per-severity override, so neither expires
   * as a whole and TTL evicts nothing. Its only ordering requirement is to
   * come after that migration (boot schema-sync creates the *Local tables it
   * alters before any data migration runs), so it sits here rather than in
   * the last slot AddAuditLogMcpClientColumns asserts for itself.
   * Cluster-aware, so it actually reaches an existing install.
   */
  new DropTtlOnlyDropPartsFromMixedRetentionTables(),
  /*
   * Rounds the TTL of those same three tables up to the midnight after each
   * row's retentionDate, so a day's rows of one retention expire together -
   * one merge, or a part drop - instead of the partition being rewritten
   * every merge_with_ttl_timeout while they expire. Boot schema-sync never
   * changes an existing table's TTL, so existing installs get it only here.
   * MODIFY TTL without materializing it: nothing is rewritten when it runs.
   * Cluster-aware; after the migration above only so the two read in order.
   */
  new RoundTtlToDayOnMixedRetentionTables(),
  /*
   * Seeds the missed call notification setting (email on) for existing
   * members, so Notification Settings shows it the way it behaves. No
   * ordering requirement, so it sits before the last slot that
   * AddAuditLogMcpClientColumns asserts for itself. Idempotent.
   */
  new AddIncomingCallMissedNotificationSettingsForUsers(),
  /*
   * Numbers the drag-ordered lists (custom fields, rules, pipelines, status
   * page links...) that have rows without a number or rows sharing one, 1..n
   * in the order each is shown in today, so a drop on them lands where it
   * was dropped. Lists with unique numbers are left alone. Postgres-only,
   * idempotent, and never halts the chain: a table it cannot renumber is
   * logged and skipped.
   */
  new NormalizeListOrder(),
  /*
   * A measurement's chart points are now written in its unit; this has the
   * backfill worker write again the points of every measurement saved in
   * minutes, hours or days, which were written in seconds. Postgres-only
   * (the worker writes the points), never halts the chain. No ordering
   * requirement, so it sits before the last slot.
   */
  new RewriteMeasurementPointsInTheirUnit(),
  /*
   * A file is public exactly while a record shows it to everyone, or while
   * it is a probe's or an AI agent's icon: images published records show
   * become public, and public files nothing published shows become private
   * (PublishedImages). Postgres-only, idempotent. No ordering requirement,
   * so it sits before the last slot.
   */
  new SetFileVisibilityFromPublishedRecords(),
  /*
   * Workspace summaries have a time zone, and their schedule is read on its
   * clock: each one made before then gets its creator's (UTC when it has no
   * creator with one), so a summary set for 09:00 keeps going out at 09:00
   * after the clocks change. Writes only the time zone, no next send.
   * Postgres-only, idempotent. No ordering requirement beyond the schema
   * migration that adds the column, so it sits before the last slot.
   */
  new SetWorkspaceSummaryTimezones(),
  /*
   * Metric data points are read with Read Telemetry Service Metrics now,
   * where their table, routes and AI tools named Read Telemetry Service
   * Traces. Keeps the metric reads of every team and API key holding Read
   * Traces where they were: a Read Metrics with the same scope and labels,
   * added or set (copied, never renamed; blocks and writes are not
   * copied). Postgres-only and idempotent; every grantee whose reads
   * change, and every write it cannot make, is logged. No ordering
   * requirement, so it sits before the last slot.
   */
  new AddTelemetryServiceMetricsPermissions(),
  /*
   * A private incident or episode is never shown on a status page, so the
   * images of one stored private with Visible on Status Page still on, made
   * public as if it were shown, become private again - unless a published
   * record still shows them, or they are icons (PublishedImages).
   * Postgres-only, idempotent. No ordering requirement, so it sits before
   * the last slot.
   */
  new HideImagesOfPrivateIncidents(),
  /*
   * A public note shows its images only while the incident, episode or
   * scheduled maintenance event it belongs to is shown on status pages, so
   * the images of public notes of records no status page shows - and the
   * images a private record kept public through its own notes - become
   * private again, unless a published record still shows them, or they are
   * icons (PublishedImages). Postgres-only, idempotent, never makes a file
   * public. After HideImagesOfPrivateIncidents; no other ordering
   * requirement, so it sits before the last slot.
   */
  new HideImagesOfHiddenRecordNotes(),
  /*
   * Workflow steps act as a Project Admin of their project, not as
   * OneUptime itself (WorkflowPrincipal): adds the two audit-log columns
   * that name the workflow whose step made a change (AuditLogV2.workflowId,
   * workflowName). Metadata-only and idempotent; rows written before it read
   * as "not made by a workflow". No ordering requirement, so it sits before
   * the last slot.
   */
  new AddAuditLogWorkflowColumns(),
  /*
   * OneUptime checks the steps of a security case's Response Plan itself
   * (#10340): schedules the first check of every case open before then,
   * spread over half an hour (SecurityCase.nextStepCheckAt). Postgres-only,
   * idempotent, never touches a closed case. No ordering requirement beyond
   * the schema migration that adds the column, so it sits before the last
   * slot.
   */
  new BackfillSecurityCaseNextStepCheckAt(),
  /*
   * Seeds the notification setting for a step of a security case that
   * stops holding (email and push on) for existing members, so Notification
   * Settings shows it the way it behaves. Postgres-only, idempotent. No
   * ordering requirement, so it sits before the last slot.
   */
  new AddSecurityCaseStepRegressedNotificationSettingsForUsers(),
  /*
   * A person's own notification settings for a project (rules, methods,
   * settings, email rollup preference and pending rollup mail, routed call
   * number) go when they leave it now; this removes the ones people who
   * already left still have, only for pairs with no accepted membership,
   * re-checked per pair. Postgres-only, idempotent, never touches a member.
   * No ordering requirement, so it sits before the last slot.
   */
  new RemoveNotificationSettingsOfFormerMembers(),
  /*
   * On OneUptime Cloud, API keys stop working below Growth and SCIM only
   * removes people below Scale. Owners of projects that were already below
   * those plans when that shipped got no word: this emails them once, in the
   * plan change's words (PlanDowngradeOwnerNotice). Billing off: nothing is
   * read or sent. Safe to run twice, at once or later: the project row's
   * planCutoffNoticeSentAt is claimed by one conditional UPDATE. After the
   * schema migration that adds that column; no other ordering requirement,
   * so it sits before the last slot.
   */
  new NotifyOwnersOfStoppedApiKeysAndScim(),
  /*
   * An announcement shows its images from the time it is shown on
   * (PublishedImages), so the images an announcement scheduled for later
   * made public when it was created become private until it is shown -
   * unless a published record shows them now, or they are icons. The first
   * request for one once the announcement is shown makes it public again.
   * Postgres-only, idempotent, never makes a file public. No ordering
   * requirement, so it sits before the last slot.
   */
  new HideImagesOfScheduledAnnouncements(),
  /*
   * The MCP clients a person connected to a project and their consent to its
   * single sign-on go when they leave it now; this removes the ones people
   * who already left still have, only for pairs with no accepted membership,
   * re-checked per pair. Postgres-only, idempotent, never touches a member.
   * No ordering requirement, so it sits before the last slot.
   */
  new RemoveProjectAccessOfFormerMembers(),
  /*
   * Fills in the ids the steps of API-written monitors and templates never got
   * (steps, criteria, incident and alert templates), so their probe results
   * show on the monitor page and their incidents can auto-resolve. Only adds
   * what is missing, and has no ordering requirement, so it sits before the
   * last slot AddAuditLogMcpClientColumns asserts for itself. Idempotent.
   */
  new AddMissingIdsToMonitorSteps(),
  /*
   * The Twilio auth tokens that were stored as plaintext before the column
   * became a secret: left as written at the upgrade, so a server of the
   * release before reads them (#9266), and encrypted in place a day later by
   * the CredentialsAtRest:EncryptInPlace job, which waits from when this
   * ran. No ordering requirement, so it sits before the last slot
   * AddAuditLogMcpClientColumns asserts for itself. Idempotent.
   */
  new EncryptProjectCallSMSConfigTwilioAuthToken(),
  /*
   * Builds idx_attribute_values - the bloom filter over every attribute
   * value of LogItemV3 and SpanItemV3 - for the rows an install already
   * has, so a log or trace search for one attribute value skips the
   * granules that cannot hold it over the whole retention (#4706). Boot
   * schema-sync adds the index definition first; this queues a background
   * MATERIALIZE INDEX that reads each row's attributes once. Cluster-aware
   * and idempotent; no ordering requirement, so it sits before the last
   * slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new MaterializeAttributeValuesIndex(),
  /*
   * A Slack or Microsoft Teams account is connected to a member only by the
   * member signing in to the chat as it; this removes the links people wrote
   * through the API instead (they name a creator, which no sign-in does),
   * with the notification methods made from them. Postgres-only, idempotent,
   * never touches a link a sign-in wrote. No ordering requirement, so it
   * sits before the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new RemoveChatAccountLinksNotMadeBySignIn(),
  /*
   * A person's own notification settings for a project are added only by
   * a member of it now; this removes the ones people who are not members
   * of a project hold there, as leaving removes them (the walk
   * RemoveNotificationSettingsOfFormerMembers ran). Postgres-only,
   * idempotent, never touches a member's rows. No ordering requirement,
   * so it sits before the last slot AddAuditLogMcpClientColumns asserts for
   * itself.
   */
  new RemoveNotificationSettingsOfNonMembers(),
  /*
   * The metric catalog's unit for the Docker / Podman container percents
   * (container.memory.percent, docker_stats' container.cpu.utilization,
   * podman_stats' container.cpu.percent): "%" where the rows said "1", the
   * unit those receivers declare for a 0-100 value, which every chart read
   * 100 times too high. The Kubernetes agent's container.cpu.utilization
   * (cores, "1") is left alone. Postgres-only, idempotent; no ordering
   * requirement, so it sits before the last slot AddAuditLogMcpClientColumns
   * asserts for itself.
   */
  new RecordContainerPercentMetricUnits(),
  /*
   * Huntress became a workflow trigger: each Huntress connection becomes
   * the workflow that does what it did - same id, same address Huntress
   * posts to (/api/huntress/webhook/<id>), same signing secret, on - and
   * the incidents it opened keep their report's number, so the workflow
   * finds them when Huntress comments on or closes a report. Owners of a
   * project whose plan runs no workflows are told by email. After
   * AddWorkflowWebhookSigningSecret1803400000000; idempotent; no other
   * ordering requirement, so it sits before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new MoveHuntressConnectionsToWorkflows(),
  /*
   * The legacy Huntress tables ("HuntressConnection", its join tables and
   * "HuntressIncidentReport") are dropped, once every Huntress connection
   * in use has its workflow; a connection without one (its move failed, or
   * its workflow was deleted since) keeps them all. Right after
   * MoveHuntressConnectionsToWorkflows, which reads them; Postgres-only,
   * idempotent and safe to run twice at once.
   */
  new DropLegacyHuntressTables(),
  /*
   * When somebody was first paged about each incident, alert and episode
   * paged before the upgrade - what "Time to acknowledge after paging"
   * counts from - from the steps of its on-call runs, then every measurement
   * that starts or ends at it worked out again. After AddFirstPagedAt
   * 1804900000000; Postgres-only and idempotent; no other ordering
   * requirement. It sits above MoveRunbookSecretsAndCredentialsToVariables,
   * which keeps its place right before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new BackfillFirstPagedAt(),
  /*
   * The three security case notification settings (a case at my chosen
   * priority, a case assigned to me or my team, a playbook step waiting for
   * my approval) with email and push on, for every member who joined before
   * they existed, so Notification Settings shows them as they behave.
   * Idempotent, no ordering requirement.
   */
  new AddSecurityCaseNotificationSettingsForUsers(),
  /*
   * The two security case notification settings that came with response
   * targets and case tasks (a case I am on about to miss, or missing, a
   * response target; a task on a case assigned to me), with email and push
   * on, for every member who joined before they existed. Idempotent, after
   * the three above only because it was added after them.
   */
  new AddSecurityCaseTargetAndTaskNotificationSettingsForUsers(),
  /*
   * Security events gained the process an event is about and its parent
   * (SecurityEvent.processName, processPath, processCommandLine,
   * parentProcessName, parentProcessPath, parentProcessCommandLine), which
   * Sigma's Image, CommandLine, ParentImage and ParentCommandLine read.
   * Metadata-only and idempotent; rows written before it read ''. No
   * ordering requirement, so it sits above the runbook moves, which keep
   * their places before the last slot AddAuditLogMcpClientColumns asserts
   * for itself.
   */
  new AddProcessColumnsToSecurityEvent(),
  /*
   * Cloud costs keep their tags (CloudCostV1.tags): a Google Cloud billing
   * export's labels, else the tags of the resource a cost is billed to, so
   * Cloud > Costs breaks the spend down by a tag. Metadata-only and
   * idempotent; rows written before it read no tags. No ordering
   * requirement, so it sits above the runbook moves, which keep their
   * places before the last slot AddAuditLogMcpClientColumns asserts for
   * itself.
   */
  new AddTagsColumnToCloudCost(),
  /*
   * Cloud costs keep their amortized and net figures
   * (CloudCostV1.amortizedCost, netCost; #11007), so Cloud > Costs shows
   * the spend billed, amortized or net. Metadata-only and idempotent; rows
   * written before read their billed figure in both (DEFAULT cost). No
   * ordering requirement, so it sits above the runbook moves, which keep
   * their places before the last slot AddAuditLogMcpClientColumns asserts
   * for itself.
   */
  new AddAmortizedAndNetCostColumnsToCloudCost(),
  /*
   * Postmortem statuses (Incidents > Postmortems): every project from before
   * them gets the four a new project starts with, then every incident the
   * status its postmortem is in - Completed when published on a status page,
   * Draft when it has a note, Not Started otherwise. After the schema
   * migration AddIncidentPostmortemStatus, which adds the table and the
   * column (data migrations run after every schema migration).
   * Postgres-only and idempotent; no ordering requirement among data
   * migrations, so it sits above the runbook moves, which keep their places
   * right before the last slot AddAuditLogMcpClientColumns asserts for
   * itself.
   */
  new AddDefaultPostmortemStatusesToExistingProjects(),
  /*
   * Labels are read in natural order by name - numbered labels first, by
   * their numbers, then the others alphabetically (OneUptime issue #5183) -
   * by a sort key every create and rename writes (Label.nameSortKey, schema
   * migration AddLabelNameSortKey). This writes the key of every label made
   * before. Postgres-only and idempotent; a label it cannot write is logged,
   * never failing the run. No ordering requirement, so it sits above the
   * runbook moves, which keep their places right before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new BackfillLabelNameSortKeys(),
  /*
   * Synthetic monitors and templates stored with a step that lists no
   * browser or no screen size ran nothing and never failed: each such step
   * is given what the form gives a new one, Chromium at Desktop, and runs
   * from its next check. Only empty lists are filled; idempotent, and a row
   * is written only while it holds what was read. The server refuses such
   * steps on every write now (SyntheticMonitorStepsUtil). Above the runbook
   * moves, which keep their places right before the last slot.
   */
  new FillSyntheticMonitorBrowsersAndScreenSizes(),
  /*
   * "Incident SLA breached" gets a notification setting of its own: every
   * existing member gets it, on email and the channels they have on for
   * "Incident created", which SLA breaches were sent through before.
   * Idempotent; no ordering requirement of its own, so above the runbook
   * moves, which keep their places right before the last slot.
   */
  new AddIncidentSlaBreachedNotificationSettingsForUsers(),
  /*
   * The attachment links of feed entries written before the download routes
   * took the project id are 404s: each gets its entry's project id (an
   * episode's private note, which has no route, the file's name). Only the
   * entries that mention "/attachment/" are read; idempotent; no ordering
   * requirement of its own, so above the runbook moves.
   */
  new RewriteFeedAttachmentLinks(),
  /*
   * Security events gain the request they happened in - the trace, span and
   * session ids of the log line they were read from - and how far that
   * request got, as its trace shows (SecurityEvent.traceId, spanId,
   * sessionId, requestOutcome). Additive and idempotent; rows written before
   * it read as "not part of a request OneUptime followed". No ordering
   * requirement of its own, so above the runbook moves, which keep their
   * places right before the last slot.
   */
  new AddRequestColumnsToSecurityEvent(),
  /*
   * Spans gained isEntrySpan - a root span, or a SERVER or CONSUMER span -
   * which the traces explorer lists by default (SpanItemV3.isEntrySpan). Its
   * DEFAULT expression reads the rows stored before it from their own
   * isRootSpan and kind, so nothing is backfilled. Boot schema-sync adds it;
   * this checks the local table and the Distributed wrapper both have it
   * with that DEFAULT. Metadata-only and idempotent; no ordering
   * requirement, so above the runbook moves.
   */
  new AddIsEntrySpanToSpanTable(),
  /*
   * Scheduled hunts tell the people they name when they find security
   * events: every existing member gets the setting, email and push on, so
   * Notification Settings shows it as it is. Idempotent; it sits above the
   * runbook moves, which keep their places before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new AddSecurityHuntNotificationSettingsForUsers(),
  /*
   * The exceptions list counts each exception's affected users: adds the
   * column that names the user an occurrence happened to
   * (ExceptionInstance.userId, String DEFAULT ''). Metadata-only and
   * idempotent; occurrences stored before it read as naming no user. No
   * ordering requirement, so it sits above the runbook moves, which keep
   * their places before the last slot AddAuditLogMcpClientColumns asserts
   * for itself.
   */
  new AddUserIdToExceptionInstance(),
  /*
   * Binds every infrastructure monitor's step to its resource's id and stores
   * its value as the resource has it (InfrastructureResourceBinding), so a
   * rename of a cluster, vCenter or host keeps its monitors. Reads the
   * resource tables; idempotent. No ordering requirement, so it sits above
   * the three runbook migrations below, which keep their places right before
   * the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new BindInfrastructureMonitorSteps(),
  /*
   * The loss and latency Meraki measures on an appliance's uplinks: adds the
   * two columns that hold them (NetworkTrafficUsageV1.lossPercent, latencyMs).
   * Metadata-only and idempotent; rows written before it read as "nothing
   * measured". No ordering requirement, so it sits above the runbook moves,
   * which keep their places right before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new AddNetworkTrafficUsageUplinkHealthColumns(),
  /*
   * Whom OneUptime asked to approve each step of a public note is recorded
   * since #6353 (PublicNoteApprovalRequest): the notes already waiting take
   * the people their step asks now as asked, without asking anybody, so the
   * first change of their approvers asks only those who are new. After
   * AddPublicNoteApprovalRequest1809063230000; Postgres-only and
   * idempotent, with no order of its own, so it sits above the runbook
   * moves, which keep the places right before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new RecordApproversAskedAboutWaitingPublicNotes(),
  /*
   * Metrics monitors on a Service Bus or Event Hubs namespace that read its
   * metrics with the average a minute at a time read the average queue
   * since Azure reports them once per queue (#6415): each moves to the Sum
   * its namespace's Metrics tab reads (CloudResourceMetricAggregation), so
   * it reads the namespace's number again, and says so in its feed.
   * Postgres-only and idempotent, with no order of its own, so it sits
   * above the runbook moves, which keep their places right before the last
   * slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new RestoreNamespaceMetricMonitorTotals(),
  /*
   * Frustration signals a RUM application defines itself (issue #6443):
   * adds customSignalCount, customSignalFrustrationCount and
   * customSignalNames to the session and chunk tables. Metadata-only and
   * idempotent; sessions recorded before it read as "no signals of the
   * application's own". After AddSessionReplayEngagementColumns, with no
   * other order of its own, so it sits above the runbook moves, which keep
   * their places right before the last slot AddAuditLogMcpClientColumns
   * asserts for itself.
   */
  new AddSessionReplayCustomSignalColumns(),
  /*
   * An Incoming Request monitor's latest request is kept twice since #6402:
   * as it came, for the heartbeat job alone
   * (Monitor.incomingMonitorRequestAsReceived), and as people read it, cut
   * as the monitor's logs are, by its Keep request content switch. Each
   * request kept once, as it came, is split so. After the schema migration
   * AddIncomingMonitorRequestAsReceived; Postgres-only and idempotent, with
   * no other order of its own, so it sits above the runbook moves, which
   * keep their places right before the last slot AddAuditLogMcpClientColumns
   * asserts for itself.
   */
  new RedactLatestIncomingRequests(),
  /*
   * A status page resource shows a monitor or a monitor group, never both
   * (issue #6540: the Edit resource form wrote a monitor onto a monitor
   * group's row and left the group). Every row that names both keeps the
   * monitor it is shown as, and its monitor group is cleared. Postgres-only,
   * one statement and idempotent, with no order of its own, so it sits above
   * the runbook moves, which keep their places right before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new ClearMonitorGroupOnMonitorStatusPageResources(),
  /*
   * Activation milestones (ProjectMilestone, issue #6830): every project
   * that existed before they were kept gets the ones its data shows - its
   * first monitor, check result, on-call page delivered, second member and
   * the rest - marked wasBackfilled, with no analytics event. After the
   * schema migration AddProjectMilestones; idempotent; no other ordering
   * requirement, so it sits above the runbook migrations that keep their
   * places before the last slot AddAuditLogMcpClientColumns asserts for
   * itself.
   */
  new BackfillProjectMilestones(),
  /*
   * Turning a monitor's monitoring off or back on starts a status event that
   * says so (MonitorStatusTimeline.isMonitoringOff, issue #6480), and uptime,
   * status pages and SLOs leave out the time it is off. Every monitor whose
   * monitoring was off before that gets one now, with the status it holds,
   * so its frozen status stops counting from here; the time before stays as
   * it was counted. After the schema migration
   * AddMonitorStatusTimelineIsMonitoringOff; idempotent; no other ordering
   * requirement, so it sits above the runbook migrations that keep their
   * places before the last slot AddAuditLogMcpClientColumns asserts for
   * itself.
   */
  new RecordMonitoringOffOnStatusTimelines(),
  /*
   * On-call notifications left at Sending from before the check for
   * notifications that never got a result existed (issue #7085), longer ago
   * than the day that check reads: settled once as not sent, with the
   * check's own words, without hooks - their pages are long over - and over
   * Sending only. After the schema migration
   * AddUserOnCallLogTimelineSendingIndex, whose partial index serves its
   * read; idempotent; no other ordering requirement, so it sits above the
   * runbook migrations that keep their places before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new SettleOnCallNotificationsStuckBeforeUpgrade(),
  /*
   * A network device takes no status from a monitor that is not checked -
   * its monitoring turned off, or archived (issue #6965). The devices of
   * monitors turned off or archived before that kept the status their
   * monitor was left at; this stamps them again, which takes it off their
   * sites' roll-ups and resolves those sites' alerts. After
   * BackfillMonitorBackedDeviceReachability, whose stamps it corrects;
   * idempotent; it reads network devices and their monitors' switches and
   * writes only the devices and their sites, no runbook, so it sits above
   * the runbook migrations that keep their places before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new RestampDevicesOfMonitorsNotChecked(),
  /*
   * The server's credentials (GlobalConfig: SMTP, Twilio, the call and SMS
   * gateway, Meta WhatsApp, Telegram, SendGrid, the Enterprise license) that
   * were stored before their columns were encrypted (#7739): left as
   * written at the upgrade, so a server of the release before reads them
   * (#9266), and encrypted in place a day later by the
   * CredentialsAtRest:EncryptInPlace job, which waits from when this ran.
   * After the schema migration GlobalConfigCredentialsEncryptedColumns,
   * which makes room for the ciphertext; idempotent; it writes nothing, so
   * it sits above the runbook migrations that keep their places before the
   * last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new EncryptGlobalConfigCredentials(),
  /*
   * Hashes the server's master API key (GlobalConfig.masterApiKey, Admin
   * Dashboard > Settings > API Key) that was stored as it was written,
   * before the key was stored hashed (#7901), so every script that uses it
   * keeps working. After the schema migration MasterApiKeyHashedColumn,
   * which makes the column a varchar and keeps the key; idempotent; it
   * writes only the server's settings row, so it sits above the runbook
   * migrations that keep their places before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new HashMasterApiKey(),
  /*
   * Hashes the project API keys (ApiKey.apiKey, Project Settings > Advanced
   * > API Keys) that were stored as they were written, before keys were
   * stored hashed (#8902), with each key's hint, so every script and
   * integration that uses one keeps working. After the schema migration
   * ApiKeyHashedColumn, which makes the column a varchar and keeps the keys;
   * paged, idempotent and safe twice at once; it writes only the ApiKey
   * table, so it sits above the runbook migrations that keep their places
   * before the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new HashProjectApiKeys(),
  /*
   * NetworkEndpoint.coarseLastSeenAt (#8092): lastSeenAt copied in for the
   * live endpoints that were seen, so the age-out of discovered devices,
   * which now finds its candidates by that column, finds the ones no walk
   * sees any more. After the schema migration
   * AddNetworkEndpointCoarseLastSeenAt; Postgres only, paged, and
   * idempotent; no ordering requirement among these, so it sits above the
   * runbook moves, which keep their places before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new BackfillNetworkEndpointCoarseLastSeenAt(),
  /*
   * A runbook step's approval moved to the step it guards ("Require approval
   * before running this step"): every stored runbook's approval after step
   * N becomes an approval before step N+1, and one after the last step a
   * Manual step at the end, so each runs exactly as it did. Runs already
   * started keep their own copy of the steps. Postgres-only and idempotent;
   * no ordering requirement, so it sits above
   * MoveRunbookSecretsAndCredentialsToVariables, which keeps its place right
   * before the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new MoveRunbookApprovalsBeforeTheirSteps(),
  /*
   * Runbook variables took the place of runbook secrets and of the
   * credentials runbook steps used: every secret becomes a secret global
   * variable of the same name, every credential a step names the secret
   * variables its key, password or kubeconfig went into, and every SSH and
   * Kubernetes step is rewritten to a script that uses them, doing what it
   * did. The legacy secrets table stays. After AddRunbookVariable1804265000000
   * and before RemoveRunbookCredentials, which deletes the credentials this
   * reads; idempotent.
   */
  new MoveRunbookSecretsAndCredentialsToVariables(),
  /*
   * Runbook credentials (Runbooks > Runners > AI Access) are removed: the
   * runbook steps that still name one move to variables as above (secrets
   * left alone - they all moved already), the moved Kubernetes steps drop
   * the credential and action they kept for an older Runner, the Kubernetes
   * clusters bound to a Runner outside them are cleared, and every
   * credential is deleted. After MoveRunbookSecretsAndCredentialsToVariables
   * (it reads the credentials this deletes) and the schema migration
   * RemoveRunbookCredentials; idempotent; it sits before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new RemoveRunbookCredentials(),
  /*
   * Product analytics pages a client sent unscrubbed (#8197): deletes the
   * page views named by a page with an email, a uuid, an id or a token in
   * it (the name is in the sort key) and redacts those segments in every
   * other event's page, as the ingest now scrubs what it stores. ClickHouse
   * mutations queued in the background, on the local table ON CLUSTER;
   * idempotent; it sits before the last slot AddAuditLogMcpClientColumns
   * asserts for itself.
   */
  new RedactPersonalDataInProductAnalyticsPages(),
  /*
   * The Product Analytics overview files a hash-routed app's session under
   * its route, not "/" (#8194): RumProductAnalyticsSessionV1_mv's query is
   * replaced in place (ALTER TABLE ... MODIFY QUERY, ON CLUSTER) with the
   * model's, whose entry page reads the route. Atomic, so no session header
   * goes by unfiled; idempotent; it sits before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new ReadHashRoutesInProductAnalyticsEntryPages(),
  /*
   * What product analytics stored before the scrubber caught it (#8385,
   * #8386): page views named by a page with a JSON Web Token, an address
   * escaped twice or an email beyond ASCII are deleted, those segments are
   * redacted in every other event's page and in the sessions' pages, and
   * address-valued properties, user properties and metric() attributes are
   * scrubbed as the ingest scrubs them now. ClickHouse mutations queued in
   * the background, on the local tables ON CLUSTER; idempotent; after
   * RedactPersonalDataInProductAnalyticsPages, whose ASCII rule it extends,
   * and before the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new ScrubProductAnalyticsAddresses(),
  /*
   * Session Replay's headers and chunks keep a JSON Web Token, an address
   * escaped twice or a token in standard base64 recorded before #8385 and
   * #8489 (#8490): those segments are redacted in a session's entry and exit
   * URLs and routes and a chunk's url and routes, the rest of each address
   * as written; the product analytics scrub is queued again for the base64
   * rule. ClickHouse mutations queued in the background, on the local tables
   * ON CLUSTER; idempotent; after ScrubProductAnalyticsAddresses and before
   * the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new ScrubSessionReplayAddresses(),
  /*
   * Turning a monitor's monitoring off resolves the incidents and alerts its
   * own criteria opened with Auto resolve on (issue #6400), but only from on
   * to off: a monitor turned off before that kept them open (issue #6479).
   * They are resolved now, for each monitor not archived whose monitoring is
   * off, except what a person has worked on (moved its state, written a note
   * on it), which stays open for them; each says on its timeline that it was
   * resolved when OneUptime was upgraded. Postgres only, paged and
   * idempotent; after RecordMonitoringOffOnStatusTimelines, so the status a
   * resolve gives a monitor back is held as time with monitoring off, and
   * before the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new ResolveWhatMonitorsTurnedOffWouldHaveResolved(),
  /*
   * The private keys of the certificates customers uploaded for their status
   * page, dashboard and form domains, stored as plaintext before the column
   * was kept encrypted at rest and write-only: left as written at the
   * upgrade, so the ingress of the release before serves them (#9266), and
   * encrypted in place a day later by the CredentialsAtRest:EncryptInPlace
   * job, which waits from when this ran. Idempotent; a key not encrypted yet
   * still reads as itself meanwhile. Before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new EncryptUploadedCertificateKeys(),
  /*
   * The private keys of the free certificates ordered from Let's Encrypt
   * (AcmeCertificate.certificateKey), stored as plaintext before they were
   * kept encrypted at rest: left as written at the upgrade, so the ingress
   * of the release before serves them (#9266), and encrypted in place a day
   * later by the CredentialsAtRest:EncryptInPlace job, which waits from when
   * this ran. Paged and idempotent; nginx serves a key not encrypted yet as
   * itself meanwhile. The keys the Greenlock store kept are not encrypted: a
   * schema migration drops its tables first
   * (DropGreenlockTables1809182470000). Before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new EncryptLetsEncryptKeys(),
  /*
   * A monitor nothing has checked yet reads Operational, the status every
   * monitor is created in (issue #8899): Monitor.firstMeasuredAt now says
   * whether anything has measured it, and the lists and status pages say it
   * is waiting for its first check instead. Each monitor checked stamps it
   * on its next result; this stamps, with its creation time, every monitor
   * that left a trace of being measured before the column existed - a
   * probe result, a heartbeat, an email, a server report, a queued
   * evaluation, a status change - and every manual monitor. Postgres only,
   * paged by id and idempotent; before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new BackfillMonitorFirstMeasuredAt(),
  /*
   * A monitor's uptime bars and percentages leave out the time before its
   * first check (issue #8960). A monitor measured before the column existed
   * is given its creation where a result that came back during the upgrade
   * stamped it with the upgrade's time, and a Probe Status or Network
   * Device monitor - measured by OneUptime itself, with no trace the
   * backfill reads - where it was measured; the uptime statements leave
   * nothing out until this row is there. Postgres only, paged by id and
   * idempotent; right after BackfillMonitorFirstMeasuredAt, whose finishing
   * time it reads, and before the last slot AddAuditLogMcpClientColumns
   * asserts for itself.
   */
  new BackfillMonitorFirstMeasuredAtForUptimeHistory(),
  /*
   * A project's credentials stored as written before their columns were
   * kept encrypted at rest (#8989): its SMTP configs' passwords and OAuth
   * client secrets, its Slack, Microsoft Teams and Mattermost bot tokens
   * and its members' chat sign-in tokens, its code repositories' webhook
   * secrets and its members' webhook signing secrets - left as written at
   * the upgrade, so a server of the release before sends with them (#9266),
   * and encrypted in place a day later by the
   * CredentialsAtRest:EncryptInPlace job, which waits from when this ran.
   * Paged and idempotent; a value not encrypted yet still reads as itself
   * meanwhile. After RepairHashedStringEnvelopeSecrets, which unwraps the
   * signing secrets a broken write wrapped, and before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new EncryptProjectCredentials(),
  /*
   * A rule whose list holds only soft-deleted records reads it as empty and
   * matches every record (#9066): switched off and noted, as a delete now
   * does. A rule emptied by a delete before this release left no trace and
   * is not changed. Postgres only and idempotent; before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new SwitchOffRulesLimitedOnlyToDeletedRecords(),
  /*
   * The webhook addresses a project stored as written before their columns
   * were kept encrypted at rest (#9013): its status pages' Slack, Microsoft
   * Teams and webhook subscribers', its members' webhook notification
   * methods', its OpenStack project notices' (and the copy each keeps of
   * the address its preview was of), and the installation's custom
   * channels' addresses and signing secrets - left as written at the
   * upgrade, so a server of the release before posts to them (#9266), and
   * encrypted in place a day later by the CredentialsAtRest:EncryptInPlace
   * job, which waits from when this ran. Paged and idempotent; an address
   * not encrypted yet still reads as itself meanwhile. Before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new EncryptWebhookAddresses(),
  /*
   * Network devices' and discovery scans' SNMP credentials stored as written
   * before their columns were kept encrypted at rest (#9014): every
   * community string and v3 key, the flattened columns and those inside a
   * device's legacy snmpV3Auth object and each entry of a scan's snmpConfigs
   * list, all together - left as written at the upgrade, so a server of the
   * release before polls with them (#9266), and encrypted in place a day
   * later by the CredentialsAtRest:EncryptInPlace job, which waits from when
   * this ran, the lists keeping their shape. Paged and idempotent; a
   * credential not encrypted yet still reads as itself, so polls and sweeps
   * go on meanwhile. Before the last slot AddAuditLogMcpClientColumns
   * asserts for itself.
   */
  new EncryptSnmpCredentials(),
  /*
   * A network device whose v3 credentials were only in its deprecated
   * snmpV3Auth object was pinged, never walked (#9268): each such object
   * moves into the device's snmpV3* columns, as stored, and every object is
   * cleared, so the device's Settings show its credentials and Ping only
   * clears them. A key left as written stays so for a server of the release
   * before, and is encrypted with the other SNMP credentials a day later.
   * After EncryptSnmpCredentials, whose wait it shares; Postgres only, paged
   * and idempotent; before the last slot AddAuditLogMcpClientColumns asserts
   * for itself.
   */
  new MoveLegacySnmpV3AuthToColumns(),
  /*
   * The notification logs keep a webhook by its scheme and host alone now
   * (#9013): the webhook log's addresses kept before are masked the same
   * way ("https://hooks.slack.com/•••"), and so is an address its error
   * quotes, and a page's "Sending webhook to <address>." line left on the
   * on-call log reads "Sending webhook.". At the upgrade: a server of the
   * release before only shows these logs. A day later the
   * CredentialsAtRest:EncryptInPlace job masks what such a server logged
   * meanwhile (#9266). Paged and idempotent. Before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new MaskWebhookAddressesInLogs(),
  /*
   * The keys presented to OneUptime are kept encrypted now, or hashed
   * (#9012): this writes the lookup hash of each ingestion, monitor and
   * workflow key stored as written, beside it, and changes no key, so a
   * server of the release before keeps checking every key while the upgrade
   * rolls out. A day after it ran, the PresentedKeys:ProtectAtRest job
   * encrypts or hashes the keys stored as written, in place. Postgres only,
   * paged and idempotent; before the last slot AddAuditLogMcpClientColumns
   * asserts for itself.
   */
  new HashPresentedKeysForLookup(),
  /*
   * The Microsoft Teams chat ids kept cut to 100 characters (#9284) are put
   * back whole, from the chats each project's connection lists: the place
   * of a page asked for in a personal chat, so the updates of an alert paged
   * from one before the upgrade reach it, and the Notification Logs' channel
   * ids, so they are found again. Runs after the schema migration that
   * widened the columns (WidenWorkspaceMessageIdColumns1809182970000), as
   * every data migration runs after the schema ones. Postgres only and
   * idempotent; before the last slot AddAuditLogMcpClientColumns asserts for
   * itself.
   */
  new RestoreCutMicrosoftTeamsChatIds(),
  /*
   * The maker each network device is listed under (#9363): the one its
   * Vendor / Model column, its page and its Inventory item show, worked out
   * for every device and kept in NetworkDevice.manufacturer, which the
   * Devices, Archived and site lists filter and sort by. Runs after the
   * schema migration that adds the column (AddNetworkDeviceManufacturer1809182980000),
   * as every data migration runs after the schema ones; devices written
   * meanwhile already have theirs. Postgres only, paged and idempotent;
   * before the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new BackfillNetworkDeviceManufacturer(),
  /*
   * The members who acknowledged a test page before the Welcome checklist
   * noted it (#7042): an invited member's first steps on Home end when a
   * test page has reached them (#6807), and a member who acknowledged one
   * before that note was kept - or whose note a write lost before #7043 -
   * still saw the test page as a step to do. Read from each test page's
   * own acknowledgement (UserOnCallLog, OnCallDutyPolicyExecutionLog).
   * Postgres only, batched and idempotent; no other ordering requirement,
   * before the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new NoteTestPagesAcknowledgedBeforeFirstSteps(),
  /*
   * The first-data marks of telemetry sent before the marks were kept
   * (#9454): each project whose logs, traces, metrics, exceptions or
   * profiles ClickHouse holds gets the mark of that kind, at its earliest
   * row, so its Logs page does not explain itself over its own logs and the
   * products menu does not call Logs "Not set up". After
   * BackfillProjectMilestones, whose metered usage missed them; a batch of
   * projects at a time, every statement and the whole run bounded, a table
   * the install never had skipped, a failed read logged and never thrown.
   * Idempotent; before the last slot AddAuditLogMcpClientColumns asserts for
   * itself.
   */
  new BackfillTelemetryMilestonesFromClickhouse(),
  /*
   * When each table and pipeline is late without a change or a run, and how
   * each check stands now (#6550, #6552, #6554), for the rows that were there
   * before AddDataObservabilityAttentionColumnsAndPipelineOwners1809184550000
   * added the columns: Tables' Late filter, Checks' order and the menu's
   * count read them. Postgres only, a page at a time by id, and idempotent;
   * before the last slot AddAuditLogMcpClientColumns asserts for itself.
   */
  new BackfillDataObservabilityAttentionColumns(),
  /*
   * A web app's own version in Product Analytics (#6625): the browser
   * recorder's appVersion option reaches RumSessionV1.appVersion, and
   * RumProductAnalyticsSessionV1_mv's query is replaced in place (ALTER
   * TABLE ... MODIFY QUERY, ON CLUSTER) with the model's, which reads it
   * before a mobile app's browser version. Atomic, so no session header
   * goes by unfiled; idempotent; after ReadHashRoutesInProductAnalyticsEntryPages,
   * which set the query before it, and before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new ReadWebAppVersionsInProductAnalyticsSessions(),
  /*
   * Each RUM application chooses how long product analytics keeps it
   * (#6626): the three product analytics tables keep the longest choice,
   * 25 months, and Rum:EnforceProductAnalyticsRetention deletes each
   * application's older rows. Per table, ON CLUSTER: MODIFY SETTING
   * materialize_ttl_recalculate_only = 1, then MODIFY TTL, whose
   * recalculation of each part's expiry runs in the background and rewrites
   * nothing else. Deletes nothing; idempotent; before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new KeepProductAnalyticsForTheLongestRetention(),
  /*
   * Product Analytics after an upgrade (#6624): copies the sessions
   * RumSessionV1 still keeps into RumProductAnalyticsSessionV1 and
   * RumProductAnalyticsUserV1 with each view's own SELECT, a day partition
   * at a time, newest first, so the Users and Sessions pages count back to
   * the oldest recording kept. Re-filing a session folds into its row;
   * progress is kept in Valkey, so a retried run resumes and a finished one
   * copies nothing. Each day runs under the erasure job's lock, once the
   * deletes of RumSessionV1 have landed, so no erased session is copied.
   * After KeepProductAnalyticsForTheLongestRetention, so what it copies is
   * kept for its application's retention, and before the last slot
   * AddAuditLogMcpClientColumns asserts for itself.
   */
  new BackfillProductAnalyticsFromKeptSessions(),
  /*
   * Ties the Ping, IP, Port, NTP, Website, API and SSL Certificate monitors
   * people made before issue #9545 to the network device they check
   * (Monitor.networkDeviceId, added by AddMonitorNetworkDeviceId1809184900000),
   * when the monitor's probes see one device at the address every step
   * checks (#9677) - the rule a monitor created today is tied by. Postgres
   * only, idempotent, a page of monitors at a time by id; before the last slot
   * AddAuditLogMcpClientColumns asserts for itself, and before
   * BackfillIncidentCallTranscriptSignInAccount, which keeps the slot just
   * before it (the two are independent).
   */
  new LinkMonitorsToTheirNetworkDevices(),
  /*
   * What a workflow's step ran as, and with whose permissions (#9766): adds
   * the five audit-log columns that say it (AuditLogV2.workflowRunAs and
   * the four beside it). Metadata-only and idempotent; rows written before
   * it read NULL. After AddAuditLogWorkflowColumns; before the last slot
   * AddAuditLogMcpClientColumns keeps, and before
   * BackfillIncidentCallTranscriptSignInAccount, which keeps the slot just
   * before it (the two are independent).
   */
  new AddAuditLogWorkflowRunAsColumns(),
  /*
   * Moves the Metrics monitors that read a metric its cloud deprecates -
   * a Pub/Sub topic's send_message_operation_count, a Cosmos DB account's
   * ServerSideLatency - to what replaces it, which the cloud connections
   * read since #9565, as they stop reading the old ones (#9739); a monitor
   * left on one is told in its feed what to read instead. Postgres and the
   * metric store's reads only, idempotent, a page of monitors at a time by
   * id; before BackfillIncidentCallTranscriptSignInAccount, which keeps the
   * slot just before the last one AddAuditLogMcpClientColumns keeps.
   */
  new MoveMonitorsOffRetiredCloudMetrics(),
  /*
   * Moves the dashboard widgets and SLOs that read one of the same two
   * metrics as MoveMonitorsOffRetiredCloudMetrics moves monitors (#9980):
   * a Cosmos DB account's latency by what it reported, Pub/Sub's thresholds
   * 60 times what they were. One it cannot move stays, read for what still
   * reads it, and is moved again every hour (MoveOffRetiredCloudMetrics).
   * Postgres and the metric store's reads only, idempotent, a page at a
   * time by id; after the monitors' move, before
   * BackfillIncidentCallTranscriptSignInAccount, which keeps the slot just
   * before the last one AddAuditLogMcpClientColumns keeps.
   */
  new MoveChartsAndSlosOffRetiredCloudMetrics(),
  /*
   * Records when this server was upgraded to on-call links that carry the
   * page's own token (#10025): it changes no data, and its row says when.
   * A link without a token acknowledges a page sent before that, for a week
   * after it was sent (OnCallAcknowledgeLink). Independent of the moves
   * before it; before BackfillIncidentCallTranscriptSignInAccount, which
   * keeps the slot just before the last one AddAuditLogMcpClientColumns
   * keeps.
   */
  new RequireTokenToAcknowledgeOnCallPages(),
  /*
   * Keeps every Metrics monitor over a device management connection's
   * check-ins reading the Android devices it read when it was made
   * (oneuptime.managed_device.platform = "android"), now that an Esper
   * connection imports its Apple devices too (#9837): an iPad checks in
   * hours apart, and would open an alert within the hour. Postgres only,
   * idempotent, a page of monitors at a time by id; independent of the ones
   * before it, before BackfillIncidentCallTranscriptSignInAccount, which
   * keeps the slot just before the last one AddAuditLogMcpClientColumns
   * keeps.
   */
  new KeepManagedDeviceCheckInMonitorsOnAndroid(),
  /*
   * Copies whose permissions a workflow's step ran with, as an install
   * recorded it under the audit log's first names for it
   * (workflowRunAsGivenBy{UserId,ApiKeyId,Name}), into the columns that say
   * it now (workflowRunAsGiver{UserId,ApiKeyId,Name}): no analytics model
   * names a column "<act> by user" (UserAttributionColumns). A queued
   * ClickHouse mutation that writes only a column that holds nothing, and
   * none on an install that never had the first names; after
   * AddAuditLogWorkflowRunAsColumns, before
   * BackfillIncidentCallTranscriptSignInAccount, which keeps the slot just
   * before the last one AddAuditLogMcpClientColumns keeps.
   */
  new CopyAuditLogWorkflowRunAsGiverColumns(),
  /*
   * Takes Data Security issues out of the AI Logs (#10361): Explain with AI
   * kept its prompt - the issue's store, data types and evidence - and its
   * answer as previews every Project Member and Viewer reads. Every row of
   * that feature gets the words a call that keeps no preview writes now,
   * and a failed one's error the words a call that keeps no error details
   * writes. Postgres only, idempotent; before the two slots kept last.
   */
  new RedactDataSecurityIssueExplanationLogs(),
  /*
   * Builds idx_created_at, the set index of when each security event
   * arrived (SecurityEvent.createdAt), for the parts already on disk:
   * scheduled detection rules judge what arrived since their last run
   * (#10337), and without it a run after the upgrade reads every row of the
   * last day for the few that arrived. Adds the definition if boot did not,
   * then queues the build in the background; idempotent. No ordering
   * requirement of its own; before BackfillIncidentCallTranscriptSignInAccount,
   * which keeps the slot just before the last one AddAuditLogMcpClientColumns
   * keeps.
   */
  new MaterializeSecurityEventCreatedAtIndex(),
  /*
   * Gives each project's copy of a fixed Rule Library rule the library's
   * fix, while the copy is still word for word the rule as it was added
   * (DETECTION_RULE_LIBRARY_UPGRADES): Burst of access-denied API calls
   * leaves OneUptime's own reads of a connected AWS account out (#10427),
   * and A sensitive bucket was made public reads CloudTrail's name for a
   * public access block taken off. A rule anyone edited is left as it is.
   * Postgres only, idempotent; no ordering requirement of its own; before
   * the two slots kept last.
   */
  new UpgradeLibraryRuleCopies(),
  /*
   * Takes out of the security events the audit log's scan stored before
   * #10663, and of the detections, cases, alerts, incidents, feed items and
   * evidence made of them, the names of records their readers may not read
   * (an API key's, a custom role's, a team's): Postgres first, then one
   * asynchronous ClickHouse mutation, bounded to the partitions since the
   * scan shipped. Idempotent; no ordering requirement of its own; before
   * the two slots kept last.
   */
  new WithholdAuditRecordNamesInSecurityEvents(),
  /*
   * OneUptime AI working security cases end to end (#10352): every existing
   * member gets the setting for OneUptime AI handing a case to people, with
   * email and push on, as the other security case notices have. Postgres
   * only, idempotent; before the two slots kept last.
   */
  new AddSecurityCaseAiHandOffNotificationSettingsForUsers(),
  /*
   * Metrics monitors on a Container App's requests that read them with the
   * average a minute at a time read the average status code category since
   * the Azure connection reads Requests split by statusCodeCategory
   * (#10837): each moves to the Sum the app's Metrics tab reads
   * (CloudResourceMetricAggregation), so it reads the app's requests again,
   * and says so in its feed. Postgres only, idempotent; no ordering
   * requirement of its own; before the two slots kept last.
   */
  new RestoreContainerAppRequestMonitorTotals(),
  /*
   * The Rule Library's OpenStack rules that count per address count per
   * principalIp, which names an address a Hash scrub rule hid (#10773):
   * each project's copy still the library's is given that fix. Postgres
   * only, idempotent; before the two slots kept last.
   */
  new UpgradeLibraryRuleCopiesForHashedAddresses(),
  /*
   * Scanning for sensitive files, the Scanners policy's new rule (#10745),
   * for each project whose Scanners policy is in its trial run or on
   * already, as turning it on would have added it - and nothing else of
   * the policy's. Postgres only, idempotent; before the two slots kept
   * last.
   */
  new AddSensitiveFileRuleToScannersPolicies(),
  /*
   * A status page resource shows a monitor or a monitor group, never
   * neither (#6558): the rows the API took that named neither - shown to
   * nobody, reached by no incident or subscriber - are deleted, and the
   * worker's log says how many and on which status pages. Postgres only,
   * one statement, idempotent; no ordering requirement of its own; before
   * the two slots kept last.
   */
  new DeleteStatusPageResourcesThatShowNothing(),
  /*
   * The metric rules Scrub It made for an IP address, an email address or
   * a card number match the data type's pattern type instead of its
   * frozen pattern (#10934): an IP address rule hides IPv6 addresses too,
   * and each what it read encoded or in another script. Postgres only,
   * idempotent; no ordering requirement of its own; before the two slots
   * kept last.
   */
  new MetricScrubRulesMatchTheirPatternType(),
  /*
   * Ends the on-call time logs that on-call policies deleted before #10983
   * left open, which User On-Call Time counted as on call around the clock
   * ever since (#11023): each when the audit log says its policy was
   * deleted, else at the last time an on-call stint started on the policy,
   * else at its own start. Postgres, and a read of the audit log; paged,
   * idempotent; no ordering requirement of its own; before the two slots
   * kept last.
   */
  new EndOnCallTimeLogsOfDeletedPolicies(),
  /*
   * Works out every monitor an incident declared by hand paused, as its
   * open incidents now say (MonitorIncidentPause, #11141): resumes the ones
   * a reopened incident left paused for good, and leaves out of uptime,
   * from now, the time of those paused with no status of their own. After
   * the schema migration that adds Incident.pauseMonitoring and
   * Monitor.keepMonitoringDuringIncidents; Postgres; idempotent.
   */
  new WorkOutMonitorsPausedByIncidents(),
  /*
   * Sensitive file served (#10912) for each project that runs every other
   * recommended rule and has no rule of it (#11037), on and opening cases,
   * as Turn on recommended would have added it, marked as added by
   * OneUptime so the Overview says so. After the schema migration that adds
   * DetectionRule.addedByOneUptimeAt; Postgres only, idempotent; before the
   * two slots kept last.
   */
  new AddSensitiveFileServedToRecommendedRules(),
  /*
   * Merges back the duplicates a failed fingerprint lookup made before
   * #11027 whose error never happened again (#11113): an exception made
   * since grouping v2 under the grouping v1 fingerprint of its own stored
   * text, after the exception that text's later fingerprints find, is
   * merged into that one as its next occurrence would merge it
   * (TelemetryExceptionSplitHeal), when every occurrence ClickHouse keeps
   * agrees. Postgres, and a bounded read of ClickHouse per pair; paged,
   * resumable, idempotent; a couple of minutes at most, the
   * TelemetryException:MergeBackExceptionsSplitByFailedLookups job doing
   * the rest. No ordering requirement of its own; before the two slots
   * kept last.
   */
  new MergeBackExceptionsSplitByFailedLookups(),
  /*
   * The metric rules Scrub It made for a phone number or a US Social
   * Security number match the data type's pattern type instead of its
   * frozen pattern (#11112), as MetricScrubRulesMatchTheirPatternType moved
   * the three types before them: each hides what Data Security finds, in
   * every reading, and covers its finding again. Postgres only,
   * idempotent; no ordering requirement of its own; before the two slots
   * kept last.
   */
  new MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType(),
  /*
   * Leaves out of uptime, from now, the time of every monitor a scheduled
   * maintenance event in progress pauses with no status set for it
   * (MonitorIncidentPause, #11301), as an event's start does from the
   * upgrade on; earlier history counts as it did. Postgres; idempotent; no
   * ordering requirement of its own; before the two slots kept last.
   */
  new LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime(),
  /*
   * Says what paused a monitor - an incident declared by hand, scheduled
   * maintenance, or both - on every status event that left its time out of
   * uptime because of a pause (MonitorStatusTimeline.pausedBy, #11433), from
   * the note each was written with, so the day bars and the Status Timeline
   * say "paused" for that time and keep "monitoring off" for monitoring
   * turned off. After the schema migration that adds the column, and after
   * the migration above, whose marks it reads. Postgres, paged by monitor,
   * idempotent; before the two slots kept last.
   */
  new RecordWhatPausedMonitorsOnStatusTimelines(),
  /*
   * The on-call schedule layers stored with no restriction type the engine
   * read - written with restrictionType, the key's natural spelling, or
   * another key - which put nobody on call, are stored with the type they
   * hold, and rotations written as "Weekly" with the interval they name
   * (#11269); each schedule whose paging changes is told the change and has
   * who is on call worked out again. After the schema migration that adds
   * OnCallDutyPolicySchedule.rosterTurnKey, which the refresh writes.
   * Postgres only, paged and idempotent; before the two slots kept last.
   */
  new RepairScheduleLayerRestrictionTypes(),
  /*
   * The weekly windows of on-call schedule layers whose times fall on other
   * days than they name (#11455): a day left out is filled in; a time that
   * falls on its day in no time zone - a Monday dated on a Wednesday - is
   * moved onto its day at the same time of day, and its schedule told; one
   * a time zone could explain is left as it pages, and logged, for the
   * schedule's Layers page to mark. After RepairScheduleLayerRestrictionTypes,
   * which stores every layer's type under restrictionType. Postgres only,
   * paged and idempotent; before the two slots kept last.
   */
  new MoveWeeklyWindowsOntoTheirDays(),
  /*
   * The Hosts an earlier release registered from a Docker or Podman host's,
   * Kubernetes' or an application's telemetry are archived, each saying why
   * in its feed, and the container runtime is cleared off the Hosts kept
   * (#11257). Postgres only, idempotent; no ordering requirement of its
   * own; before the two slots kept last.
   */
  new ArchiveHostsRegisteredFromNonHostTelemetry(),
  /*
   * A dashboard made from an infrastructure template has its template
   * variable name the kind of resource it picks among, as the template now
   * ships it, so "All" reads that kind and not the whole project (#11258).
   * Postgres only, idempotent; no ordering requirement of its own; before
   * the two slots kept last.
   */
  new ScopeTemplateDashboardVariablesToTheirResources(),
  /*
   * The Hosts Dashboard's six charts by host, on a dashboard made before
   * they grouped by resource.host.name, which every host's row carries:
   * each drew every host as one line (#11258). Postgres only, idempotent;
   * no ordering requirement of its own; before the two slots kept last.
   */
  new GroupHostsDashboardChartsByHost(),
  /*
   * The log and trace scrub rules Scrub It made for a postal code or a
   * precise location use the Postal Code and Coordinates pattern types
   * instead of the frozen Custom Regex of the type's shapes, and the metric
   * rules it made match those pattern types (#11502): each hides a ZIP
   * code and a lone coordinate beside their words or under their keys too,
   * and covers its findings. After the code that knows the pattern types;
   * Postgres only, idempotent; no ordering requirement of its own; before
   * the two slots kept last.
   */
  new ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType(),
  /*
   * The alert policy each monitor a person moved off a policy, before this
   * release, was let go from (Monitor.releasedFromNetworkAlertPolicyId,
   * #11541), so the policy gives its device no second monitor once it is
   * pointed at another template. After the schema migration that adds the
   * column; Postgres only, idempotent; before the two slots kept last.
   */
  new RecordPoliciesMonitorsWereLetGoFrom(),
  /*
   * The weekly windows of on-call rules' working hours and of monitor
   * criteria's and monitor templates' active hours whose times fall on
   * other days than they name (#11522), by the rule MoveWeeklyWindowsOnto-
   * TheirDays read layers by: a day left out is filled in; a time on its
   * day in no time zone - a Monday dated on a Wednesday - is moved onto its
   * day at the same time of day, and said on the monitor's feed or the
   * feed of each on-call policy the rule pages; one a time zone could
   * explain is left as it pages, and logged, for the forms to mark.
   * Postgres only, paged and idempotent; no ordering requirement of its
   * own; before the two slots kept last.
   */
  new MoveWorkingAndActiveHoursOntoTheirDays(),
  /*
   * The metric table gains monitorStepId, the step of the monitor whose
   * check wrote a row, filled by its DEFAULT from attributes['monitorStepId']
   * (#11581): a window of one step filters it instead of the map. Boot
   * schema-sync adds it with the model; this makes sure the local table and
   * the Distributed wrapper both have it WITH its DEFAULT. Metadata-only (no
   * part rewritten, no mutation) and idempotent; ClickHouse only; no ordering
   * requirement of its own; before the two slots kept last.
   */
  new AddMonitorStepIdToMetricTable(),
  /*
   * The metric rollups' views - the minute rollup, the per-host, -cluster,
   * -container and -service ones, and the hourly baseline - leave stale
   * markers out of what they roll up, instead of rolling each one up as an
   * observation of 0 (#11647). ALTER TABLE ... MODIFY QUERY on each view,
   * ON CLUSTER, the model's own SELECT: atomic, so no insert goes by with no
   * view. After every migration that recreates one of those views;
   * idempotent; before the two slots kept last.
   */
  new LeaveStaleMarkersOutOfMetricRollups(),
  /*
   * Provider-account LLM cost budgets count provider bills, which name no
   * telemetry service (#6557): clears any stale serviceId left on a budget
   * switched from AI calls to Provider accounts before LlmCostBudgetService
   * cleared it on write. Postgres only, idempotent; before the two slots
   * kept last.
   */
  new ClearServiceOnProviderLlmCostBudgets(),
  /*
   * Switches existing project members still on the untouched old default
   * (email-only SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER with no configured
   * UserOnCallShiftReminder lead times) to the new 24-hour shift reminder
   * default, leaving customized or muted preferences untouched (#11840).
   * After AddShiftReminderNotificationSettingsForUsers; Postgres only,
   * idempotent; before the two slots kept last.
   */
  new SwitchNextOnCallTo24HourShiftReminder(),
  /*
   * Lets the day partitions of spans, exceptions, profiles and their
   * samples, security events, change events, session replay headers and
   * Kubernetes cost allocations expire a retention at a time, instead of
   * all together with their longest-lived row (#12219): MODIFY TTL to the
   * models' rounded TTL, without materializing it, then ttl_only_drop_parts
   * = 0. Metadata-only (no part rewritten when it runs) and idempotent;
   * ClickHouse only, cluster-aware; after RoundTtlToDayOnMixedRetentionTables,
   * whose options it reuses; before the two slots kept last.
   */
  new UnpinDayPartitionsFromLongestRetention(),
  /*
   * The same for the month partitions of the audit log and of the
   * per-service, -host, -Kubernetes-cluster and -container minute rollups
   * of metrics (#12222): a project's or a service's retention expires a day
   * at a time, instead of with the longest-lived row of its month. MODIFY
   * TTL without materializing it, then ttl_only_drop_parts = 0.
   * Metadata-only and idempotent; ClickHouse only, cluster-aware; after
   * UnpinDayPartitionsFromLongestRetention, whose statements it reuses;
   * before the two slots kept last.
   */
  new UnpinMonthPartitionsFromLongestRetention(),
  /*
   * Drops the log and span minute histogram projections that the _v2 ones
   * replaced (#12223): boot added the _v2 ones beside them, so an install
   * created before 4e6e3e60e6a built both on every insert and merge of its
   * two largest tables. Only where the old one is there and its replacement
   * too; returns without waiting for the mutation that takes its files out
   * of each part (hard links, no data rewritten). ClickHouse only,
   * cluster-aware, idempotent; before the two slots kept last.
   */
  new DropReplacedHistogramProjections(),
  /*
   * Rounds the fixed TTL of the network flow table and of the traffic
   * controllers report up to the first midnight after (#12224), so a day of
   * them is dropped whole instead of being rewritten six times while it
   * expires. Metadata only (materialize_ttl_after_modify = 0); ClickHouse
   * only, cluster-aware, idempotent; before the two slots kept last.
   */
  new RoundTtlToDayOnNetworkTrafficTables(),
  /*
   * Builds the indexes of when rows arrived that the security scans read
   * by (#12358) - idx_created_at on the logs and spans tables,
   * idx_ingested_at on network flows - for the parts of the days the scans
   * read, in the background. ClickHouse only, cluster-aware, idempotent;
   * before the two slots kept last.
   */
  new MaterializeSecurityScanArrivalIndexes(),
  /*
   * Lets ClickHouse fill attributeKeys (labelKeys on the Kubernetes cost
   * allocations) from the map it keeps the keys of, when a row leaves it
   * out (#12226): DEFAULT mapKeys(<map>) on the local table and its
   * Distributed wrapper, for every table with such a column, so writers can
   * stop sending every key twice. Metadata only: no part rewritten, the
   * codec, skip index and stored values kept. ClickHouse only,
   * cluster-aware, idempotent; before the two slots kept last.
   */
  new DefaultAttributeKeysToMapKeys(),
  /*
   * Gives each network device role that predates role icons (#12555) the
   * icon its name suggests, or its built-in role's; a role neither names
   * keeps none. After the schema migration that adds the column; held to
   * roles still without an icon, so it never replaces one somebody picked,
   * and idempotent. Before the two slots kept last.
   */
  new AddIconsToNetworkDeviceRoles(),
  /*
   * Builds idx_session_id_v2, the session headers' bloom filter of sessionId
   * at 0.1% (#12537), for the parts an install already has, in the
   * background, and leaves idx_session_id beside it. Boot schema-sync adds
   * the definition first; idempotent. Before the two slots kept last.
   */
  new TightenRumSessionIdBloomFilter(),
  /*
   * Drops proj_trace_by_id from SpanItemV3Local and proj_exception_group
   * from ExceptionItemV3Local (#12231): no read can use either, and every
   * insert, merge and delete built them. Metadata at once; ClickHouse
   * takes their files out of each part in the background, rewriting no
   * data. Idempotent. Before the two slots kept last.
   */
  new DropTraceByIdAndExceptionGroupProjections(),
  /*
   * Lets a lightweight DELETE delete rows from the tables with projections
   * (#12235): lightweight_mutation_projection_mode = 'rebuild' on the log,
   * span, product analytics event and security event tables, ON CLUSTER,
   * where the server has the setting (24.8 has not). Metadata only;
   * idempotent. Before the two slots kept last.
   */
  new LetLightweightDeletesRebuildProjections(),
  /*
   * Gives the columns #12232 measured the codec their model declares now:
   * createdAt on every table, DoubleDelta then ZSTD(1), and the exception,
   * audit log, network flow and Kubernetes cost tables' ids, names,
   * counters and fingerprints, ZSTD(1) (T64 first for a flow's counters).
   * MODIFY COLUMN ... CODEC on each local table, ON CLUSTER: metadata
   * only, no part rewritten; merges write the new codecs. Idempotent.
   * Before the two slots kept last.
   */
  new SetMeasuredCodecsOnTelemetryColumns(),
  /*
   * InventoryItem.coarseLastSeenAt and InventoryItemRelationship.coarseLastSeenAt
   * (#12217): lastSeenAt copied in for the discovered rows that were seen, so
   * the prune of what telemetry stopped reporting, which now finds its
   * candidates by that column, finds the ones telemetry no longer reports.
   * After the schema migration AddInventoryCoarseLastSeenAt; Postgres only,
   * paged, and idempotent. Before the two slots kept last.
   */
  new BackfillInventoryCoarseLastSeenAt(),
  /*
   * Builds idx_attribute_map_keys - the bloom filter over the attribute
   * map's own keys - on the log, span, metric and exception tables for the
   * rows already on disk (#12623, step 1), as a background mutation.
   * The reads move to it in step 2. Idempotent.
   */
  new MaterializeAttributeMapKeysIndex(),
  /*
   * When each uploaded certificate expires (#12972): read once from the
   * certificate of every status page, dashboard and form domain saved
   * before customCertificateExpiresAt was kept, after the schema migration
   * that adds the column. One that cannot be read keeps none, and keeps
   * serving as it did. Idempotent; before the two slots kept last.
   */
  new AddCustomCertificateExpiresAt(),
  /*
   * Names the account whose sign-in read each incident call transcript an
   * earlier release read from Zoom, Google Meet or Microsoft Teams
   * (IncidentVideoCall.transcriptSignInAccountId, #9289), and marks for
   * deletion those read through a sign-in Zoom already removed. After the
   * schema migration that adds the column; idempotent. It keeps the slot
   * just before the last one, which AddAuditLogMcpClientColumns asserts for
   * itself: a migration added after it goes before it.
   */
  new BackfillIncidentCallTranscriptSignInAccount(),
  /*
   * OAuth sign-in for the MCP server: adds the two audit-log columns that
   * say a change was made through a connected MCP client, and which one
   * (AuditLogV2.mcpOAuthGrantId, mcpClientName). Metadata-only and
   * idempotent; rows written before it read as "not through an MCP client".
   */
  new AddAuditLogMcpClientColumns(),
];

export default DataMigrations;

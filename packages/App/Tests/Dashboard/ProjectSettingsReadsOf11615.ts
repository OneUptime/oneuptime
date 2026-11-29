import Permission from "Common/Types/Permission";

/*
 * THE 34 READS OF THE PROJECT'S SETTINGS #11615 FOUND REFUSED.
 *
 * SelectedColumnsEveryReaderReads came listing them as refused to the
 * project's billing roles and Security Admin: Project's table lets those
 * roles in (for the billing record and the hourly limit of automatic
 * blocks), and these settings' read lists do not name them. It weighed
 * each reader without what the server gives every member of a project -
 * Project User, and the rows every project's set starts with
 * (SelectedColumnsScan.getReaderHeldPermissions) - and every one of these
 * settings' lists names Project User. So the server answers each of them
 * to those roles, and none was ever refused: the guard holds that each is
 * still read and refused to nobody, and
 * Common/Tests/Server/API/SelectedColumnsEveryReaderReadsPostgres reads
 * each through the real server as each role.
 *
 * "<file> Project.<column>", the file from the packages folder.
 */
export const READS_11615_FOUND_REFUSED: ReadonlyArray<string> = [
  "App/FeatureSet/Dashboard/src/Components/AISettings/useProjectAiReadiness.ts Project.enableAi",
  "App/FeatureSet/Dashboard/src/Components/AutoRemediation/useTwoApprovalsRule.ts Project.requireTwoApprovalsForRiskierFixes",
  "App/FeatureSet/Dashboard/src/Components/DashboardRecording/DashboardRecording.tsx Project.disableDashboardRecording",
  "App/FeatureSet/Dashboard/src/Components/GuidedSetup/WebsiteDown/WebsiteDownApi.ts Project.doNotAddGlobalProbesByDefaultOnNewMonitors",
  "App/FeatureSet/Dashboard/src/Components/Incident/useDeclareIncidentDefaults.ts Project.notifyStatusPageSubscribersOfNewIncidentsByDefault",
  "App/FeatureSet/Dashboard/src/Components/Incident/useDeclareIncidentDefaults.ts Project.startIncidentsDeclaredByHandAcknowledged",
  "App/FeatureSet/Dashboard/src/Components/IncomingRequestSecret/UseIncomingRequestSecretStatus.ts Project.requireIncomingRequestSecret",
  "App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/DefaultPagingLadderCard.tsx Project.defaultPagingLadder",
  "App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/PagingLadderApi.ts Project.defaultPagingLadder",
  "App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/PagingLadderApi.ts Project.requirePhoneMethodForOnCall",
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/Readiness/ApplyDefaultLadder.tsx Project.defaultPagingLadder",
  "App/FeatureSet/Dashboard/src/Components/Project/RequireSsoForLoginLeftover.tsx Project.manageSignInWithSso",
  "App/FeatureSet/Dashboard/src/Components/Project/RequireSsoForLoginLeftover.tsx Project.requireSsoForLogin",
  "App/FeatureSet/Dashboard/src/Components/Runner/RunnerChoices.ts Project.useGlobalRunners",
  "App/FeatureSet/Dashboard/src/Components/SecurityEvents/EntityRisk/useEntityRiskSettings.ts Project.enableSecurityRiskCases",
  "App/FeatureSet/Dashboard/src/Components/SecurityEvents/EntityRisk/useEntityRiskSettings.ts Project.securityRiskCaseThreshold",
  "App/FeatureSet/Dashboard/src/Components/SecurityEvents/TrustedProxies/SecurityAccessLogsCard.tsx Project.securityAccessLogFormat",
  "App/FeatureSet/Dashboard/src/Components/SecurityEvents/TrustedProxies/SecurityTrustedAutomaticallyCard.tsx Project.securityTrustPrivateAddresses",
  "App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyDefaultLayout.ts Project.defaultNetworkTopologyLayout",
  "App/FeatureSet/Dashboard/src/Components/UserSettings/SetupChecklist/useSetupChecklist.ts Project.disableOnCallNotificationFallback",
  "App/FeatureSet/Dashboard/src/Pages/Global/ActiveAlertEpisodes.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Global/ActiveAlerts.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Global/ActiveIncidentEpisodes.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Global/ActiveIncidents.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Global/MyOnCallPolicies.tsx Project.name",
  "App/FeatureSet/Dashboard/src/Pages/Monitor/Create.tsx Project.doNotAddGlobalProbesByDefaultOnNewMonitors",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Billing.tsx Project.billingMarketplace",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Billing.tsx Project.paymentProviderPlanId",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Billing.tsx Project.paymentProviderSubscriptionSeats",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Billing.tsx Project.trialEndsAt",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Invoices.tsx Project.paymentProviderMeteredSubscriptionStatus",
  "App/FeatureSet/Dashboard/src/Pages/Settings/Invoices.tsx Project.paymentProviderSubscriptionStatus",
  "App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/Context.tsx Project.disableOnCallNotificationFallback",
  "Common/UI/Components/ModelTable/ProjectDefaultColumns.ts Project.defaultTableColumns",
];

// The readers #11615 named: the project's billing roles and Security Admin.
export const ROLES_11615_NAMED: ReadonlyArray<Permission> = [
  Permission.BillingAdmin,
  Permission.BillingMember,
  Permission.BillingViewer,
  Permission.SecurityAdmin,
];

// The project's column a read names.
export const getColumnOfRead: (read: string) => string = (
  read: string,
): string => {
  return read.slice(read.indexOf(" Project.") + " Project.".length);
};

// The columns those reads name, by the file that reads them, each file's once.
export const getReadsOf11615ByFile: () => Map<string, Array<string>> = (): Map<
  string,
  Array<string>
> => {
  const byFile: Map<string, Array<string>> = new Map();

  for (const read of READS_11615_FOUND_REFUSED) {
    const file: string = read.slice(0, read.indexOf(" Project."));
    const columns: Array<string> = byFile.get(file) || [];

    columns.push(getColumnOfRead(read));
    byFile.set(file, columns);
  }

  return byFile;
};

import Monitor from "Common/Models/DatabaseModels/Monitor";
import Dictionary from "Common/Types/Dictionary";
import MonitorType from "Common/Types/Monitor/MonitorType";
import FleetAlertPolicyBuilder from "Common/Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import { loadBaselineRecommendations } from "Common/Types/Monitor/Recommendation/FleetBaselineRecommendationsLoader";
import { MonitorRecommendationCreatePlanItem } from "Common/Types/Monitor/Recommendation/MonitorRecommendationCreateUtil";
import MonitorRecommendationSeverityMapper from "Common/Types/Monitor/Recommendation/MonitorRecommendationSeverityMapper";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationNotificationMode,
  MonitorRecommendationNotificationSettings,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "Common/Types/ObjectID";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import MonitorRecommendationCoverageApi from "./MonitorRecommendationCoverageApi";
import MonitorRecommendationCreateRunner, {
  MonitorRecommendationCreateOutcome,
  MonitorRecommendationCreateProgress,
} from "./MonitorRecommendationCreateRunner";
import {
  MonitorRecommendationProjectSetup,
  loadMonitorRecommendationProjectSetup,
} from "./MonitorRecommendationProjectSetup";
import { notifyRecommendationsChanged } from "./RecommendationsChanged";
import {
  MONITOR_CONSENT_ERROR,
  isMonitorBatchConsentRequired,
} from "../Billing/PayAsYouGo";

/*
 * Pure and orchestration helpers backing 1-click fleet-scoped baseline alerts
 * inside Connect modals and on product list pages (#11672).
 */

/*
 * Registers the fleet labels and plural nouns defined in Common's
 * FleetAlertPolicyBuilder so i18n:extract includes them in every locale file.
 */
export const FLEET_SCOPE_TRANSLATION_KEYS: ReadonlyArray<string> = [
  translationKey("All Hosts"),
  translationKey("All Kubernetes Clusters"),
  translationKey("All Docker Hosts"),
  translationKey("All Podman Hosts"),
  translationKey("All Docker Swarm Clusters"),
  translationKey("All Proxmox Clusters"),
  translationKey("All VMware vCenters"),
  translationKey("All XCP-ng Pools"),
  translationKey("All OpenStack Clouds"),
  translationKey("All Ceph Clusters"),
  translationKey("All Storage Arrays"),
  translationKey("All IoT Fleets"),
  translationKey("All Databases"),
  translationKey("All Cloud Resources"),
  translationKey("All Resources"),
  translationKey("hosts"),
  translationKey("Kubernetes clusters"),
  translationKey("Docker hosts"),
  translationKey("Podman hosts"),
  translationKey("Docker Swarm clusters"),
  translationKey("Proxmox clusters"),
  translationKey("VMware vCenters"),
  translationKey("XCP-ng pools"),
  translationKey("OpenStack clouds"),
  translationKey("Ceph clusters"),
  translationKey("storage arrays"),
  translationKey("IoT fleets"),
  translationKey("databases"),
  translationKey("cloud resources"),
  translationKey("resources"),
];

export interface FleetBaselineStatus {
  recommendations: Array<MonitorRecommendation>;
  coveredMonitorIds: Map<string, ObjectID>;
  missingRecommendations: Array<MonitorRecommendation>;
  activeCount: number;
  totalCount: number;
  isFullyCovered: boolean;
  setup: MonitorRecommendationProjectSetup | null;
}

export function buildDefaultFleetNotificationSettings(data: {
  setup: MonitorRecommendationProjectSetup;
  onCallPolicyIds?: Array<ObjectID> | undefined;
  notificationMode?: MonitorRecommendationNotificationMode | undefined;
}): MonitorRecommendationNotificationSettings {
  return {
    notificationMode:
      data.notificationMode || MonitorRecommendationNotificationMode.Alert,
    onCallPolicyIds:
      data.onCallPolicyIds && data.onCallPolicyIds.length > 0
        ? data.onCallPolicyIds
        : undefined,
    incidentSeverityIdBySeverity:
      MonitorRecommendationSeverityMapper.getDefaultSeverityMapping(
        data.setup.incidentSeverityOptions,
      ),
    alertSeverityIdBySeverity:
      MonitorRecommendationSeverityMapper.getDefaultSeverityMapping(
        data.setup.alertSeverityOptions,
      ),
  };
}

/*
 * Whether a resource of this type, in this context, has fleet baseline
 * alerts to offer: what the Databases and Cloud resources lists ask of
 * their rows before they draw the banner (FleetBaselineDetection, #12704).
 */
export async function hasFleetBaselines(data: {
  resourceType: MonitorRecommendationResourceType;
  context: MonitorRecommendationContext;
}): Promise<boolean> {
  return (
    (
      await loadBaselineRecommendations({
        resourceType: data.resourceType,
        context: data.context,
      })
    ).length > 0
  );
}

export function computeFleetBaselineStatus(data: {
  recommendations: Array<MonitorRecommendation>;
  coveredMonitorIds: Map<string, ObjectID>;
  setup: MonitorRecommendationProjectSetup | null;
}): FleetBaselineStatus {
  const missingRecommendations: Array<MonitorRecommendation> =
    data.recommendations.filter((rec: MonitorRecommendation): boolean => {
      return !data.coveredMonitorIds.has(rec.recommendationId);
    });

  const totalCount: number = data.recommendations.length;
  const activeCount: number = totalCount - missingRecommendations.length;

  return {
    recommendations: data.recommendations,
    coveredMonitorIds: data.coveredMonitorIds,
    missingRecommendations,
    activeCount,
    totalCount,
    isFullyCovered: totalCount > 0 && missingRecommendations.length === 0,
    setup: data.setup,
  };
}

/*
 * Load project defaults + fleet coverage for a resource type's baseline rules.
 *
 * `allowFallbackWithoutSetup` is true for onboarding modals (which still show
 * the baseline rules even if a project hasn't finished monitor-status setup or
 * a lightweight unit test doesn't mock every table); false for list-page
 * banners (which stay quiet if coverage cannot be verified).
 */
export async function loadFleetBaselineStatus(data: {
  resourceType: MonitorRecommendationResourceType;
  context?: MonitorRecommendationContext | undefined;
  scopeAttributes?: Dictionary<string> | undefined;
  translator: Translator;
  allowFallbackWithoutSetup?: boolean | undefined;
}): Promise<FleetBaselineStatus | null> {
  // This type's baselines, loading its templates alone (#12734).
  const recommendations: Array<MonitorRecommendation> =
    await loadBaselineRecommendations({
      resourceType: data.resourceType,
      context: data.context,
    });

  if (recommendations.length === 0) {
    return null;
  }

  /*
   * Fingerprints for coverage matching do not depend on project status or
   * severity ids (same pattern as ResourcePartAlertCoverage), so list pages
   * and connect modals do not need to load MonitorStatus, IncidentSeverity,
   * AlertSeverity, or OnCallDutyPolicy until the user actually opens the
   * create flow.
   */
  const placeholderId: ObjectID = ObjectID.getZeroObjectID();

  let coveredMonitorIds: Map<string, ObjectID> = new Map<string, ObjectID>();
  try {
    coveredMonitorIds =
      await MonitorRecommendationCoverageApi.getFleetCoveredRecommendationMonitorIds(
        {
          recommendations,
          args: {
            onlineMonitorStatusId: placeholderId,
            offlineMonitorStatusId: placeholderId,
            defaultIncidentSeverityId: placeholderId,
            defaultAlertSeverityId: placeholderId,
          },
          scopeAttributes: data.scopeAttributes,
        },
      );
  } catch {
    if (!data.allowFallbackWithoutSetup) {
      return null;
    }
  }

  return computeFleetBaselineStatus({
    recommendations,
    coveredMonitorIds,
    setup: null,
  });
}

/*
 * Enable only the missing fleet baseline alerts for a resource type in 1 click.
 * Never creates duplicates for rules already covered by an existing fleet
 * monitor.
 */
export async function enableMissingFleetBaselineAlerts(data: {
  resourceType: MonitorRecommendationResourceType;
  context?: MonitorRecommendationContext | undefined;
  scopeAttributes?: Dictionary<string> | undefined;
  onCallPolicyIds?: Array<ObjectID> | undefined;
  notificationSettings?: MonitorRecommendationNotificationSettings | undefined;
  selectedRecommendationIds?: Array<string> | undefined;
  hasAcknowledgedBilling?: boolean | undefined;
  translator: Translator;
  onProgress?:
    | ((progress: MonitorRecommendationCreateProgress) => void)
    | undefined;
}): Promise<MonitorRecommendationCreateProgress> {
  // This type's baselines, loading its templates alone (#12734).
  const recommendations: Array<MonitorRecommendation> =
    await loadBaselineRecommendations({
      resourceType: data.resourceType,
      context: data.context,
    });

  const setup: MonitorRecommendationProjectSetup =
    await loadMonitorRecommendationProjectSetup(data.translator);

  const args: Omit<
    MonitorRecommendationArgs,
    "resourceIdentifier" | "monitorName"
  > = {
    onlineMonitorStatusId: setup.defaults.onlineMonitorStatusId,
    offlineMonitorStatusId: setup.defaults.offlineMonitorStatusId,
    defaultIncidentSeverityId: setup.defaults.defaultIncidentSeverityId,
    defaultAlertSeverityId: setup.defaults.defaultAlertSeverityId,
  };

  let coveredMonitorIds: Map<string, ObjectID> = new Map<string, ObjectID>();
  try {
    coveredMonitorIds =
      await MonitorRecommendationCoverageApi.getFleetCoveredRecommendationMonitorIds(
        {
          recommendations,
          args,
          scopeAttributes: data.scopeAttributes,
        },
      );
  } catch {
    // Proceed with best-effort creation if coverage check failed.
  }

  const targetIds: Array<string> =
    data.selectedRecommendationIds ||
    recommendations.map((rec: MonitorRecommendation): string => {
      return rec.recommendationId;
    });

  const notificationSettings: MonitorRecommendationNotificationSettings =
    data.notificationSettings ||
    buildDefaultFleetNotificationSettings({
      setup,
      onCallPolicyIds: data.onCallPolicyIds,
    });

  const plan: Array<MonitorRecommendationCreatePlanItem> =
    FleetAlertPolicyBuilder.buildFleetCreatePlan({
      recommendations,
      selectedRecommendationIds: targetIds,
      args,
      defaultMonitorStatusId: setup.defaults.defaultMonitorStatusId,
      notificationSettings,
      coveredRecommendationIds: new Set<string>(coveredMonitorIds.keys()),
      scopeAttributes: data.scopeAttributes,
    });

  if (plan.length === 0) {
    return {
      items: [],
      totalCount: 0,
      createdCount: 0,
      failedCount: 0,
      isComplete: true,
    };
  }

  if (
    !data.hasAcknowledgedBilling &&
    isMonitorBatchConsentRequired(
      plan.map((item: MonitorRecommendationCreatePlanItem): MonitorType => {
        return item.monitor.monitorType as MonitorType;
      }),
    )
  ) {
    throw new Error(MONITOR_CONSENT_ERROR);
  }

  const finalProgress: MonitorRecommendationCreateProgress =
    await MonitorRecommendationCreateRunner.run({
      plan,
      onProgress: data.onProgress,
      createMonitor: async (
        item: MonitorRecommendationCreatePlanItem,
      ): Promise<MonitorRecommendationCreateOutcome> => {
        try {
          await ModelAPI.createOrUpdate({
            model: item.monitor,
            modelType: Monitor,
            formType: FormType.Create,
            miscDataProps: item.miscDataProps,
          });

          return { isCreated: true };
        } catch (err) {
          return {
            isCreated: false,
            errorMessage: API.getFriendlyMessage(err),
          };
        }
      },
    });

  if (finalProgress.createdCount > 0) {
    notifyRecommendationsChanged();
  }

  return finalProgress;
}

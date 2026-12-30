import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { MonitorRecommendationSeverityOption } from "Common/Types/Monitor/Recommendation/MonitorRecommendationSeverityMapper";
import ObjectID from "Common/Types/ObjectID";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateOptions,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  ServiceMonitorDefaultMissing,
  ServiceMonitorDefaults,
  pickServiceMonitorDefaults,
} from "Common/Utils/GuidedSetup/ServiceMonitorDefaults";

/*
 * Why a member whose role may not create monitors cannot add the
 * recommended ones: the first sentence of the lock on every Create and Add
 * of a Recommendations page (PermissionGate's sentence option), before the
 * permission that would allow it. PermissionGate's own ("You do not have
 * permission to create this Monitor.") speaks of one monitor, on pages
 * that make them by the batch.
 */
export const CREATE_MONITORS_LOCKED_SENTENCE: string = translationKey(
  "You do not have permission to create monitors.",
);

/*
 * Whether the person may create the recommended monitors: they may create
 * monitors, and read what one is made with - the statuses and severities
 * its criteria name, and the on-call policies it can page. A product's role
 * brings none of these, and Monitor Member not all of them.
 */
export function getCreateMonitorsGate(): PermissionGateResult {
  const options: PermissionGateOptions & { sentence: string } = {
    sentence: CREATE_MONITORS_LOCKED_SENTENCE,
  };
  const gates: Array<PermissionGateResult> = [
    PermissionGate.check(new Monitor(), ModelAction.Create, options),
    /*
     * Which status is the operational one and which the offline one: every
     * member reads what they are called, and not that.
     */
    PermissionGate.checkPermissions(
      new MonitorStatus().getColumnAccessControlForAllColumns()[
        "isOperationalState"
      ]?.read || [],
      options,
    ),
    PermissionGate.check(new IncidentSeverity(), ModelAction.Read, options),
    PermissionGate.check(new AlertSeverity(), ModelAction.Read, options),
    PermissionGate.check(new OnCallDutyPolicy(), ModelAction.Read, options),
  ];

  return (
    gates.find((gate: PermissionGateResult): boolean => {
      return !gate.isAllowed;
    }) || { isAllowed: true }
  );
}

/*
 * What a project must have before a recommended monitor can be created in
 * it, and what the create panel offers - read once per page, by a
 * resource's Recommendations tab (MonitorRecommendations) and a cloud
 * account's (CloudAccountMonitorRecommendations) alike, so both build their
 * monitors on the same statuses and severities.
 *
 *   - the statuses a monitor's criteria set (operational and offline), and
 *     the most severe incident and alert severity, which every template
 *     writes into its criteria;
 *   - the severities the create panel offers, and whether the project has
 *     an on-call policy at all. Its on-call policies and labels are searched
 *     on the server as they are picked (CriteriaRecordPicker, #10646): the
 *     panel offered the project's first 10,000 of each, and one past them
 *     could not be picked.
 *
 * A project without one of the four ids cannot create a monitor at all, so
 * the read fails with what to add and where, rather than a monitor whose
 * criteria name nothing.
 */

// The ids every recommended monitor's step is built with (Common's ServiceMonitorDefaults).
export type MonitorRecommendationProjectDefaults = ServiceMonitorDefaults;

// What a project missing one of them is told: where to add it.
const MISSING_DEFAULT_MESSAGES: Readonly<
  Record<ServiceMonitorDefaultMissing, string>
> = {
  [ServiceMonitorDefaultMissing.OperationalStatus]: translationKey(
    "This project has no operational monitor status. Add one under Monitors → Settings → Monitor Status.",
  ),
  [ServiceMonitorDefaultMissing.OfflineStatus]: translationKey(
    "This project has no offline monitor status. Add one under Monitors → Settings → Monitor Status.",
  ),
  [ServiceMonitorDefaultMissing.IncidentSeverity]: translationKey(
    "This project has no incident severity. Add one under Incidents → Settings → States & Severities.",
  ),
  [ServiceMonitorDefaultMissing.AlertSeverity]: translationKey(
    "This project has no alert severity. Add one under Alerts → Settings → States & Severities.",
  ),
};

export interface MonitorRecommendationProjectSetup {
  defaults: MonitorRecommendationProjectDefaults;
  incidentSeverityOptions: Array<MonitorRecommendationSeverityOption>;
  alertSeverityOptions: Array<MonitorRecommendationSeverityOption>;
  // Whether the project has an on-call policy to page anyone with.
  hasOnCallPolicies: boolean;
}

/*
 * What a Recommendations page works with, for whoever opens it. Somebody
 * who may not create monitors sees which of them are recommended and which
 * are set up already, which hangs on none of this (the ids never reach a
 * recommendation's fingerprint): nothing is read for them, where a read
 * their role does not allow used to end the whole page. A browser that does
 * not know their permissions yet learns them from the answer that refuses.
 */
export async function loadRecommendationsPageSetup(
  translator: Translator,
): Promise<MonitorRecommendationProjectSetup> {
  const mayNotCreate: () => boolean = (): boolean => {
    return Boolean(getCreateMonitorsGate().disabledReason);
  };

  if (!mayNotCreate()) {
    try {
      return await loadMonitorRecommendationProjectSetup(translator);
    } catch (err) {
      if (!mayNotCreate()) {
        throw err;
      }
    }
  }

  return {
    defaults: {
      onlineMonitorStatusId: ObjectID.getZeroObjectID(),
      offlineMonitorStatusId: ObjectID.getZeroObjectID(),
      defaultMonitorStatusId: ObjectID.getZeroObjectID(),
      defaultIncidentSeverityId: ObjectID.getZeroObjectID(),
      defaultAlertSeverityId: ObjectID.getZeroObjectID(),
    },
    incidentSeverityOptions: [],
    alertSeverityOptions: [],
    hasOnCallPolicies: false,
  };
}

export async function loadMonitorRecommendationProjectSetup(
  translator: Translator,
): Promise<MonitorRecommendationProjectSetup> {
  const monitorStatusList: ListResult<MonitorStatus> = await ModelAPI.getList({
    modelType: MonitorStatus,
    // A new monitor is set up with values that can be picked.
    query: { isArchived: false },
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    select: {
      name: true,
      isOperationalState: true,
      isOfflineState: true,
      priority: true,
      color: true,
    },
    sort: {
      priority: SortOrder.Ascending,
    },
  });

  const incidentSeverityList: ListResult<IncidentSeverity> =
    await ModelAPI.getList({
      modelType: IncidentSeverity,
      // A new monitor is set up with values that can be picked.
      query: { isArchived: false },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: { name: true, order: true, color: true },
      sort: { order: SortOrder.Ascending },
    });

  const alertSeverityList: ListResult<AlertSeverity> = await ModelAPI.getList({
    modelType: AlertSeverity,
    // A new monitor is set up with values that can be picked.
    query: { isArchived: false },
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    select: { name: true, order: true, color: true },
    sort: { order: SortOrder.Ascending },
  });

  /*
   * Every one of these is required to build a valid monitor step. A project
   * missing any of them cannot create monitors at all, so fail with a
   * specific message rather than letting a non-null assertion throw an
   * opaque one (which is what the monitor create form does today). Picked
   * by Common's rule (pickServiceMonitorDefaults), which Ask AI's
   * set_up_service_monitor picks them by too (#7243).
   */
  const picked:
    | { defaults: MonitorRecommendationProjectDefaults }
    | { missing: ServiceMonitorDefaultMissing } = pickServiceMonitorDefaults({
    statuses: monitorStatusList.data.map((item: MonitorStatus) => {
      return {
        id: item._id ? new ObjectID(item._id.toString()) : null,
        isOperationalState: item.isOperationalState,
        isOfflineState: item.isOfflineState,
      };
    }),
    incidentSeverities: incidentSeverityList.data.map(
      (item: IncidentSeverity) => {
        return { id: item._id ? new ObjectID(item._id.toString()) : null };
      },
    ),
    alertSeverities: alertSeverityList.data.map((item: AlertSeverity) => {
      return { id: item._id ? new ObjectID(item._id.toString()) : null };
    }),
  });

  if ("missing" in picked) {
    throw new Error(
      translator.translateTemplate(MISSING_DEFAULT_MESSAGES[picked.missing]),
    );
  }

  // One live policy is enough to know there is one to page anyone with.
  const onCallPolicyList: ListResult<OnCallDutyPolicy> = await ModelAPI.getList(
    {
      modelType: OnCallDutyPolicy,
      query: { isArchived: false },
      limit: 1,
      skip: 0,
      select: { _id: true },
      sort: {},
    },
  );

  return {
    defaults: picked.defaults,
    incidentSeverityOptions: incidentSeverityList.data.map(
      (item: IncidentSeverity): MonitorRecommendationSeverityOption => {
        return {
          id: new ObjectID(item._id!),
          name: item.name!,
          order: item.order,
          color: DropdownUtil.toOptionColor(item.color),
        };
      },
    ),
    alertSeverityOptions: alertSeverityList.data.map(
      (item: AlertSeverity): MonitorRecommendationSeverityOption => {
        return {
          id: new ObjectID(item._id!),
          name: item.name!,
          order: item.order,
          color: DropdownUtil.toOptionColor(item.color),
        };
      },
    ),
    hasOnCallPolicies: onCallPolicyList.data.length > 0,
  };
}

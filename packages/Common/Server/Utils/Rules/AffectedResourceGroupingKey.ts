import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ObjectID from "../../../Types/ObjectID";
import AlertService from "../../Services/AlertService";
import IncidentService from "../../Services/IncidentService";
import MonitorService from "../../Services/MonitorService";
import NetworkDeviceOwnerUserService from "../../Services/NetworkDeviceOwnerUserService";
import QueryHelper from "../../Types/Database/QueryHelper";
import LinkedAffectedResources, {
  LinkedAffectedResource,
  LinkedAffectedResourceType,
} from "../AffectedResources/LinkedAffectedResources";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * Grouping key part for "Group By Affected Resource", shared by:
 *   - AlertGroupingEngineService (AlertGroupingRule.groupByAffectedResource)
 *   - IncidentGroupingEngineService (IncidentGroupingRule.groupByAffectedResource)
 *   - AlertIncidentRuleEngineService (AlertIncidentRule.groupByAffectedResource)
 *
 * Multiple monitors often watch the same underlying infrastructure resource:
 * for example, a network switch can have an ICMP connectivity monitor, an
 * SNMP interface monitor, and a port monitor. Grouping by monitor splits
 * those into three groups because each check is a distinct Monitor row.
 * Grouping by affected resource resolves the underlying resource(s) from both
 * the record itself and its monitor(s) - including NetworkDevice links on
 * Monitor (networkDeviceId, autoProvisionedNetworkDeviceId, and monitorSteps)
 * - so all alerts/incidents about the same resource share one grouping key.
 *
 * Monitor rows themselves are excluded from the affected-resource key (that
 * is what groupByMonitor is for). A record with no affected resources falls
 * back to its monitor (unless the rule already groups by monitor), or to
 * NO_AFFECTED_RESOURCE_KEY_PART when it has neither.
 */

export const NO_AFFECTED_RESOURCE_KEY_PART: string = "resources:none";

const MAX_MONITORS_READ: number = 100;

export default class AffectedResourceGroupingKey {
  /*
   * Canonical deduplicated, sorted list of "<Type>:<lowercaseId>" keys for
   * all non-Monitor affected resources.
   */
  public static collectResourceKeys(data: {
    resources: Array<LinkedAffectedResource>;
    extraNetworkDeviceIds?: Array<ObjectID | string | null | undefined>;
  }): Array<string> {
    const keys: Set<string> = new Set<string>();

    for (const resource of data.resources) {
      if (resource.type === LinkedAffectedResourceType.Monitor) {
        continue;
      }

      const id: string = (resource.id || "").trim().toLowerCase();

      if (!id) {
        continue;
      }

      keys.add(`${resource.type}:${id}`);
    }

    for (const deviceId of data.extraNetworkDeviceIds || []) {
      const id: string = deviceId?.toString().trim().toLowerCase() || "";

      if (id) {
        keys.add(`${LinkedAffectedResourceType.NetworkDevice}:${id}`);
      }
    }

    return Array.from(keys).sort();
  }

  /*
   * Grouping key part for a record given its resolved affected resource keys.
   * When there are none, falls back to the record's monitor (unless the rule
   * already includes a monitor part), or NO_AFFECTED_RESOURCE_KEY_PART.
   */
  public static getGroupingKeyPart(data: {
    resourceKeys: Array<string>;
    monitorId: ObjectID | null | undefined;
    groupsByMonitor: boolean;
  }): string {
    if (data.resourceKeys.length > 0) {
      return `resources:${data.resourceKeys.join(",")}`;
    }

    if (data.monitorId && !data.groupsByMonitor) {
      return `monitor:${data.monitorId.toString()}`;
    }

    return NO_AFFECTED_RESOURCE_KEY_PART;
  }

  // Resolve all non-Monitor affected resource keys for an Alert.
  @CaptureSpan()
  public static async readKeysForAlert(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    monitorId?: ObjectID | null | undefined;
  }): Promise<Array<string>> {
    try {
      const monitorIds: Array<ObjectID> = data.monitorId
        ? [data.monitorId]
        : [];

      const [alertResources, monitorResources, monitorDeviceIds]: [
        Array<LinkedAffectedResource>,
        Array<LinkedAffectedResource>,
        Array<ObjectID>,
      ] = await Promise.all([
        LinkedAffectedResources.readForAlert({
          service: AlertService,
          projectId: data.projectId,
          alertId: data.alertId,
        }),
        monitorIds.length > 0
          ? LinkedAffectedResources.readForMonitors({
              service: MonitorService,
              projectId: data.projectId,
              monitorIds: monitorIds,
            })
          : Promise.resolve([]),
        monitorIds.length > 0
          ? AffectedResourceGroupingKey.readNetworkDeviceIdsForMonitors({
              projectId: data.projectId,
              monitorIds: monitorIds,
            })
          : Promise.resolve([]),
      ]);

      return AffectedResourceGroupingKey.collectResourceKeys({
        resources: [...alertResources, ...monitorResources],
        extraNetworkDeviceIds: monitorDeviceIds,
      });
    } catch (error) {
      logger.error(
        `AffectedResourceGroupingKey: failed to read affected resources for alert ${data.alertId.toString()}: ${
          error instanceof Error ? error.message : String(error)
        }`,
        {
          projectId: data.projectId.toString(),
          alertId: data.alertId.toString(),
        } as LogAttributes,
      );
      return [];
    }
  }

  // Resolve all non-Monitor affected resource keys for an Incident.
  @CaptureSpan()
  public static async readKeysForIncident(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    monitorIds?: Array<ObjectID> | undefined;
  }): Promise<Array<string>> {
    try {
      const monitorIds: Array<ObjectID> = (data.monitorIds || []).filter(
        (id: ObjectID): boolean => {
          return Boolean(id);
        },
      );

      const [incidentResources, monitorResources, monitorDeviceIds]: [
        Array<LinkedAffectedResource>,
        Array<LinkedAffectedResource>,
        Array<ObjectID>,
      ] = await Promise.all([
        LinkedAffectedResources.readForIncident({
          service: IncidentService,
          projectId: data.projectId,
          incidentId: data.incidentId,
        }),
        monitorIds.length > 0
          ? LinkedAffectedResources.readForMonitors({
              service: MonitorService,
              projectId: data.projectId,
              monitorIds: monitorIds,
            })
          : Promise.resolve([]),
        monitorIds.length > 0
          ? AffectedResourceGroupingKey.readNetworkDeviceIdsForMonitors({
              projectId: data.projectId,
              monitorIds: monitorIds,
            })
          : Promise.resolve([]),
      ]);

      return AffectedResourceGroupingKey.collectResourceKeys({
        resources: [...incidentResources, ...monitorResources],
        extraNetworkDeviceIds: monitorDeviceIds,
      });
    } catch (error) {
      logger.error(
        `AffectedResourceGroupingKey: failed to read affected resources for incident ${data.incidentId.toString()}: ${
          error instanceof Error ? error.message : String(error)
        }`,
        {
          projectId: data.projectId.toString(),
          incidentId: data.incidentId.toString(),
        } as LogAttributes,
      );
      return [];
    }
  }

  /*
   * Network devices attached directly to Monitor rows: hand-linked
   * (networkDeviceId), policy/import-provisioned
   * (autoProvisionedNetworkDeviceId), or referenced inside a network device
   * monitor step.
   */
  @CaptureSpan()
  public static async readNetworkDeviceIdsForMonitors(data: {
    projectId: ObjectID;
    monitorIds: Array<ObjectID>;
  }): Promise<Array<ObjectID>> {
    const uniqueIds: Array<ObjectID> = [];
    const seen: Set<string> = new Set<string>();

    for (const id of data.monitorIds) {
      const key: string = id.toString().trim().toLowerCase();

      if (key && !seen.has(key)) {
        seen.add(key);
        uniqueIds.push(id);
      }
    }

    if (uniqueIds.length === 0) {
      return [];
    }

    const monitors: Array<Monitor> = await MonitorService.findBy({
      query: {
        _id: QueryHelper.any(uniqueIds.slice(0, MAX_MONITORS_READ)),
        projectId: data.projectId,
      },
      select: {
        _id: true,
        networkDeviceId: true,
        autoProvisionedNetworkDeviceId: true,
        monitorSteps: true,
      },
      limit: MAX_MONITORS_READ,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const deviceIds: Array<ObjectID> = [];
    const seenDeviceIds: Set<string> = new Set<string>();

    const addDeviceId: (id: ObjectID | null | undefined) => void = (
      id: ObjectID | null | undefined,
    ): void => {
      const key: string = id?.toString().trim().toLowerCase() || "";

      if (id && key && !seenDeviceIds.has(key)) {
        seenDeviceIds.add(key);
        deviceIds.push(id);
      }
    };

    for (const monitor of monitors) {
      addDeviceId(monitor.networkDeviceId);
      addDeviceId(monitor.autoProvisionedNetworkDeviceId);
      addDeviceId(
        NetworkDeviceOwnerUserService.getDeviceIdForMonitor({
          monitor: monitor,
        }),
      );
    }

    return deviceIds;
  }

  // Convenience overload when the caller already has an Alert model instance.
  public static async getKeyPartForAlert(data: {
    alert: Alert;
    groupsByMonitor: boolean;
  }): Promise<string> {
    if (!data.alert.id || !data.alert.projectId) {
      return AffectedResourceGroupingKey.getGroupingKeyPart({
        resourceKeys: [],
        monitorId: data.alert.monitorId,
        groupsByMonitor: data.groupsByMonitor,
      });
    }

    const resourceKeys: Array<string> =
      await AffectedResourceGroupingKey.readKeysForAlert({
        projectId: data.alert.projectId,
        alertId: data.alert.id,
        monitorId: data.alert.monitorId,
      });

    return AffectedResourceGroupingKey.getGroupingKeyPart({
      resourceKeys: resourceKeys,
      monitorId: data.alert.monitorId,
      groupsByMonitor: data.groupsByMonitor,
    });
  }

  // Convenience overload when the caller already has an Incident model instance.
  public static async getKeyPartForIncident(data: {
    incident: Incident;
    groupsByMonitor: boolean;
  }): Promise<string> {
    const monitorIds: Array<ObjectID> = (data.incident.monitors || [])
      .map((m: Monitor): ObjectID | undefined => {
        return m.id || undefined;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      });

    if (!data.incident.id || !data.incident.projectId) {
      return AffectedResourceGroupingKey.getGroupingKeyPart({
        resourceKeys: [],
        monitorId: monitorIds[0],
        groupsByMonitor: data.groupsByMonitor,
      });
    }

    const resourceKeys: Array<string> =
      await AffectedResourceGroupingKey.readKeysForIncident({
        projectId: data.incident.projectId,
        incidentId: data.incident.id,
        monitorIds: monitorIds,
      });

    return AffectedResourceGroupingKey.getGroupingKeyPart({
      resourceKeys: resourceKeys,
      monitorId: monitorIds[0],
      groupsByMonitor: data.groupsByMonitor,
    });
  }
}

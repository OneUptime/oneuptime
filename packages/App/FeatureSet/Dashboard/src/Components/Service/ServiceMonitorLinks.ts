import Monitor from "Common/Models/DatabaseModels/Monitor";
import Service from "Common/Models/DatabaseModels/Service";
import Route from "Common/Types/API/Route";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";

/*
 * Bidirectional Monitor <-> Service linking (#11677): helpers kept free of
 * React so both the Service Monitors tab, Monitor Create, and unit tests can
 * share them.
 */

export const SERVICE_MONITOR_QUERY_PARAM: string = "serviceId";

export interface ServiceMonitorLinkCounts {
  inProject: number | undefined;
  toOffer: number;
}

export interface ServiceMonitorLinkResult {
  linked: number;
  total: number;
  firstError: string | undefined;
}

export const SERVICE_MONITOR_COPY: {
  linkButton: string;
  createButton: string;
  linkDialogTitle: string;
  linkDialogDescription: string;
  monitorsField: string;
  monitorsPlaceholder: string;
  noMonitorsInProject: string;
  everyMonitorLinked: string;
  removeDialogTitle: string;
  removeDialogDescription: string;
  noneLinkedError: string;
  someNotLinkedError: string;
  tableNoItems: string;
} = {
  linkButton: translationKey("Link Monitors"),
  createButton: translationKey("Create Monitor"),
  linkDialogTitle: translationKey("Link Monitors to Service"),
  linkDialogDescription: translationKey(
    "Pick the monitors that watch this service. Their incidents and alerts will be linked to this service too.",
  ),
  monitorsField: translationKey("Monitors"),
  monitorsPlaceholder: translationKey("Select monitors"),
  noMonitorsInProject: translationKey(
    "There are no monitors in this project yet. Create one to watch this service.",
  ),
  everyMonitorLinked: translationKey(
    "Every live monitor in this project is already linked to this service.",
  ),
  removeDialogTitle: translationKey("Unlink Monitor"),
  removeDialogDescription: translationKey(
    "Unlink {{monitorName}} from this service? The monitor itself will not be deleted.",
  ),
  noneLinkedError: translationKey("Could not link monitors: {{reason}}"),
  someNotLinkedError: translationKey(
    "Linked {{linked}} of {{total}} monitors. {{reason}}",
  ),
  tableNoItems: translationKey("No monitors linked to this service yet."),
};

/** Route to Monitor Create pre-linked to the given Service. */
export function buildCreateMonitorForServiceRoute(serviceId: ObjectID): Route {
  const baseRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.MONITOR_CREATE] as Route,
  );
  return new Route(
    `${baseRoute.toString()}?${SERVICE_MONITOR_QUERY_PARAM}=${encodeURIComponent(
      serviceId.toString(),
    )}`,
  );
}

/** Query for live project monitors not already linked to this service. */
export function getMonitorsToLinkToServiceQuery(data: {
  linkedMonitorIds: Array<ObjectID | string>;
}): Record<string, unknown> {
  const query: Record<string, unknown> = { isArchived: false };

  if (data.linkedMonitorIds.length > 0) {
    query["_id"] = new IncludesNone(
      data.linkedMonitorIds.map((id: ObjectID | string): string => {
        return id.toString();
      }),
    );
  }

  return query;
}

export function getNothingToLinkToServiceMessage(
  counts: ServiceMonitorLinkCounts,
): string | undefined {
  if (counts.toOffer > 0) {
    return undefined;
  }

  if (counts.inProject === 0) {
    return SERVICE_MONITOR_COPY.noMonitorsInProject;
  }

  return SERVICE_MONITOR_COPY.everyMonitorLinked;
}

export function getLinkMonitorsErrorMessage(
  result: ServiceMonitorLinkResult,
  translator: Translator,
): string | null {
  if (result.linked === result.total || !result.firstError) {
    return null;
  }

  if (result.linked === 0) {
    return translator.translateTemplate(SERVICE_MONITOR_COPY.noneLinkedError, {
      reason: result.firstError,
    });
  }

  return translator.translateTemplate(SERVICE_MONITOR_COPY.someNotLinkedError, {
    linked: String(result.linked),
    total: String(result.total),
    reason: result.firstError,
  });
}

function readMonitorServiceIds(monitor: Monitor | null): Array<string> {
  return (monitor?.services || [])
    .map((service: Service): string => {
      return service._id?.toString() || service.id?.toString() || "";
    })
    .filter((id: string): boolean => {
      return id.length > 0;
    });
}

/*
 * Appends `serviceId` to `monitor.services` without removing any other
 * services the monitor already watches.
 */
export async function linkMonitorToService(data: {
  monitorId: ObjectID;
  serviceId: ObjectID;
}): Promise<void> {
  const monitor: Monitor | null = await ModelAPI.getItem<Monitor>({
    modelType: Monitor,
    id: data.monitorId,
    select: {
      services: {
        _id: true,
      },
    },
  });

  const existingIds: Array<string> = readMonitorServiceIds(monitor);
  const targetId: string = data.serviceId.toString();

  if (existingIds.includes(targetId)) {
    return;
  }

  await ModelAPI.updateById<Monitor>({
    modelType: Monitor,
    id: data.monitorId,
    data: {
      services: [...existingIds, targetId],
    } as unknown as JSONObject,
  });
}

/*
 * Removes `serviceId` from `monitor.services` without deleting the monitor
 * or disturbing its other linked services.
 */
export async function unlinkMonitorFromService(data: {
  monitorId: ObjectID;
  serviceId: ObjectID;
}): Promise<void> {
  const monitor: Monitor | null = await ModelAPI.getItem<Monitor>({
    modelType: Monitor,
    id: data.monitorId,
    select: {
      services: {
        _id: true,
      },
    },
  });

  const existingIds: Array<string> = readMonitorServiceIds(monitor);
  const targetId: string = data.serviceId.toString();
  const nextIds: Array<string> = existingIds.filter((id: string): boolean => {
    return id !== targetId;
  });

  if (nextIds.length === existingIds.length) {
    return;
  }

  await ModelAPI.updateById<Monitor>({
    modelType: Monitor,
    id: data.monitorId,
    data: {
      services: nextIds,
    } as unknown as JSONObject,
  });
}

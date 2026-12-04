import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Black } from "Common/Types/BrandColors";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "Common/UI/Utils/ModelListCache";
import ProjectUtil from "Common/UI/Utils/Project";
import { EventSeverityOption } from "./EventSeverityPicker";

/*
 * Each read through ModelListCache (#12443): the severity picker reads the
 * project's severities each time it opens, and they change ~never - one
 * request per project per minute. The severity settings pages drop them
 * when they change one.
 */

export async function loadIncidentSeverityOptions(): Promise<
  Array<EventSeverityOption>
> {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    throw new BadDataException("ProjectId not found.");
  }

  const result: ListResult<IncidentSeverity> =
    await ModelListCache.getList<IncidentSeverity>({
      modelType: IncidentSeverity,
      query: {
        projectId: projectId,
        isArchived: false,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        _id: true,
        name: true,
        color: true,
        order: true,
        isArchived: true,
      },
      sort: {
        order: SortOrder.Ascending,
      },
      projectId: projectId,
    });

  return result.data
    .filter((item: IncidentSeverity): boolean => {
      return !item.isArchived && Boolean(item.id);
    })
    .map((item: IncidentSeverity): EventSeverityOption => {
      return {
        id: item.id!.toString(),
        name: item.name || "Unknown",
        color: item.color || Black,
        order: item.order,
      };
    });
}

export async function loadAlertSeverityOptions(): Promise<
  Array<EventSeverityOption>
> {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    throw new BadDataException("ProjectId not found.");
  }

  const result: ListResult<AlertSeverity> =
    await ModelListCache.getList<AlertSeverity>({
      modelType: AlertSeverity,
      query: {
        projectId: projectId,
        isArchived: false,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        _id: true,
        name: true,
        color: true,
        order: true,
        isArchived: true,
      },
      sort: {
        order: SortOrder.Ascending,
      },
      projectId: projectId,
    });

  return result.data
    .filter((item: AlertSeverity): boolean => {
      return !item.isArchived && Boolean(item.id);
    })
    .map((item: AlertSeverity): EventSeverityOption => {
      return {
        id: item.id!.toString(),
        name: item.name || "Unknown",
        color: item.color || Black,
        order: item.order,
      };
    });
}

import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import {
  DASHBOARD_HEADER_COUNTS_ROUTE,
  DashboardHeaderCountsRequest,
} from "Common/Types/Dashboard/DashboardHeaderCounts";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Realtime from "Common/UI/Utils/Realtime";

/*
 * THE HEADER'S COUNTS HEAR EVERY PROJECT THEY COUNT (#6917).
 *
 * The bell's counts - unacknowledged incidents, alerts and their episodes -
 * are read across every project the person belongs to (a multi-tenant
 * request, which the API answers with what each project lets them read).
 * They are read again when a record of their kind changes, and they used to
 * hear only the open project's changes: an alert raised in another project
 * left the count where it was until a reload, or until something changed in
 * the open one.
 *
 * So the header listens in each of the person's projects (Utils/LiveProjects:
 * the project picker's list, the open project first) for each kind it
 * counts, each kind of change. Nothing new is asked of the server: each
 * project's rooms are joined as every page joins them, by that project's own
 * check (RealtimeJoinAccess), and an event reaches only someone who may read
 * its record (RealtimeAudience). A project the person may not read a kind of
 * record in is not joined for it, and its records are not in the count.
 *
 * The cost is bounded:
 *
 *   - however many projects, kinds and changes, one request reads what
 *     changed, at most once every HEADER_COUNT_REFRESH_INTERVAL_IN_MS (one
 *     CoalescedRefresh, useUnacknowledgedWork): a bulk action in any project
 *     is two reads, not one per record;
 *   - the rooms are joined once per connection, at most MAX_LIVE_PROJECTS
 *     projects of them, and again only when the projects themselves change
 *     (a project created, an invitation accepted) - not when the list is
 *     read again with the same projects.
 */

/*
 * How often, at most, the header's counts are read again while records keep
 * changing. The first change is counted at once; a burst of them - a bulk
 * action's - once more five seconds later.
 */
export const HEADER_COUNT_REFRESH_INTERVAL_IN_MS: number = 5000;

/*
 * How often they are read again though nothing was heard, while the page is
 * on screen: an on-call shift that ends changes whose the open work is, and
 * nothing announces it.
 */
export const HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS: number = 5 * 60 * 1000;

// Every kind of change moves a count: a record created, its state changed, deleted.
export const HEADER_COUNT_EVENT_TYPES: ReadonlyArray<ModelEventType> = [
  ModelEventType.Create,
  ModelEventType.Update,
  ModelEventType.Delete,
];

// An owner is added or removed, never changed.
export const HEADER_OWNER_EVENT_TYPES: ReadonlyArray<ModelEventType> = [
  ModelEventType.Create,
  ModelEventType.Delete,
];

/*
 * Hears the changes of a kind of record in each of `projectIds`, and tells
 * `onChange` - which coalesces them (CoalescedRefresh). Returns the function
 * that stops hearing them all.
 */
export const listenToHeaderCountChanges: (data: {
  modelType: { new (): BaseModel };
  eventTypes: ReadonlyArray<ModelEventType>;
  projectIds: ReadonlyArray<string>;
  onChange: () => void;
}) => () => void = (data: {
  modelType: { new (): BaseModel };
  eventTypes: ReadonlyArray<ModelEventType>;
  projectIds: ReadonlyArray<string>;
  onChange: () => void;
}): (() => void) => {
  const stops: Array<() => void> = [];

  for (const projectId of data.projectIds) {
    for (const eventType of data.eventTypes) {
      stops.push(
        Realtime.listenToModelEvent<BaseModel>(
          {
            eventType: eventType,
            modelType: data.modelType,
            tenantId: new ObjectID(projectId),
          },
          (): void => {
            data.onChange();
          },
        ),
      );
    }
  }

  return (): void => {
    for (const stop of stops) {
      stop();
    }
  };
};

/*
 * The header's counts, all in one request (#11751). Null when they could not
 * be read: from a server that does not have them yet, during a rolling
 * upgrade, or one that did not answer.
 */
export const readHeaderCounts: (
  request: DashboardHeaderCountsRequest,
) => Promise<JSONObject | null> = async (
  request: DashboardHeaderCountsRequest,
): Promise<JSONObject | null> => {
  try {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          DASHBOARD_HEADER_COUNTS_ROUTE,
        ),
        data: { ...request },
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse || response.isFailure()) {
      return null;
    }

    return response.data || {};
  } catch {
    return null;
  }
};

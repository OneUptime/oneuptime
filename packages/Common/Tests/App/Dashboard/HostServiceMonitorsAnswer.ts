import Monitor from "../../../Models/DatabaseModels/Monitor";
import Includes from "../../../Types/BaseDatabase/Includes";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import {
  HOST_SERVICE_MONITOR_TYPES,
  HostServiceMonitorSubject,
} from "../../../Types/Monitor/HostServiceMonitors";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import {
  HOST_SERVICE_MONITOR_SELECT,
  HostServiceMonitorMatch,
  findMonitorsWatchingHostService,
} from "../../../Utils/Monitor/HostServiceMonitorMatch";

/*
 * THE HOST SERVICE MONITORS ROUTE, ANSWERED AS THE SERVER ANSWERS IT
 * (#12433).
 *
 * A Windows service's and a systemd unit's page ask the server which
 * monitors watch the service (POST /monitor/host-service-monitors). They
 * read the project's Host and Metrics monitors through ModelAPI before,
 * which every suite that draws one stands in for, so such a suite never had
 * to answer the route.
 *
 * So every suite is answered here, as the server answers: from the monitors
 * the suite's ModelAPI stands in for, read as the page read them before
 * (Host and Metrics monitors that are not archived, with their steps, by
 * name), each matched by the server's own matcher. jest.setup.ts hands
 * answerHostServiceMonitorsFromModelApi to the Dashboard's
 * HostServiceMonitorsApi in every suite; the client's own suite tests the
 * real request (jest.unmock). This file is first loaded when a page loads
 * the client, after the suite's jest.mock of ModelAPI, so its ModelAPI is
 * the suite's; a jest.spyOn of getList is seen when the page asks.
 */
export async function answerHostServiceMonitorsFromModelApi(
  subject: HostServiceMonitorSubject,
): Promise<Array<HostServiceMonitorMatch>> {
  const result: ListResult<Monitor> = await ModelAPI.getList<Monitor>({
    modelType: Monitor,
    query: {
      monitorType: new Includes(HOST_SERVICE_MONITOR_TYPES),
      isArchived: false,
    },
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    select: HOST_SERVICE_MONITOR_SELECT,
    sort: {
      name: SortOrder.Ascending,
    },
  });

  return findMonitorsWatchingHostService({
    monitors: result.data,
    subject: subject,
  });
}

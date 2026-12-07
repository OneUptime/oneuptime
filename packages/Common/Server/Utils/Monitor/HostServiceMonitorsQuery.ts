import MonitorService from "../../Services/MonitorService";
import QueryHelper from "../../Types/Database/QueryHelper";
import CaptureSpan from "../Telemetry/CaptureSpan";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  HOST_SERVICE_MONITOR_TYPES,
  HostServiceMonitorSubject,
  getHostServiceMonitorSearchTexts,
} from "../../../Types/Monitor/HostServiceMonitors";
import ObjectID from "../../../Types/ObjectID";
import {
  HOST_SERVICE_MONITOR_SELECT,
  HostServiceMonitorMatch,
  findMonitorsWatchingHostService,
} from "../../../Utils/Monitor/HostServiceMonitorMatch";

/*
 * THE MONITORS THAT WATCH A SERVICE ON A HOST, DECIDED WITH A QUERY
 * (#12433).
 *
 * A host's Windows service page and its systemd unit page list the monitors
 * that already watch the service. They read every Host and Metrics monitor
 * of the project that is not archived, with all of its steps, to match them
 * in the browser: the project's every such monitor on each visit, and past
 * the list's page limit (LIMIT_PER_PROJECT) a monitor that did watch the
 * service was missed.
 *
 * Now only the candidates are read - the monitors whose stored steps name
 * the service's state metric or are written in PromQL
 * (getHostServiceMonitorSearchTexts: a candidate, never a match) - by name,
 * a page at a time, under the reader's own permissions: a member whose team
 * reads only the monitors with a label is answered from those alone, as the
 * list they used to read was. Each is matched as the page matched it
 * (findMonitorsWatchingHostService), and the route answers the matches
 * without their steps.
 */

// The most candidates read at once.
export const HOST_SERVICE_CANDIDATES_PAGE_SIZE: number = 500;

export default class HostServiceMonitorsQuery {
  @CaptureSpan()
  public static async findMonitors(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    subject: HostServiceMonitorSubject;
  }): Promise<Array<HostServiceMonitorMatch>> {
    const found: Array<HostServiceMonitorMatch> = [];

    for (let skip: number = 0; ; skip += HOST_SERVICE_CANDIDATES_PAGE_SIZE) {
      const page: Array<Monitor> = await MonitorService.findBy({
        query: {
          projectId: data.projectId,
          monitorType: QueryHelper.any(HOST_SERVICE_MONITOR_TYPES),
          isArchived: false,
          monitorSteps: QueryHelper.textContainsAnyOf(
            getHostServiceMonitorSearchTexts(data.subject.kind),
          ),
        } as never,
        select: HOST_SERVICE_MONITOR_SELECT as never,
        // By name, as the page's read was; the id keeps pages from overlapping.
        sort: {
          name: SortOrder.Ascending,
          _id: SortOrder.Ascending,
        } as never,
        limit: HOST_SERVICE_CANDIDATES_PAGE_SIZE,
        skip: skip,
        props: data.props,
      });

      found.push(
        ...findMonitorsWatchingHostService({
          monitors: page,
          subject: data.subject,
        }),
      );

      if (page.length < HOST_SERVICE_CANDIDATES_PAGE_SIZE) {
        break;
      }
    }

    return found;
  }
}

import MonitorService from "../../Services/MonitorService";
import QueryHelper from "../../Types/Database/QueryHelper";
import CaptureSpan from "../Telemetry/CaptureSpan";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  findKubernetesWarningEventsMonitors,
  getKubernetesWarningEventsSearchText,
} from "../../../Types/Monitor/KubernetesWarningEventsMonitors";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";

/*
 * THE MONITORS THAT RAISE ALERTS ON A CLUSTER'S WARNING EVENTS, DECIDED
 * WITH A QUERY (#12433).
 *
 * A cluster's Events page says, on its last line, which Logs monitors alert
 * on the cluster's Warning events. It read every Logs monitor of the
 * project, with all of its steps, to match them in the browser: a
 * project's every Logs monitor on each visit, and past the list's page
 * limit (LIMIT_PER_PROJECT) a monitor that did alert was missed.
 *
 * Now the project's Logs monitors whose stored steps mention the cluster's
 * identifier (getKubernetesWarningEventsSearchText - a candidate, never a
 * match) are read by name, a page at a time, under the reader's own
 * permissions: a member whose team reads only the monitors with a label is
 * answered from those alone, as the list they used to read was. Each is
 * matched as the page matched it (findKubernetesWarningEventsMonitors), and
 * only the matches' ids and names leave the server.
 *
 * Archived monitors are read as the page read them: it had no filter on
 * them.
 */

// The most candidates read at once.
export const WARNING_EVENTS_CANDIDATES_PAGE_SIZE: number = 500;

export interface KubernetesWarningEventsMonitor {
  id: ObjectID;
  name: string;
}

export default class KubernetesWarningEventsMonitorsQuery {
  @CaptureSpan()
  public static async findMonitors(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    clusterIdentifier: string;
  }): Promise<Array<KubernetesWarningEventsMonitor>> {
    const text: string | null = getKubernetesWarningEventsSearchText(
      data.clusterIdentifier,
    );
    const found: Array<KubernetesWarningEventsMonitor> = [];

    for (let skip: number = 0; ; skip += WARNING_EVENTS_CANDIDATES_PAGE_SIZE) {
      const page: Array<Monitor> = await MonitorService.findBy({
        query: {
          projectId: data.projectId,
          monitorType: MonitorType.Logs,
          ...(text
            ? { monitorSteps: QueryHelper.textContainsAnyOf([text]) }
            : {}),
        } as never,
        select: {
          _id: true,
          name: true,
          monitorType: true,
          monitorSteps: true,
          disableActiveMonitoring: true,
        },
        // By name, as the page's read was; the id keeps pages from overlapping.
        sort: {
          name: SortOrder.Ascending,
          _id: SortOrder.Ascending,
        } as never,
        limit: WARNING_EVENTS_CANDIDATES_PAGE_SIZE,
        skip: skip,
        props: data.props,
      });

      for (const monitor of findKubernetesWarningEventsMonitors(
        page,
        data.clusterIdentifier,
      )) {
        if (monitor.id) {
          found.push({ id: monitor.id, name: monitor.name || "" });
        }
      }

      if (page.length < WARNING_EVENTS_CANDIDATES_PAGE_SIZE) {
        break;
      }
    }

    return found;
  }
}

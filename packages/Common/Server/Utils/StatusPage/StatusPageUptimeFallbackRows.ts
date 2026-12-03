import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import { MergedDowntimeTotals } from "../../../Types/StatusPage/MergedDowntimeTotals";
import {
  MonitorUptimeDailyAggregate,
  UptimeDailyAggregate,
} from "../../../Types/StatusPage/UptimeDailyAggregate";
import { UptimeWindow } from "../../../Utils/Uptime/UptimeUtil";

/*
 * THE MONITORS WHOSE TIMELINE ROWS THE UPTIME ENDPOINT READS
 * (POST /status-page-api/uptime/:statusPageId, #12540).
 *
 * The endpoint measures a monitor resource from the day aggregate and a
 * monitor group from its merged downtime, both summed by the database over
 * every row of the range. The rows themselves are left for what those two
 * leave out (StatusPageResourceUptimeUtil.calculateUptimePercentOfResource,
 * and the endpoint's own `if (!merged)`): a monitor resource the aggregate
 * has no day for, a monitor group the merge left out.
 *
 * It used to read every row of every monitor on the page over the range
 * for them - up to 10,000 rows, with their statuses, on every request of a
 * public endpoint nothing caches - and measured nothing from them: the
 * aggregate has a day for every monitor it is asked for whenever the range
 * holds any time, and the merge is asked for every monitor group whose
 * resource shows its uptime. So it reads the rows of only these monitors:
 * normally none, and then it reads nothing.
 */
export default class StatusPageUptimeFallbackRows {
  public static getMonitorIds(data: {
    statusPageResources: Array<StatusPageResource>;
    monitorsInGroup: Dictionary<Array<ObjectID>>;
    uptimeDailyAggregate: UptimeDailyAggregate;
    mergedDowntimeByMonitorGroupId: Dictionary<MergedDowntimeTotals>;
    uptimeWindow: UptimeWindow;
    // The clock, for tests.
    now?: Date | undefined;
  }): Array<ObjectID> {
    /*
     * A range with no time in it up to now - one that ends where it starts,
     * or lies wholly ahead - has no day in the aggregate, so every monitor
     * resource falls back to its rows. But a row's time is cut to the range
     * and to now before it counts (UptimeUtil.getRowSpansForId), so none
     * can: the rows measure such a range as no rows do, at 100%, as it
     * always has. Reading them would change nothing, and a range picked to
     * be empty would still make the database look for them.
     */
    const now: number = (data.now || OneUptimeDate.getCurrentDate()).getTime();
    const rangeEnd: number = Math.min(data.uptimeWindow.endDate.getTime(), now);

    if (!(rangeEnd > data.uptimeWindow.startDate.getTime())) {
      return [];
    }

    const monitorsWithDays: Set<string> = new Set<string>(
      data.uptimeDailyAggregate.monitors
        .filter((monitor: MonitorUptimeDailyAggregate): boolean => {
          return monitor.buckets.length > 0;
        })
        .map((monitor: MonitorUptimeDailyAggregate): string => {
          return monitor.monitorId.toString();
        }),
    );

    const monitorIds: Array<ObjectID> = [];
    const added: Set<string> = new Set<string>();

    const addRowsOf: (resource: StatusPageResource) => void = (
      resource: StatusPageResource,
    ): void => {
      for (const monitorId of StatusPageUptimeFallbackRows.getMonitorIdsOfResource(
        {
          statusPageResource: resource,
          monitorsInGroup: data.monitorsInGroup,
        },
      )) {
        if (!added.has(monitorId.toString())) {
          added.add(monitorId.toString());
          monitorIds.push(monitorId);
        }
      }
    };

    for (const resource of data.statusPageResources) {
      // Its uptime is not sent: nothing measures it.
      if (!resource.showUptimePercent) {
        continue;
      }

      // As a monitor, from its days - when the aggregate has any.
      if (
        resource.monitor &&
        !(
          resource.monitorId &&
          monitorsWithDays.has(resource.monitorId.toString())
        )
      ) {
        addRowsOf(resource);
      }

      // As a monitor group, from its merged downtime - when it was merged.
      if (
        resource.monitorGroupId &&
        !data.mergedDowntimeByMonitorGroupId[resource.monitorGroupId.toString()]
      ) {
        addRowsOf(resource);
      }
    }

    return monitorIds;
  }

  /*
   * The monitors whose rows a resource is measured from when it falls back
   * to them, picked as StatusPageResourceUptimeUtil
   * .getMonitorStatusTimelineForResource picks them: its monitor's, if it
   * names one, or else every monitor of its monitor group.
   */
  private static getMonitorIdsOfResource(data: {
    statusPageResource: StatusPageResource;
    monitorsInGroup: Dictionary<Array<ObjectID>>;
  }): Array<ObjectID> {
    if (data.statusPageResource.monitorId) {
      return [data.statusPageResource.monitorId];
    }

    if (data.statusPageResource.monitorGroupId) {
      return (
        data.monitorsInGroup[
          data.statusPageResource.monitorGroupId.toString()
        ] || []
      );
    }

    return [];
  }
}

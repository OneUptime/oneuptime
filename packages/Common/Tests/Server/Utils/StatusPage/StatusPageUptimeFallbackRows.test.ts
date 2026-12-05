import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../../../Models/DatabaseModels/MonitorStatusTimeline";
import StatusPageResource from "../../../../Models/DatabaseModels/StatusPageResource";
import StatusPageUptimeFallbackRows from "../../../../Server/Utils/StatusPage/StatusPageUptimeFallbackRows";
import Dictionary from "../../../../Types/Dictionary";
import ObjectID from "../../../../Types/ObjectID";
import { MergedDowntimeTotals } from "../../../../Types/StatusPage/MergedDowntimeTotals";
import {
  UptimeDailyAggregate,
  UptimeDayBucket,
} from "../../../../Types/StatusPage/UptimeDailyAggregate";
import UptimePrecision from "../../../../Types/StatusPage/UptimePrecision";
import UptimeUtil, { UptimeWindow } from "../../../../Utils/Uptime/UptimeUtil";
import { describe, expect, it } from "@jest/globals";

/*
 * Which monitors' timeline rows the uptime endpoint reads (#12540): only
 * those of the resources it measures from them - a monitor resource the day
 * aggregate has no day for, a monitor group the merge left out - and none
 * for a range with no time in it, which no row can count in.
 */

const NOW: Date = new Date("2026-08-01T00:00:00.000Z");
const DAY_MS: number = 24 * 60 * 60 * 1000;

const SIXTY_DAYS: UptimeWindow = {
  startDate: new Date(NOW.getTime() - 60 * DAY_MS),
  endDate: NOW,
};

const API_MONITOR: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const NEW_MONITOR: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const EDGE_MONITOR_A: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const EDGE_MONITOR_B: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const EDGE_GROUP: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);

const MONITORS_IN_GROUP: Dictionary<Array<ObjectID>> = {
  [EDGE_GROUP.toString()]: [EDGE_MONITOR_A, EDGE_MONITOR_B],
};

function monitorResource(data: {
  monitorId: ObjectID;
  showUptimePercent?: boolean | undefined;
  monitorGroupId?: ObjectID | undefined;
}): StatusPageResource {
  const monitor: Monitor = new Monitor();
  monitor._id = data.monitorId.toString();

  const resource: StatusPageResource = new StatusPageResource();
  resource._id = ObjectID.generate().toString();
  resource.monitor = monitor;
  resource.monitorId = data.monitorId;
  resource.showUptimePercent = data.showUptimePercent ?? true;

  if (data.monitorGroupId) {
    resource.monitorGroupId = data.monitorGroupId;
  }

  return resource;
}

function monitorGroupResource(data?: {
  showUptimePercent?: boolean | undefined;
}): StatusPageResource {
  const resource: StatusPageResource = new StatusPageResource();
  resource._id = ObjectID.generate().toString();
  resource.monitorGroupId = EDGE_GROUP;
  resource.showUptimePercent = data?.showUptimePercent ?? true;
  return resource;
}

function oneDay(): Array<UptimeDayBucket> {
  return [
    {
      bucketStart: new Date(NOW.getTime() - DAY_MS),
      bucketEnd: NOW,
      daySeconds: 86400,
      coveredSeconds: 86400,
      statusDurations: [],
    },
  ];
}

function aggregateWithDaysFor(
  monitorIds: Array<ObjectID>,
): UptimeDailyAggregate {
  return {
    monitors: monitorIds.map((monitorId: ObjectID) => {
      return { monitorId: monitorId, buckets: oneDay() };
    }),
    isComplete: true,
    completeFrom: null,
    timezone: "UTC",
  };
}

const MERGED_EDGE: Dictionary<MergedDowntimeTotals> = {
  [EDGE_GROUP.toString()]: { coveredSeconds: 86400, downtimeSeconds: 60 },
};

function monitorIdsToRead(data: {
  statusPageResources: Array<StatusPageResource>;
  uptimeDailyAggregate?: UptimeDailyAggregate | undefined;
  mergedDowntimeByMonitorGroupId?: Dictionary<MergedDowntimeTotals> | undefined;
  uptimeWindow?: UptimeWindow | undefined;
}): Array<string> {
  return StatusPageUptimeFallbackRows.getMonitorIds({
    statusPageResources: data.statusPageResources,
    monitorsInGroup: MONITORS_IN_GROUP,
    uptimeDailyAggregate:
      data.uptimeDailyAggregate ||
      aggregateWithDaysFor([
        API_MONITOR,
        NEW_MONITOR,
        EDGE_MONITOR_A,
        EDGE_MONITOR_B,
      ]),
    mergedDowntimeByMonitorGroupId:
      data.mergedDowntimeByMonitorGroupId || MERGED_EDGE,
    uptimeWindow: data.uptimeWindow || SIXTY_DAYS,
    now: NOW,
  }).map((monitorId: ObjectID): string => {
    return monitorId.toString();
  });
}

describe("StatusPageUptimeFallbackRows.getMonitorIds", () => {
  it("is none when every monitor resource has its days and every monitor group was merged: no row is read", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [
          monitorResource({ monitorId: API_MONITOR }),
          monitorResource({ monitorId: NEW_MONITOR }),
          monitorGroupResource(),
        ],
      }),
    ).toEqual([]);
  });

  it("is a monitor the aggregate has no day for", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [
          monitorResource({ monitorId: API_MONITOR }),
          monitorResource({ monitorId: NEW_MONITOR }),
        ],
        uptimeDailyAggregate: aggregateWithDaysFor([API_MONITOR]),
      }),
    ).toEqual([NEW_MONITOR.toString()]);
  });

  it("is a monitor the aggregate lists with no day, as the uptime is measured", () => {
    const aggregate: UptimeDailyAggregate = aggregateWithDaysFor([API_MONITOR]);
    aggregate.monitors.push({ monitorId: NEW_MONITOR, buckets: [] });

    expect(
      monitorIdsToRead({
        statusPageResources: [monitorResource({ monitorId: NEW_MONITOR })],
        uptimeDailyAggregate: aggregate,
      }),
    ).toEqual([NEW_MONITOR.toString()]);
  });

  it("is not a monitor whose resource hides its uptime, days or not: nothing measures it", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [
          monitorResource({ monitorId: NEW_MONITOR, showUptimePercent: false }),
          monitorGroupResource({ showUptimePercent: false }),
        ],
        uptimeDailyAggregate: aggregateWithDaysFor([]),
        mergedDowntimeByMonitorGroupId: {},
      }),
    ).toEqual([]);
  });

  it("is every monitor of a monitor group the merge left out, once", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [
          monitorGroupResource(),
          monitorGroupResource(),
          monitorResource({ monitorId: EDGE_MONITOR_A }),
        ],
        uptimeDailyAggregate: aggregateWithDaysFor([API_MONITOR]),
        mergedDowntimeByMonitorGroupId: {},
      }),
    ).toEqual([EDGE_MONITOR_A.toString(), EDGE_MONITOR_B.toString()]);
  });

  it("is not a monitor group that was merged, with nothing recorded: that is no uptime, not its rows'", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [monitorGroupResource()],
        uptimeDailyAggregate: aggregateWithDaysFor([]),
        mergedDowntimeByMonitorGroupId: {
          [EDGE_GROUP.toString()]: { coveredSeconds: 0, downtimeSeconds: 0 },
        },
      }),
    ).toEqual([]);
  });

  it("is only its monitor for a resource naming a monitor and a monitor group, as its rows are picked", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [
          monitorResource({
            monitorId: NEW_MONITOR,
            monitorGroupId: EDGE_GROUP,
          }),
        ],
        uptimeDailyAggregate: aggregateWithDaysFor([]),
        mergedDowntimeByMonitorGroupId: {},
      }),
    ).toEqual([NEW_MONITOR.toString()]);
  });

  it("is none for a range that ends where it starts, though every resource would fall back", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [
          monitorResource({ monitorId: NEW_MONITOR }),
          monitorGroupResource(),
        ],
        uptimeDailyAggregate: aggregateWithDaysFor([]),
        mergedDowntimeByMonitorGroupId: {},
        uptimeWindow: {
          startDate: new Date(NOW.getTime() - DAY_MS),
          endDate: new Date(NOW.getTime() - DAY_MS),
        },
      }),
    ).toEqual([]);
  });

  it("is none for a range wholly ahead of now", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [monitorResource({ monitorId: NEW_MONITOR })],
        uptimeDailyAggregate: aggregateWithDaysFor([]),
        uptimeWindow: {
          startDate: new Date(NOW.getTime() + DAY_MS),
          endDate: new Date(NOW.getTime() + 2 * DAY_MS),
        },
      }),
    ).toEqual([]);
  });

  it("is read as usual for a range that runs past now but started before it", () => {
    expect(
      monitorIdsToRead({
        statusPageResources: [monitorResource({ monitorId: NEW_MONITOR })],
        uptimeDailyAggregate: aggregateWithDaysFor([]),
        uptimeWindow: {
          startDate: new Date(NOW.getTime() - DAY_MS),
          endDate: new Date(NOW.getTime() + DAY_MS),
        },
      }),
    ).toEqual([NEW_MONITOR.toString()]);
  });
});

/*
 * Why a range with no time in it reads no rows: they measure it exactly as
 * no rows do. If this stops holding, so does the shortcut above.
 */
describe("the rows of a range with no time in it", () => {
  const OFFLINE: MonitorStatus = new MonitorStatus();
  OFFLINE.id = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
  OFFLINE.name = "Offline";
  OFFLINE.priority = 2;

  // Offline for a year, and still.
  function offlineForAYear(): Array<MonitorStatusTimeline> {
    const row: MonitorStatusTimeline = new MonitorStatusTimeline();
    row.monitorId = NEW_MONITOR;
    row.monitorStatus = OFFLINE;
    row.startsAt = new Date(Date.now() - 365 * DAY_MS);
    return [row];
  }

  function uptimeOf(
    rows: Array<MonitorStatusTimeline>,
    window: UptimeWindow,
  ): number {
    return UptimeUtil.calculateUptimePercentage(
      rows,
      UptimePrecision.TWO_DECIMAL,
      [OFFLINE],
      window,
    );
  }

  it("is 100%, with them or without them, for a range that ends where it starts", () => {
    const yesterday: Date = new Date(Date.now() - DAY_MS);
    const window: UptimeWindow = {
      startDate: yesterday,
      endDate: yesterday,
    };

    expect(uptimeOf(offlineForAYear(), window)).toBe(100);
    expect(uptimeOf([], window)).toBe(100);
  });

  it("is 100%, with them or without them, for a range wholly ahead of now", () => {
    const window: UptimeWindow = {
      startDate: new Date(Date.now() + DAY_MS),
      endDate: new Date(Date.now() + 2 * DAY_MS),
    };

    expect(uptimeOf(offlineForAYear(), window)).toBe(100);
    expect(uptimeOf([], window)).toBe(100);
  });

  it("is measured from them for a range with time in it", () => {
    const window: UptimeWindow = {
      startDate: new Date(Date.now() - DAY_MS),
      endDate: new Date(),
    };

    expect(uptimeOf(offlineForAYear(), window)).toBe(0);
  });
});

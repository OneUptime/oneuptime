import NetworkSiteService, {
  SiteRollupRun,
} from "../../../Server/Services/NetworkSiteService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import NetworkSiteTypeService from "../../../Server/Services/NetworkSiteTypeService";
import NetworkSiteStatusTimelineService from "../../../Server/Services/NetworkSiteStatusTimelineService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import NetworkSiteMaintenanceSuppression from "../../../Server/Utils/NetworkSite/NetworkSiteMaintenanceSuppression";
import NetworkSiteHierarchyLock, {
  NETWORK_SITE_HIERARCHY_ROOT_SCOPE_ERROR_MESSAGE,
} from "../../../Server/Utils/NetworkSite/NetworkSiteHierarchyLock";
import NetworkSiteRollupQueue from "../../../Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import { nextSafetyNetAt } from "../../../Server/Utils/NetworkSite/NetworkSiteRollupDue";
import JobDeadline from "../../../Server/Utils/JobDeadline";
import MonitorService from "../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import NetworkSite from "../../../Models/DatabaseModels/NetworkSite";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import NetworkSiteStatusTimeline from "../../../Models/DatabaseModels/NetworkSiteStatusTimeline";
import MonitorType from "../../../Types/Monitor/MonitorType";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import logger from "../../../Server/Utils/Logger";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import { OnDelete, OnUpdate } from "../../../Server/Types/Database/Hooks";
import { FindOperator } from "typeorm";
import DeviceReachabilityUtil from "../../../Utils/NetworkDevice/DeviceReachabilityUtil";
import {
  DEVICE_HEALTH_GROUP_COLUMNS,
  DeviceHealthGroup,
} from "../../../Server/Utils/NetworkDevice/DeviceHealthAggregation";
import { AggregateColumn } from "../../../Server/Types/Database/AggregateBy";
import { describe, expect, it, afterEach, beforeEach } from "@jest/globals";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import {
  readsOfRowsCallerMayWrite,
  stubRowsCallerMayDelete,
  stubRowsCallerMayWrite,
} from "../TestingUtils/RowsCallerMayWrite";

/*
 * The records these tests name are their project's own: the services check
 * every reference against the project (ProjectReferencesService).
 */
beforeEach(() => {
  stubProjectDirectory({});
});

/*
 * NetworkSiteService only needs the type service's findOneById boundary.
 * Replacing that boundary keeps this focused unit suite from loading the
 * reciprocal NetworkSiteTypeService -> NetworkSiteService graph (and all of
 * its monitoring dependencies) before each isolated hierarchy scenario.
 */
jest.mock("../../../Server/Services/NetworkSiteTypeService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
    },
  };
});

afterEach(() => {
  jest.clearAllMocks();
});

/*
 * Contract under test - the persisted rollup engine and the hierarchy
 * maintenance around it:
 *
 *   - recomputeRollupForSite persists worst-of over the subtree's devices,
 *     closes the open NetworkSiteStatusTimeline row and opens a new one on a
 *     change, and only stamps lastRollupAt when nothing changed (or no
 *     device contributes),
 *   - onMonitorStatusChanged stamps the referenced devices and marks each
 *     affected site due for the project's rollup job once (without Valkey,
 *     rolls up each affected site and the sites above them, once), and
 *     NEVER throws,
 *   - onBeforeUpdate rejects cycles (a site under itself or one of its own
 *     descendants) with BadDataException,
 *   - onUpdateSuccess rebases the entire subtree's materialized paths on a
 *     parent change.
 *
 * Everything below the service boundary is spied - no database.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SITE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const PARENT_SITE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const OPERATIONAL_STATUS_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const OFFLINE_STATUS_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const DEVICE_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const ROOT_SITE_TYPE_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const CHILD_SITE_TYPE_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const ALTERNATE_ROOT_SITE_TYPE_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const GRANDCHILD_SITE_TYPE_ID: ObjectID = new ObjectID(
  "88888888-8888-4888-8888-888888888888",
);

function fakeSite(overrides: Record<string, unknown>): NetworkSite {
  return {
    id: SITE_ID,
    _id: SITE_ID.toString(),
    projectId: PROJECT_ID,
    ...overrides,
  } as unknown as NetworkSite;
}

function fakeNetworkSiteType(data: {
  id: ObjectID;
  name?: string | undefined;
  parentNetworkSiteTypeId?: ObjectID | undefined;
  projectId?: ObjectID | undefined;
  isUnitLevel?: boolean | undefined;
}): any {
  return {
    id: data.id,
    _id: data.id.toString(),
    name: data.name,
    projectId: data.projectId || PROJECT_ID,
    isUnitLevel: data.isUnitLevel,
    parentNetworkSiteTypeId: data.parentNetworkSiteTypeId,
  };
}

function mockNetworkSiteTypes(types: Array<any>): jest.SpyInstance {
  const typesById: Map<string, any> = new Map(
    types.map((type: any): [string, any] => {
      return [type.id.toString(), type];
    }),
  );

  return jest
    .spyOn(NetworkSiteTypeService, "findOneById")
    .mockImplementation((input: any) => {
      return Promise.resolve(typesById.get(input.id.toString()) || null);
    });
}

function fakeStatuses(): Array<MonitorStatus> {
  return [
    {
      id: OPERATIONAL_STATUS_ID,
      priority: 1,
      isOperationalState: true,
      isOfflineState: false,
    },
    {
      id: OFFLINE_STATUS_ID,
      priority: 3,
      isOperationalState: false,
      isOfflineState: true,
    },
  ] as unknown as Array<MonitorStatus>;
}

describe("NetworkSiteService.recomputeRollupForSite", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  interface RollupSpies {
    updateColumns: jest.SpyInstance;
    timelineUpdateBy: jest.SpyInstance;
    timelineCreate: jest.SpyInstance;
    deviceHealthGroups: jest.SpyInstance;
    descendantSiteIds: jest.SpyInstance;
    maintainedSiteIds: jest.SpyInstance;
  }

  /*
   * The rollup no longer reads device ROWS — it asks Postgres to bucket the
   * subtree by the facts the reachability rule reads, and classifies the
   * buckets. So a test still describes its scenario as devices (which is what
   * the scenario IS), and this turns them into the buckets the database would
   * have returned for exactly those devices.
   *
   * The staleness predicate is the one thing SQL evaluates rather than the
   * shared util, so it is computed here from that util's own window rather
   * than a hard-coded number — the same arrangement, for the same reason, as
   * Common/Tests/Server/Utils/NetworkDevice/DeviceHealthAggregation.test.ts.
   */
  function toHealthGroups(
    devices: Array<NetworkDevice>,
  ): Array<DeviceHealthGroup> {
    const now: number = Date.now();

    return devices.map((device: NetworkDevice): DeviceHealthGroup => {
      const contactTimes: Array<number> = [
        device.lastPolledAt,
        device.lastSeenAt,
      ]
        .filter((value: Date | undefined): value is Date => {
          return Boolean(value);
        })
        .map((value: Date): number => {
          return new Date(value).getTime();
        });

      const lastContactAt: number | null =
        contactTimes.length > 0 ? Math.max(...contactTimes) : null;

      const staleWindowInMinutes: number =
        DeviceReachabilityUtil.getStaleWindowInMinutes(
          device.pollingIntervalInMinutes,
        );

      const isOnFallbackBranch: boolean =
        (device.isReachable === undefined || device.isReachable === null) &&
        Boolean(device.lastSeenAt) &&
        lastContactAt !== null;
      const goesStaleAt: number | null =
        lastContactAt === null
          ? null
          : lastContactAt + staleWindowInMinutes * 60 * 1000;

      return {
        siteId: null,
        monitorStatusId: device.currentMonitorStatusId?.toString() ?? null,
        monitoringMethod: device.monitoringMethod ?? null,
        isReachable:
          device.isReachable === undefined ? null : device.isReachable,
        hasBeenPolled: Boolean(device.lastPolledAt),
        hasBeenSeen: Boolean(device.lastSeenAt),
        /*
         * Guarded exactly as the SQL is: staleness is only computed for the
         * one branch of the reachability rule that can read it.
         */
        isStale: isOnFallbackBranch && goesStaleAt! < now,
        hasDownInterfaces: (device.interfacesDown || 0) > 0,
        deviceCount: 1,
        interfacesDownTotal: device.interfacesDown || 0,
        // As DEVICE_FRESH_UNTIL_AGGREGATE has it: only on that branch, until it is stale (#12374).
        freshUntil:
          isOnFallbackBranch && goesStaleAt! >= now
            ? new Date(goesStaleAt!)
            : null,
      };
    });
  }

  function setupRollup(data: {
    site: NetworkSite | null;
    devices: Array<NetworkDevice>;
    // Site ids an ongoing maintenance window is currently silencing.
    maintainedSiteIds?: Array<ObjectID> | undefined;
  }): RollupSpies {
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(data.site);
    const descendantSiteIds: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "getDescendantSiteIds")
      .mockResolvedValue([]);
    const deviceHealthGroups: jest.SpyInstance = jest
      .spyOn(NetworkDeviceService, "getHealthGroupsForSites")
      .mockResolvedValue(toHealthGroups(data.devices));
    const maintainedSiteIds: jest.SpyInstance = jest
      .spyOn(
        NetworkSiteMaintenanceSuppression,
        "getSiteIdsUnderOngoingMaintenance",
      )
      .mockResolvedValue(
        new Set<string>(
          (data.maintainedSiteIds || []).map((id: ObjectID) => {
            return id.toString();
          }),
        ),
      );
    jest
      .spyOn(MonitorStatusService, "findBy")
      .mockResolvedValue(fakeStatuses());

    const updateColumns: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    const timelineUpdateBy: jest.SpyInstance = jest
      .spyOn(NetworkSiteStatusTimelineService, "updateBy")
      .mockResolvedValue(0 as never);
    const timelineCreate: jest.SpyInstance = jest
      .spyOn(NetworkSiteStatusTimelineService, "create")
      .mockResolvedValue({} as never);

    return {
      updateColumns,
      timelineUpdateBy,
      timelineCreate,
      deviceHealthGroups,
      descendantSiteIds,
      maintainedSiteIds,
    };
  }

  it("persists a changed status and rolls the timeline (close open row, open new)", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [
        /*
         * An ordinary probe-polled device - no monitoringMethod, which parses
         * to Probe - whose last poll got nothing back. Its poll outcome is
         * its vote, so the site's worst-of lands on the project's offline row
         * and the timeline has to roll.
         */
        {
          id: DEVICE_ID,
          isReachable: false,
          lastPolledAt: new Date(Date.now() - 60 * 1000),
          lastSeenAt: new Date(Date.now() - 60 * 60 * 1000),
          pollingIntervalInMinutes: 5,
        },
      ] as unknown as Array<NetworkDevice>,
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    expect(spies.updateColumns).toHaveBeenCalledTimes(1);
    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(updateArgs.id.toString()).toBe(SITE_ID.toString());
    expect(updateArgs.data.currentMonitorStatusId.toString()).toBe(
      OFFLINE_STATUS_ID.toString(),
    );
    expect(updateArgs.data.lastRollupAt).toBeInstanceOf(Date);
    // Its poll verdict holds however old it gets: due again at the site's safety net (#12374).
    expect(updateArgs.data.nextRollupDueAt).toBeInstanceOf(Date);
    expect(updateArgs.data.nextRollupDueAt).toEqual(
      nextSafetyNetAt({ siteId: SITE_ID, now: updateArgs.data.lastRollupAt }),
    );

    // The open row is closed...
    expect(spies.timelineUpdateBy).toHaveBeenCalledTimes(1);
    const closeArgs: any = spies.timelineUpdateBy.mock.calls[0]![0];
    expect(closeArgs.query.siteId.toString()).toBe(SITE_ID.toString());
    expect(closeArgs.data.endsAt).toBeInstanceOf(Date);

    // ...and a new one opened with the new status.
    expect(spies.timelineCreate).toHaveBeenCalledTimes(1);
    const created: NetworkSiteStatusTimeline =
      spies.timelineCreate.mock.calls[0]![0].data;
    expect(created.siteId?.toString()).toBe(SITE_ID.toString());
    expect(created.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(created.monitorStatusId?.toString()).toBe(
      OFFLINE_STATUS_ID.toString(),
    );
    expect(created.startsAt).toBeInstanceOf(Date);
  });

  it("only stamps lastRollupAt when the status is unchanged", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OFFLINE_STATUS_ID }),
      devices: [
        /*
         * The device votes offline (its poll got nothing back) and the site
         * already reads offline. The device has to CONTRIBUTE a verdict for
         * this to be the "unchanged" case rather than the "nothing to say"
         * case - a device with no poll columns at all would be Pending, which
         * takes the same branch for an entirely different reason and would
         * leave this assertion passing while proving nothing.
         */
        {
          id: DEVICE_ID,
          isReachable: false,
          lastPolledAt: new Date(Date.now() - 60 * 1000),
          lastSeenAt: new Date(Date.now() - 60 * 60 * 1000),
          pollingIntervalInMinutes: 5,
        },
      ] as unknown as Array<NetworkDevice>,
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    expect(spies.updateColumns).toHaveBeenCalledTimes(1);
    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(Object.keys(updateArgs.data)).toEqual([
      "lastRollupAt",
      "nextRollupDueAt",
    ]);
    expect(spies.timelineUpdateBy).not.toHaveBeenCalled();
    expect(spies.timelineCreate).not.toHaveBeenCalled();
  });

  it("an empty device subtree is a no-op on status (lastRollupAt and the next rollup only)", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [],
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(Object.keys(updateArgs.data)).toEqual([
      "lastRollupAt",
      "nextRollupDueAt",
    ]);
    expect(spies.timelineUpdateBy).not.toHaveBeenCalled();
    expect(spies.timelineCreate).not.toHaveBeenCalled();
  });

  it("a probe-polled device with no stamped status votes with its poll", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [
        {
          id: DEVICE_ID,
          // Nothing has ever stamped it, and its last poll got nothing back.
          isReachable: false,
          lastPolledAt: new Date(Date.now() - 60 * 1000),
          lastSeenAt: new Date(Date.now() - 60 * 60 * 1000),
          pollingIntervalInMinutes: 5,
        },
      ] as unknown as Array<NetworkDevice>,
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(updateArgs.data.currentMonitorStatusId.toString()).toBe(
      OFFLINE_STATUS_ID.toString(),
    );
  });

  /*
   * Health precedence, and which device the site card is describing.
   *
   * A stamped MonitorStatus is a device's verdict only on a MONITOR-BACKED
   * device. A Network Device monitor watching a switch's SNMP walk stamps the
   * device it watches, so an "interface down -> Offline" criterion stamps
   * Offline on a switch that answers every ping - and letting that vote
   * turned this site card and the topology node above it red while every
   * device row underneath read Up. The pill, the card and the map now read
   * the same rule: for a probe-polled device the poll decides.
   */
  it("a probe-polled device stamped Offline does not turn the site offline while it answers", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OFFLINE_STATUS_ID }),
      devices: [
        {
          id: DEVICE_ID,
          // The stamp its own monitor wrote for a dark interface...
          currentMonitorStatusId: OFFLINE_STATUS_ID,
          // ...on a switch that answered its last poll.
          isReachable: true,
          lastPolledAt: new Date(Date.now() - 60 * 1000),
          lastSeenAt: new Date(Date.now() - 60 * 1000),
          pollingIntervalInMinutes: 5,
        },
      ] as unknown as Array<NetworkDevice>,
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(updateArgs.data.currentMonitorStatusId.toString()).toBe(
      OPERATIONAL_STATUS_ID.toString(),
    );
  });

  it("the same probe-polled device DOES turn the site offline once its poll fails", async () => {
    /*
     * The stamp is unchanged; only the poll outcome moved, and the site
     * follows it. This is the half of the rule that stops "the stamp does not
     * vote" from quietly becoming "a probe-polled device can never take its
     * site offline" - which would be the same bug with the colours swapped.
     */
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [
        {
          id: DEVICE_ID,
          currentMonitorStatusId: OFFLINE_STATUS_ID,
          isReachable: false,
          lastPolledAt: new Date(Date.now() - 60 * 1000),
          lastSeenAt: new Date(Date.now() - 60 * 60 * 1000),
          pollingIntervalInMinutes: 5,
        },
      ] as unknown as Array<NetworkDevice>,
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(updateArgs.data.currentMonitorStatusId.toString()).toBe(
      OFFLINE_STATUS_ID.toString(),
    );
  });

  it("a monitor-backed device still votes with its stamped status", async () => {
    /*
     * The override, and the reason the stamp is carried at all: nothing polls
     * this device, so it has no poll columns whatsoever. Reachability alone
     * would call it Pending and the site would keep whatever it said before;
     * its bound Monitor's status is its entire verdict, and it is offline.
     */
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [
        {
          id: DEVICE_ID,
          monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
          currentMonitorStatusId: OFFLINE_STATUS_ID,
        },
      ] as unknown as Array<NetworkDevice>,
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(updateArgs.data.currentMonitorStatusId.toString()).toBe(
      OFFLINE_STATUS_ID.toString(),
    );
  });

  /*
   * Issue #3220 at the site card. A probe behind on a large fleet leaves
   * every device's last successful poll well outside the old fixed
   * 15-minute freshness window, and the site above them went red even
   * though each one had answered. The rollup asks about the last poll's
   * OUTCOME now, so it does not.
   */
  it("issue #3220: devices answering 21 minutes ago keep the site operational", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OFFLINE_STATUS_ID }),
      devices: [
        {
          id: DEVICE_ID,
          isReachable: true,
          lastPolledAt: new Date(Date.now() - 21 * 60 * 1000),
          lastSeenAt: new Date(Date.now() - 21 * 60 * 1000),
          pollingIntervalInMinutes: 5,
        },
      ] as unknown as Array<NetworkDevice>,
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(updateArgs.data.currentMonitorStatusId.toString()).toBe(
      OPERATIONAL_STATUS_ID.toString(),
    );
  });

  /*
   * The rollup reads four columns, and the hazard has moved from a `select`
   * to a GROUP BY: a fact the rule reads that the grouping does not is a fact
   * two devices can disagree on inside one bucket, and the bucket then gets
   * one verdict for both. A missing `isReachable` still compiles, still runs,
   * and still silently drops the whole subtree onto the legacy freshness path
   * — it just does it one layer down now.
   */
  it("groups by every column the reachability rule reads", async () => {
    const expressions: string = DEVICE_HEALTH_GROUP_COLUMNS.map(
      (column: AggregateColumn): string => {
        return column.expression;
      },
    ).join(" ");

    expect(expressions).toContain("isReachable");
    expect(expressions).toContain("lastPolledAt");
    expect(expressions).toContain("lastSeenAt");
    expect(expressions).toContain("pollingIntervalInMinutes");
    expect(expressions).toContain("currentMonitorStatusId");
  });

  /*
   * Every device in the subtree is classified against ONE instant, passed in
   * rather than read from the database's clock. Two devices measured against
   * two different "now"s can disagree about staleness by a whole polling
   * interval, and the rollup would then flip between runs with nothing
   * having changed.
   */
  it("classifies the whole subtree against one instant", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [],
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    const args: any = spies.deviceHealthGroups.mock.calls[0]![0];
    expect(args.now).toBeInstanceOf(Date);
  });

  it("does nothing when the site does not exist", async () => {
    const spies: RollupSpies = setupRollup({ site: null, devices: [] });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    expect(spies.updateColumns).not.toHaveBeenCalled();
    expect(spies.timelineUpdateBy).not.toHaveBeenCalled();
    expect(spies.timelineCreate).not.toHaveBeenCalled();
  });

  /*
   * The bucketing query is scoped to the site's own project and to its own
   * subtree — one statement, not one per site, and never another tenant's
   * devices. (The archived-device filter lives inside
   * getHealthGroupsForSites and is pinned by
   * App/Tests/BaseAPI/NetworkSiteHierarchyDeviceRollup.test.ts.)
   */
  it("buckets the subtree's devices in one project-scoped call", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [],
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    expect(spies.deviceHealthGroups).toHaveBeenCalledTimes(1);
    const groupArgs: any = spies.deviceHealthGroups.mock.calls[0]![0];
    expect(groupArgs.projectId.toString()).toBe(PROJECT_ID.toString());
    /*
     * The archived filter moved into getHealthGroupsForSites with the query.
     * Asserted there — NetworkDeviceService's own suite pins that the method
     * really does send `isArchived: false`.
     */
    expect(
      groupArgs.siteIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([SITE_ID.toString()]);
  });

  /*
   * Issue #3431. A rollup must not fail because the maintenance lookup did —
   * the util already degrades to "nothing suppressed", and this pins that
   * the engine treats that as an ordinary answer rather than a reason to
   * skip the run.
   */
  it("rolls up normally when nothing is under maintenance", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [
        // One ordinary probe-polled device, and its last poll got nothing back.
        {
          id: DEVICE_ID,
          isReachable: false,
          lastPolledAt: new Date(Date.now() - 60 * 1000),
          lastSeenAt: new Date(Date.now() - 60 * 60 * 1000),
          pollingIntervalInMinutes: 5,
        },
      ] as unknown as Array<NetworkDevice>,
      maintainedSiteIds: [],
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    expect(spies.maintainedSiteIds).toHaveBeenCalledTimes(1);
    const updateArgs: any = spies.updateColumns.mock.calls[0]![0];
    expect(updateArgs.data.currentMonitorStatusId.toString()).toBe(
      OFFLINE_STATUS_ID.toString(),
    );
  });

  it("scopes the descendant lookup to the site's own project", async () => {
    const spies: RollupSpies = setupRollup({
      site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
      devices: [],
    });

    await NetworkSiteService.recomputeRollupForSite(SITE_ID);

    expect(spies.descendantSiteIds).toHaveBeenCalledTimes(1);
    const [calledSiteId, calledProjectId]: Array<any> =
      spies.descendantSiteIds.mock.calls[0]!;
    expect(calledSiteId.toString()).toBe(SITE_ID.toString());
    expect(calledProjectId.toString()).toBe(PROJECT_ID.toString());
  });

  /*
   * WHEN THE SITE IS NEXT DUE WITH NOTHING TO MARK IT (#12374). The
   * stale-rollup sweep used to roll every site up again ten minutes after
   * its last rollup. Each rollup now writes when its answer can next change
   * with no event: when its first device on the freshness fallback goes
   * stale, or the safety net.
   */
  describe("the next rollup it sets", () => {
    const MINUTE: number = 60 * 1000;

    // The site's own safety net after the rollup that set it (nextSafetyNetAt).
    function safetyNetAfter(rolledUpAt: Date): number {
      return nextSafetyNetAt({ siteId: SITE_ID, now: rolledUpAt }).getTime();
    }

    // A probe-polled device with no recorded poll outcome, last seen `minutesAgo` ago.
    function onTheFallback(
      minutesAgo: number,
      extra: Record<string, unknown> = {},
    ): NetworkDevice {
      return {
        id: DEVICE_ID,
        lastSeenAt: new Date(Date.now() - minutesAgo * MINUTE),
        pollingIntervalInMinutes: 5,
        ...extra,
      } as unknown as NetworkDevice;
    }

    function writtenDueAt(spies: RollupSpies): {
      dueAt: Date;
      rolledUpAt: Date;
    } {
      const data: { nextRollupDueAt: Date; lastRollupAt: Date } =
        spies.updateColumns.mock.calls[0]![0].data;

      return { dueAt: data.nextRollupDueAt, rolledUpAt: data.lastRollupAt };
    }

    it("asks the device read when each bucket next goes stale", async () => {
      const spies: RollupSpies = setupRollup({
        site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
        devices: [],
      });

      await NetworkSiteService.recomputeRollupForSite(SITE_ID);

      expect(spies.deviceHealthGroups.mock.calls[0]![0].withFreshUntil).toBe(
        true,
      );
    });

    it("is when its first device on the freshness fallback goes stale", async () => {
      // Windows of 15 minutes (5 x 3): stale 13 and 11 minutes from now.
      const seenTwoMinutesAgo: NetworkDevice = onTheFallback(2);
      const seenFourMinutesAgo: NetworkDevice = onTheFallback(4);
      const spies: RollupSpies = setupRollup({
        site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
        devices: [seenTwoMinutesAgo, seenFourMinutesAgo],
      });

      await NetworkSiteService.recomputeRollupForSite(SITE_ID);

      // Both still read as up: nothing changed but when it can.
      expect(Object.keys(spies.updateColumns.mock.calls[0]![0].data)).toEqual([
        "lastRollupAt",
        "nextRollupDueAt",
      ]);
      expect(writtenDueAt(spies).dueAt.getTime()).toBe(
        new Date(seenFourMinutesAgo.lastSeenAt!).getTime() + 15 * MINUTE,
      );
    });

    it("is the safety net when every device has a poll verdict, however old", async () => {
      const spies: RollupSpies = setupRollup({
        site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
        devices: [
          {
            id: DEVICE_ID,
            isReachable: true,
            lastPolledAt: new Date(Date.now() - 90 * MINUTE),
            lastSeenAt: new Date(Date.now() - 90 * MINUTE),
            pollingIntervalInMinutes: 5,
          },
        ] as unknown as Array<NetworkDevice>,
      });

      await NetworkSiteService.recomputeRollupForSite(SITE_ID);

      const { dueAt, rolledUpAt } = writtenDueAt(spies);
      expect(dueAt.getTime()).toBe(safetyNetAfter(rolledUpAt));
    });

    it("is the safety net when the device on the fallback is stale already: it reads as down until something is written", async () => {
      const spies: RollupSpies = setupRollup({
        site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
        devices: [onTheFallback(60)],
      });

      await NetworkSiteService.recomputeRollupForSite(SITE_ID);

      const data: any = spies.updateColumns.mock.calls[0]![0].data;
      expect(data.currentMonitorStatusId.toString()).toBe(
        OFFLINE_STATUS_ID.toString(),
      );
      expect(data.nextRollupDueAt.getTime()).toBe(
        safetyNetAfter(data.lastRollupAt),
      );
    });

    it("is the safety net for a monitor-backed device, whatever its old poll facts say", async () => {
      const spies: RollupSpies = setupRollup({
        site: fakeSite({ currentMonitorStatusId: OPERATIONAL_STATUS_ID }),
        devices: [
          onTheFallback(2, {
            monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
            currentMonitorStatusId: OPERATIONAL_STATUS_ID,
          }),
        ],
      });

      await NetworkSiteService.recomputeRollupForSite(SITE_ID);

      const { dueAt, rolledUpAt } = writtenDueAt(spies);
      expect(dueAt.getTime()).toBe(safetyNetAfter(rolledUpAt));
    });

    it("is the safety net for a site with no devices", async () => {
      const spies: RollupSpies = setupRollup({
        site: fakeSite({ currentMonitorStatusId: null }),
        devices: [],
      });

      await NetworkSiteService.recomputeRollupForSite(SITE_ID);

      const { dueAt, rolledUpAt } = writtenDueAt(spies);
      expect(dueAt.getTime()).toBe(safetyNetAfter(rolledUpAt));
    });

    it("rides on the write that changes the status", async () => {
      // Up until 13 minutes from now, on a site that reads offline.
      const device: NetworkDevice = onTheFallback(2);
      const spies: RollupSpies = setupRollup({
        site: fakeSite({ currentMonitorStatusId: OFFLINE_STATUS_ID }),
        devices: [device],
      });

      await NetworkSiteService.recomputeRollupForSite(SITE_ID);

      const data: any = spies.updateColumns.mock.calls[0]![0].data;
      expect(data.currentMonitorStatusId.toString()).toBe(
        OPERATIONAL_STATUS_ID.toString(),
      );
      expect(data.nextRollupDueAt.getTime()).toBe(
        new Date(device.lastSeenAt!).getTime() + 15 * MINUTE,
      );
    });

    it("rides on the write that clears a status nothing reports any more", async () => {
      // Nothing checks it: a monitor-backed device with no stamped status reads as pending.
      const spies: RollupSpies = setupRollup({
        site: fakeSite({ currentMonitorStatusId: OFFLINE_STATUS_ID }),
        devices: [
          {
            id: DEVICE_ID,
            monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
          },
        ] as unknown as Array<NetworkDevice>,
      });

      await NetworkSiteService.recomputeRollupForSite(SITE_ID);

      const data: any = spies.updateColumns.mock.calls[0]![0].data;
      expect(data.currentMonitorStatusId).toBeNull();
      expect(data.nextRollupDueAt.getTime()).toBe(
        safetyNetAfter(data.lastRollupAt),
      );
    });
  });
});

describe("NetworkSiteService.getDescendantSiteIds", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * The prefix query must carry projectId (otherwise it reads every tenant's
   * rows) and must not go through QueryHelper.startsWith, whose
   * `CAST(alias AS TEXT) ILIKE` form makes the materializedPath btree index
   * unusable and forces a sequential scan on the hot rollup path.
   */
  it("scopes the prefix query to the project and emits an indexable LIKE", async () => {
    const childId: ObjectID = new ObjectID(
      "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    );
    const path: string = `/${SITE_ID.toString()}/`;

    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(path);
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        fakeSite({ materializedPath: path }),
        fakeSite({
          id: childId,
          _id: childId.toString(),
          materializedPath: `${path}${childId.toString()}/`,
        }),
      ]);

    const descendants: Array<ObjectID> =
      await NetworkSiteService.getDescendantSiteIds(SITE_ID, PROJECT_ID);

    // The site itself is excluded.
    expect(
      descendants.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([childId.toString()]);

    const query: any = findBySpy.mock.calls[0]![0].query;
    expect(query.projectId.toString()).toBe(PROJECT_ID.toString());

    const pathPredicate: FindOperator<any> = query.materializedPath;
    const boundParameters: Record<string, unknown> =
      pathPredicate.objectLiteralParameters as Record<string, unknown>;
    expect(pathPredicate.getSql!("site.materializedPath")).toBe(
      `(site.materializedPath LIKE :${Object.keys(boundParameters)[0]})`,
    );
    expect(Object.values(boundParameters)[0]).toBe(`${path}%`);
  });

  it("returns [] when the site has no path", async () => {
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(null);
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );

    expect(
      await NetworkSiteService.getDescendantSiteIds(SITE_ID, PROJECT_ID),
    ).toEqual([]);
    expect(findBySpy).not.toHaveBeenCalled();
  });
});

/*
 * Every change to what a site rolls up asks here (#12526): the sites are
 * marked due for their project's rollup job, and nothing rolls them up
 * where the change happened - unless they cannot be marked.
 */
describe("NetworkSiteService.requestRollupsForSitesAndAncestors", () => {
  let markDue: jest.SpyInstance;
  let rollups: jest.SpyInstance;
  let rollup: jest.SpyInstance;

  beforeEach(() => {
    markDue = jest
      .spyOn(NetworkSiteRollupQueue, "markDue")
      .mockResolvedValue(true as never);
    rollups = jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockResolvedValue({ rolledUp: 0, notReached: [] } as never);
    rollup = jest.spyOn(NetworkSiteService, "recomputeRollupForSite");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function markedSites(call: number): { projectId: string; siteIds: string } {
    const data: { projectId: ObjectID; siteIds: Array<ObjectID> } = markDue.mock
      .calls[call]![0] as {
      projectId: ObjectID;
      siteIds: Array<ObjectID>;
    };

    return {
      projectId: data.projectId.toString(),
      siteIds: data.siteIds
        .map((siteId: ObjectID): string => {
          return siteId.toString();
        })
        .join(","),
    };
  }

  it("marks each project's sites due, each once, and rolls none up itself", async () => {
    await NetworkSiteService.requestRollupsForSitesAndAncestors([
      { projectId: PROJECT_ID, siteId: SITE_ID },
      { projectId: OTHER_PROJECT_ID, siteId: PARENT_SITE_ID },
      { projectId: PROJECT_ID, siteId: PARENT_SITE_ID },
      { projectId: PROJECT_ID, siteId: new ObjectID(SITE_ID.toString()) },
    ]);

    expect(markDue).toHaveBeenCalledTimes(2);
    expect(markedSites(0)).toEqual({
      projectId: PROJECT_ID.toString(),
      siteIds: `${SITE_ID.toString()},${PARENT_SITE_ID.toString()}`,
    });
    expect(markedSites(1)).toEqual({
      projectId: OTHER_PROJECT_ID.toString(),
      siteIds: PARENT_SITE_ID.toString(),
    });
    expect(rollups).not.toHaveBeenCalled();
    expect(rollup).not.toHaveBeenCalled();
  });

  it("rolls a project's sites and the sites above them up itself when they cannot be marked", async () => {
    markDue.mockImplementation((async (data: {
      projectId: ObjectID;
    }): Promise<boolean> => {
      return data.projectId.toString() === OTHER_PROJECT_ID.toString();
    }) as never);

    await NetworkSiteService.requestRollupsForSitesAndAncestors([
      { projectId: PROJECT_ID, siteId: SITE_ID },
      { projectId: OTHER_PROJECT_ID, siteId: PARENT_SITE_ID },
      { projectId: PROJECT_ID, siteId: SITE_ID },
    ]);

    // Only the project whose sites could not be marked, each site once.
    expect(rollups).toHaveBeenCalledTimes(1);
    expect(rollups).toHaveBeenCalledWith({ siteIds: [SITE_ID] });
  });

  it("asks nothing for no sites", async () => {
    await NetworkSiteService.requestRollupsForSitesAndAncestors([]);

    expect(markDue).not.toHaveBeenCalled();
    expect(rollups).not.toHaveBeenCalled();
  });
});

describe("NetworkSiteService.recomputeRollupsForSitesAndAncestors", () => {
  /*
   * A root, two markets under it, and stores under them:
   *
   *   root
   *     market A: store A1, store A2
   *     market B: store B1
   */
  const ROOT: string = "a0000000-0000-4000-8000-000000000000";
  const MARKET_A: string = "a0000000-0000-4000-8000-00000000000a";
  const MARKET_B: string = "a0000000-0000-4000-8000-00000000000b";
  const STORE_A1: string = "a0000000-0000-4000-8000-0000000000a1";
  const STORE_A2: string = "a0000000-0000-4000-8000-0000000000a2";
  const STORE_B1: string = "a0000000-0000-4000-8000-0000000000b1";

  const ANCESTORS: Record<string, Array<string>> = {
    [ROOT]: [],
    [MARKET_A]: [ROOT],
    [MARKET_B]: [ROOT],
    [STORE_A1]: [ROOT, MARKET_A],
    [STORE_A2]: [ROOT, MARKET_A],
    [STORE_B1]: [ROOT, MARKET_B],
  };

  let rollupSpy: jest.SpyInstance;
  let ancestorSpy: jest.SpyInstance;
  let markDueNowSpy: jest.SpyInstance;

  beforeEach(() => {
    rollupSpy = jest
      .spyOn(NetworkSiteService, "recomputeRollupForSite")
      .mockResolvedValue(undefined as never);
    // A site whose rollup failed is marked due at once (#12374).
    markDueNowSpy = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    ancestorSpy = jest
      .spyOn(NetworkSiteService, "getAncestorIds")
      .mockImplementation((async (
        siteId: ObjectID,
      ): Promise<Array<ObjectID>> => {
        return ANCESTORS[siteId.toString()]!.map((id: string): ObjectID => {
          return new ObjectID(id);
        });
      }) as never);
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function ids(siteIds: Array<string>): Array<ObjectID> {
    return siteIds.map((siteId: string): ObjectID => {
      return new ObjectID(siteId);
    });
  }

  function rolledUp(): Array<string> {
    return rollupSpy.mock.calls.map((call: Array<any>): string => {
      return call[0].toString();
    });
  }

  it("rolls each site and each site above them up once, the lowest first", async () => {
    const run: SiteRollupRun =
      await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
        siteIds: ids([STORE_A1, STORE_B1, STORE_A2]),
      });

    // Three chains of three were nine rollups; the root and market A are shared.
    expect(rolledUp()).toEqual([
      STORE_A1,
      STORE_B1,
      STORE_A2,
      MARKET_A,
      MARKET_B,
      ROOT,
    ]);
    expect(run).toEqual({ rolledUp: 6, notReached: [] });
  });

  it("does not look up the sites above a site that is already there as an ancestor", async () => {
    await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
      siteIds: ids([STORE_A1, MARKET_A, ROOT, STORE_A1]),
    });

    expect(ancestorSpy).toHaveBeenCalledTimes(1);
    expect(rolledUp()).toEqual([STORE_A1, MARKET_A, ROOT]);
  });

  it("rolls a site up first when it is deeper than one named before it", async () => {
    await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
      siteIds: ids([MARKET_B, STORE_A1]),
    });

    expect(rolledUp()).toEqual([STORE_A1, MARKET_B, MARKET_A, ROOT]);
  });

  it("rolls the other sites up when one fails, and logs it", async () => {
    rollupSpy.mockImplementation((async (siteId: ObjectID): Promise<void> => {
      if (siteId.toString() === MARKET_A) {
        throw new Error("database is down");
      }
    }) as never);

    const run: SiteRollupRun =
      await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
        siteIds: ids([STORE_A1]),
      });

    expect(rolledUp()).toEqual([STORE_A1, MARKET_A, ROOT]);
    expect(run).toEqual({ rolledUp: 2, notReached: [] });
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(`rollup failed for site ${MARKET_A}`),
      { siteId: MARKET_A },
    );
  });

  /*
   * A failed rollup writes nothing, so the site would not be due again
   * until whatever its last rollup set - the sweep that rolled every site
   * up every ten minutes used to be the backstop (#12374).
   */
  it("makes a site whose rollup failed due at once, for the stale-rollup sweep to try again", async () => {
    const before: number = Date.now();

    rollupSpy.mockImplementation((async (siteId: ObjectID): Promise<void> => {
      if (siteId.toString() === MARKET_A) {
        throw new Error("database is down");
      }
    }) as never);

    await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
      siteIds: ids([STORE_A1]),
    });

    expect(markDueNowSpy).toHaveBeenCalledTimes(1);

    const write: { id: ObjectID; data: { nextRollupDueAt: Date } } =
      markDueNowSpy.mock.calls[0]![0];
    expect(write.id.toString()).toBe(MARKET_A);
    expect(Object.keys(write.data)).toEqual(["nextRollupDueAt"]);
    expect(write.data.nextRollupDueAt.getTime()).toBeGreaterThanOrEqual(before);
    expect(write.data.nextRollupDueAt.getTime()).toBeLessThanOrEqual(
      Date.now(),
    );
  });

  it("goes on when the site whose rollup failed cannot be marked due either", async () => {
    rollupSpy.mockImplementation((async (siteId: ObjectID): Promise<void> => {
      if (siteId.toString() === MARKET_A) {
        throw new Error("database is down");
      }
    }) as never);
    markDueNowSpy.mockRejectedValue(new Error("still down") as never);

    const run: SiteRollupRun =
      await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
        siteIds: ids([STORE_A1]),
      });

    expect(rolledUp()).toEqual([STORE_A1, MARKET_A, ROOT]);
    expect(run).toEqual({ rolledUp: 2, notReached: [] });
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        `could not mark site ${MARKET_A} due for the stale-rollup sweep`,
      ),
      { siteId: MARKET_A },
    );
  });

  it("marks no site due when every rollup succeeds", async () => {
    await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
      siteIds: ids([STORE_A1, STORE_B1]),
    });

    expect(markDueNowSpy).not.toHaveBeenCalled();
  });

  /*
   * The stale-rollup sweep's sites (#12374): each due by itself, as each
   * site above it is, so each is rolled up without them.
   */
  it("rolls each site to roll up by itself without the sites above it, after the walk, once", async () => {
    const run: SiteRollupRun =
      await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
        siteIds: ids([STORE_A1]),
        siteIdsAlone: ids([STORE_B1, MARKET_A, STORE_B1]),
      });

    // Market A is in the walk already; store B1 once, and not market B or the root again.
    expect(rolledUp()).toEqual([STORE_A1, MARKET_A, ROOT, STORE_B1]);
    expect(run).toEqual({ rolledUp: 4, notReached: [], notReachedAlone: [] });
    // Only the walk's site has the sites above it looked up.
    expect(ancestorSpy).toHaveBeenCalledTimes(1);
  });

  it("reads no site above the sites to roll up by themselves", async () => {
    await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
      siteIds: [],
      siteIdsAlone: ids([STORE_A1, STORE_B1]),
    });

    expect(rolledUp()).toEqual([STORE_A1, STORE_B1]);
    expect(ancestorSpy).not.toHaveBeenCalled();
  });

  it("returns the sites to roll up by themselves that the deadline left, apart", async () => {
    const deadline: JobDeadline = new JobDeadline();

    rollupSpy.mockImplementation((async (siteId: ObjectID): Promise<void> => {
      if (siteId.toString() === STORE_B1) {
        deadline.end();
      }
    }) as never);

    const run: SiteRollupRun =
      await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
        siteIds: ids([STORE_A1]),
        siteIdsAlone: ids([STORE_B1, STORE_A2]),
        deadline: deadline,
      });

    expect(rolledUp()).toEqual([STORE_A1, MARKET_A, ROOT, STORE_B1]);
    expect(run).toEqual({
      rolledUp: 4,
      notReached: [],
      notReachedAlone: ids([STORE_A2]),
    });
  });

  it("returns every site to roll up by itself when the deadline passes in the walk", async () => {
    const deadline: JobDeadline = new JobDeadline();

    rollupSpy.mockImplementation((async (siteId: ObjectID): Promise<void> => {
      if (siteId.toString() === STORE_A1) {
        deadline.end();
      }
    }) as never);

    const run: SiteRollupRun =
      await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
        siteIds: ids([STORE_A1]),
        siteIdsAlone: ids([STORE_B1]),
        deadline: deadline,
      });

    expect(rolledUp()).toEqual([STORE_A1]);
    expect(run).toEqual({
      rolledUp: 1,
      notReached: ids([MARKET_A, ROOT]),
      notReachedAlone: ids([STORE_B1]),
    });
  });

  it("rolls a site up on its own when the sites above it cannot be read", async () => {
    ancestorSpy.mockRejectedValue(new Error("database is down") as never);

    await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
      siteIds: ids([STORE_A1]),
    });

    expect(rolledUp()).toEqual([STORE_A1]);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        `could not read the sites above site ${STORE_A1}`,
      ),
      { siteId: STORE_A1 },
    );
  });

  it("stops once the deadline passes, and returns the sites not reached, which hold the sites above them", async () => {
    const deadline: JobDeadline = new JobDeadline();

    rollupSpy.mockImplementation((async (siteId: ObjectID): Promise<void> => {
      if (siteId.toString() === STORE_B1) {
        deadline.end();
      }
    }) as never);

    const run: SiteRollupRun =
      await NetworkSiteService.recomputeRollupsForSitesAndAncestors({
        siteIds: ids([STORE_A1, STORE_B1, STORE_A2]),
        deadline: deadline,
      });

    expect(rolledUp()).toEqual([STORE_A1, STORE_B1]);
    expect(run.rolledUp).toBe(2);
    expect(
      run.notReached.map((siteId: ObjectID): string => {
        return siteId.toString();
      }),
    ).toEqual([STORE_A2, MARKET_A, MARKET_B, ROOT]);
  });
});

/*
 * The sites the stale-rollup sweep rolls up (#12374): those never rolled up
 * first, then those whose next rollup is due, the longest due first. It
 * used to read every site not rolled up in ten minutes.
 */
describe("NetworkSiteService.findSitesDueForRollup", () => {
  const NOW: Date = new Date("2026-12-03T10:00:00.000Z");

  interface FindByArgs {
    query: Record<string, FindOperator<unknown>>;
    select: Record<string, unknown>;
    sort: Record<string, unknown>;
    limit: number;
    skip: number;
    props: { isRoot?: boolean };
  }

  // The SQL a Raw predicate writes for a column, with its bound values.
  function sqlOf(operator: FindOperator<unknown>, column: string): string {
    const sql: string = (operator.getSql as (alias: string) => string)(column);
    const parameters: Record<string, unknown> =
      (operator.objectLiteralParameters as Record<string, unknown>) || {};

    return Object.entries(parameters).reduce(
      (text: string, [name, value]: [string, unknown]): string => {
        return text.replace(
          `:${name}`,
          value instanceof Date ? value.toISOString() : String(value),
        );
      },
      sql,
    );
  }

  function site(id: string): NetworkSite {
    return fakeSite({ id: new ObjectID(id), _id: id });
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("asks for the sites never rolled up, the oldest first, then those due, the longest due first, each with its project", async () => {
    const neverRolledUp: NetworkSite = site(
      "d0000000-0000-4000-8000-000000000001",
    );
    const due: NetworkSite = site("d0000000-0000-4000-8000-000000000002");
    const findBy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([neverRolledUp] as never)
      .mockResolvedValueOnce([due] as never);

    expect(
      await NetworkSiteService.findSitesDueForRollup({ limit: 500, now: NOW }),
    ).toEqual([neverRolledUp, due]);

    expect(findBy).toHaveBeenCalledTimes(2);

    const first: FindByArgs = findBy.mock.calls[0]![0] as FindByArgs;
    expect(Object.keys(first.query)).toEqual(["lastRollupAt"]);
    expect(sqlOf(first.query["lastRollupAt"]!, "s")).toBe("(s IS NULL)");
    expect(first.sort).toEqual({ createdAt: SortOrder.Ascending });
    expect(first.limit).toBe(500);

    const second: FindByArgs = findBy.mock.calls[1]![0] as FindByArgs;
    expect(Object.keys(second.query).sort()).toEqual([
      "lastRollupAt",
      "nextRollupDueAt",
    ]);
    expect(sqlOf(second.query["nextRollupDueAt"]!, "s")).toBe(
      `(s <= ${NOW.toISOString()})`,
    );
    expect(sqlOf(second.query["lastRollupAt"]!, "s")).toBe("(s IS NOT NULL)");
    expect(second.sort).toEqual({ nextRollupDueAt: SortOrder.Ascending });
    // What the first left of the limit.
    expect(second.limit).toBe(499);

    for (const args of [first, second]) {
      expect(args.select).toEqual({ _id: true, projectId: true });
      expect(args.skip).toBe(0);
      expect(args.props.isRoot).toBe(true);
    }
  });

  it("reads nothing more when the sites never rolled up fill the limit", async () => {
    const sites: Array<NetworkSite> = [
      site("d0000000-0000-4000-8000-000000000003"),
      site("d0000000-0000-4000-8000-000000000004"),
    ];
    const findBy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce(sites as never);

    expect(
      await NetworkSiteService.findSitesDueForRollup({ limit: 2, now: NOW }),
    ).toEqual(sites);
    expect(findBy).toHaveBeenCalledTimes(1);
  });

  it("is empty when no site is due", async () => {
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([] as never);

    expect(
      await NetworkSiteService.findSitesDueForRollup({ limit: 500, now: NOW }),
    ).toEqual([]);
  });
});

describe("NetworkSiteService.recomputeDueRollups", () => {
  const PROJECT: ObjectID = new ObjectID(
    "b0000000-0000-4000-8000-000000000001",
  );

  let takeDueSitesAlone: jest.SpyInstance;

  beforeEach(() => {
    // The stale-rollup sweep's sites, each to roll up by itself (#12374): none, unless a test says.
    takeDueSitesAlone = jest
      .spyOn(NetworkSiteRollupQueue, "takeDueSitesAlone")
      .mockResolvedValue([] as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("rolls up the sites it takes, and is done with them", async () => {
    jest
      .spyOn(NetworkSiteRollupQueue, "takeDueSites")
      .mockResolvedValue([SITE_ID] as never);
    const rollups: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockResolvedValue({ rolledUp: 3, notReached: [] } as never);
    const finish: jest.SpyInstance = jest
      .spyOn(NetworkSiteRollupQueue, "finish")
      .mockResolvedValue(undefined as never);
    const queueJob: jest.SpyInstance = jest.spyOn(
      NetworkSiteRollupQueue,
      "queueJob",
    );
    const deadline: JobDeadline = new JobDeadline();

    expect(
      await NetworkSiteService.recomputeDueRollups({
        projectId: PROJECT,
        deadline: deadline,
      }),
    ).toEqual({ rolledUp: 3, notReached: [] });

    expect(rollups).toHaveBeenCalledWith({
      siteIds: [SITE_ID],
      siteIdsAlone: [],
      deadline: deadline,
    });
    expect(finish).toHaveBeenCalledWith({
      projectId: PROJECT,
      notReached: [],
      notReachedAlone: [],
    });
    expect(queueJob).not.toHaveBeenCalled();
  });

  it("rolls up the sites the stale-rollup sweep marked, each by itself, and puts back those it did not reach", async () => {
    const OTHER_SITE_ID: ObjectID = new ObjectID(
      "b0000000-0000-4000-8000-0000000000aa",
    );
    jest
      .spyOn(NetworkSiteRollupQueue, "takeDueSites")
      .mockResolvedValue([] as never);
    takeDueSitesAlone.mockResolvedValue([SITE_ID, OTHER_SITE_ID] as never);
    const rollups: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockResolvedValue({
        rolledUp: 1,
        notReached: [],
        notReachedAlone: [OTHER_SITE_ID],
      } as never);
    const finish: jest.SpyInstance = jest
      .spyOn(NetworkSiteRollupQueue, "finish")
      .mockResolvedValue(undefined as never);
    const queueJob: jest.SpyInstance = jest
      .spyOn(NetworkSiteRollupQueue, "queueJob")
      .mockResolvedValue(undefined as never);

    await NetworkSiteService.recomputeDueRollups({ projectId: PROJECT });

    expect(takeDueSitesAlone).toHaveBeenCalledWith(PROJECT);
    expect(rollups).toHaveBeenCalledWith({
      siteIds: [],
      siteIdsAlone: [SITE_ID, OTHER_SITE_ID],
      deadline: undefined,
    });
    expect(finish).toHaveBeenCalledWith({
      projectId: PROJECT,
      notReached: [],
      notReachedAlone: [OTHER_SITE_ID],
    });
    expect(queueJob).toHaveBeenCalledWith({
      projectId: PROJECT,
      delayInMs: 0,
    });
  });

  it("puts the sites it did not reach back, and queues the next job to run at once", async () => {
    jest
      .spyOn(NetworkSiteRollupQueue, "takeDueSites")
      .mockResolvedValue([SITE_ID] as never);
    jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockResolvedValue({
        rolledUp: 1,
        notReached: [PARENT_SITE_ID],
      } as never);
    const finish: jest.SpyInstance = jest
      .spyOn(NetworkSiteRollupQueue, "finish")
      .mockResolvedValue(undefined as never);
    const queueJob: jest.SpyInstance = jest
      .spyOn(NetworkSiteRollupQueue, "queueJob")
      .mockResolvedValue(undefined as never);

    await NetworkSiteService.recomputeDueRollups({ projectId: PROJECT });

    expect(finish).toHaveBeenCalledWith({
      projectId: PROJECT,
      notReached: [PARENT_SITE_ID],
      notReachedAlone: [],
    });
    expect(queueJob).toHaveBeenCalledWith({
      projectId: PROJECT,
      delayInMs: 0,
    });
    // Put back before the next job is queued, so it finds them.
    expect(finish.mock.invocationCallOrder[0]!).toBeLessThan(
      queueJob.mock.invocationCallOrder[0]!,
    );
  });

  it("rolls nothing up and writes nothing back when nothing is due", async () => {
    jest
      .spyOn(NetworkSiteRollupQueue, "takeDueSites")
      .mockResolvedValue([] as never);
    const rollups: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "recomputeRollupsForSitesAndAncestors",
    );
    const finish: jest.SpyInstance = jest.spyOn(
      NetworkSiteRollupQueue,
      "finish",
    );

    expect(
      await NetworkSiteService.recomputeDueRollups({ projectId: PROJECT }),
    ).toEqual({ rolledUp: 0, notReached: [] });

    expect(rollups).not.toHaveBeenCalled();
    expect(finish).not.toHaveBeenCalled();
  });

  /*
   * A maintenance window that just started or ended marks its sites due
   * from the process that changed it; this worker may hold the answer from
   * before it for up to the cache's lifetime (#12526).
   */
  it("reads which sites are under maintenance afresh before it rolls up", async () => {
    jest
      .spyOn(NetworkSiteRollupQueue, "takeDueSites")
      .mockResolvedValue([SITE_ID] as never);
    const invalidate: jest.SpyInstance = jest.spyOn(
      NetworkSiteMaintenanceSuppression,
      "invalidateCache",
    );
    const rollups: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockResolvedValue({ rolledUp: 1, notReached: [] } as never);
    jest
      .spyOn(NetworkSiteRollupQueue, "finish")
      .mockResolvedValue(undefined as never);

    await NetworkSiteService.recomputeDueRollups({ projectId: PROJECT });

    expect(invalidate).toHaveBeenCalledTimes(1);
    expect(invalidate).toHaveBeenCalledWith(PROJECT);
    expect(invalidate.mock.invocationCallOrder[0]!).toBeLessThan(
      rollups.mock.invocationCallOrder[0]!,
    );
  });

  it("leaves the cached maintenance answer alone when nothing is due", async () => {
    jest
      .spyOn(NetworkSiteRollupQueue, "takeDueSites")
      .mockResolvedValue([] as never);
    const invalidate: jest.SpyInstance = jest.spyOn(
      NetworkSiteMaintenanceSuppression,
      "invalidateCache",
    );

    await NetworkSiteService.recomputeDueRollups({ projectId: PROJECT });

    expect(invalidate).not.toHaveBeenCalled();
  });

  it("throws when the due sites cannot be read, for BullMQ to run the job again", async () => {
    jest
      .spyOn(NetworkSiteRollupQueue, "takeDueSites")
      .mockRejectedValue(new Error("Valkey is not connected") as never);
    const rollups: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "recomputeRollupsForSitesAndAncestors",
    );

    await expect(
      NetworkSiteService.recomputeDueRollups({ projectId: PROJECT }),
    ).rejects.toThrow("Valkey is not connected");
    expect(rollups).not.toHaveBeenCalled();
  });
});

describe("NetworkSiteService.getAncestorIds", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("parses ancestors (excluding the site itself) from the materialized path", async () => {
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(
        `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`,
      );

    const ancestors: Array<ObjectID> =
      await NetworkSiteService.getAncestorIds(SITE_ID);

    expect(
      ancestors.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([PARENT_SITE_ID.toString()]);
  });

  it("returns [] when the site has no path", async () => {
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(null);

    expect(await NetworkSiteService.getAncestorIds(SITE_ID)).toEqual([]);
  });
});

describe("NetworkSiteService.onBeforeUpdate (cycle rejection)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  function makeUpdateBy(parentSiteId: ObjectID | null): UpdateBy<NetworkSite> {
    return {
      query: { _id: SITE_ID.toString() },
      data: { parentSiteId: parentSiteId },
      props: { isRoot: true },
    } as unknown as UpdateBy<NetworkSite>;
  }

  it("rejects moving a site under one of its own descendants", async () => {
    const childId: ObjectID = new ObjectID(
      "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    );

    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        fakeSite({ materializedPath: `/${SITE_ID.toString()}/` }),
      ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: childId,
        _id: childId.toString(),
      }),
    );
    // The proposed parent's path contains the site being moved -> cycle.
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${SITE_ID.toString()}/${childId.toString()}/`);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(makeUpdateBy(childId)),
    ).rejects.toThrow(BadDataException);
  });

  it("rejects a site becoming its own parent", async () => {
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        fakeSite({ materializedPath: `/${SITE_ID.toString()}/` }),
      ]);
    jest
      .spyOn(NetworkSiteService, "findOneById")
      .mockResolvedValue(fakeSite({}));

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(makeUpdateBy(SITE_ID)),
    ).rejects.toThrow(BadDataException);
  });

  it("rejects a missing parent", async () => {
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([fakeSite({})]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(null);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(makeUpdateBy(PARENT_SITE_ID)),
    ).rejects.toThrow(BadDataException);
  });

  it("allows a legal move and carries the previous state forward", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([
      fakeSite({
        materializedPath: `/${SITE_ID.toString()}/`,
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: OnUpdate<NetworkSite> = await (
      NetworkSiteService as any
    ).onBeforeUpdate(makeUpdateBy(PARENT_SITE_ID));

    expect(result.carryForward.newParentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
    expect(result.carryForward.previousItems).toHaveLength(1);
  });

  it("moving to root (parentSiteId null) skips parent validation", async () => {
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        fakeSite({ materializedPath: `/x/${SITE_ID.toString()}/` }),
      ]);
    const findOneByIdSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findOneById",
    );

    const result: OnUpdate<NetworkSite> = await (
      NetworkSiteService as any
    ).onBeforeUpdate(makeUpdateBy(null));

    expect(result.carryForward.newParentPath).toBeNull();
    expect(findOneByIdSpy).not.toHaveBeenCalled();
  });

  /*
   * The dashboard's site form posts the `parentSite` RELATION, not the
   * `parentSiteId` column. A hook that watched only the column let a
   * re-parent done from the UI skip cycle detection, the same-project guard
   * and the subtree path rebase entirely - see RelationIdUtil.
   */
  it("rejects a cycle introduced through the `parentSite` relation key", async () => {
    const childId: ObjectID = new ObjectID(
      "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    );

    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        fakeSite({ materializedPath: `/${SITE_ID.toString()}/` }),
      ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: childId,
        _id: childId.toString(),
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${SITE_ID.toString()}/${childId.toString()}/`);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate({
        query: { _id: SITE_ID.toString() },
        data: { parentSite: { _id: childId.toString() } },
        props: { isRoot: true },
      } as unknown as UpdateBy<NetworkSite>),
    ).rejects.toThrow(BadDataException);
  });

  it("carries a legal move made through the `parentSite` relation key", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([
      fakeSite({
        materializedPath: `/${SITE_ID.toString()}/`,
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeUpdate({
      query: { _id: SITE_ID.toString() },
      data: { parentSite: { _id: PARENT_SITE_ID.toString() } },
      props: { isRoot: true },
    } as unknown as UpdateBy<NetworkSite>);

    expect(result.carryForward.newParentId.toString()).toBe(
      PARENT_SITE_ID.toString(),
    );
    expect(result.carryForward.newParentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });

  it("does nothing when the update does not touch parentSiteId", async () => {
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );

    const result: OnUpdate<NetworkSite> = await (
      NetworkSiteService as any
    ).onBeforeUpdate({
      query: { _id: SITE_ID.toString() },
      data: { name: "renamed" },
      props: { isRoot: true },
    } as unknown as UpdateBy<NetworkSite>);

    expect(result.carryForward).toBeNull();
    expect(findBySpy).not.toHaveBeenCalled();
  });

  it("rejects moving a site to another project", async () => {
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([fakeSite({ projectId: PROJECT_ID })]);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate({
        query: { _id: SITE_ID.toString() },
        data: { projectId: OTHER_PROJECT_ID },
        props: { isRoot: true },
      } as unknown as UpdateBy<NetworkSite>),
    ).rejects.toThrow("cannot be moved to another project");
  });

  it.each([
    ["materializedPath", `/${SITE_ID.toString()}/`],
    ["depth", 0],
  ])(
    "rejects a direct write to server-managed %s",
    async (field: string, value: string | number) => {
      const findBySpy: jest.SpyInstance = jest.spyOn(
        NetworkSiteService,
        "findBy",
      );

      await expect(
        (NetworkSiteService as any).onBeforeUpdate({
          query: { _id: SITE_ID.toString() },
          data: { [field]: value },
          props: { isRoot: true },
        } as unknown as UpdateBy<NetworkSite>),
      ).rejects.toThrow("cannot be updated directly");

      expect(findBySpy).not.toHaveBeenCalled();
    },
  );

  it("treats undefined relation properties on a model instance as omitted", async () => {
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );

    const result: OnUpdate<NetworkSite> = await (
      NetworkSiteService as any
    ).onBeforeUpdate({
      query: { _id: SITE_ID.toString() },
      data: {
        name: "renamed",
        parentSite: undefined,
        parentSiteId: undefined,
        networkSiteType: undefined,
        networkSiteTypeId: undefined,
      },
      props: { isRoot: true },
    } as unknown as UpdateBy<NetworkSite>);

    expect(result.carryForward).toBeNull();
    expect(findBySpy).not.toHaveBeenCalled();
  });
});

/*
 * onBeforeUpdate runs BEFORE DatabaseService applies tenant scoping to the
 * query, so a root read of the query as sent would hand the hook another
 * project's row - which onUpdateSuccess would then rewrite even though the
 * scoped UPDATE matched nothing. The hook reads the sites the caller may
 * write instead (DatabaseService.findRowsAndHoldUpdateToThem).
 */
describe("NetworkSiteService.onBeforeUpdate (tenant scoping)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * The read of the rows the caller's update may write, which the update
   * path makes before the hooks: the site the update names
   * (stubRowsCallerMayWrite).
   */
  beforeEach(() => {
    stubRowsCallerMayWrite(NetworkSiteService, () => {
      return [fakeSite({})];
    });
  });

  function makeTenantUpdateBy(
    parentSiteId: ObjectID | null,
  ): UpdateBy<NetworkSite> {
    return {
      query: { _id: SITE_ID.toString() },
      data: { parentSiteId: parentSiteId },
      props: { tenantId: PROJECT_ID },
    } as unknown as UpdateBy<NetworkSite>;
  }

  it("reads the previous items among the sites the caller may write, in their project", async () => {
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([]);

    await (NetworkSiteService as any).onBeforeUpdate(makeTenantUpdateBy(null));

    // The sites the caller may write, found in their project.
    const writable: any = readsOfRowsCallerMayWrite(NetworkSiteService)[0]!;
    expect(writable.query._id).toBe(SITE_ID.toString());
    expect(writable.query.projectId.toString()).toBe(PROJECT_ID.toString());

    // Then those, by id.
    expect(findBySpy).toHaveBeenCalledTimes(1);
    const query: any = findBySpy.mock.calls[0]![0].query;
    expect(query).toEqual({ _id: SITE_ID.toString() });
  });

  /*
   * The detach case has no parent to compare against, so it used to skip
   * every project check while still carrying the victim row forward.
   */
  it("rejects a parentSiteId:null detach of a site in another project", async () => {
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([
      fakeSite({
        projectId: OTHER_PROJECT_ID,
        materializedPath: `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`,
      }),
    ]);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(makeTenantUpdateBy(null)),
    ).rejects.toThrow(BadDataException);
  });

  it("rejects a re-parent of a site in another project", async () => {
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        fakeSite({ projectId: OTHER_PROJECT_ID, materializedPath: null }),
      ]);
    const findOneByIdSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findOneById",
    );

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTenantUpdateBy(PARENT_SITE_ID),
      ),
    ).rejects.toThrow(BadDataException);

    // Rejected before the parent is even resolved.
    expect(findOneByIdSpy).not.toHaveBeenCalled();
  });

  it("allows a detach of a site inside the caller's project", async () => {
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([
      fakeSite({
        materializedPath: `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`,
      }),
    ]);

    const result: OnUpdate<NetworkSite> = await (
      NetworkSiteService as any
    ).onBeforeUpdate(makeTenantUpdateBy(null));

    expect(result.carryForward.previousItems).toHaveLength(1);
    expect(result.carryForward.newParentPath).toBeNull();
  });

  it("reads the same limit and skip window that the bulk update will write", async () => {
    // A teammate's rows: the ones they may write, in the update's window.
    const rowsCallerMayWrite: jest.SpyInstance = stubRowsCallerMayWrite(
      NetworkSiteService,
      () => {
        return [];
      },
    );

    await (NetworkSiteService as any).onBeforeUpdate({
      query: {},
      data: { parentSiteId: null },
      limit: 7,
      skip: 3,
      props: { tenantId: PROJECT_ID },
    } as unknown as UpdateBy<NetworkSite>);

    expect(rowsCallerMayWrite.mock.calls[0]![0].limit).toBe(7);
    expect(rowsCallerMayWrite.mock.calls[0]![0].skip).toBe(3);

    // OneUptime's: the update's own query, in the same window.
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([]);

    await (NetworkSiteService as any).onBeforeUpdate({
      query: {},
      data: { parentSiteId: null },
      limit: 7,
      skip: 3,
      props: { isRoot: true, tenantId: PROJECT_ID },
    } as unknown as UpdateBy<NetworkSite>);

    expect(findBySpy.mock.calls[0]![0].limit).toBe(7);
    expect(findBySpy.mock.calls[0]![0].skip).toBe(3);
  });
});

describe("NetworkSiteService.onBeforeCreate (cross-project parent guard)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("rejects a parent that belongs to another project", async () => {
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        projectId: OTHER_PROJECT_ID,
      }),
    );

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          parentSiteId: PARENT_SITE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(BadDataException);
  });

  it("rejects a foreign parent given as the `parentSite` relation", async () => {
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        projectId: OTHER_PROJECT_ID,
      }),
    );

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          parentSite: { _id: PARENT_SITE_ID.toString() },
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(BadDataException);
  });

  it("carries the parent path forward for a same-project parent", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        parentSiteId: PARENT_SITE_ID,
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });
});

describe("NetworkSiteService site-type hierarchy enforcement on create", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("allows a root type without a parent when the type arrives as a relation", async () => {
    const typeLookup: jest.SpyInstance = mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID }),
    ]);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteType: { _id: ROOT_SITE_TYPE_ID.toString() },
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBeNull();
    expect(typeLookup).toHaveBeenCalledTimes(1);
    expect(typeLookup.mock.calls[0]![0].id.toString()).toBe(
      ROOT_SITE_TYPE_ID.toString(),
    );
  });

  /*
   * Regression block for GitHub issue #3744. Each of these placements was
   * refused before the placement rule was relaxed to "a parent may be any site
   * whose type is not below this one's".
   */
  it("accepts a parent of the same type", async () => {
    mockNetworkSiteTypes([fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID })]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
        parentSiteId: PARENT_SITE_ID,
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });

  it("accepts no parent for a type configured below another type", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBeNull();
  });

  it("accepts a direct parent with exactly the configured type through relation fields", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteType: { id: CHILD_SITE_TYPE_ID },
        parentSite: { _id: PARENT_SITE_ID.toString() },
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });

  // The issue's own case: a Market (nested type) under an Other (root type).
  it("accepts a parent whose type is unrelated to the configured one", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Market",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({ id: ALTERNATE_ROOT_SITE_TYPE_ID, name: "Other" }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
        parentSiteId: PARENT_SITE_ID,
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });

  it("accepts a parent that skips a configured level", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: GRANDCHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteTypeId: GRANDCHILD_SITE_TYPE_ID,
        parentSiteId: PARENT_SITE_ID,
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });

  it("accepts a parent that has no site type at all", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
        parentSiteId: PARENT_SITE_ID,
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });

  it("rejects a parent whose type sits below this site's type", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID, name: "Region" }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Market",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
    );

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
          parentSiteId: PARENT_SITE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(
      'A site of network site type "Region" cannot be placed under a site of network site type "Market", because "Market" sits below "Region" in the site type hierarchy.',
    );
  });

  it("rejects a parent whose type sits below it through a skipped level", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID, name: "Region" }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Franchisee",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({
        id: GRANDCHILD_SITE_TYPE_ID,
        name: "Market",
        parentNetworkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: GRANDCHILD_SITE_TYPE_ID,
      }),
    );

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
          parentSiteId: PARENT_SITE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow('"Market" sits below "Region"');
  });

  it("rejects a parent whose type is the unit level", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ALTERNATE_ROOT_SITE_TYPE_ID, name: "Other" }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Unit",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
        isUnitLevel: true,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
    );

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
          parentSiteId: PARENT_SITE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(
      'Sites of network site type "Unit" are unit level, so they cannot have child sites.',
    );
  });

  it("terminates on a cyclic site type catalog instead of looping forever", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: ROOT_SITE_TYPE_ID,
        parentNetworkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({ id: ALTERNATE_ROOT_SITE_TYPE_ID }),
    ]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
        parentSiteId: PARENT_SITE_ID,
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });

  it("rejects a type from another project", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: ROOT_SITE_TYPE_ID,
        projectId: OTHER_PROJECT_ID,
      }),
    ]);

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow("Network site type must belong to the same project.");
  });

  it("uses a project relation payload for cross-project validation", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: ROOT_SITE_TYPE_ID,
        projectId: OTHER_PROJECT_ID,
      }),
    ]);

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          project: { _id: PROJECT_ID.toString() },
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
        },
        props: { isRoot: true },
      }),
    ).rejects.toThrow("Network site type must belong to the same project.");
  });

  it("rejects a missing type", async () => {
    mockNetworkSiteTypes([]);

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow("Network site type not found.");
  });

  it("rejects conflicting scalar and relation references before doing lookups", async () => {
    const siteLookup: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findOneById",
    );
    const typeLookup: jest.SpyInstance = jest.spyOn(
      NetworkSiteTypeService,
      "findOneById",
    );

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
          networkSiteType: { _id: CHILD_SITE_TYPE_ID.toString() },
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(
      "Conflicting Network Site Type references were provided.",
    );

    expect(siteLookup).not.toHaveBeenCalled();
    expect(typeLookup).not.toHaveBeenCalled();
  });

  it("rejects a raw parent SQL expression instead of treating it as a clear", async () => {
    const siteLookup: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findOneById",
    );

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          parentSiteId: () => {
            return "some-parent-id";
          },
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(
      "parentSiteId cannot be set to a raw SQL expression because the network site hierarchy must be validated against an actual ID.",
    );

    expect(siteLookup).not.toHaveBeenCalled();
  });

  it("rejects a malformed non-null site type relation", async () => {
    const typeLookup: jest.SpyInstance = jest.spyOn(
      NetworkSiteTypeService,
      "findOneById",
    );

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          networkSiteType: { name: "not an id" },
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(
      "networkSiteType must contain a valid Network Site Type ID.",
    );

    expect(typeLookup).not.toHaveBeenCalled();
  });

  it("does not permit an untyped child under a parent", async () => {
    jest
      .spyOn(NetworkSiteService, "findOneById")
      .mockResolvedValue(fakeSite({ id: PARENT_SITE_ID }));

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          parentSiteId: PARENT_SITE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(
      "A network site with a parent must have a network site type.",
    );
  });
});

describe("NetworkSiteService site-type hierarchy enforcement on update", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * The read of the rows the caller's update may write, which the update
   * path makes before the hooks: the site the update names
   * (stubRowsCallerMayWrite).
   */
  beforeEach(() => {
    stubRowsCallerMayWrite(NetworkSiteService, () => {
      return [fakeSite({})];
    });
  });

  function makeTypeUpdate(
    data: Record<string, unknown>,
  ): UpdateBy<NetworkSite> {
    return {
      query: { _id: SITE_ID.toString() },
      data: data,
      props: { tenantId: PROJECT_ID },
    } as unknown as UpdateBy<NetworkSite>;
  }

  it("attaches a root-typed site to a parent of the same type", async () => {
    mockNetworkSiteTypes([fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID })]);
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID })]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeUpdate(
      makeTypeUpdate({ parentSiteId: PARENT_SITE_ID }),
    );

    expect(result.carryForward.newParentPath).toBe(
      `/${PARENT_SITE_ID.toString()}/`,
    );
  });

  // Linking an existing child to an existing parent - the second half of #3744.
  it("attaches an existing site to a parent of an unrelated type", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Market",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({ id: ALTERNATE_ROOT_SITE_TYPE_ID, name: "Other" }),
    ]);
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([fakeSite({ networkSiteTypeId: CHILD_SITE_TYPE_ID })]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeUpdate(
      makeTypeUpdate({ parentSiteId: PARENT_SITE_ID }),
    );

    expect(result.carryForward.newParentId.toString()).toBe(
      PARENT_SITE_ID.toString(),
    );
  });

  it("detaches a site whose type is configured below another type", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([
      fakeSite({
        parentSiteId: PARENT_SITE_ID,
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
    ]);

    const result: any = await (NetworkSiteService as any).onBeforeUpdate(
      makeTypeUpdate({ parentSite: null }),
    );

    expect(result.carryForward.newParentId).toBeNull();
    expect(result.carryForward.newParentPath).toBeNull();
  });

  it("rejects re-parenting a site under a site whose type sits below it", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID, name: "Region" }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Market",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID })]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: CHILD_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({ parentSiteId: PARENT_SITE_ID }),
      ),
    ).rejects.toThrow('"Market" sits below "Region"');
  });

  it("validates a type-only update against the site's existing parent", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID, name: "Region" }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Market",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([
        fakeSite({
          parentSiteId: PARENT_SITE_ID,
          networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
        }),
      ])
      .mockResolvedValueOnce([]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );

    const result: OnUpdate<NetworkSite> = await (
      NetworkSiteService as any
    ).onBeforeUpdate(makeTypeUpdate({ networkSiteTypeId: CHILD_SITE_TYPE_ID }));

    expect(result.carryForward).toBeNull();
    expect(findBySpy).toHaveBeenCalledTimes(2);
  });

  it("uses both proposed values when type and parent change together as relations", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([
        fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID }),
      ])
      .mockResolvedValueOnce([]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${PARENT_SITE_ID.toString()}/`);

    const result: any = await (NetworkSiteService as any).onBeforeUpdate(
      makeTypeUpdate({
        networkSiteType: { _id: CHILD_SITE_TYPE_ID.toString() },
        parentSite: { id: PARENT_SITE_ID },
      }),
    );

    expect(result.carryForward.newParentId.toString()).toBe(
      PARENT_SITE_ID.toString(),
    );
  });

  it("rejects a type change that would push this site below its own child", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID, name: "Region" }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Market",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    const childId: ObjectID = new ObjectID(
      "99999999-9999-4999-8999-999999999999",
    );
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([
        fakeSite({ networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID }),
      ])
      .mockResolvedValueOnce([
        fakeSite({
          id: childId,
          _id: childId.toString(),
          parentSiteId: SITE_ID,
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
        }),
      ]);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({
          networkSiteTypeId: CHILD_SITE_TYPE_ID,
        }),
      ),
    ).rejects.toThrow('"Market" sits below "Region"');
  });

  it("rejects a type change to a unit-level type while the site has children", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Unit",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
        isUnitLevel: true,
      }),
      fakeNetworkSiteType({ id: ALTERNATE_ROOT_SITE_TYPE_ID, name: "Other" }),
    ]);
    const childId: ObjectID = new ObjectID(
      "99999999-9999-4999-8999-999999999999",
    );
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([
        fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID }),
      ])
      .mockResolvedValueOnce([
        fakeSite({
          id: childId,
          _id: childId.toString(),
          parentSiteId: SITE_ID,
          networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
        }),
      ]);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({
          networkSiteTypeId: CHILD_SITE_TYPE_ID,
        }),
      ),
    ).rejects.toThrow(
      'Sites of network site type "Unit" are unit level, so they cannot have child sites.',
    );
  });

  it("allows a type change when every direct child expects the new type", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ALTERNATE_ROOT_SITE_TYPE_ID }),
      fakeNetworkSiteType({
        id: GRANDCHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
      }),
    ]);
    const childId: ObjectID = new ObjectID(
      "99999999-9999-4999-8999-999999999999",
    );
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([
        fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID }),
      ])
      .mockResolvedValueOnce([
        fakeSite({
          id: childId,
          _id: childId.toString(),
          parentSiteId: SITE_ID,
          networkSiteTypeId: GRANDCHILD_SITE_TYPE_ID,
        }),
      ]);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({
          networkSiteType: {
            _id: ALTERNATE_ROOT_SITE_TYPE_ID.toString(),
          },
        }),
      ),
    ).resolves.toMatchObject({ carryForward: null });

    const childQuery: any = findBySpy.mock.calls[1]![0].query;
    expect(childQuery.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(childQuery.parentSiteId.toString()).toBe(SITE_ID.toString());
  });

  it("pages past a full batch so wide sites cannot hide invalid direct children", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID, name: "Region" }),
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        name: "Market",
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
      fakeNetworkSiteType({ id: ALTERNATE_ROOT_SITE_TYPE_ID, name: "Other" }),
    ]);
    /*
     * Every child on page one is fine under the relaxed rule; the one that
     * inverts the hierarchy is alone on page two, so only a loop that keeps
     * reading finds it.
     */
    const child: NetworkSite = fakeSite({
      id: new ObjectID("99999999-9999-4999-8999-999999999999"),
      networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
    });
    const childReadSkips: Array<number> = [];
    const invalidChildOnSecondPage: NetworkSite = fakeSite({
      id: new ObjectID("aaaaaaaa-1111-4111-8111-111111111111"),
      networkSiteTypeId: ROOT_SITE_TYPE_ID,
    });
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockImplementation((input: any) => {
        if (input.query._id) {
          return Promise.resolve([
            fakeSite({ networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID }),
          ]);
        }

        childReadSkips.push(input.skip);
        if (input.skip === 0) {
          return Promise.resolve(
            Array.from({ length: input.limit }, () => {
              return child;
            }),
          );
        }

        return Promise.resolve([invalidChildOnSecondPage]);
      });

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({
          networkSiteTypeId: CHILD_SITE_TYPE_ID,
        }),
      ),
    ).rejects.toThrow('"Market" sits below "Region"');

    expect(findBySpy).toHaveBeenCalledTimes(3);
    expect(childReadSkips).toEqual([0, 1000]);
  });

  it("rejects clearing a site's type while it still has direct children", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: CHILD_SITE_TYPE_ID,
        parentNetworkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    ]);
    const childId: ObjectID = new ObjectID(
      "99999999-9999-4999-8999-999999999999",
    );
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([
        fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID }),
      ])
      .mockResolvedValueOnce([
        fakeSite({
          id: childId,
          _id: childId.toString(),
          networkSiteTypeId: CHILD_SITE_TYPE_ID,
        }),
      ]);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({ networkSiteTypeId: null }),
      ),
    ).rejects.toThrow(
      "A network site with child sites must have a network site type.",
    );
  });

  it("rejects a type-only update to a foreign-project type", async () => {
    mockNetworkSiteTypes([
      fakeNetworkSiteType({
        id: ALTERNATE_ROOT_SITE_TYPE_ID,
        projectId: OTHER_PROJECT_ID,
      }),
    ]);
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID })]);

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({
          networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID,
        }),
      ),
    ).rejects.toThrow("Network site type must belong to the same project.");
  });

  it("rejects conflicting parent spellings before hierarchy reads", async () => {
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({
          parentSiteId: PARENT_SITE_ID,
          parentSite: { _id: SITE_ID.toString() },
        }),
      ),
    ).rejects.toThrow("Conflicting Parent Site references were provided.");

    expect(findBySpy).not.toHaveBeenCalled();
  });

  it("rejects a raw site-type SQL expression before hierarchy reads", async () => {
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({
          networkSiteTypeId: () => {
            return "some-type-id";
          },
        }),
      ),
    ).rejects.toThrow(
      "networkSiteTypeId cannot be set to a raw SQL expression because the network site hierarchy must be validated against an actual ID.",
    );

    expect(findBySpy).not.toHaveBeenCalled();
  });

  it("rejects a malformed non-null parent relation before hierarchy reads", async () => {
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );

    await expect(
      (NetworkSiteService as any).onBeforeUpdate(
        makeTypeUpdate({ parentSite: { name: "not an id" } }),
      ),
    ).rejects.toThrow("parentSite must contain a valid Parent Site ID.");

    expect(findBySpy).not.toHaveBeenCalled();
  });

  it("does not re-query direct children for a no-op type write", async () => {
    mockNetworkSiteTypes([fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID })]);
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID })]);

    await (NetworkSiteService as any).onBeforeUpdate(
      makeTypeUpdate({ networkSiteTypeId: ROOT_SITE_TYPE_ID }),
    );

    expect(findBySpy).toHaveBeenCalledTimes(1);
  });
});

/*
 * materializedPath is varchar(500) and each segment costs 37 characters, so a
 * path holds 13 ids. The old placement rule bounded depth for free by pinning
 * a site's depth to its type's depth in the catalog. Nothing pins it now, so
 * the bound is enforced here - and it has to be enforced BEFORE the write,
 * because the subtree rebase that would overflow the column runs after the
 * parent change has already been committed.
 */
describe("NetworkSiteService hierarchy depth bound", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * The read of the rows the caller's update may write, which the update
   * path makes before the hooks: the site the update names
   * (stubRowsCallerMayWrite).
   */
  beforeEach(() => {
    stubRowsCallerMayWrite(NetworkSiteService, () => {
      return [fakeSite({})];
    });
  });

  function pathOfSegments(count: number): string {
    return `/${Array.from(
      { length: count },
      (_unused: unknown, index: number) => {
        return new ObjectID(
          `eeeeeeee-eeee-4eee-8eee-${index.toString().padStart(12, "0")}`,
        ).toString();
      },
    ).join("/")}/`;
  }

  function mockRootTypedParent(): void {
    mockNetworkSiteTypes([fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID })]);
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
  }

  it("accepts a create that lands on the last usable level", async () => {
    mockRootTypedParent();
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(pathOfSegments(12));

    const result: any = await (NetworkSiteService as any).onBeforeCreate({
      data: {
        projectId: PROJECT_ID,
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
        parentSiteId: PARENT_SITE_ID,
      },
      props: { tenantId: PROJECT_ID },
    });

    expect(result.carryForward.parentPath).toBe(pathOfSegments(12));
  });

  it("rejects a create one level past what the stored path can hold", async () => {
    mockRootTypedParent();
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(pathOfSegments(13));

    await expect(
      (NetworkSiteService as any).onBeforeCreate({
        data: {
          projectId: PROJECT_ID,
          networkSiteTypeId: ROOT_SITE_TYPE_ID,
          parentSiteId: PARENT_SITE_ID,
        },
        props: { tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow("can be at most 13 levels deep");
  });

  /*
   * The moved site takes its whole subtree with it, so the deepest row under
   * it is what decides whether the move fits - not the site's own new depth.
   */
  it("measures the moved subtree, not just the moved site", async () => {
    mockNetworkSiteTypes([fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID })]);
    const ownPath: string = `/${SITE_ID.toString()}/`;
    const deepestDescendantPath: string = `${ownPath}${new ObjectID(
      "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
    ).toString()}/${new ObjectID(
      "dddddddd-dddd-4ddd-8ddd-ddddddddddde",
    ).toString()}/`;

    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockImplementation((input: any) => {
        if (input.query.materializedPath) {
          return Promise.resolve([
            fakeSite({ materializedPath: deepestDescendantPath }),
          ]);
        }

        return Promise.resolve([
          fakeSite({
            networkSiteTypeId: ROOT_SITE_TYPE_ID,
            materializedPath: ownPath,
          }),
        ]);
      });
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    // Eleven ancestors + the moved site + its two levels = fourteen.
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(pathOfSegments(11));

    await expect(
      (NetworkSiteService as any).onBeforeUpdate({
        query: { _id: SITE_ID.toString() },
        data: { parentSiteId: PARENT_SITE_ID },
        props: { tenantId: PROJECT_ID },
      } as unknown as UpdateBy<NetworkSite>),
    ).rejects.toThrow("can be at most 13 levels deep");
  });

  it("allows the same move when the subtree ends one level higher", async () => {
    mockNetworkSiteTypes([fakeNetworkSiteType({ id: ROOT_SITE_TYPE_ID })]);
    const ownPath: string = `/${SITE_ID.toString()}/`;
    const deepestDescendantPath: string = `${ownPath}${new ObjectID(
      "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
    ).toString()}/`;

    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockImplementation((input: any) => {
        if (input.query.materializedPath) {
          return Promise.resolve([
            fakeSite({ materializedPath: deepestDescendantPath }),
          ]);
        }

        return Promise.resolve([
          fakeSite({
            networkSiteTypeId: ROOT_SITE_TYPE_ID,
            materializedPath: ownPath,
          }),
        ]);
      });
    jest.spyOn(NetworkSiteService, "findOneById").mockResolvedValue(
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        networkSiteTypeId: ROOT_SITE_TYPE_ID,
      }),
    );
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(pathOfSegments(11));

    const result: any = await (NetworkSiteService as any).onBeforeUpdate({
      query: { _id: SITE_ID.toString() },
      data: { parentSiteId: PARENT_SITE_ID },
      props: { tenantId: PROJECT_ID },
    } as unknown as UpdateBy<NetworkSite>);

    expect(result.carryForward.newParentPath).toBe(pathOfSegments(11));
  });

  it("does not read the subtree when the site is being detached", async () => {
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([
        fakeSite({ materializedPath: `/${SITE_ID.toString()}/` }),
      ]);

    await (NetworkSiteService as any).onBeforeUpdate({
      query: { _id: SITE_ID.toString() },
      data: { parentSiteId: null },
      props: { tenantId: PROJECT_ID },
    } as unknown as UpdateBy<NetworkSite>);

    expect(findBySpy).toHaveBeenCalledTimes(1);
  });
});

describe("NetworkSiteService.onUpdateSuccess (subtree rebase)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("rebases the moved site and every descendant, then refreshes both chains", async () => {
    const childId: ObjectID = new ObjectID(
      "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    );
    const oldParentId: ObjectID = PARENT_SITE_ID;
    const newParentId: ObjectID = new ObjectID(
      "ffffffff-ffff-4fff-8fff-ffffffffffff",
    );

    const oldPath: string = `/${oldParentId.toString()}/${SITE_ID.toString()}/`;
    const oldChildPath: string = `${oldPath}${childId.toString()}/`;

    const updateColumnsSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([
      // The prefix query matches the moved site itself and its child.
      fakeSite({ materializedPath: oldPath }),
      fakeSite({
        id: childId,
        _id: childId.toString(),
        materializedPath: oldChildPath,
      }),
    ]);
    const rollupSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
      .mockResolvedValue(undefined as never);
    const inlineRollups: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "recomputeRollupForSite",
    );

    const onUpdate: OnUpdate<NetworkSite> = {
      updateBy: {
        query: { _id: SITE_ID.toString() },
        data: { parentSiteId: newParentId },
        props: { isRoot: true },
      } as unknown as UpdateBy<NetworkSite>,
      carryForward: {
        previousItems: [
          fakeSite({
            materializedPath: oldPath,
            parentSiteId: oldParentId,
          }),
        ],
        newParentId: newParentId,
        newParentPath: `/${newParentId.toString()}/`,
      },
    };

    await (NetworkSiteService as any).onUpdateSuccess(onUpdate, [SITE_ID]);

    const newPath: string = `/${newParentId.toString()}/${SITE_ID.toString()}/`;

    // Moved site rewritten...
    const selfUpdate: any = updateColumnsSpy.mock.calls.find((call: any) => {
      return call[0].id.toString() === SITE_ID.toString();
    });
    expect(selfUpdate[0].data.materializedPath).toBe(newPath);
    expect(selfUpdate[0].data.depth).toBe(1);

    // ...and the descendant rebased under the new prefix.
    const childUpdate: any = updateColumnsSpy.mock.calls.find((call: any) => {
      return call[0].id.toString() === childId.toString();
    });
    expect(childUpdate[0].data.materializedPath).toBe(
      `${newPath}${childId.toString()}/`,
    );
    expect(childUpdate[0].data.depth).toBe(2);

    /*
     * Rollups: the moved site's new chain + the old parent's chain, asked of
     * the project's rollup job once the tree is rewritten (#12526) - none
     * rolled up here.
     */
    expect(rollupSpy).toHaveBeenCalledTimes(1);
    expect(rollupSpy).toHaveBeenCalledWith([
      { projectId: PROJECT_ID, siteId: SITE_ID },
      { projectId: PROJECT_ID, siteId: oldParentId },
    ]);
    expect(rollupSpy.mock.invocationCallOrder[0]!).toBeGreaterThan(
      updateColumnsSpy.mock.invocationCallOrder[
        updateColumnsSpy.mock.invocationCallOrder.length - 1
      ]!,
    );
    expect(inlineRollups).not.toHaveBeenCalled();
  });

  it("pages from the old prefix until a subtree larger than one batch is fully rebased", async () => {
    const newParentId: ObjectID = new ObjectID(
      "ffffffff-ffff-4fff-8fff-ffffffffffff",
    );
    const oldPath: string = `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`;
    const firstBatch: Array<NetworkSite> = Array.from(
      { length: 1000 },
      (): NetworkSite => {
        const id: ObjectID = ObjectID.generate();
        return fakeSite({
          id,
          _id: id.toString(),
          materializedPath: `${oldPath}${id.toString()}/`,
        });
      },
    );
    const finalId: ObjectID = ObjectID.generate();
    const finalSite: NetworkSite = fakeSite({
      id: finalId,
      _id: finalId.toString(),
      materializedPath: `${oldPath}${finalId.toString()}/`,
    });
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce(firstBatch)
      .mockResolvedValueOnce([finalSite]);
    const updateColumnsSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
      .mockResolvedValue(undefined as never);

    await (NetworkSiteService as any).onUpdateSuccess(
      {
        updateBy: {
          query: { _id: SITE_ID.toString() },
          data: { parentSiteId: newParentId },
          props: { isRoot: true },
        },
        carryForward: {
          previousItems: [
            fakeSite({
              materializedPath: oldPath,
              parentSiteId: PARENT_SITE_ID,
            }),
          ],
          newParentId,
          newParentPath: `/${newParentId.toString()}/`,
        },
      },
      [SITE_ID],
    );

    expect(findBySpy).toHaveBeenCalledTimes(2);
    expect(findBySpy.mock.calls[0]![0]).toEqual(
      expect.objectContaining({ limit: 1000, skip: 0 }),
    );
    expect(findBySpy.mock.calls[1]![0]).toEqual(
      expect.objectContaining({ limit: 1000, skip: 0 }),
    );
    expect(updateColumnsSpy).toHaveBeenCalledTimes(1002);
    expect(updateColumnsSpy).toHaveBeenCalledWith(
      expect.objectContaining({ id: finalId }),
    );
  });

  it("processes overlapping bulk move roots deepest-first", async () => {
    const descendantId: ObjectID = ObjectID.generate();
    const ancestorPath: string = `/${SITE_ID.toString()}/`;
    const descendantPath: string = `${ancestorPath}${descendantId.toString()}/`;
    const updateColumnsSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([]);
    const rollupSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
      .mockResolvedValue(undefined as never);

    await (NetworkSiteService as any).onUpdateSuccess(
      {
        updateBy: {
          query: {},
          data: { parentSiteId: PARENT_SITE_ID },
          props: { isRoot: true },
        },
        carryForward: {
          previousItems: [
            fakeSite({ materializedPath: ancestorPath }),
            fakeSite({
              id: descendantId,
              _id: descendantId.toString(),
              parentSiteId: SITE_ID,
              materializedPath: descendantPath,
            }),
          ],
          newParentId: PARENT_SITE_ID,
          newParentPath: `/${PARENT_SITE_ID.toString()}/`,
        },
      },
      [SITE_ID, descendantId],
    );

    expect(updateColumnsSpy.mock.calls[0]![0].id.toString()).toBe(
      descendantId.toString(),
    );
    expect(updateColumnsSpy.mock.calls[1]![0].id.toString()).toBe(
      SITE_ID.toString(),
    );

    /*
     * One request for every chain the moves changed, made once both are
     * written (#12526): the job rolls the shared sites up once, in the tree
     * as it now is.
     */
    expect(rollupSpy).toHaveBeenCalledTimes(1);
    expect(rollupSpy).toHaveBeenCalledWith([
      { projectId: PROJECT_ID, siteId: descendantId },
      { projectId: PROJECT_ID, siteId: SITE_ID },
      { projectId: PROJECT_ID, siteId: SITE_ID },
    ]);
  });

  it("logs a request for the moved sites' rollups that fails, and the move stands", async () => {
    const newParentId: ObjectID = new ObjectID(
      "ffffffff-ffff-4fff-8fff-ffffffffffff",
    );
    const updateColumnsSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
      .mockRejectedValue(new Error("Valkey is down") as never);
    const errorLog: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {
        return undefined;
      });

    await expect(
      (NetworkSiteService as any).onUpdateSuccess(
        {
          updateBy: {
            query: { _id: SITE_ID.toString() },
            data: { parentSiteId: newParentId },
            props: { isRoot: true },
          },
          carryForward: {
            previousItems: [
              fakeSite({
                materializedPath: `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`,
                parentSiteId: PARENT_SITE_ID,
              }),
            ],
            newParentId,
            newParentPath: `/${newParentId.toString()}/`,
          },
        },
        [SITE_ID],
      ),
    ).resolves.toBeDefined();

    expect(updateColumnsSpy).toHaveBeenCalledWith(
      expect.objectContaining({ id: SITE_ID }),
    );
    expect(errorLog).toHaveBeenCalledWith(
      expect.stringContaining(
        "could not ask for the rollups after a site move: Error: Valkey is down",
      ),
      {
        siteIds: `${SITE_ID.toString()},${PARENT_SITE_ID.toString()}`,
      },
    );
  });

  /*
   * DatabaseService calls onUpdateSuccess even when the tenant-scoped UPDATE
   * matched zero rows. Nothing may be written for a row the UPDATE did not
   * touch - otherwise a cross-project id in the query rewrites the victim's
   * path and rollup while its parentSiteId column stays untouched.
   */
  it("writes nothing for sites the scoped update did not match", async () => {
    const updateColumnsSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "updateColumnsByIdWithoutHooks",
    );
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );
    const rollupSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "requestRollupsForSitesAndAncestors",
    );

    await (NetworkSiteService as any).onUpdateSuccess(
      {
        updateBy: {
          query: { _id: SITE_ID.toString() },
          data: { parentSiteId: null },
          props: { tenantId: PROJECT_ID },
        } as unknown as UpdateBy<NetworkSite>,
        carryForward: {
          previousItems: [
            fakeSite({
              projectId: OTHER_PROJECT_ID,
              parentSiteId: PARENT_SITE_ID,
              materializedPath: `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`,
            }),
          ],
          newParentId: null,
          newParentPath: null,
        },
      },
      [], // the scoped UPDATE matched nothing
    );

    expect(updateColumnsSpy).not.toHaveBeenCalled();
    expect(findBySpy).not.toHaveBeenCalled();
    expect(rollupSpy).not.toHaveBeenCalled();
  });

  it("is a no-op without a parent-change carryForward", async () => {
    const updateColumnsSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "updateColumnsByIdWithoutHooks",
    );

    await (NetworkSiteService as any).onUpdateSuccess(
      {
        updateBy: {
          query: {},
          data: { name: "renamed" },
          props: { isRoot: true },
        },
        carryForward: null,
      },
      [SITE_ID],
    );

    expect(updateColumnsSpy).not.toHaveBeenCalled();
  });
});

describe("NetworkSiteService.onMonitorStatusChanged", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  const MONITOR_ID: ObjectID = new ObjectID(
    "99999999-9999-4999-8999-999999999999",
  );

  function fakeNetworkDeviceMonitor(deviceIds: Array<string>): Monitor {
    return {
      id: MONITOR_ID,
      monitorType: MonitorType.NetworkDevice,
      monitorSteps: {
        data: {
          monitorStepsInstanceArray: deviceIds.map((deviceId: string) => {
            return {
              data: {
                networkDeviceMonitor: { networkDeviceId: deviceId },
              },
            };
          }),
        },
      },
    } as unknown as Monitor;
  }

  // The site ids a spied call was handed, sorted.
  function siteIdsOf(call: Array<any>): Array<string> {
    return call[0].siteIds
      .map((siteId: ObjectID) => {
        return siteId.toString();
      })
      .sort();
  }

  /*
   * Two devices of the monitor, at two sites. With Valkey up the sites are
   * marked due for the project's rollup job (#12355). Valkey is not
   * connected in this suite, so the bridge rolls them up itself unless a
   * test stubs NetworkSiteRollupQueue.markDue.
   */
  function twoDevicesAtTwoSites(): {
    stampSpy: jest.SpyInstance;
    otherSiteId: ObjectID;
  } {
    const secondDeviceId: ObjectID = new ObjectID(
      "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
    );
    const otherSiteId: ObjectID = new ObjectID(
      "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    );

    jest
      .spyOn(MonitorService, "findBy")
      .mockResolvedValue([
        fakeNetworkDeviceMonitor([
          DEVICE_ID.toString(),
          secondDeviceId.toString(),
        ]),
      ]);
    jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue([
      { id: DEVICE_ID, siteId: SITE_ID },
      { id: secondDeviceId, siteId: otherSiteId },
    ] as unknown as Array<NetworkDevice>);

    const stampSpy: jest.SpyInstance = jest
      .spyOn(NetworkDeviceService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);

    return { stampSpy, otherSiteId };
  }

  it("stamps referenced devices, and without Valkey rolls up each distinct site and the sites above them, together", async () => {
    const { stampSpy, otherSiteId } = twoDevicesAtTwoSites();
    const rollupSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockResolvedValue({ rolledUp: 0, notReached: [] } as never);

    await NetworkSiteService.onMonitorStatusChanged({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_ID],
      monitorStatusId: OFFLINE_STATUS_ID,
    });

    expect(stampSpy).toHaveBeenCalledTimes(2);
    for (const call of stampSpy.mock.calls) {
      expect((call[0] as any).data.currentMonitorStatusId.toString()).toBe(
        OFFLINE_STATUS_ID.toString(),
      );
    }

    expect(rollupSpy).toHaveBeenCalledTimes(1);
    expect(siteIdsOf(rollupSpy.mock.calls[0]!)).toEqual(
      [SITE_ID.toString(), otherSiteId.toString()].sort(),
    );
  });

  it("marks each distinct site due for the project's rollup job, and rolls none up itself (#12355)", async () => {
    const { stampSpy, otherSiteId } = twoDevicesAtTwoSites();
    const markDue: jest.SpyInstance = jest
      .spyOn(NetworkSiteRollupQueue, "markDue")
      .mockResolvedValue(true as never);
    const rollupSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "recomputeRollupsForSitesAndAncestors",
    );
    const siteRollupSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "recomputeRollupForSite",
    );
    const healthReadSpy: jest.SpyInstance = jest.spyOn(
      NetworkDeviceService,
      "getHealthGroupsForSites",
    );

    await NetworkSiteService.onMonitorStatusChanged({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_ID],
      monitorStatusId: OFFLINE_STATUS_ID,
    });

    // The devices are stamped first: the job reads what they now say.
    expect(stampSpy).toHaveBeenCalledTimes(2);
    expect(stampSpy.mock.invocationCallOrder[1]!).toBeLessThan(
      markDue.mock.invocationCallOrder[0]!,
    );

    expect(markDue).toHaveBeenCalledTimes(1);
    expect(markDue.mock.calls[0]![0].projectId.toString()).toBe(
      PROJECT_ID.toString(),
    );
    expect(siteIdsOf(markDue.mock.calls[0]!)).toEqual(
      [SITE_ID.toString(), otherSiteId.toString()].sort(),
    );

    expect(rollupSpy).not.toHaveBeenCalled();
    expect(siteRollupSpy).not.toHaveBeenCalled();
    expect(healthReadSpy).not.toHaveBeenCalled();
  });

  it("rolls the sites up itself when they cannot be marked due", async () => {
    twoDevicesAtTwoSites();
    jest
      .spyOn(NetworkSiteRollupQueue, "markDue")
      .mockResolvedValue(false as never);
    const rollupSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockResolvedValue({ rolledUp: 0, notReached: [] } as never);

    await NetworkSiteService.onMonitorStatusChanged({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_ID],
      monitorStatusId: OFFLINE_STATUS_ID,
    });

    expect(rollupSpy).toHaveBeenCalledTimes(1);
  });

  it("deduplicates devices that share a site", async () => {
    const secondDeviceId: ObjectID = new ObjectID(
      "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
    );

    jest
      .spyOn(MonitorService, "findBy")
      .mockResolvedValue([
        fakeNetworkDeviceMonitor([
          DEVICE_ID.toString(),
          secondDeviceId.toString(),
        ]),
      ]);
    jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue([
      { id: DEVICE_ID, siteId: SITE_ID },
      { id: secondDeviceId, siteId: SITE_ID },
    ] as unknown as Array<NetworkDevice>);
    jest
      .spyOn(NetworkDeviceService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    const rollupSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockResolvedValue({ rolledUp: 0, notReached: [] } as never);

    await NetworkSiteService.onMonitorStatusChanged({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_ID],
      monitorStatusId: OFFLINE_STATUS_ID,
    });

    expect(rollupSpy).toHaveBeenCalledTimes(1);
    expect(siteIdsOf(rollupSpy.mock.calls[0]!)).toEqual([SITE_ID.toString()]);
  });

  it("still stamps devices that have no site (rollup skipped)", async () => {
    jest
      .spyOn(MonitorService, "findBy")
      .mockResolvedValue([fakeNetworkDeviceMonitor([DEVICE_ID.toString()])]);
    jest
      .spyOn(NetworkDeviceService, "findBy")
      .mockResolvedValue([
        { id: DEVICE_ID },
      ] as unknown as Array<NetworkDevice>);
    const stampSpy: jest.SpyInstance = jest
      .spyOn(NetworkDeviceService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    const rollupSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "recomputeRollupsForSitesAndAncestors",
    );
    const markDue: jest.SpyInstance = jest.spyOn(
      NetworkSiteRollupQueue,
      "markDue",
    );

    await NetworkSiteService.onMonitorStatusChanged({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_ID],
      monitorStatusId: OFFLINE_STATUS_ID,
    });

    expect(stampSpy).toHaveBeenCalledTimes(1);
    expect(rollupSpy).not.toHaveBeenCalled();
    expect(markDue).not.toHaveBeenCalled();
  });

  it("does nothing when the monitors are not NetworkDevice monitors", async () => {
    jest.spyOn(MonitorService, "findBy").mockResolvedValue([]);
    /*
     * A device can be bound to a monitor either through a NetworkDevice
     * monitor's steps or directly by its own monitorId column, so the service
     * still asks NetworkDeviceService for devices carrying these monitorIds.
     * When that also comes back empty there is genuinely nothing to act on.
     */
    jest
      .spyOn(NetworkDeviceService, "findBy")
      .mockResolvedValue([] as unknown as Array<NetworkDevice>);
    const stampSpy: jest.SpyInstance = jest.spyOn(
      NetworkDeviceService,
      "updateColumnsByIdWithoutHooks",
    );
    const rollupSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "recomputeRollupsForSitesAndAncestors",
    );
    const markDue: jest.SpyInstance = jest.spyOn(
      NetworkSiteRollupQueue,
      "markDue",
    );

    await NetworkSiteService.onMonitorStatusChanged({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_ID],
      monitorStatusId: OFFLINE_STATUS_ID,
    });

    // No device resolved, so nothing is stamped and no rollup is recomputed.
    expect(stampSpy).not.toHaveBeenCalled();
    expect(rollupSpy).not.toHaveBeenCalled();
    expect(markDue).not.toHaveBeenCalled();
  });

  it("NEVER throws - a failing lookup is logged, not propagated", async () => {
    jest
      .spyOn(MonitorService, "findBy")
      .mockRejectedValue(new Error("database is down"));

    await expect(
      NetworkSiteService.onMonitorStatusChanged({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_ID],
        monitorStatusId: OFFLINE_STATUS_ID,
      }),
    ).resolves.toBeUndefined();
  });

  /*
   * Monitor-backed devices (monitoringMethod "Monitor") are never polled,
   * so their isReachable - the column the device list's summary tiles and
   * Status filter count and filter on in SQL - stays NULL forever unless
   * the server derives it from the bound monitor's status. These cases pin
   * that derivation: `isReachable = !MonitorStatus.isOfflineState`, read
   * from the status row ONCE per call and only when a monitor-backed
   * device is in the set, while a probe-polled device's isReachable stays
   * its own poll's to write.
   */
  describe("isReachable for monitor-backed devices", () => {
    const SECOND_DEVICE_ID: ObjectID = new ObjectID(
      "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
    );
    const THIRD_DEVICE_ID: ObjectID = new ObjectID(
      "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
    );

    function monitorBackedDevice(id: ObjectID): NetworkDevice {
      return {
        id: id,
        siteId: SITE_ID,
        monitorId: MONITOR_ID,
        monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
      } as unknown as NetworkDevice;
    }

    function probePolledDevice(
      id: ObjectID,
      monitoringMethod: string | undefined,
    ): NetworkDevice {
      return {
        id: id,
        siteId: SITE_ID,
        monitoringMethod: monitoringMethod,
      } as unknown as NetworkDevice;
    }

    function fakeStatus(isOfflineState: boolean): MonitorStatus {
      return {
        id: OFFLINE_STATUS_ID,
        _id: OFFLINE_STATUS_ID.toString(),
        isOfflineState: isOfflineState,
      } as unknown as MonitorStatus;
    }

    function stampedData(stampSpy: jest.SpyInstance): Array<any> {
      return stampSpy.mock.calls.map((call: Array<any>) => {
        return call[0].data;
      });
    }

    /*
     * Wires the two device lookups for a "bound by monitorId" set: no
     * Network Device monitor references anything, every device comes back
     * from the monitorId query.
     */
    function mockBoundDevices(devices: Array<NetworkDevice>): {
      stamp: jest.SpyInstance;
      status: jest.SpyInstance;
    } {
      jest.spyOn(MonitorService, "findBy").mockResolvedValue([]);
      jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue(devices);
      jest
        .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
        .mockResolvedValue(undefined as never);

      const stamp: jest.SpyInstance = jest
        .spyOn(NetworkDeviceService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);
      const status: jest.SpyInstance = jest.spyOn(
        MonitorStatusService,
        "findOneBy",
      );

      return { stamp, status };
    }

    it("reads the status row once for N monitor-backed rows and stamps isReachable false for an offline status", async () => {
      const { stamp, status } = mockBoundDevices([
        monitorBackedDevice(DEVICE_ID),
        monitorBackedDevice(SECOND_DEVICE_ID),
        monitorBackedDevice(THIRD_DEVICE_ID),
      ]);
      status.mockResolvedValue(fakeStatus(true));

      await NetworkSiteService.onMonitorStatusChanged({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_ID],
        monitorStatusId: OFFLINE_STATUS_ID,
      });

      expect(status).toHaveBeenCalledTimes(1);
      const statusArgs: any = status.mock.calls[0]![0];
      expect(statusArgs.query._id.toString()).toBe(
        OFFLINE_STATUS_ID.toString(),
      );
      expect(statusArgs.query.projectId.toString()).toBe(PROJECT_ID.toString());
      expect(statusArgs.select).toEqual({ _id: true, isOfflineState: true });
      expect(statusArgs.props).toEqual({ isRoot: true });

      expect(stamp).toHaveBeenCalledTimes(3);
      for (const data of stampedData(stamp)) {
        expect(data.currentMonitorStatusId.toString()).toBe(
          OFFLINE_STATUS_ID.toString(),
        );
        expect(data.isReachable).toBe(false);
      }
    });

    it("stamps isReachable true for an operational (non-offline) status", async () => {
      const { stamp, status } = mockBoundDevices([
        monitorBackedDevice(DEVICE_ID),
      ]);
      status.mockResolvedValue(fakeStatus(false));

      await NetworkSiteService.onMonitorStatusChanged({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_ID],
        monitorStatusId: OPERATIONAL_STATUS_ID,
      });

      expect(status).toHaveBeenCalledTimes(1);
      expect(stamp).toHaveBeenCalledTimes(1);
      expect(stampedData(stamp)[0].isReachable).toBe(true);
      expect(stampedData(stamp)[0].currentMonitorStatusId.toString()).toBe(
        OPERATIONAL_STATUS_ID.toString(),
      );
    });

    /*
     * A "Degraded" status is neither operational nor offline. It is read
     * off the offline end, like DeviceReachabilityUtil does, so a degraded
     * device stays reachable rather than being painted down.
     */
    it("treats a status with no offline flag at all as reachable", async () => {
      const { stamp, status } = mockBoundDevices([
        monitorBackedDevice(DEVICE_ID),
      ]);
      status.mockResolvedValue({
        id: OFFLINE_STATUS_ID,
        _id: OFFLINE_STATUS_ID.toString(),
      } as unknown as MonitorStatus);

      await NetworkSiteService.onMonitorStatusChanged({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_ID],
        monitorStatusId: OFFLINE_STATUS_ID,
      });

      expect(stampedData(stamp)[0].isReachable).toBe(true);
    });

    it("never reads the status row for an all-probe-polled set, and stamps the id only", async () => {
      const { stamp, status } = mockBoundDevices([
        probePolledDevice(DEVICE_ID, NetworkDeviceMonitoringMethod.Probe),
        // A row written before the column existed: NULL reads as Probe.
        probePolledDevice(SECOND_DEVICE_ID, undefined),
      ]);

      await NetworkSiteService.onMonitorStatusChanged({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_ID],
        monitorStatusId: OFFLINE_STATUS_ID,
      });

      expect(status).not.toHaveBeenCalled();
      expect(stamp).toHaveBeenCalledTimes(2);
      for (const data of stampedData(stamp)) {
        expect(data.currentMonitorStatusId.toString()).toBe(
          OFFLINE_STATUS_ID.toString(),
        );
        // The poll owns a probe-polled device's isReachable: the key is absent, not undefined.
        expect(data).not.toHaveProperty("isReachable");
        expect(Object.keys(data)).toEqual(["currentMonitorStatusId"]);
      }
    });

    it("in a mixed set only the monitor-backed rows get isReachable, from one status read", async () => {
      const { stamp, status } = mockBoundDevices([
        probePolledDevice(DEVICE_ID, NetworkDeviceMonitoringMethod.Probe),
        monitorBackedDevice(SECOND_DEVICE_ID),
        probePolledDevice(THIRD_DEVICE_ID, undefined),
      ]);
      status.mockResolvedValue(fakeStatus(true));

      await NetworkSiteService.onMonitorStatusChanged({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_ID],
        monitorStatusId: OFFLINE_STATUS_ID,
      });

      expect(status).toHaveBeenCalledTimes(1);
      expect(stamp).toHaveBeenCalledTimes(3);

      const byDeviceId: Map<string, any> = new Map(
        stamp.mock.calls.map((call: Array<any>) => {
          return [call[0].id.toString(), call[0].data];
        }),
      );

      expect(byDeviceId.get(SECOND_DEVICE_ID.toString()).isReachable).toBe(
        false,
      );
      expect(byDeviceId.get(DEVICE_ID.toString())).not.toHaveProperty(
        "isReachable",
      );
      expect(byDeviceId.get(THIRD_DEVICE_ID.toString())).not.toHaveProperty(
        "isReachable",
      );
    });

    it("stamps the id but leaves isReachable alone, with a warning, when the status row is not found", async () => {
      const { stamp, status } = mockBoundDevices([
        monitorBackedDevice(DEVICE_ID),
      ]);
      status.mockResolvedValue(null);
      const warn: jest.SpyInstance = jest
        .spyOn(logger, "warn")
        .mockImplementation(() => {
          return undefined;
        });

      await NetworkSiteService.onMonitorStatusChanged({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_ID],
        monitorStatusId: OFFLINE_STATUS_ID,
      });

      expect(stamp).toHaveBeenCalledTimes(1);
      expect(stampedData(stamp)[0].currentMonitorStatusId.toString()).toBe(
        OFFLINE_STATUS_ID.toString(),
      );
      expect(stampedData(stamp)[0]).not.toHaveProperty("isReachable");
      expect(warn).toHaveBeenCalledTimes(1);
      expect(String(warn.mock.calls[0]![0])).toContain(
        OFFLINE_STATUS_ID.toString(),
      );
    });

    it("selects monitoringMethod on BOTH device lookups", async () => {
      // A Network Device monitor referencing a device drives the first lookup...
      jest
        .spyOn(MonitorService, "findBy")
        .mockResolvedValue([fakeNetworkDeviceMonitor([DEVICE_ID.toString()])]);
      // ...and the monitorId query is always the second.
      const findDevices: jest.SpyInstance = jest
        .spyOn(NetworkDeviceService, "findBy")
        .mockResolvedValue([]);

      await NetworkSiteService.onMonitorStatusChanged({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_ID],
        monitorStatusId: OFFLINE_STATUS_ID,
      });

      expect(findDevices).toHaveBeenCalledTimes(2);
      for (const call of findDevices.mock.calls) {
        expect((call[0] as any).select.monitoringMethod).toBe(true);
        expect((call[0] as any).select._id).toBe(true);
        expect((call[0] as any).select.siteId).toBe(true);
      }
    });
  });
});

/*
 * The REAL path builder (not the spy the rest of this file installs). It is
 * the single source of truth for getAncestorIds, getDescendantSiteIds and the
 * cycle guard, and the only thing that repairs a row whose path write failed
 * or whose ancestor was deleted out from under it.
 */
describe("NetworkSiteService.getMaterializedPathForSite", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  function stubRows(rows: Array<NetworkSite>): jest.SpyInstance {
    const byId: Map<string, NetworkSite> = new Map(
      rows.map((row: NetworkSite) => {
        return [row.id!.toString(), row];
      }),
    );

    jest
      .spyOn(NetworkSiteService, "findOneById")
      .mockImplementation((input: any) => {
        return Promise.resolve(byId.get(input.id.toString()) || null);
      });

    return jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
  }

  it("returns a stored path that agrees with parentSiteId, writing nothing", async () => {
    const storedPath: string = `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`;
    const updateColumns: jest.SpyInstance = stubRows([
      fakeSite({
        parentSiteId: PARENT_SITE_ID,
        materializedPath: storedPath,
      }),
    ]);

    expect(await NetworkSiteService.getMaterializedPathForSite(SITE_ID)).toBe(
      storedPath,
    );
    expect(updateColumns).not.toHaveBeenCalled();
  });

  it("rebuilds and persists a null path from the parent's stored path", async () => {
    const updateColumns: jest.SpyInstance = stubRows([
      fakeSite({
        parentSiteId: PARENT_SITE_ID,
        materializedPath: undefined,
      }),
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        materializedPath: `/${PARENT_SITE_ID.toString()}/`,
      }),
    ]);

    const expectedPath: string = `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`;

    expect(await NetworkSiteService.getMaterializedPathForSite(SITE_ID)).toBe(
      expectedPath,
    );

    expect(updateColumns).toHaveBeenCalledTimes(1);
    const args: any = updateColumns.mock.calls[0]![0];
    expect(args.id.toString()).toBe(SITE_ID.toString());
    expect(args.data.materializedPath).toBe(expectedPath);
    expect(args.data.depth).toBe(1);
  });

  it("heals a whole null-path chain top-down", async () => {
    const rootId: ObjectID = new ObjectID(
      "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
    );
    const updateColumns: jest.SpyInstance = stubRows([
      fakeSite({
        parentSiteId: PARENT_SITE_ID,
        materializedPath: undefined,
      }),
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        parentSiteId: rootId,
        materializedPath: undefined,
      }),
      fakeSite({
        id: rootId,
        _id: rootId.toString(),
        materializedPath: `/${rootId.toString()}/`,
      }),
    ]);

    const expectedPath: string = `/${rootId.toString()}/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`;

    expect(await NetworkSiteService.getMaterializedPathForSite(SITE_ID)).toBe(
      expectedPath,
    );

    // Persisted root-ward first, so each child builds on a healed parent.
    const writes: Array<Array<unknown>> = updateColumns.mock.calls.map(
      (call: Array<any>) => {
        return [
          call[0].id.toString(),
          call[0].data.materializedPath,
          call[0].data.depth,
        ];
      },
    );
    expect(writes).toEqual([
      [
        PARENT_SITE_ID.toString(),
        `/${rootId.toString()}/${PARENT_SITE_ID.toString()}/`,
        1,
      ],
      [SITE_ID.toString(), expectedPath, 2],
    ]);
  });

  /*
   * A deleted mid-tree ancestor leaves parentSiteId NULL (FK SET NULL) while
   * the stored path still routes through the dead row. That desync must not
   * survive - a stale path is as untrustworthy as a missing one.
   */
  it("self-heals a stale path stranded by a deleted ancestor", async () => {
    const deletedId: ObjectID = new ObjectID(
      "ffffffff-ffff-4fff-8fff-ffffffffffff",
    );
    const updateColumns: jest.SpyInstance = stubRows([
      fakeSite({
        parentSiteId: undefined,
        materializedPath: `/${deletedId.toString()}/${SITE_ID.toString()}/`,
      }),
    ]);

    expect(await NetworkSiteService.getMaterializedPathForSite(SITE_ID)).toBe(
      `/${SITE_ID.toString()}/`,
    );

    expect(updateColumns).toHaveBeenCalledTimes(1);
    const args: any = updateColumns.mock.calls[0]![0];
    expect(args.data.materializedPath).toBe(`/${SITE_ID.toString()}/`);
    expect(args.data.depth).toBe(0);
  });

  it("terminates on a corrupted parent cycle instead of looping forever", async () => {
    stubRows([
      fakeSite({
        parentSiteId: PARENT_SITE_ID,
        materializedPath: undefined,
      }),
      fakeSite({
        id: PARENT_SITE_ID,
        _id: PARENT_SITE_ID.toString(),
        parentSiteId: SITE_ID,
        materializedPath: undefined,
      }),
    ]);

    // The cycle is broken by treating the topmost visited node as a root.
    expect(await NetworkSiteService.getMaterializedPathForSite(SITE_ID)).toBe(
      `/${PARENT_SITE_ID.toString()}/${SITE_ID.toString()}/`,
    );
  });

  it("returns null when the site does not exist", async () => {
    stubRows([]);

    expect(
      await NetworkSiteService.getMaterializedPathForSite(SITE_ID),
    ).toBeNull();
  });
});

/*
 * A typed child cannot be promoted or attached to its grandparent without
 * violating its configured direct-parent type. The before hook therefore
 * blocks partial subtree deletes. The success-hook tests retain the old
 * orphan repair as a defensive fallback for hook-bypassing/internal deletes.
 */
describe("NetworkSiteService delete hooks (orphan repair)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  const REGION_ID: ObjectID = new ObjectID(
    "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
  );
  const DISTRICT_ID: ObjectID = SITE_ID;
  const STORE_ID: ObjectID = new ObjectID(
    "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
  );
  const UNIT_ID: ObjectID = new ObjectID(
    "ffffffff-ffff-4fff-8fff-ffffffffffff",
  );

  const DISTRICT_PATH: string = `/${REGION_ID.toString()}/${DISTRICT_ID.toString()}/`;
  const STORE_PATH: string = `${DISTRICT_PATH}${STORE_ID.toString()}/`;
  const UNIT_PATH: string = `${STORE_PATH}${UNIT_ID.toString()}/`;

  function deletedDistrict(): NetworkSite {
    return fakeSite({
      id: DISTRICT_ID,
      _id: DISTRICT_ID.toString(),
      parentSiteId: REGION_ID,
      materializedPath: DISTRICT_PATH,
    });
  }

  it("onBeforeDelete scopes the pre-delete read to the caller's project", async () => {
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([]);
    // The caller may delete no site the query names, in their project.
    stubRowsCallerMayDelete(NetworkSiteService, () => {
      return [];
    });

    const result: OnDelete<NetworkSite> = await (
      NetworkSiteService as any
    ).onBeforeDelete({
      query: { _id: DISTRICT_ID.toString() },
      props: { tenantId: PROJECT_ID },
    } as unknown as DeleteBy<NetworkSite>);

    const query: any = readsOfRowsCallerMayWrite(NetworkSiteService)[0]!.query;
    expect(query.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(result.carryForward.sitesToDelete).toEqual([]);

    // Nothing read, so nothing is read again, and the delete removes nothing.
    expect(findBySpy).not.toHaveBeenCalled();
    expect(result.deleteBy.query._id).not.toBe(DISTRICT_ID.toString());
  });

  it("uses the same tenant scope for a root delete preflight", async () => {
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([]);

    await (NetworkSiteService as any).onBeforeDelete({
      query: { _id: DISTRICT_ID.toString() },
      props: { tenantId: PROJECT_ID, isRoot: true },
    } as unknown as DeleteBy<NetworkSite>);

    expect(findBySpy.mock.calls[0]![0].query.projectId.toString()).toBe(
      PROJECT_ID.toString(),
    );
  });

  it("does not invent a tenant scope for a root multi-tenant delete preflight", async () => {
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([]);

    await (NetworkSiteService as any).onBeforeDelete({
      query: { _id: DISTRICT_ID.toString() },
      props: {
        tenantId: PROJECT_ID,
        isRoot: true,
        isMultiTenantRequest: true,
      },
    } as unknown as DeleteBy<NetworkSite>);

    expect(findBySpy.mock.calls[0]![0].query.projectId).toBeUndefined();
  });

  /*
   * The two reads the delete hook makes through DatabaseService._findBy, by
   * what each asks: the child rows that name a site (read with the rows
   * deleted before), or the sites the caller may delete.
   */
  function stubHookReads(data: {
    deletable: Array<NetworkSite>;
    children: Array<NetworkSite>;
  }): jest.SpyInstance {
    return stubRowsCallerMayDelete(
      NetworkSiteService,
      (read: { query: Record<string, unknown> }) => {
        return read.query["parentSiteId"] ? data.children : data.deletable;
      },
    );
  }

  // The hook's read of child rows, and whether it counted the deleted ones.
  function childRead(readsSpy: jest.SpyInstance): Array<any> {
    const call: Array<any> | undefined = readsSpy.mock.calls.find(
      (candidate: Array<any>): boolean => {
        return Boolean(candidate[0].query?.parentSiteId);
      },
    );

    expect(call).toBeDefined();
    return call!;
  }

  it("rejects deleting a site while a direct child would survive", async () => {
    // The caller may delete the district; the store under it stays.
    const readsSpy: jest.SpyInstance = stubHookReads({
      deletable: [deletedDistrict()],
      children: [
        fakeSite({
          id: STORE_ID,
          _id: STORE_ID.toString(),
          parentSiteId: DISTRICT_ID,
        }),
      ],
    });
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([deletedDistrict()]);

    await expect(
      (NetworkSiteService as any).onBeforeDelete({
        query: { _id: DISTRICT_ID.toString() },
        limit: 1,
        skip: 0,
        props: { tenantId: PROJECT_ID },
      } as unknown as DeleteBy<NetworkSite>),
    ).rejects.toThrow(
      "A network site with child sites cannot be deleted. Move or delete its child sites first.",
    );

    const [childFindBy, withDeleted] = childRead(readsSpy) as [any, boolean];
    expect(withDeleted).toBe(true);
    const childQuery: any = childFindBy.query;
    expect(childQuery.projectId).toBeInstanceOf(FindOperator);
    expect(
      Object.values(
        childQuery.projectId.objectLiteralParameters as Record<
          string,
          Array<string>
        >,
      ).flat(),
    ).toContain(PROJECT_ID.toString());
  });

  it("rejects deleting a site whose only child was deleted before: its row still names the site", async () => {
    stubHookReads({
      deletable: [deletedDistrict()],
      children: [
        fakeSite({
          id: STORE_ID,
          _id: STORE_ID.toString(),
          parentSiteId: DISTRICT_ID,
          deletedAt: new Date(),
        }),
      ],
    });
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([deletedDistrict()]);

    // Refused here with the message a live child gets, not by the foreign key at the DELETE.
    await expect(
      (NetworkSiteService as any).onBeforeDelete({
        query: { _id: DISTRICT_ID.toString() },
        limit: 1,
        skip: 0,
        props: { tenantId: PROJECT_ID },
      } as unknown as DeleteBy<NetworkSite>),
    ).rejects.toThrow(
      "A network site with child sites cannot be deleted. Move or delete its child sites first.",
    );
  });

  it("allows a bulk delete when every direct child is in the delete set", async () => {
    const store: NetworkSite = fakeSite({
      id: STORE_ID,
      _id: STORE_ID.toString(),
      parentSiteId: DISTRICT_ID,
      materializedPath: STORE_PATH,
    });
    // The caller may delete both sites; the store is the district's only child.
    stubHookReads({
      deletable: [deletedDistrict(), store],
      children: [store],
    });
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([deletedDistrict(), store]);

    const result: OnDelete<NetworkSite> = await (
      NetworkSiteService as any
    ).onBeforeDelete({
      query: {},
      limit: 2,
      skip: 0,
      props: { tenantId: PROJECT_ID },
    } as unknown as DeleteBy<NetworkSite>);

    expect(result.carryForward.sitesToDelete).toEqual([
      deletedDistrict(),
      store,
    ]);
  });

  it("rejects a bulk parent-and-child delete when a grandchild would survive", async () => {
    const store: NetworkSite = fakeSite({
      id: STORE_ID,
      _id: STORE_ID.toString(),
      parentSiteId: DISTRICT_ID,
      materializedPath: STORE_PATH,
    });
    // The caller may delete both sites; the unit under the store stays.
    stubHookReads({
      deletable: [deletedDistrict(), store],
      children: [
        store,
        fakeSite({
          id: UNIT_ID,
          _id: UNIT_ID.toString(),
          parentSiteId: STORE_ID,
          materializedPath: UNIT_PATH,
        }),
      ],
    });
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce([deletedDistrict(), store]);

    await expect(
      (NetworkSiteService as any).onBeforeDelete({
        query: {},
        limit: 2,
        skip: 0,
        props: { tenantId: PROJECT_ID },
      } as unknown as DeleteBy<NetworkSite>),
    ).rejects.toThrow(
      "A network site with child sites cannot be deleted. Move or delete its child sites first.",
    );
  });

  it("uses the requested window when determining the exact bulk delete set", async () => {
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([]);
    stubRowsCallerMayDelete(NetworkSiteService, () => {
      return [];
    });

    await (NetworkSiteService as any).onBeforeDelete({
      query: {},
      limit: 7,
      skip: 3,
      props: { tenantId: PROJECT_ID },
    } as unknown as DeleteBy<NetworkSite>);

    // The sites the caller may delete are read in the delete's own window.
    const read: { limit: number; skip: number } =
      readsOfRowsCallerMayWrite(NetworkSiteService)[0]!;
    expect(read.limit).toBe(7);
    expect(read.skip).toBe(3);
  });

  it("uses the requested window for a root bulk delete as well", async () => {
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([]);

    await (NetworkSiteService as any).onBeforeDelete({
      query: {},
      limit: 7,
      skip: 3,
      props: { tenantId: PROJECT_ID, isRoot: true },
    } as unknown as DeleteBy<NetworkSite>);

    expect(findBySpy.mock.calls[0]![0].limit).toBe(7);
    expect(findBySpy.mock.calls[0]![0].skip).toBe(3);
  });

  it("reparents the direct child and rebases the whole subtree", async () => {
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${REGION_ID.toString()}/`);
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([
      fakeSite({
        id: STORE_ID,
        _id: STORE_ID.toString(),
        materializedPath: STORE_PATH,
      }),
      fakeSite({
        id: UNIT_ID,
        _id: UNIT_ID.toString(),
        materializedPath: UNIT_PATH,
      }),
    ]);
    const updateColumns: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    const rollupSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
      .mockResolvedValue(undefined as never);
    const inlineRollups: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "recomputeRollupForSite",
    );

    await (NetworkSiteService as any).onDeleteSuccess(
      {
        deleteBy: {
          query: { _id: DISTRICT_ID.toString() },
          props: { tenantId: PROJECT_ID },
        },
        carryForward: { sitesToDelete: [deletedDistrict()] },
      },
      [DISTRICT_ID],
    );

    // The direct child is re-attached to the deleted site's own parent...
    const storeWrite: any = updateColumns.mock.calls.find((call: any) => {
      return call[0].id.toString() === STORE_ID.toString();
    })![0];
    expect(storeWrite.data.materializedPath).toBe(
      `/${REGION_ID.toString()}/${STORE_ID.toString()}/`,
    );
    expect(storeWrite.data.depth).toBe(1);
    expect(storeWrite.data.parentSiteId.toString()).toBe(REGION_ID.toString());

    // ...and deeper descendants only lose the deleted segment.
    const unitWrite: any = updateColumns.mock.calls.find((call: any) => {
      return call[0].id.toString() === UNIT_ID.toString();
    })![0];
    expect(unitWrite.data.materializedPath).toBe(
      `/${REGION_ID.toString()}/${STORE_ID.toString()}/${UNIT_ID.toString()}/`,
    );
    expect(unitWrite.data.depth).toBe(2);
    expect(unitWrite.data.parentSiteId).toBeUndefined();

    /*
     * The surviving ancestor chain's rollup is refreshed, by the project's
     * rollup job (#12526).
     */
    expect(rollupSpy).toHaveBeenCalledTimes(1);
    expect(rollupSpy).toHaveBeenCalledWith([
      { projectId: PROJECT_ID, siteId: REGION_ID },
    ]);
    expect(inlineRollups).not.toHaveBeenCalled();
  });

  it("pages legacy orphan repair from offset zero until every descendant is rewritten", async () => {
    const repeatedId: ObjectID = ObjectID.generate();
    const repeatedDescendant: NetworkSite = fakeSite({
      id: repeatedId,
      _id: repeatedId.toString(),
      materializedPath: `${DISTRICT_PATH}${repeatedId.toString()}/`,
    });
    const finalId: ObjectID = ObjectID.generate();
    const finalDescendant: NetworkSite = fakeSite({
      id: finalId,
      _id: finalId.toString(),
      materializedPath: `${DISTRICT_PATH}${finalId.toString()}/`,
    });

    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockResolvedValue(`/${REGION_ID.toString()}/`);
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValueOnce(
        new Array<NetworkSite>(1000).fill(repeatedDescendant),
      )
      .mockResolvedValueOnce([finalDescendant]);
    const updateColumnsSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
      .mockResolvedValue(undefined as never);

    await (NetworkSiteService as any).onDeleteSuccess(
      {
        deleteBy: { query: {}, props: { tenantId: PROJECT_ID } },
        carryForward: { sitesToDelete: [deletedDistrict()] },
      },
      [DISTRICT_ID],
    );

    expect(findBySpy).toHaveBeenCalledTimes(2);
    expect(findBySpy.mock.calls[0]![0]).toEqual(
      expect.objectContaining({ limit: 1000, skip: 0 }),
    );
    expect(findBySpy.mock.calls[1]![0]).toEqual(
      expect.objectContaining({ limit: 1000, skip: 0 }),
    );
    expect(updateColumnsSpy).toHaveBeenCalledTimes(1001);
    expect(updateColumnsSpy).toHaveBeenCalledWith(
      expect.objectContaining({ id: finalId }),
    );
  });

  it("promotes children to roots when the deleted site was a root", async () => {
    const rootPath: string = `/${DISTRICT_ID.toString()}/`;
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([
      fakeSite({
        id: STORE_ID,
        _id: STORE_ID.toString(),
        materializedPath: `${rootPath}${STORE_ID.toString()}/`,
      }),
    ]);
    const updateColumns: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    const rollupSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "requestRollupsForSitesAndAncestors",
    );

    await (NetworkSiteService as any).onDeleteSuccess(
      {
        deleteBy: {
          query: {},
          props: { tenantId: PROJECT_ID },
        },
        carryForward: {
          sitesToDelete: [
            fakeSite({
              id: DISTRICT_ID,
              _id: DISTRICT_ID.toString(),
              materializedPath: rootPath,
            }),
          ],
        },
      },
      [DISTRICT_ID],
    );

    const storeWrite: any = updateColumns.mock.calls[0]![0];
    expect(storeWrite.data.materializedPath).toBe(`/${STORE_ID.toString()}/`);
    expect(storeWrite.data.depth).toBe(0);
    expect(storeWrite.data.parentSiteId).toBeNull();
    expect(rollupSpy).not.toHaveBeenCalled();
  });

  it("repairs nothing for sites the permission-checked delete did not remove", async () => {
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );
    const updateColumns: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "updateColumnsByIdWithoutHooks",
    );

    await (NetworkSiteService as any).onDeleteSuccess(
      {
        deleteBy: {
          query: { _id: DISTRICT_ID.toString() },
          props: { tenantId: PROJECT_ID },
        },
        carryForward: { sitesToDelete: [deletedDistrict()] },
      },
      [], // nothing was actually deleted
    );

    expect(findBySpy).not.toHaveBeenCalled();
    expect(updateColumns).not.toHaveBeenCalled();
  });

  it("NEVER throws - a repair failure is logged, not propagated", async () => {
    jest
      .spyOn(NetworkSiteService, "getMaterializedPathForSite")
      .mockRejectedValue(new Error("database is down"));

    await expect(
      (NetworkSiteService as any).onDeleteSuccess(
        {
          deleteBy: {
            query: { _id: DISTRICT_ID.toString() },
            props: { tenantId: PROJECT_ID },
          },
          carryForward: { sitesToDelete: [deletedDistrict()] },
        },
        [DISTRICT_ID],
      ),
    ).resolves.toBeDefined();
  });
});

describe("NetworkSiteService hierarchy mutation lock", () => {
  const runThroughLock: (data: {
    operation: () => Promise<unknown>;
  }) => Promise<unknown> = async (data: {
    operation: () => Promise<unknown>;
  }): Promise<unknown> => {
    return await data.operation();
  };

  beforeEach(() => {
    jest.restoreAllMocks();
    stubProjectDirectory({});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("uses the shared project lock around create", async () => {
    const site: NetworkSite = fakeSite({});
    const runExclusiveSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteHierarchyLock, "runExclusive")
      .mockImplementation(runThroughLock as never);
    const superCreateSpy: jest.SpyInstance = jest
      .spyOn(DatabaseService.prototype, "create")
      .mockResolvedValue(site);

    await expect(
      NetworkSiteService.create({
        data: site,
        props: { isRoot: true },
      }),
    ).resolves.toBe(site);

    expect(runExclusiveSpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectIds: [PROJECT_ID] }),
    );
    expect(runExclusiveSpy.mock.invocationCallOrder[0]!).toBeLessThan(
      superCreateSpy.mock.invocationCallOrder[0]!,
    );
  });

  it.each([
    ["parentSiteId", PARENT_SITE_ID],
    ["networkSiteTypeId", CHILD_SITE_TYPE_ID],
    ["projectId", PROJECT_ID],
    ["depth", 0],
  ])(
    "locks an update that changes %s",
    async (field: string, value: ObjectID | number) => {
      const runExclusiveSpy: jest.SpyInstance = jest
        .spyOn(NetworkSiteHierarchyLock, "runExclusive")
        .mockImplementation(runThroughLock as never);
      const findBySpy: jest.SpyInstance = jest
        .spyOn(NetworkSiteService, "findBy")
        .mockResolvedValue([fakeSite({})]);
      const superUpdateSpy: jest.SpyInstance = jest
        .spyOn(DatabaseService.prototype, "updateOneBy")
        .mockResolvedValue(1);

      await expect(
        NetworkSiteService.updateOneBy({
          query: { _id: SITE_ID.toString() },
          data: { [field]: value },
          props: { isRoot: true },
        } as any),
      ).resolves.toBe(1);

      expect(findBySpy).toHaveBeenCalledWith(
        expect.objectContaining({ select: { projectId: true } }),
      );
      expect(runExclusiveSpy).toHaveBeenCalledWith(
        expect.objectContaining({ projectIds: [PROJECT_ID] }),
      );
      expect(superUpdateSpy).toHaveBeenCalledTimes(1);
    },
  );

  it("locks deletes with the same project key used by type mutations", async () => {
    const runExclusiveSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteHierarchyLock, "runExclusive")
      .mockImplementation(runThroughLock as never);
    jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([fakeSite({})]);
    jest.spyOn(DatabaseService.prototype, "deleteOneBy").mockResolvedValue(1);

    await expect(
      NetworkSiteService.deleteOneBy({
        query: { _id: SITE_ID.toString() },
        props: { isRoot: true },
      }),
    ).resolves.toBe(1);

    expect(runExclusiveSpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectIds: [PROJECT_ID] }),
    );
  });

  it("locks a hard delete in the project of the row it removes, a row deleted before included", async () => {
    const runExclusiveSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteHierarchyLock, "runExclusive")
      .mockImplementation(runThroughLock as never);
    // No live site matches: the site the hard delete removes was deleted before.
    const findBySpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([]);
    const readWithDeletedSpy: jest.SpyInstance = jest
      .spyOn(
        NetworkSiteService as unknown as {
          _findBy: () => Promise<Array<NetworkSite>>;
        },
        "_findBy",
      )
      .mockResolvedValue([fakeSite({ projectId: OTHER_PROJECT_ID })] as never);
    const superHardDeleteSpy: jest.SpyInstance = jest
      .spyOn(DatabaseService.prototype, "hardDeleteBy")
      .mockResolvedValue(1);

    await expect(
      NetworkSiteService.hardDeleteBy({
        query: { _id: SITE_ID.toString() },
        limit: 1,
        skip: 0,
        props: { isRoot: true },
      } as DeleteBy<NetworkSite>),
    ).resolves.toBe(1);

    expect(findBySpy).not.toHaveBeenCalled();
    expect(readWithDeletedSpy).toHaveBeenCalledWith(
      expect.objectContaining({ select: { projectId: true } }),
      true,
    );
    expect(runExclusiveSpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectIds: [OTHER_PROJECT_ID] }),
    );
    expect(superHardDeleteSpy).toHaveBeenCalledTimes(1);
  });

  it("bypasses the lock for rollup-only and ignoreHooks updates", async () => {
    const runExclusiveSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteHierarchyLock,
      "runExclusive",
    );
    const superUpdateSpy: jest.SpyInstance = jest
      .spyOn(DatabaseService.prototype, "updateOneBy")
      .mockResolvedValue(1);

    await NetworkSiteService.updateOneBy({
      query: { _id: SITE_ID.toString() },
      data: { lastRollupAt: new Date() },
      props: { isRoot: true },
    });
    await NetworkSiteService.updateOneBy({
      query: { _id: SITE_ID.toString() },
      data: { parentSiteId: PARENT_SITE_ID },
      props: { isRoot: true, ignoreHooks: true },
    });

    expect(runExclusiveSpy).not.toHaveBeenCalled();
    expect(superUpdateSpy).toHaveBeenCalledTimes(2);
  });

  it("rejects an unscoped root hierarchy bulk mutation before writing", async () => {
    const superUpdateSpy: jest.SpyInstance = jest.spyOn(
      DatabaseService.prototype,
      "updateBy",
    );

    await expect(
      NetworkSiteService.updateBy({
        query: { name: "Any matching site" },
        data: { parentSiteId: null },
        limit: 10,
        skip: 0,
        props: { isRoot: true },
      }),
    ).rejects.toThrow(NETWORK_SITE_HIERARCHY_ROOT_SCOPE_ERROR_MESSAGE);

    expect(superUpdateSpy).not.toHaveBeenCalled();
  });

  it("rejects an open-ended root update even when root supplies tenantId", async () => {
    const superUpdateSpy: jest.SpyInstance = jest.spyOn(
      DatabaseService.prototype,
      "updateBy",
    );

    await expect(
      NetworkSiteService.updateBy({
        query: { name: "Any matching site" },
        data: { parentSiteId: null },
        limit: 10,
        skip: 0,
        props: { isRoot: true, tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(NETWORK_SITE_HIERARCHY_ROOT_SCOPE_ERROR_MESSAGE);

    expect(superUpdateSpy).not.toHaveBeenCalled();
  });

  it("rejects an open-ended root write to a materialized hierarchy field", async () => {
    const superUpdateSpy: jest.SpyInstance = jest.spyOn(
      DatabaseService.prototype,
      "updateBy",
    );

    await expect(
      NetworkSiteService.updateBy({
        query: { name: "Any matching site" },
        data: { depth: 0 },
        limit: 10,
        skip: 0,
        props: { isRoot: true, tenantId: PROJECT_ID },
      }),
    ).rejects.toThrow(NETWORK_SITE_HIERARCHY_ROOT_SCOPE_ERROR_MESSAGE);

    expect(superUpdateSpy).not.toHaveBeenCalled();
  });

  /*
   * The retention purge (hardDeleteClosedLeafBatch, over
   * NetworkSiteLeafPurge), answered by which of its reads is asked: the
   * leaves, the sites a closed cycle can hold, or the due sites that stay.
   * Every one of them is a read with the rows deleted before
   * (DatabaseService._findBy's second argument), which the spy records.
   * NetworkSiteLeafPurge.test.ts covers the purge's choice in full and
   * NetworkSitePurgePostgres runs its queries.
   */
  function stubPurgeReads(data: {
    leaves?: Array<NetworkSite>;
    cycleCandidates?: Array<NetworkSite>;
    stay?: Array<NetworkSite>;
  }): jest.SpyInstance {
    return jest
      .spyOn(
        NetworkSiteService as unknown as {
          _findBy: (
            findBy: any,
            withDeleted?: boolean,
          ) => Promise<Array<NetworkSite>>;
        },
        "_findBy",
      )
      .mockImplementation(async (findBy: any) => {
        const selected: string = Object.keys(findBy.select || {})
          .sort()
          .join(",");

        if (selected === "_id,projectId") {
          return data.leaves || [];
        }

        if (selected === "_id,parentSiteId,projectId") {
          return data.cycleCandidates || [];
        }

        return data.stay || [];
      });
  }

  // The SQL of a read's condition on the site id, for the row NetworkSite._id.
  function idConditionSql(findBy: any): string {
    return (
      (findBy.query._id as FindOperator<unknown>).getSql as (
        alias: string,
      ) => string
    )("NetworkSite._id");
  }

  it("turns the retention cron's open root query into one read of the leaves, with the rows deleted before, and deletes exactly them in the lock", async () => {
    const retentionQuery: any = { deletedAt: { olderThanThirtyDays: true } };

    // findBy leaves deleted rows out: the purge, whose rows are all deleted, reads none through it.
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );
    const purgeReadsSpy: jest.SpyInstance = stubPurgeReads({
      leaves: [fakeSite({ id: SITE_ID, _id: SITE_ID.toString() })],
    });
    const runExclusiveSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteHierarchyLock, "runExclusive")
      .mockImplementation(runThroughLock as never);
    const superHardDeleteSpy: jest.SpyInstance = jest
      .spyOn(DatabaseService.prototype, "hardDeleteBy")
      .mockResolvedValue(1);

    await expect(
      NetworkSiteService.hardDeleteBy({
        query: retentionQuery,
        limit: 2,
        skip: 0,
        props: { isRoot: true },
      } as DeleteBy<NetworkSite>),
    ).resolves.toBe(1);

    expect(findBySpy).not.toHaveBeenCalled();

    // One read chose them: the cron's own query, and no site row naming the site, deleted or not.
    expect(purgeReadsSpy).toHaveBeenCalledTimes(1);

    const [leafRead, withDeleted] = purgeReadsSpy.mock.calls[0]! as [
      any,
      boolean,
    ];

    expect(withDeleted).toBe(true);
    expect(leafRead.query.deletedAt).toBe(retentionQuery.deletedAt);
    expect(idConditionSql(leafRead)).toBe(
      '(NOT EXISTS (SELECT 1 FROM "NetworkSite" AS "leafPurgeNamingRow0" WHERE "leafPurgeNamingRow0"."parentSiteId" = NetworkSite._id))',
    );
    expect(leafRead.limit).toBe(2);
    expect(leafRead.props).toEqual({ isRoot: true });

    expect(runExclusiveSpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectIds: [PROJECT_ID] }),
    );
    expect(superHardDeleteSpy).toHaveBeenCalledTimes(1);

    const closedDelete: any = superHardDeleteSpy.mock.calls[0]![0];

    expect(closedDelete.query.deletedAt).toBe(retentionQuery.deletedAt);
    expect(
      Object.values(closedDelete.query._id.objectLiteralParameters)[0],
    ).toEqual([SITE_ID.toString()]);
    expect(closedDelete.limit).toBe(1);
    expect(closedDelete.skip).toBe(0);
    expect(closedDelete.props).toEqual({ isRoot: true });
  });

  it("keeps a deleted site that a child row still names, takes no lock, and logs it once with its id", async () => {
    const warnSpy: jest.SpyInstance = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {
        return undefined;
      });
    // No leaf and no closed cycle: the parent waits for the child row that names it.
    const purgeReadsSpy: jest.SpyInstance = stubPurgeReads({
      stay: [fakeSite({ id: PARENT_SITE_ID, _id: PARENT_SITE_ID.toString() })],
    });
    const runExclusiveSpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteHierarchyLock,
      "runExclusive",
    );
    const superHardDeleteSpy: jest.SpyInstance = jest.spyOn(
      DatabaseService.prototype,
      "hardDeleteBy",
    );

    // Nothing to purge: the cron's loop ends here instead of failing on the foreign key.
    await expect(
      NetworkSiteService.hardDeleteBy({
        query: { deletedAt: { olderThanThirtyDays: true } } as any,
        limit: 10_000,
        skip: 0,
        props: { isRoot: true },
      } as DeleteBy<NetworkSite>),
    ).resolves.toBe(0);

    expect(runExclusiveSpy).not.toHaveBeenCalled();
    expect(superHardDeleteSpy).not.toHaveBeenCalled();

    // The leaves, the cycles and the sites that stay: three reads, all with the rows deleted before.
    expect(purgeReadsSpy).toHaveBeenCalledTimes(3);

    for (const call of purgeReadsSpy.mock.calls) {
      expect(call[1]).toBe(true);
    }

    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(String(warnSpy.mock.calls[0]![0])).toContain(
      `Retention purge kept the network sites due for purge that other rows still name: a live row, a row deleted too recently, or a cycle of parents that a row outside it names. Count: 1. Ids: ${PARENT_SITE_ID.toString()}`,
    );
  });

  it("removes a closed cycle of deleted sites in one delete, when no leaf is left", async () => {
    const purgeReadsSpy: jest.SpyInstance = stubPurgeReads({
      leaves: [],
      // Two deleted sites that name each other, and nothing else names either.
      cycleCandidates: [
        fakeSite({
          id: SITE_ID,
          _id: SITE_ID.toString(),
          parentSiteId: PARENT_SITE_ID,
        }),
        fakeSite({
          id: PARENT_SITE_ID,
          _id: PARENT_SITE_ID.toString(),
          parentSiteId: SITE_ID,
        }),
      ],
    });
    const runExclusiveSpy: jest.SpyInstance = jest
      .spyOn(NetworkSiteHierarchyLock, "runExclusive")
      .mockImplementation(runThroughLock as never);
    const superHardDeleteSpy: jest.SpyInstance = jest
      .spyOn(DatabaseService.prototype, "hardDeleteBy")
      .mockResolvedValue(2);

    await expect(
      NetworkSiteService.hardDeleteBy({
        query: { deletedAt: { olderThanThirtyDays: true } } as any,
        limit: 10_000,
        skip: 0,
        props: { isRoot: true },
      } as DeleteBy<NetworkSite>),
    ).resolves.toBe(2);

    // The cycle read: the due sites named by exactly one site row, with their parent.
    const cycleRead: any = purgeReadsSpy.mock.calls[1]![0];

    expect(cycleRead.select).toEqual({
      _id: true,
      projectId: true,
      parentSiteId: true,
    });
    expect(idConditionSql(cycleRead)).toContain(
      'SELECT "leafPurgeNamingRow0"."parentSiteId" AS "namedId" FROM "NetworkSite" AS "leafPurgeNamingRow0"',
    );
    expect(idConditionSql(cycleRead)).toContain("HAVING COUNT(*) = 1");

    expect(runExclusiveSpy).toHaveBeenCalledTimes(1);
    expect(superHardDeleteSpy).toHaveBeenCalledTimes(1);

    const groupDelete: any = superHardDeleteSpy.mock.calls[0]![0];

    expect(
      Object.values(groupDelete.query._id.objectLiteralParameters)[0],
    ).toEqual([SITE_ID.toString(), PARENT_SITE_ID.toString()]);
    expect(groupDelete.limit).toBe(2);
    expect(groupDelete.skip).toBe(0);
  });
});

describe("NetworkSiteService.findSiteTypeIdsNamedBySites", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  // The type ids each read of site rows asks about, as strings.
  function askedTypeIds(call: Array<any>): Array<string> {
    return Object.values(
      call[0].query.networkSiteTypeId.objectLiteralParameters,
    )[0] as Array<string>;
  }

  function stubSiteReads(
    answer: (askedTypeIds: Array<string>) => Array<NetworkSite>,
  ): jest.SpyInstance {
    return jest
      .spyOn(
        NetworkSiteService as unknown as {
          _findBy: (
            findBy: any,
            withDeleted?: boolean,
          ) => Promise<Array<NetworkSite>>;
        },
        "_findBy",
      )
      .mockImplementation(async (findBy: any) => {
        return answer(askedTypeIds([findBy]));
      });
  }

  it("answers the types a site row names, the deleted sites included, and only their ids", async () => {
    const readSpy: jest.SpyInstance = stubSiteReads(() => {
      return [
        fakeSite({ networkSiteTypeId: CHILD_SITE_TYPE_ID }),
        fakeSite({
          networkSiteTypeId: CHILD_SITE_TYPE_ID,
          deletedAt: new Date(),
        }),
      ];
    });
    const findBySpy: jest.SpyInstance = jest.spyOn(
      NetworkSiteService,
      "findBy",
    );

    const named: Set<string> =
      await NetworkSiteService.findSiteTypeIdsNamedBySites([
        CHILD_SITE_TYPE_ID,
        ROOT_SITE_TYPE_ID,
      ]);

    expect([...named]).toEqual([CHILD_SITE_TYPE_ID.toString()]);
    expect(findBySpy).not.toHaveBeenCalled();
    expect(readSpy).toHaveBeenCalledTimes(1);

    const [read, withDeleted] = readSpy.mock.calls[0]! as [any, boolean];
    expect(withDeleted).toBe(true);
    expect(askedTypeIds(readSpy.mock.calls[0]!)).toEqual([
      CHILD_SITE_TYPE_ID.toString(),
      ROOT_SITE_TYPE_ID.toString(),
    ]);
    expect(read.select).toEqual({ networkSiteTypeId: true });
    expect(read.skip).toBe(0);
    expect(read.props).toEqual({ isRoot: true });
  });

  it("asks again only about the types no site has named yet, so a widely used type costs one read", async () => {
    // A thousand sites of the child type fill the first page; the root type is named after them.
    const fullPage: Array<NetworkSite> = Array.from(
      { length: 1000 },
      (): NetworkSite => {
        return fakeSite({ networkSiteTypeId: CHILD_SITE_TYPE_ID });
      },
    );
    const readSpy: jest.SpyInstance = stubSiteReads(
      (asked: Array<string>): Array<NetworkSite> => {
        if (asked.includes(CHILD_SITE_TYPE_ID.toString())) {
          return fullPage;
        }

        return [fakeSite({ networkSiteTypeId: ROOT_SITE_TYPE_ID })];
      },
    );

    const named: Set<string> =
      await NetworkSiteService.findSiteTypeIdsNamedBySites([
        CHILD_SITE_TYPE_ID,
        ROOT_SITE_TYPE_ID,
        GRANDCHILD_SITE_TYPE_ID,
      ]);

    expect([...named].sort()).toEqual(
      [CHILD_SITE_TYPE_ID.toString(), ROOT_SITE_TYPE_ID.toString()].sort(),
    );
    expect(
      readSpy.mock.calls.map((call: Array<any>): Array<string> => {
        return askedTypeIds(call);
      }),
    ).toEqual([
      [
        CHILD_SITE_TYPE_ID.toString(),
        ROOT_SITE_TYPE_ID.toString(),
        GRANDCHILD_SITE_TYPE_ID.toString(),
      ],
      [ROOT_SITE_TYPE_ID.toString(), GRANDCHILD_SITE_TYPE_ID.toString()],
    ]);
  });

  it("answers no type, in one read, when no site row names any", async () => {
    const readSpy: jest.SpyInstance = stubSiteReads(() => {
      return [];
    });

    await expect(
      NetworkSiteService.findSiteTypeIdsNamedBySites([ROOT_SITE_TYPE_ID]),
    ).resolves.toEqual(new Set<string>());
    expect(readSpy).toHaveBeenCalledTimes(1);
  });

  it("reads nothing for no types", async () => {
    const readSpy: jest.SpyInstance = stubSiteReads(() => {
      return [];
    });

    await expect(
      NetworkSiteService.findSiteTypeIdsNamedBySites([]),
    ).resolves.toEqual(new Set<string>());
    expect(readSpy).not.toHaveBeenCalled();
  });

  it("never calls a type unused without proof: a full page naming nothing new answers the rest as named", async () => {
    // A page that cannot happen - full, yet naming no type it was asked about - must not loop or under-answer.
    const readSpy: jest.SpyInstance = stubSiteReads(() => {
      return Array.from({ length: 1000 }, (): NetworkSite => {
        return fakeSite({ networkSiteTypeId: ALTERNATE_ROOT_SITE_TYPE_ID });
      });
    });

    const named: Set<string> =
      await NetworkSiteService.findSiteTypeIdsNamedBySites([
        ROOT_SITE_TYPE_ID,
        CHILD_SITE_TYPE_ID,
      ]);

    expect([...named].sort()).toEqual(
      [ROOT_SITE_TYPE_ID.toString(), CHILD_SITE_TYPE_ID.toString()].sort(),
    );
    expect(readSpy).toHaveBeenCalledTimes(1);
  });
});

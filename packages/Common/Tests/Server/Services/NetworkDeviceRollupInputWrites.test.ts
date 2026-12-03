import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import NetworkSiteService from "../../../Server/Services/NetworkSiteService";
import MonitorService from "../../../Server/Services/MonitorService";
import NetworkAlertPolicyEngineService from "../../../Server/Services/NetworkAlertPolicyEngineService";
import NetworkSiteRollupQueue from "../../../Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import SnmpTrapReceiverUsersGeneration from "../../../Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import logger from "../../../Server/Utils/Logger";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import PositiveNumber from "../../../Types/PositiveNumber";
import ObjectID from "../../../Types/ObjectID";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import { OnDelete, OnUpdate } from "../../../Server/Types/Database/Hooks";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * A DEVICE WRITE OR DELETE THAT CHANGES WHAT ITS SITE ROLLS UP MARKS THE
 * SITE DUE (#12374).
 *
 * A site's rollup used to be worked out again ten minutes after its last
 * one, every site, whatever had happened: the stale-rollup sweep. It now
 * rolls a site up only when the site says it is due (nextRollupDueAt), so
 * every change to what a site reads has to mark it due when it happens.
 * These are the device changes no monitor status says anything about:
 *
 *   - archived or restored: a site rolls up only the devices not archived;
 *   - moved between Probe and Monitor: its poll facts stop or start
 *     counting - but not the method the Settings form sends again on every
 *     save;
 *   - given another polling interval: it moves the moment a device on the
 *     freshness fallback goes stale, which the site's next rollup is set by;
 *   - removed.
 *
 * Each marks the devices' sites, and the sites above them, due for their
 * project's rollup job (NetworkSiteService.requestRollupsForSitesAndAncestors),
 * only for the devices the write or delete touched, and never fails it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const DEVICE_A_ID: ObjectID = new ObjectID(
  "aaaaaaaa-0000-4000-8000-00000000000a",
);
const DEVICE_B_ID: ObjectID = new ObjectID(
  "bbbbbbbb-0000-4000-8000-00000000000b",
);
const DEVICE_AT_NO_SITE_ID: ObjectID = new ObjectID(
  "cccccccc-0000-4000-8000-00000000000c",
);
const SITE_A_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SITE_B_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

function device(
  id: ObjectID,
  siteId: ObjectID | null,
  monitoringMethod?: string,
): NetworkDevice {
  return {
    id: id,
    _id: id.toString(),
    projectId: PROJECT_ID,
    ...(siteId ? { siteId: siteId } : {}),
    ...(monitoringMethod ? { monitoringMethod: monitoringMethod } : {}),
  } as unknown as NetworkDevice;
}

// The devices of the write, as onBeforeUpdate's snapshot has them.
const DEVICES: Array<NetworkDevice> = [
  device(DEVICE_A_ID, SITE_A_ID),
  device(DEVICE_B_ID, SITE_B_ID),
  device(DEVICE_AT_NO_SITE_ID, null),
];

function stubRollupQueue(): jest.SpyInstance {
  return jest
    .spyOn(NetworkSiteRollupQueue, "markDue")
    .mockResolvedValue(true as never);
}

// The ids of the sites marked due, in the devices' project, sorted.
function markedSiteIds(markDue: jest.SpyInstance): Array<string> {
  return markDue.mock.calls
    .flatMap((call: Array<any>): Array<string> => {
      expect(call[0].projectId.toString()).toBe(PROJECT_ID.toString());

      return call[0].siteIds.map((siteId: ObjectID): string => {
        return siteId.toString();
      });
    })
    .sort();
}

describe("NetworkDeviceService.onUpdateSuccess: writes that change what a site rolls up", () => {
  beforeEach(() => {
    // Every other step a write of these columns takes: none of them is under test.
    jest
      .spyOn(NetworkDeviceService as any, "reconcileAlertPoliciesAfterUpdate")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(NetworkDeviceService, "refreshStampedMonitorStatus")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(NetworkDeviceService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(NetworkDeviceService as any, "makeDueNow")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function onUpdate(data: {
    data: Record<string, unknown>;
    previousDevices?: Array<NetworkDevice> | undefined;
    wasMonitorBackedByDeviceId?: Record<string, boolean> | undefined;
  }): OnUpdate<NetworkDevice> {
    return {
      updateBy: {
        query: {},
        data: data.data,
        props: { isRoot: true },
      } as unknown as UpdateBy<NetworkDevice>,
      carryForward: {
        previousDevices: data.previousDevices || DEVICES,
        ...(data.wasMonitorBackedByDeviceId
          ? { wasMonitorBackedByDeviceId: data.wasMonitorBackedByDeviceId }
          : {}),
      },
    };
  }

  async function update(
    value: OnUpdate<NetworkDevice>,
    updatedItemIds: Array<ObjectID> = [
      DEVICE_A_ID,
      DEVICE_B_ID,
      DEVICE_AT_NO_SITE_ID,
    ],
  ): Promise<void> {
    await (NetworkDeviceService as any).onUpdateSuccess(value, updatedItemIds);
  }

  it.each([
    ["archived", { isArchived: true }],
    ["restored", { isArchived: false }],
    ["given another polling interval", { pollingIntervalInMinutes: 1 }],
  ])(
    "devices %s mark their sites due, once, together",
    async (_label: string, data: Record<string, unknown>) => {
      const markDue: jest.SpyInstance = stubRollupQueue();

      await update(onUpdate({ data: data }));

      expect(markDue).toHaveBeenCalledTimes(1);
      expect(markedSiteIds(markDue)).toEqual(
        [SITE_A_ID.toString(), SITE_B_ID.toString()].sort(),
      );
    },
  );

  // onUpdateSuccess runs even when the permission-scoped UPDATE matched fewer rows.
  it("marks only the sites of the devices the write touched", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await update(onUpdate({ data: { isArchived: true } }), [DEVICE_B_ID]);

    expect(markedSiteIds(markDue)).toEqual([SITE_B_ID.toString()]);
  });

  it("marks nothing when no device it touched is at a site", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await update(onUpdate({ data: { isArchived: true } }), [
      DEVICE_AT_NO_SITE_ID,
    ]);

    expect(markDue).not.toHaveBeenCalled();
  });

  it("devices moved from Probe to Monitor mark their sites due", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await update(
      onUpdate({
        data: { monitoringMethod: NetworkDeviceMonitoringMethod.Monitor },
        wasMonitorBackedByDeviceId: {
          [DEVICE_A_ID.toString()]: false,
          [DEVICE_B_ID.toString()]: true,
          [DEVICE_AT_NO_SITE_ID.toString()]: false,
        },
      }),
    );

    // B was monitor-backed already: nothing it rolls up moved.
    expect(markedSiteIds(markDue)).toEqual([SITE_A_ID.toString()]);
  });

  it("devices moved from Monitor to Probe mark their sites due", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await update(
      onUpdate({
        data: { monitoringMethod: NetworkDeviceMonitoringMethod.Probe },
        wasMonitorBackedByDeviceId: {
          [DEVICE_A_ID.toString()]: false,
          [DEVICE_B_ID.toString()]: true,
          [DEVICE_AT_NO_SITE_ID.toString()]: true,
        },
      }),
    );

    expect(markedSiteIds(markDue)).toEqual([SITE_B_ID.toString()]);
  });

  /*
   * The Settings form sends the method again on every save. A save that
   * changes nothing the site reads marks nothing.
   */
  it("the method sent again unchanged marks nothing", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await update(
      onUpdate({
        data: {
          monitoringMethod: NetworkDeviceMonitoringMethod.Probe,
          name: "core-switch",
        },
        wasMonitorBackedByDeviceId: {
          [DEVICE_A_ID.toString()]: false,
          [DEVICE_B_ID.toString()]: false,
          [DEVICE_AT_NO_SITE_ID.toString()]: false,
        },
      }),
    );

    expect(markDue).not.toHaveBeenCalled();
  });

  it("a device whose method before the write was not recorded is counted in", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await update(
      onUpdate({
        data: { monitoringMethod: NetworkDeviceMonitoringMethod.Probe },
        wasMonitorBackedByDeviceId: {},
      }),
      [DEVICE_A_ID],
    );

    expect(markedSiteIds(markDue)).toEqual([SITE_A_ID.toString()]);
  });

  it("a write of anything else marks nothing", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await update(onUpdate({ data: { description: "racked in row 4" } }));

    expect(markDue).not.toHaveBeenCalled();
  });

  /*
   * A write that also moves the devices marks the old and the new sites
   * through the site maintenance; this marks nothing more.
   */
  it("a write that also moves the devices marks their sites through the move alone", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await update(
      onUpdate({
        data: { isArchived: true, siteId: SITE_B_ID },
        previousDevices: [device(DEVICE_A_ID, SITE_A_ID)],
      }),
      [DEVICE_A_ID],
    );

    expect(markDue).toHaveBeenCalledTimes(1);
    expect(markedSiteIds(markDue)).toEqual(
      [SITE_A_ID.toString(), SITE_B_ID.toString()].sort(),
    );
  });

  it("never fails the write when the sites cannot be marked", async () => {
    jest
      .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
      .mockRejectedValue(new Error("Valkey is gone") as never);
    const error: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    await expect(
      update(onUpdate({ data: { isArchived: true } })),
    ).resolves.toBeUndefined();
    expect(
      error.mock.calls.some((call: Array<unknown>): boolean => {
        return String(call[0]).includes("Valkey is gone");
      }),
    ).toBe(true);
  });
});

describe("NetworkDeviceService.onBeforeUpdate: a polling interval write knows its devices", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("takes the snapshot onUpdateSuccess marks the devices' sites from", async () => {
    const snapshot: jest.SpyInstance = jest
      .spyOn(NetworkDeviceService as any, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([device(DEVICE_A_ID, SITE_A_ID)] as never);

    const result: OnUpdate<NetworkDevice> = await (
      NetworkDeviceService as any
    ).onBeforeUpdate({
      query: { _id: DEVICE_A_ID },
      data: { pollingIntervalInMinutes: 1 },
      props: { isRoot: true },
    } as unknown as UpdateBy<NetworkDevice>);

    expect(snapshot).toHaveBeenCalledTimes(1);
    expect(snapshot.mock.calls[0]![1]).toMatchObject({
      _id: true,
      projectId: true,
      siteId: true,
    });
    expect(
      (result.carryForward as { previousDevices: Array<NetworkDevice> })
        .previousDevices,
    ).toEqual([device(DEVICE_A_ID, SITE_A_ID)]);
  });
});

describe("NetworkDeviceService: removed devices mark their sites due", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("onBeforeDelete reads each device's site, and hands the devices on", async () => {
    const devices: Array<NetworkDevice> = [
      device(DEVICE_A_ID, SITE_A_ID),
      device(DEVICE_AT_NO_SITE_ID, null),
    ];
    const read: jest.SpyInstance = jest
      .spyOn(NetworkDeviceService as any, "findRowsAndHoldDeleteToThem")
      .mockResolvedValue(devices as never);
    jest
      .spyOn(MonitorService, "countBy")
      .mockResolvedValue(new PositiveNumber(0) as never);
    jest
      .spyOn(NetworkAlertPolicyEngineService, "deletePolicyMonitorsForDevices")
      .mockResolvedValue(undefined as never);

    const result: OnDelete<NetworkDevice> = await (
      NetworkDeviceService as any
    ).onBeforeDelete({
      query: { _id: DEVICE_A_ID },
      limit: 1,
      skip: 0,
      props: { isRoot: true },
    } as unknown as DeleteBy<NetworkDevice>);

    expect(read.mock.calls[0]![1]).toMatchObject({
      _id: true,
      projectId: true,
      probeId: true,
      siteId: true,
    });
    // Beside the probes whose trap receivers it tells (#12308).
    expect(result.carryForward).toEqual({
      probeIdByDeviceId: {
        [DEVICE_A_ID.toString()]: null,
        [DEVICE_AT_NO_SITE_ID.toString()]: null,
      },
      devices: devices,
    });
  });

  function onDelete(
    devices: Array<NetworkDevice> | null,
  ): OnDelete<NetworkDevice> {
    return {
      deleteBy: {
        query: {},
        props: { isRoot: true },
      } as unknown as DeleteBy<NetworkDevice>,
      carryForward: devices ? { devices: devices } : null,
    };
  }

  it("onDeleteSuccess marks the sites of the devices it removed, once, together", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await (NetworkDeviceService as any).onDeleteSuccess(onDelete(DEVICES), [
      DEVICE_A_ID,
      DEVICE_B_ID,
      DEVICE_AT_NO_SITE_ID,
    ]);

    expect(markDue).toHaveBeenCalledTimes(1);
    expect(markedSiteIds(markDue)).toEqual(
      [SITE_A_ID.toString(), SITE_B_ID.toString()].sort(),
    );
  });

  it("marks only the sites of the devices the delete removed", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await (NetworkDeviceService as any).onDeleteSuccess(onDelete(DEVICES), [
      DEVICE_A_ID,
    ]);

    expect(markedSiteIds(markDue)).toEqual([SITE_A_ID.toString()]);
  });

  it("tells the removed devices' probes as well as marking their sites (#12308)", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();
    const bump: jest.SpyInstance = jest
      .spyOn(SnmpTrapReceiverUsersGeneration, "bumpProbes")
      .mockResolvedValue(undefined as never);
    const PROBE_ID: string = "12374aaa-0000-4000-8000-0000000000c1";

    await (NetworkDeviceService as any).onDeleteSuccess(
      {
        ...onDelete(DEVICES),
        carryForward: {
          probeIdByDeviceId: { [DEVICE_A_ID.toString()]: PROBE_ID },
          devices: DEVICES,
        },
      },
      [DEVICE_A_ID],
    );

    expect(bump).toHaveBeenCalledWith([PROBE_ID]);
    expect(markedSiteIds(markDue)).toEqual([SITE_A_ID.toString()]);
  });

  it("marks nothing for a delete that read no devices", async () => {
    const markDue: jest.SpyInstance = stubRollupQueue();

    await (NetworkDeviceService as any).onDeleteSuccess(onDelete(null), [
      DEVICE_A_ID,
    ]);

    expect(markDue).not.toHaveBeenCalled();
  });

  it("never fails the delete when the sites cannot be marked: its rows are gone", async () => {
    jest
      .spyOn(NetworkSiteService, "requestRollupsForSitesAndAncestors")
      .mockRejectedValue(new Error("Valkey is gone") as never);
    const error: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {
        return undefined;
      }) as never);
    const value: OnDelete<NetworkDevice> = onDelete(DEVICES);

    await expect(
      (NetworkDeviceService as any).onDeleteSuccess(value, [DEVICE_A_ID]),
    ).resolves.toBe(value);
    expect(String(error.mock.calls[0]![0])).toContain("Valkey is gone");
  });
});

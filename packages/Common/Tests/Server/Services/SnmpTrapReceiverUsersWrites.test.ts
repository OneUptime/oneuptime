import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkSite from "../../../Models/DatabaseModels/NetworkSite";
import NetworkSnmpCredentialProfile from "../../../Models/DatabaseModels/NetworkSnmpCredentialProfile";
import Probe from "../../../Models/DatabaseModels/Probe";
import CacheGenerations from "../../../Server/Infrastructure/CacheGenerations";
import MonitorService from "../../../Server/Services/MonitorService";
import NetworkAlertPolicyEngineService from "../../../Server/Services/NetworkAlertPolicyEngineService";
import { Service as NetworkDeviceServiceType } from "../../../Server/Services/NetworkDeviceService";
import { Service as NetworkSiteServiceType } from "../../../Server/Services/NetworkSiteService";
import { Service as NetworkSnmpCredentialProfileServiceType } from "../../../Server/Services/NetworkSnmpCredentialProfileService";
import { Service as ProbeServiceType } from "../../../Server/Services/ProbeService";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import {
  OnCreate,
  OnDelete,
  OnUpdate,
} from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import logger from "../../../Server/Utils/Logger";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * THE WRITES THAT HAND A PROBE'S TRAP RECEIVER NEW SNMPv3 USERS
 * (OneUptime issue #12308).
 *
 * A probe's users are read once and kept while nothing they are read from
 * changes (SnmpTrapReceiverUsersGeneration). So every write of what they are
 * read from must start a new generation - a device's for the probes it was
 * and is on, a site's or a credential profile's for every probe, a probe's
 * for itself - and the writes every poll makes must start none. Each hook is
 * driven directly; the generations are watched where they are started
 * (CacheGenerations.bump).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12308000-0000-4000-8000-000000000001",
);
const DEVICE_ID: ObjectID = new ObjectID(
  "12308000-0000-4000-8000-0000000000d1",
);
const OTHER_DEVICE_ID: ObjectID = new ObjectID(
  "12308000-0000-4000-8000-0000000000d2",
);
const OLD_PROBE: ObjectID = new ObjectID(
  "12308000-0000-4000-8000-0000000000a1",
);
const NEW_PROBE: ObjectID = new ObjectID(
  "12308000-0000-4000-8000-0000000000a2",
);
const SITE_ID: ObjectID = new ObjectID("12308000-0000-4000-8000-0000000000e1");

type QueryFunction = (
  sql: string,
  parameters?: Array<unknown>,
) => Promise<unknown>;

interface Hooks<T extends DatabaseBaseModel> {
  onCreateSuccess: (onCreate: OnCreate<T>, createdItem: T) => Promise<T>;
  onUpdateSuccess: (
    onUpdate: OnUpdate<T>,
    updatedItemIds: Array<ObjectID>,
  ) => Promise<OnUpdate<T>>;
  onBeforeDelete: (deleteBy: DeleteBy<T>) => Promise<OnDelete<T>>;
  onDeleteSuccess: (
    onDelete: OnDelete<T>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ) => Promise<OnDelete<T>>;
}

let bump: Mock<(keys: Array<string>) => Promise<void>>;

// Every key a write started a new generation of, in order.
function keysBumped(): Array<string> {
  return bump.mock.calls.flatMap((call: Array<unknown>): Array<string> => {
    return call[0] as Array<string>;
  });
}

function probeKey(probeId: ObjectID): string {
  return `probe:${probeId.toString()}`;
}

function onUpdate<T extends DatabaseBaseModel>(
  data: Record<string, unknown>,
  carryForward: unknown = null,
): OnUpdate<T> {
  return {
    updateBy: {
      query: {},
      data: data,
      props: { isRoot: true },
    } as unknown as UpdateBy<T>,
    carryForward: carryForward,
  };
}

function deviceOn(id: ObjectID, probeId: ObjectID | undefined): NetworkDevice {
  const device: NetworkDevice = new NetworkDevice(id);
  device.projectId = PROJECT_ID;

  if (probeId) {
    device.probeId = probeId;
  }

  return device;
}

beforeEach(() => {
  bump = jest
    .spyOn(CacheGenerations.prototype, "bump")
    .mockResolvedValue(undefined as never) as unknown as Mock<
    (keys: Array<string>) => Promise<void>
  >;

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a device", () => {
  let service: NetworkDeviceServiceType;
  let hooks: Hooks<NetworkDevice>;
  let query: Mock<QueryFunction>;
  // The probe each device is on now, as the probe read answers it.
  let probeOfDevice: Map<string, string>;

  beforeEach(() => {
    service = new NetworkDeviceServiceType();
    hooks = service as unknown as Hooks<NetworkDevice>;
    probeOfDevice = new Map();
    query = jest.fn<QueryFunction>(
      async (sql: string, parameters?: Array<unknown>): Promise<unknown> => {
        if (!sql.includes('SELECT DISTINCT "probeId"::text AS "id"')) {
          return [];
        }

        const ids: Array<string> = (parameters?.[0] as Array<string>) || [];

        return Array.from(
          new Set(
            ids
              .map((id: string): string | undefined => {
                return probeOfDevice.get(id);
              })
              .filter((probeId: string | undefined): boolean => {
                return Boolean(probeId);
              }),
          ),
        ).map((probeId: string | undefined) => {
          return { id: probeId };
        });
      },
    );
    jest
      .spyOn(service, "getRepository")
      .mockReturnValue({ manager: { query } } as never);
  });

  // The statements that read which probes devices are on.
  function probeReads(): Array<Array<unknown>> {
    return query.mock.calls
      .filter((call: Array<unknown>): boolean => {
        return String(call[0]).includes('SELECT DISTINCT "probeId"');
      })
      .map((call: Array<unknown>): Array<unknown> => {
        return call[1] as Array<unknown>;
      });
  }

  test("created: its probe's users are read again at the probe's next ask", async () => {
    const created: NetworkDevice = deviceOn(DEVICE_ID, NEW_PROBE);
    // No project: the rule engines that run on a created device stay out of this.
    created.projectId = undefined as unknown as ObjectID;

    await hooks.onCreateSuccess({ createBy: {} } as never, created);

    expect(keysBumped()).toEqual([probeKey(NEW_PROBE)]);
  });

  test("created with no probe: no generation is started", async () => {
    const created: NetworkDevice = deviceOn(DEVICE_ID, undefined);
    created.projectId = undefined as unknown as ObjectID;

    await hooks.onCreateSuccess({ createBy: {} } as never, created);

    expect(bump).not.toHaveBeenCalled();
  });

  test("its SNMPv3 credentials changed: the probe it is on, read in one statement", async () => {
    probeOfDevice.set(DEVICE_ID.toString(), OLD_PROBE.toString());
    probeOfDevice.set(OTHER_DEVICE_ID.toString(), OLD_PROBE.toString());

    await hooks.onUpdateSuccess(onUpdate({ snmpV3AuthKey: "rotated" }), [
      DEVICE_ID,
      OTHER_DEVICE_ID,
    ]);

    expect(probeReads()).toEqual([
      [[DEVICE_ID.toString(), OTHER_DEVICE_ID.toString()]],
    ]);
    expect(keysBumped()).toEqual([probeKey(OLD_PROBE)]);
  });

  test("moved to another probe: the probe it left, from the snapshot before the write, and the one it is on now", async () => {
    probeOfDevice.set(DEVICE_ID.toString(), NEW_PROBE.toString());

    await hooks.onUpdateSuccess(
      onUpdate(
        { probeId: NEW_PROBE },
        { previousDevices: [deviceOn(DEVICE_ID, OLD_PROBE)] },
      ),
      [DEVICE_ID],
    );

    expect(keysBumped()).toEqual([probeKey(OLD_PROBE), probeKey(NEW_PROBE)]);
  });

  test.each([
    [{ hostname: "10.20.30.40" }],
    [{ otherAddresses: "10.20.30.41" }],
    [{ siteId: SITE_ID }],
    [{ snmpCredentialProfileId: ObjectID.generate() }],
    [{ snmpVersion: "V3" }],
    [{ deletedAt: new Date() }],
  ])(
    "a write of %j starts its probe's",
    async (data: Record<string, unknown>) => {
      probeOfDevice.set(DEVICE_ID.toString(), OLD_PROBE.toString());

      await hooks.onUpdateSuccess(onUpdate(data), [DEVICE_ID]);

      expect(keysBumped()).toEqual([probeKey(OLD_PROBE)]);
    },
  );

  test("a poll's own writes start none, and read nothing for it", async () => {
    probeOfDevice.set(DEVICE_ID.toString(), OLD_PROBE.toString());

    await hooks.onUpdateSuccess(
      onUpdate({
        sysName: "core-1",
        sysDescr: "Cisco IOS",
        vendor: "Cisco",
        lldpNeighbors: [],
        snmpEngineId: "80000009030000C0FFEE0001",
      }),
      [DEVICE_ID],
    );

    expect(probeReads()).toEqual([]);
    expect(bump).not.toHaveBeenCalled();
  });

  test("an update that matched no device starts none", async () => {
    await hooks.onUpdateSuccess(onUpdate({ snmpV3AuthKey: "rotated" }), []);

    expect(probeReads()).toEqual([]);
    expect(bump).not.toHaveBeenCalled();
  });

  test("a probe read that fails is logged, and the saved write is not failed for it", async () => {
    query.mockRejectedValue(new Error("connection reset") as never);

    const update: OnUpdate<NetworkDevice> = onUpdate({
      snmpV3AuthKey: "rotated",
    });

    await expect(hooks.onUpdateSuccess(update, [DEVICE_ID])).resolves.toBe(
      update,
    );
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("trap receivers"),
    );
  });

  test("deleted: the delete reads each device's probe, and only the devices it removed start theirs", async () => {
    jest
      .spyOn(
        service as unknown as {
          findRowsAndHoldDeleteToThem: (
            deleteBy: DeleteBy<NetworkDevice>,
            select: Record<string, true>,
          ) => Promise<Array<NetworkDevice>>;
        },
        "findRowsAndHoldDeleteToThem",
      )
      .mockImplementation(
        async (
          _deleteBy: DeleteBy<NetworkDevice>,
          select: Record<string, true>,
        ): Promise<Array<NetworkDevice>> => {
          expect(select["probeId"]).toBe(true);

          return [
            deviceOn(DEVICE_ID, OLD_PROBE),
            deviceOn(OTHER_DEVICE_ID, NEW_PROBE),
          ];
        },
      );
    jest
      .spyOn(MonitorService, "countBy")
      .mockResolvedValue(new PositiveNumber(0) as never);
    jest
      .spyOn(NetworkAlertPolicyEngineService, "deletePolicyMonitorsForDevices")
      .mockResolvedValue(undefined as never);

    const onDelete: OnDelete<NetworkDevice> = await hooks.onBeforeDelete({
      query: {},
      props: { isRoot: true },
    } as unknown as DeleteBy<NetworkDevice>);

    expect(bump).not.toHaveBeenCalled();

    // The other device was not removed: its probe keeps its users.
    await hooks.onDeleteSuccess(onDelete, [DEVICE_ID]);

    expect(keysBumped()).toEqual([probeKey(OLD_PROBE)]);
  });

  test("deleted with nothing carried forward starts none", async () => {
    await hooks.onDeleteSuccess(
      { deleteBy: {} as DeleteBy<NetworkDevice>, carryForward: null },
      [DEVICE_ID],
    );

    expect(bump).not.toHaveBeenCalled();
  });
});

describe("a site", () => {
  let service: NetworkSiteServiceType;
  let hooks: Hooks<NetworkSite>;

  beforeEach(() => {
    service = new NetworkSiteServiceType();
    hooks = service as unknown as Hooks<NetworkSite>;
    jest
      .spyOn(service, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);
  });

  test("created with a Default Probe: that probe's users are read again", async () => {
    const created: NetworkSite = new NetworkSite(SITE_ID);
    created.projectId = PROJECT_ID;
    created.probeId = NEW_PROBE;

    await hooks.onCreateSuccess(
      { createBy: {}, carryForward: { parentPath: null } } as never,
      created,
    );

    expect(keysBumped()).toEqual([probeKey(NEW_PROBE)]);
  });

  test.each([
    [{ probeId: NEW_PROBE }],
    [{ snmpCredentialProfileId: ObjectID.generate() }],
    [{ deletedAt: new Date() }],
  ])(
    "a write of %j reads every probe's users again",
    async (data: Record<string, unknown>) => {
      await hooks.onUpdateSuccess(onUpdate(data), [SITE_ID]);

      expect(keysBumped()).toEqual(["every-probe"]);
    },
  );

  test("a write of its name starts none", async () => {
    await hooks.onUpdateSuccess(onUpdate({ name: "Branch 7" }), [SITE_ID]);

    expect(bump).not.toHaveBeenCalled();
  });

  test("deleted: every probe's users are read again", async () => {
    await hooks.onDeleteSuccess(
      { deleteBy: {} as DeleteBy<NetworkSite>, carryForward: null },
      [SITE_ID],
    );

    expect(keysBumped()).toEqual(["every-probe"]);
  });

  test("a delete that removed nothing starts none", async () => {
    await hooks.onDeleteSuccess(
      { deleteBy: {} as DeleteBy<NetworkSite>, carryForward: null },
      [],
    );

    expect(bump).not.toHaveBeenCalled();
  });
});

describe("a credential profile", () => {
  let hooks: Hooks<NetworkSnmpCredentialProfile>;

  beforeEach(() => {
    hooks =
      new NetworkSnmpCredentialProfileServiceType() as unknown as Hooks<NetworkSnmpCredentialProfile>;
  });

  test.each([
    [{ snmpV3AuthKey: "rotated" }],
    [{ snmpVersion: "V3" }],
    [{ name: "Branch v3", snmpV3PrivKey: "rotated" }],
  ])(
    "a write of %j reads every probe's users again",
    async (data: Record<string, unknown>) => {
      await hooks.onUpdateSuccess(onUpdate(data), [ObjectID.generate()]);

      expect(keysBumped()).toEqual(["every-probe"]);
    },
  );

  test("a write of its name or description only starts none", async () => {
    await hooks.onUpdateSuccess(
      onUpdate({ name: "Branch v3", description: "The branch offices" }),
      [ObjectID.generate()],
    );

    expect(bump).not.toHaveBeenCalled();
  });
});

describe("a probe", () => {
  let hooks: Hooks<Probe>;

  beforeEach(() => {
    hooks = new ProbeServiceType() as unknown as Hooks<Probe>;
  });

  test("made global, or given to a project: its own users are read again", async () => {
    await hooks.onUpdateSuccess(onUpdate({ isGlobalProbe: true }), [OLD_PROBE]);

    expect(keysBumped()).toEqual([probeKey(OLD_PROBE)]);
  });

  test("its liveness written: none", async () => {
    await hooks.onUpdateSuccess(onUpdate({ lastAlive: new Date() }), [
      OLD_PROBE,
    ]);

    expect(bump).not.toHaveBeenCalled();
  });
});

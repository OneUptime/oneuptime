import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";
import DeviceManagementConnection from "../../../../Models/DatabaseModels/DeviceManagementConnection";
import ManagedDevice from "../../../../Models/DatabaseModels/ManagedDevice";
import ManagedDeviceService from "../../../../Server/Services/ManagedDeviceService";
import ManagedDeviceInventory, {
  IMPORT_ONLY_ATTRIBUTE_KEYS,
  MANAGED_DEVICE_INVENTORY_SELECT,
  ManagedDeviceHostCandidate,
  ManagedDeviceHostChoice,
  ManagedDeviceHostSubject,
  ManagedDeviceInventoryOutcome,
  chooseManagedDeviceHost,
  getManagedDeviceHostAttributes,
  getManagedDeviceHostDisplayName,
  isImportOnlyHost,
  mergeManagedDeviceHostAttributes,
  readWrittenHostState,
} from "../../../../Server/Utils/DeviceManagement/ManagedDeviceInventory";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../Types/ObjectID";
import {
  FakeDeviceManagementDb,
  installFakeDeviceManagementDb,
} from "./FakeDeviceManagementDb";
import {
  MANAGED_DEVICE_RESOURCE_TYPE,
  ManagedDeviceHostMatch,
  getManagedDeviceServiceAttributeKeys,
} from "../../../../Types/DeviceManagement/ManagedDeviceIdentity";
import { ManagedDevicePlatform } from "../../../../Types/DeviceManagement/ManagedDevicePlatform";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";

/*
 * The identity contract, as pure rules: which host a managed device is -
 * the one telemetry names by its Esper name, else by its Esper ID, else by
 * its serial number, else one the import makes - which host it lets go,
 * what it writes to its host, and that it never overwrites a value
 * telemetry or a person wrote.
 */

const DEVICE_ROW: string = "d0000000-0000-4000-8000-000000000001";

function host(
  id: string,
  overrides: Partial<ManagedDeviceHostCandidate> = {},
): ManagedDeviceHostCandidate {
  return {
    id,
    entityKey: `key-${id}`,
    source: "discovered",
    resourceType: "",
    resourceId: "",
    displayName: id,
    descriptiveAttributes: {},
    hasCustomFields: false,
    isArchived: false,
    lastSeenAt: null,
    ...overrides,
  };
}

function subject(
  overrides: Partial<ManagedDeviceHostSubject> = {},
): ManagedDeviceHostSubject {
  return {
    id: DEVICE_ROW,
    inventoryItemId: "",
    inventoryMatch: undefined,
    written: { attributes: {}, displayName: "" },
    ...overrides,
  };
}

// A host the import made for the device, holding only what it wrote.
function madeHost(attributes: Dictionary<string> = { "os.name": "Android" }): {
  item: ManagedDeviceHostCandidate;
  device: ManagedDeviceHostSubject;
} {
  return {
    item: host("made", {
      source: "inventory",
      resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
      resourceId: DEVICE_ROW,
      descriptiveAttributes: { ...attributes },
    }),
    device: subject({
      inventoryItemId: "made",
      inventoryMatch: ManagedDeviceHostMatch.Created,
      written: { attributes: { ...attributes }, displayName: "Kiosk" },
    }),
  };
}

function choose(data: {
  device?: ManagedDeviceHostSubject;
  current?: ManagedDeviceHostCandidate;
  byName?: ManagedDeviceHostCandidate;
  bySerial?: Array<ManagedDeviceHostCandidate>;
  heldByOthers?: Array<string>;
}): ManagedDeviceHostChoice {
  return chooseManagedDeviceHost({
    device: data.device ?? subject(),
    current: data.current,
    byName: data.byName,
    bySerial: data.bySerial ?? [],
    heldByOthers: new Set<string>(data.heldByOthers ?? []),
  });
}

describe("which host a device is", () => {
  test("1. the host telemetry names by the device's Esper name", () => {
    expect(
      choose({
        byName: host("named"),
        bySerial: [host("by-serial")],
      }),
    ).toEqual({ match: ManagedDeviceHostMatch.Name, itemId: "named" });
  });

  test("2. else the one host with the device's serial number", () => {
    expect(choose({ bySerial: [host("by-serial")] })).toEqual({
      match: ManagedDeviceHostMatch.SerialNumber,
      itemId: "by-serial",
    });
  });

  test("...but two hosts with one serial number say nothing certain", () => {
    expect(choose({ bySerial: [host("one"), host("two")] })).toEqual({
      match: ManagedDeviceHostMatch.Created,
      itemId: "",
    });
  });

  test("3. else none: one is made", () => {
    expect(choose({})).toEqual({
      match: ManagedDeviceHostMatch.Created,
      itemId: "",
    });
  });

  test("a host another device holds is never taken", () => {
    expect(
      choose({
        byName: host("named"),
        bySerial: [host("by-serial")],
        heldByOthers: ["named", "by-serial"],
      }),
    ).toEqual({ match: ManagedDeviceHostMatch.Created, itemId: "" });
  });

  test("the host the import made, found by name, is kept while no telemetry matches", () => {
    const { item, device } = madeHost();

    expect(choose({ device, current: item, byName: item })).toEqual({
      match: ManagedDeviceHostMatch.Created,
      itemId: "made",
    });
  });

  test("...and gives way to a host telemetry reports by serial number: deleted, being the import's alone", () => {
    const { item, device } = madeHost();
    const telemetry: ManagedDeviceHostCandidate = host("telemetry");

    expect(
      choose({ device, current: item, byName: item, bySerial: [telemetry] }),
    ).toEqual({
      match: ManagedDeviceHostMatch.SerialNumber,
      itemId: "telemetry",
      release: { item, deleteIt: true },
    });
  });

  test("a made host telemetry has written to is the device's, by its name", () => {
    const { item, device } = madeHost();
    item.descriptiveAttributes["os.type"] = "linux";

    expect(
      choose({
        device,
        current: item,
        byName: item,
        bySerial: [host("other")],
      }),
    ).toEqual({ match: ManagedDeviceHostMatch.Name, itemId: "made" });
  });

  test("a made host someone added custom fields to is kept", () => {
    const { item, device } = madeHost();
    item.hasCustomFields = true;

    expect(
      choose({ device, current: item, byName: item, bySerial: [host("other")] })
        .itemId,
    ).toBe("made");
  });

  test("a host the device took from telemetry is handed back, not deleted, when the device is another host now", () => {
    const adopted: ManagedDeviceHostCandidate = host("adopted", {
      source: "inventory",
      resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
      resourceId: DEVICE_ROW,
    });
    const device: ManagedDeviceHostSubject = subject({
      inventoryItemId: "adopted",
      inventoryMatch: ManagedDeviceHostMatch.SerialNumber,
    });

    expect(choose({ device, current: adopted, byName: host("named") })).toEqual(
      {
        match: ManagedDeviceHostMatch.Name,
        itemId: "named",
        release: { item: adopted, deleteIt: false },
      },
    );
  });
});

describe("a host the import alone wrote", () => {
  test("made by the import, pointing at the device, holding only what it wrote", () => {
    const { item, device } = madeHost({
      "os.name": "Android",
      "os.version": "13",
    });

    expect(isImportOnlyHost(item, device)).toBe(true);

    item.descriptiveAttributes["os.version"] = "14";
    expect(isImportOnlyHost(item, device)).toBe(false);
  });

  test("never one telemetry made, nor one pointing at another device", () => {
    const { item, device } = madeHost();

    expect(
      isImportOnlyHost(item, {
        ...device,
        inventoryMatch: ManagedDeviceHostMatch.Name,
      }),
    ).toBe(false);
    expect(isImportOnlyHost({ ...item, resourceId: "another" }, device)).toBe(
      false,
    );
  });
});

describe("what a host is described by", () => {
  test("the asset details every machine in Inventory uses, and Esper's own facts beside them", () => {
    expect(
      getManagedDeviceHostAttributes({
        providerDeviceId: "811a2d27-13fd-4358-8dc3-aed049e73ce7",
        deviceName: "ESP-ID-AAAAW",
        serialNumber: "R9KT30ABC12",
        manufacturer: "Elo Touch Solutions",
        model: "I-Series 4",
        osVersion: "13",
        buildNumber: "TKQ1.221114.001",
        securityPatchLevel: "2024-09-01",
        groupName: "West",
        groupPath: "Stores/West",
        ipAddresses: "10.40.12.31, fe80::1",
        macAddress: "a4:c1:38:00:12:7f",
        isKioskMode: true,
      }),
    ).toEqual({
      "host.serial_number": "R9KT30ABC12",
      "device.manufacturer": "Elo Touch Solutions",
      "device.model.name": "I-Series 4",
      "device.firmware.version": "TKQ1.221114.001",
      "os.name": "Android",
      "os.version": "13",
      "host.ip": "10.40.12.31, fe80::1",
      "host.mac": "A4-C1-38-00-12-7F",
      "device.type": "kiosk",
      "esper.device.id": "811a2d27-13fd-4358-8dc3-aed049e73ce7",
      "esper.device.name": "ESP-ID-AAAAW",
      "esper.group": "Stores/West",
      "android.os.security_patch": "2024-09-01",
    });
  });

  test("an unknown fact is left out; a placeholder serial number is no serial number", () => {
    expect(
      getManagedDeviceHostAttributes({
        providerDeviceId: "id",
        serialNumber: "unknown",
        isKioskMode: false,
      }),
    ).toEqual({ "os.name": "Android", "esper.device.id": "id" });
  });

  // #9837: what a device runs names its operating system.
  test("an Apple device runs what its platform says, and has no Android patch level", () => {
    expect(
      getManagedDeviceHostAttributes({
        providerDeviceId: "id",
        provider: "esper",
        platform: ManagedDevicePlatform.IPadOS,
        osVersion: "17.4.1",
        buildNumber: "21E236",
        securityPatchLevel: "2024-09-01",
      }),
    ).toEqual({
      "device.firmware.version": "21E236",
      "os.name": "iPadOS",
      "os.version": "17.4.1",
      "esper.device.id": "id",
    });
  });

  test("a device of a platform OneUptime does not name runs what its service calls it", () => {
    expect(
      getManagedDeviceHostAttributes({
        providerDeviceId: "id",
        platform: ManagedDevicePlatform.Other,
        serviceOperatingSystem: "ChromeOS",
      })["os.name"],
    ).toBe("ChromeOS");
    expect(
      getManagedDeviceHostAttributes({
        providerDeviceId: "id",
        platform: ManagedDevicePlatform.Other,
      })["os.name"],
    ).toBeUndefined();
  });

  test("a service's own facts are under its own name; a device of no known service is Esper's", () => {
    expect(getManagedDeviceServiceAttributeKeys("esper")).toEqual({
      deviceId: "esper.device.id",
      deviceName: "esper.device.name",
      group: "esper.group",
    });
    expect(getManagedDeviceServiceAttributeKeys(undefined)).toEqual(
      getManagedDeviceServiceAttributeKeys("esper"),
    );
    // Every service's keys are taken off a host that is let go.
    for (const key of ["esper.device.id", "esper.device.name", "esper.group"]) {
      expect(IMPORT_ONLY_ATTRIBUTE_KEYS).toContain(key);
    }
  });

  test("its name: the device's alias, else its Esper name", () => {
    expect(
      getManagedDeviceHostDisplayName({
        alias: "Store 0412 Kiosk 1",
        deviceName: "ESP-ID-AAAAW",
      }),
    ).toBe("Store 0412 Kiosk 1");
    expect(
      getManagedDeviceHostDisplayName({
        alias: " ",
        deviceName: "ESP-ID-AAAAW",
      }),
    ).toBe("ESP-ID-AAAAW");
  });
});

describe("never fighting telemetry or a person", () => {
  test("a value is written where the host has none", () => {
    expect(
      mergeManagedDeviceHostAttributes({
        current: { "os.type": "linux" },
        desired: { "os.version": "13" },
        written: {},
      }),
    ).toEqual({
      attributes: { "os.type": "linux", "os.version": "13" },
      written: { "os.version": "13" },
    });
  });

  test("a value someone else wrote is kept, and no longer the import's", () => {
    expect(
      mergeManagedDeviceHostAttributes({
        current: { "device.type": "pos terminal" },
        desired: { "device.type": "kiosk" },
        written: {},
      }),
    ).toBeNull();
  });

  test("the import's own value moves with the device", () => {
    expect(
      mergeManagedDeviceHostAttributes({
        current: { "os.version": "13" },
        desired: { "os.version": "14" },
        written: { "os.version": "13" },
      }),
    ).toEqual({
      attributes: { "os.version": "14" },
      written: { "os.version": "14" },
    });
  });

  test("a value the import no longer knows is taken back, unless someone changed it since", () => {
    expect(
      mergeManagedDeviceHostAttributes({
        current: { "host.ip": "10.0.0.1", "device.type": "pos" },
        desired: {},
        written: { "host.ip": "10.0.0.1", "device.type": "kiosk" },
      }),
    ).toEqual({ attributes: { "device.type": "pos" }, written: {} });
  });

  test("nothing changes: nothing is written", () => {
    expect(
      mergeManagedDeviceHostAttributes({
        current: { "os.version": "13" },
        desired: { "os.version": "13" },
        written: { "os.version": "13" },
      }),
    ).toBeNull();
  });
});

describe("what the import wrote last time", () => {
  test("read without trusting its shape", () => {
    const stored: JSONObject = {
      attributes: { "os.version": "13", bad: 4 },
      displayName: "Kiosk",
    };

    expect(readWrittenHostState(stored)).toEqual({
      attributes: { "os.version": "13" },
      displayName: "Kiosk",
    });
    expect(readWrittenHostState(null)).toEqual({
      attributes: {},
      displayName: "",
    });
    expect(readWrittenHostState([1])).toEqual({
      attributes: {},
      displayName: "",
    });
  });
});

/*
 * #12378: the pass is handed the devices the read read once - it reads none
 * of the connection's devices itself - and letting a connection go walks
 * them along the connection's index, never by OFFSET. Postgres is played by
 * maps (FakeDeviceManagementDb).
 */
describe("the devices a pass is handed, and a connection let go", () => {
  const PROJECT: ObjectID = new ObjectID(
    "11111111-1111-4111-8111-111111111111",
  );
  const CONNECTION: ObjectID = new ObjectID(
    "22222222-2222-4222-8222-222222222222",
  );
  const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

  let db: FakeDeviceManagementDb;

  interface DeviceRead {
    query: Record<string, unknown>;
    sort: JSONObject;
    skip: number;
    limit: number;
  }

  function deviceReads(): Array<DeviceRead> {
    return jest
      .mocked(ManagedDeviceService.findBy)
      .mock.calls.map((call: Array<unknown>): DeviceRead => {
        return call[0] as DeviceRead;
      });
  }

  // The key a read reads past: the parameter of its "providerDeviceId > :p".
  function readPast(read: DeviceRead): string | undefined {
    const condition: unknown = read.query["providerDeviceId"];

    if (!(condition instanceof FindOperator)) {
      return undefined;
    }

    expect(condition.getSql!("x")).toMatch(/^\(x > :[a-z]+\)$/);

    return String(
      Object.values(
        condition.objectLiteralParameters as Record<string, unknown>,
      )[0],
    );
  }

  function deviceId(index: number): string {
    return `dddddddd-0000-4000-8000-${String(index).padStart(12, "0")}`;
  }

  /*
   * Devices of the connection in service, as a read hands them on: in _id
   * order, read before the pass (and not counted among its reads).
   */
  async function handedDevices(
    count: number,
    nameOf: (index: number) => string,
  ): Promise<Array<ManagedDevice>> {
    for (let index: number = 0; index < count; index++) {
      db.devices.set(deviceId(index), {
        _id: deviceId(index),
        projectId: PROJECT.toString(),
        connectionId: CONNECTION.toString(),
        providerDeviceId: `device-${String(index).padStart(5, "0")}`,
        platform: ManagedDevicePlatform.IOS,
        deviceName: nameOf(index),
        serialNumber: `F2LXK${String(index).padStart(5, "0")}`,
        isInventoryItemArchivedOnRemoval: false,
      });
    }

    const devices: Array<ManagedDevice> = await ManagedDeviceService.findBy({
      query: { projectId: PROJECT, connectionId: CONNECTION },
      select: MANAGED_DEVICE_INVENTORY_SELECT,
      sort: { _id: SortOrder.Ascending },
      skip: 0,
      limit: count,
      props: { isRoot: true },
    });

    jest.mocked(ManagedDeviceService.findBy).mockClear();

    return devices;
  }

  // The host names the pass made, as telemetry keys a host: lower case.
  function hostNames(): Array<string> {
    return Array.from(db.items.values()).map((item: JSONObject): string => {
      return String(
        (item["identifyingAttributes"] as JSONObject)["host.name"] || "",
      );
    });
  }

  beforeEach(() => {
    const connection: DeviceManagementConnection =
      new DeviceManagementConnection();
    connection.id = CONNECTION;
    connection.projectId = PROJECT;
    db = installFakeDeviceManagementDb(connection);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the pass reads none of the connection's devices, and tells apart two that share a name a page apart", async () => {
    const devices: Array<ManagedDevice> = await handedDevices(
      600,
      (index: number): string => {
        return index === 0 || index === 550 ? "iPhone" : `PHONE-${index}`;
      },
    );

    const outcome: ManagedDeviceInventoryOutcome =
      await ManagedDeviceInventory.record({
        projectId: PROJECT,
        connectionId: CONNECTION,
        provider: "intune",
        now: NOW,
        devices,
        isConnectionThere: async (): Promise<boolean> => {
          return true;
        },
      });

    expect(outcome.createdHostCount).toBe(600);

    // No device read of its own but which devices hold a page's hosts: none here, with no host there yet.
    for (const read of deviceReads()) {
      expect(Object.keys(read.query).sort()).toEqual([
        "inventoryItemId",
        "projectId",
      ]);
    }

    // The two iPhones, on pages of their own, are each a host by its serial number.
    expect(hostNames()).toContain("f2lxk00000");
    expect(hostNames()).toContain("f2lxk00550");
    expect(hostNames()).not.toContain("iphone");
    expect(new Set<string>(hostNames()).size).toBe(600);
  });

  test("a connection deleted part way through the pass gives the pages after that no host", async () => {
    const devices: Array<ManagedDevice> = await handedDevices(
      700,
      (index: number): string => {
        return `PHONE-${index}`;
      },
    );
    let asked: number = 0;

    const outcome: ManagedDeviceInventoryOutcome =
      await ManagedDeviceInventory.record({
        projectId: PROJECT,
        connectionId: CONNECTION,
        provider: "intune",
        now: NOW,
        devices,
        isConnectionThere: async (): Promise<boolean> => {
          asked++;
          // There for the first page; deleted before the second.
          return asked === 1;
        },
      });

    expect(asked).toBe(2);
    expect(outcome.createdHostCount).toBe(500);
    expect(db.items.size).toBe(500);

    for (const [index, device] of devices.entries()) {
      expect({
        index,
        hasHost: Boolean(
          db.devices.get(String(device._id))!["inventoryItemId"],
        ),
      }).toEqual({ index, hasHost: index < 500 });
    }
  });

  test("letting a connection go walks its devices along the connection's index, 500 a page, none by OFFSET", async () => {
    for (let index: number = 0; index < 1234; index++) {
      const id: string = deviceId(index);
      const itemId: string = db.addItem({
        projectId: PROJECT.toString(),
        entityType: "host",
        entityKey: `key-${index}`,
        source: "inventory",
        resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
        resourceId: id,
        descriptiveAttributes: {},
        isArchived: false,
      });

      db.devices.set(id, {
        _id: id,
        projectId: PROJECT.toString(),
        connectionId: CONNECTION.toString(),
        // Not in _id order: the walk goes by the service's ID.
        providerDeviceId: `device-${String((index * 7919) % 1234).padStart(5, "0")}`,
        deviceName: `PHONE-${index}`,
        inventoryItemId: itemId,
        inventoryMatch: ManagedDeviceHostMatch.Created,
        inventoryAttributes: { attributes: {}, displayName: `PHONE-${index}` },
      });
    }

    // A device of another connection keeps its host.
    const otherHost: string = db.addItem({
      projectId: PROJECT.toString(),
      entityType: "host",
      entityKey: "key-other",
      source: "inventory",
      resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
      resourceId: "eeeeeeee-0000-4000-8000-000000000001",
      descriptiveAttributes: {},
      isArchived: false,
    });
    db.devices.set("eeeeeeee-0000-4000-8000-000000000001", {
      _id: "eeeeeeee-0000-4000-8000-000000000001",
      projectId: PROJECT.toString(),
      connectionId: "99999999-0000-4000-8000-0000000000aa",
      providerDeviceId: "device-other",
      inventoryItemId: otherHost,
      inventoryMatch: ManagedDeviceHostMatch.Created,
    });

    expect(
      await ManagedDeviceInventory.releaseConnection({
        projectId: PROJECT,
        connectionId: CONNECTION,
      }),
    ).toBe(1234);

    const reads: Array<DeviceRead> = deviceReads();
    expect(reads).toHaveLength(3);

    for (const read of reads) {
      expect(read.query["projectId"]).toEqual(PROJECT);
      expect(read.query["connectionId"]).toEqual(CONNECTION);
      expect(read.skip).toBe(0);
      expect(read.limit).toBe(500);
      expect(read.sort).toEqual({ providerDeviceId: SortOrder.Ascending });
    }

    expect(reads.map(readPast)).toEqual([
      undefined,
      "device-00499",
      "device-00999",
    ]);

    // Every host of the connection's devices let go; the other connection's kept.
    expect(Array.from(db.items.keys())).toEqual([otherHost]);
  });

  /*
   * The prune of what telemetry stopped reporting finds its rows by
   * coarseLastSeenAt (#12217), and the import's bumps of lastSeenAt never
   * write it: a host handed back takes it from its lastSeenAt.
   */
  test("a host handed back to telemetry takes the coarse copy of its lastSeenAt, so the prune finds it once telemetry stops reporting it", async () => {
    const seenAt: Date = new Date("2026-11-20T08:15:00.000Z");
    const id: string = db.addItem({
      projectId: PROJECT.toString(),
      entityType: "host",
      entityKey: "key-adopted",
      source: "inventory",
      resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
      resourceId: deviceId(1),
      descriptiveAttributes: { "os.name": "iOS" },
      isArchived: false,
      lastSeenAt: seenAt,
    });

    await ManagedDeviceInventory.releaseHost({
      item: host(id, {
        source: "inventory",
        resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
        resourceId: deviceId(1),
        descriptiveAttributes: { "os.name": "iOS" },
        lastSeenAt: seenAt,
      }),
      deleteIt: false,
    });

    expect(db.items.get(id)).toMatchObject({
      source: "discovered",
      resourceType: null,
      resourceId: null,
      lastSeenAt: seenAt,
      coarseLastSeenAt: seenAt,
    });
    expect(db.itemWrites).toEqual([
      {
        kind: "update",
        id,
        data: expect.objectContaining({
          source: "discovered",
          coarseLastSeenAt: seenAt,
        }),
      },
    ]);
  });

  test("a host never seen is handed back with no coarse copy: it has no lastSeenAt to age out by", async () => {
    const id: string = db.addItem({
      projectId: PROJECT.toString(),
      entityType: "host",
      entityKey: "key-never-seen",
      source: "inventory",
      resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
      resourceId: deviceId(2),
      descriptiveAttributes: {},
      isArchived: false,
    });

    await ManagedDeviceInventory.releaseHost({
      item: host(id, {
        source: "inventory",
        resourceType: MANAGED_DEVICE_RESOURCE_TYPE,
        resourceId: deviceId(2),
      }),
      deleteIt: false,
    });

    expect(db.items.get(id)!["source"]).toBe("discovered");
    expect(db.items.get(id)).not.toHaveProperty("coarseLastSeenAt");
  });
});

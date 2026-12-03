import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import DnsResolutionCache from "../../../../Server/Utils/Monitor/DnsResolutionCache";
import SnmpTrapReceiverUsers, {
  MAX_TRAP_RECEIVER_DEVICES,
  MAX_TRAP_RECEIVER_SITES,
  SNMP_TRAP_RECEIVER_DNS_USERS_KEPT_FOR_MS,
  SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS,
} from "../../../../Server/Utils/Monitor/SnmpTrapReceiverUsers";
import {
  FLEET_ACME_EDGE_SWITCH,
  FLEET_DEVICES,
  FLEET_PROBE_ID,
  FLEET_SHARED_ADDRESS,
  FleetDevice,
  fleetMonitorUsers,
  resolveFleetDevice,
} from "../../../Helpers/Snmp/FleetMonitorSnmpV3Traps";
import NetworkDeviceHydrationUtil, {
  SnmpConnectionCredentials,
} from "../../../../Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import NetworkDeviceService from "../../../../Server/Services/NetworkDeviceService";
import SnmpTrapReceiverUsersGeneration from "../../../../Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import { SnmpTrapReceiverUsersRead } from "../../../../Server/Utils/Monitor/SnmpTrapReceiverUsersCache";
import NetworkSiteService from "../../../../Server/Services/NetworkSiteService";
import NetworkSnmpCredentialProfileService from "../../../../Server/Services/NetworkSnmpCredentialProfileService";
import NetworkDevice from "../../../../Models/DatabaseModels/NetworkDevice";
import NetworkSite from "../../../../Models/DatabaseModels/NetworkSite";
import NetworkSnmpCredentialProfile from "../../../../Models/DatabaseModels/NetworkSnmpCredentialProfile";
import SnmpAuthProtocol from "../../../../Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "../../../../Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "../../../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import { SnmpTrapReceiverUser } from "../../../../Types/Probe/SnmpTrapReceiver";
import ObjectID from "../../../../Types/ObjectID";

/*
 * THE SNMPv3 USERS A PROBE'S TRAP RECEIVER IS HANDED (#11005).
 *
 * Only its own devices', from every layer a device takes credentials from -
 * its own columns, its credential profile, its site's default - each read
 * exactly as the poller reads it, and never another project's profile.
 */

const PROBE: ObjectID = new ObjectID("11050000-0000-4000-8000-000000000001");
const PROJECT: ObjectID = new ObjectID("11050000-0000-4000-8000-000000000002");
const OTHER_PROJECT: ObjectID = new ObjectID(
  "11050000-0000-4000-8000-000000000003",
);
const SITE: ObjectID = new ObjectID("11050000-0000-4000-8000-000000000004");
const DEVICE_PROFILE: ObjectID = new ObjectID(
  "11050000-0000-4000-8000-000000000005",
);
const SITE_PROFILE: ObjectID = new ObjectID(
  "11050000-0000-4000-8000-000000000006",
);
const FOREIGN_PROFILE: ObjectID = new ObjectID(
  "11050000-0000-4000-8000-000000000007",
);

let deviceCounter: number = 0;

function device(fields: Record<string, unknown>): NetworkDevice {
  deviceCounter++;
  const model: NetworkDevice = new NetworkDevice();
  // A UUID however many devices a test makes: who holds a user is read by ID.
  model._id = `11050000-0000-4000-8000-1${String(deviceCounter).padStart(11, "0")}`;
  model.projectId = PROJECT;
  model.hostname = `10.20.0.${deviceCounter}`;
  Object.assign(model, fields);
  return model;
}

function profile(
  id: ObjectID,
  fields: Record<string, unknown>,
): NetworkSnmpCredentialProfile {
  const model: NetworkSnmpCredentialProfile =
    new NetworkSnmpCredentialProfile();
  model._id = id.toString();
  model.projectId = PROJECT;
  Object.assign(model, fields);
  return model;
}

const V3_COLUMNS: Record<string, unknown> = {
  snmpVersion: "V3",
  snmpV3SecurityLevel: "authPriv",
  snmpV3Username: "san-monitor",
  snmpV3AuthProtocol: "SHA",
  snmpV3AuthKey: "auth-passphrase",
  snmpV3PrivProtocol: "AES",
  snmpV3PrivKey: "priv-passphrase",
};

const SAN_MONITOR: SnmpTrapReceiverUser = {
  userName: "san-monitor",
  securityLevel: SnmpSecurityLevel.AuthPriv,
  authProtocol: SnmpAuthProtocol.SHA,
  authKey: "auth-passphrase",
  privProtocol: SnmpPrivProtocol.AES,
  privKey: "priv-passphrase",
  addresses: [],
};

function mockLookups(data: {
  devices: Array<NetworkDevice>;
  profiles?: Array<NetworkSnmpCredentialProfile>;
  sites?: Array<NetworkSite>;
  // The sites whose own Default Probe the probe is (#11174).
  defaultingSites?: Array<NetworkSite>;
}): ReturnType<typeof jest.spyOn> {
  const findIds: ReturnType<typeof jest.spyOn> = jest
    .spyOn(NetworkDeviceService, "findDeviceIdsWithSnmpV3OnProbe")
    .mockResolvedValue(
      data.devices.map((model: NetworkDevice) => {
        return model.id!;
      }),
    );
  jest
    .spyOn(NetworkDeviceService, "findSitesWithSnmpV3DefaultOnProbe")
    .mockResolvedValue(data.defaultingSites || []);
  jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue(data.devices);
  jest
    .spyOn(NetworkSnmpCredentialProfileService, "findBy")
    .mockImplementation(async (args: unknown) => {
      const wanted: Array<string> = JSON.stringify(
        (args as { query: unknown }).query,
      ).match(/[0-9a-f-]{36}/g) as Array<string>;

      return (data.profiles || []).filter(
        (model: NetworkSnmpCredentialProfile) => {
          return (wanted || []).includes(model.id!.toString());
        },
      );
    });
  jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue(data.sites || []);

  return findIds;
}

/*
 * The names devices' DNS names resolve to (#11559), as trap matching's own
 * cache resolves them, from `answers` alone: a name it has nothing for does
 * not exist. No test here asks the machine's resolver.
 */
type HydrationInternals = { dnsCache: DnsResolutionCache };

const internals: HydrationInternals =
  NetworkDeviceHydrationUtil as unknown as HydrationInternals;
const productionCache: DnsResolutionCache = internals.dnsCache;

let asked: Array<string> = [];
let answers: Record<string, Array<string>> = {};
let nowInMs: number = 0;

beforeEach(() => {
  asked = [];
  answers = {};
  nowInMs = Date.UTC(2026, 10, 29, 9, 0, 0);
  internals.dnsCache = NetworkDeviceHydrationUtil.createDnsCache({
    now: (): number => {
      return nowInMs;
    },
    resolver: async (hostname: string): Promise<Array<string>> => {
      asked.push(hostname);

      const addresses: Array<string> | undefined =
        answers[hostname.toLowerCase()];

      if (!addresses) {
        throw Object.assign(new Error(`getaddrinfo ENOTFOUND ${hostname}`), {
          code: "ENOTFOUND",
        });
      }

      return addresses;
    },
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  internals.dnsCache = productionCache;
});

describe("toUser: one credential, read as the poller reads it", () => {
  test("an authPriv credential", () => {
    expect(SnmpTrapReceiverUsers.toUser(device(V3_COLUMNS), "d")).toEqual(
      SAN_MONITOR,
    );
  });

  test("spellings the forms and the API write are read the parse() way", () => {
    expect(
      SnmpTrapReceiverUsers.toUser(
        device({
          ...V3_COLUMNS,
          snmpV3SecurityLevel: "AuthPriv",
          snmpV3AuthProtocol: "SHA-256",
          snmpV3PrivProtocol: "aes-256",
        }),
        "d",
      ),
    ).toEqual({
      ...SAN_MONITOR,
      authProtocol: SnmpAuthProtocol.SHA256,
      privProtocol: SnmpPrivProtocol.AES256,
    });
  });

  test("unset protocols are the poller's defaults: MD5 and DES", () => {
    expect(
      SnmpTrapReceiverUsers.toUser(
        device({
          ...V3_COLUMNS,
          snmpV3AuthProtocol: null,
          snmpV3PrivProtocol: null,
        }),
        "d",
      ),
    ).toEqual({
      ...SAN_MONITOR,
      authProtocol: SnmpAuthProtocol.MD5,
      privProtocol: SnmpPrivProtocol.DES,
    });
  });

  test("an unset level is noAuthNoPriv, as the hydration sends it", () => {
    expect(
      SnmpTrapReceiverUsers.toUser(
        device({ ...V3_COLUMNS, snmpV3SecurityLevel: null }),
        "d",
      ),
    ).toEqual({
      userName: "san-monitor",
      securityLevel: SnmpSecurityLevel.NoAuthNoPriv,
      addresses: [],
    });
  });

  test("an authNoPriv credential keeps no privacy key", () => {
    expect(
      SnmpTrapReceiverUsers.toUser(
        device({ ...V3_COLUMNS, snmpV3SecurityLevel: "authNoPriv" }),
        "d",
      ),
    ).toEqual({
      userName: "san-monitor",
      securityLevel: SnmpSecurityLevel.AuthNoPriv,
      authProtocol: SnmpAuthProtocol.SHA,
      authKey: "auth-passphrase",
      addresses: [],
    });
  });

  test("a user name is trimmed, as the device sends it", () => {
    expect(
      SnmpTrapReceiverUsers.toUser(
        device({ ...V3_COLUMNS, snmpV3Username: "  san-monitor " }),
        "d",
      )!.userName,
    ).toBe("san-monitor");
  });

  test("the legacy snmpV3Auth object of an old device is read, as the poller reads it", () => {
    expect(
      SnmpTrapReceiverUsers.toUser(
        device({
          snmpVersion: "V3",
          snmpV3Username: null,
          snmpV3Auth: {
            securityLevel: "authNoPriv",
            username: "legacy",
            authProtocol: "SHA",
            authKey: "legacy-passphrase",
          },
        }),
        "d",
      ),
    ).toEqual({
      userName: "legacy",
      securityLevel: SnmpSecurityLevel.AuthNoPriv,
      authProtocol: SnmpAuthProtocol.SHA,
      authKey: "legacy-passphrase",
      addresses: [],
    });
  });

  test("what a poll could not work with either is left out", () => {
    for (const fields of [
      { snmpV3Username: "" },
      { snmpV3Username: "x".repeat(33) },
      { snmpV3SecurityLevel: "everything" },
      { snmpV3AuthProtocol: "SHA-3" },
      { snmpV3AuthKey: "   " },
      { snmpV3PrivProtocol: "3DES" },
      { snmpV3PrivKey: null },
    ]) {
      expect(
        SnmpTrapReceiverUsers.toUser(device({ ...V3_COLUMNS, ...fields }), "d"),
      ).toBeNull();
    }
  });
});

describe("getDeviceAddresses", () => {
  test("its hostname when it is an IP address, and its Other Addresses", () => {
    expect(
      SnmpTrapReceiverUsers.getDeviceAddresses(
        device({
          hostname: "10.20.0.5",
          otherAddresses: "10.99.0.1, 2001:DB8::5, 10.20.0.5",
        }),
      ),
    ).toEqual(["10.20.0.5", "10.99.0.1", "2001:db8::5"]);

    expect(
      SnmpTrapReceiverUsers.getDeviceAddresses(
        device({ hostname: "switch-01.example.com", otherAddresses: null }),
      ),
    ).toEqual([]);
  });
});

describe("getUsersForProbe", () => {
  test("a probe with no SNMPv3 device reads nothing more", async () => {
    const findIds: ReturnType<typeof jest.spyOn> = mockLookups({ devices: [] });
    const findBy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      NetworkDeviceService,
      "findBy",
    );

    expect(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).toEqual([]);
    expect(findIds).toHaveBeenCalledWith({
      probeId: PROBE,
      limit: MAX_TRAP_RECEIVER_DEVICES,
    });
    expect(findBy).not.toHaveBeenCalled();
  });

  test("every layer's SNMPv3 user: the device's own, its profile's, its site's default", async () => {
    const withAll: NetworkDevice = device({
      ...V3_COLUMNS,
      hostname: "10.20.0.50",
      snmpCredentialProfileId: DEVICE_PROFILE,
      siteId: SITE,
    });
    const site: NetworkSite = new NetworkSite();
    site._id = SITE.toString();
    site.projectId = PROJECT;
    site.snmpCredentialProfileId = SITE_PROFILE;

    mockLookups({
      devices: [withAll],
      sites: [site],
      profiles: [
        profile(DEVICE_PROFILE, {
          ...V3_COLUMNS,
          snmpV3Username: "profile-user",
          snmpV3SecurityLevel: "authNoPriv",
        }),
        profile(SITE_PROFILE, {
          snmpVersion: "V3",
          snmpV3SecurityLevel: "noAuthNoPriv",
          snmpV3Username: "site-default",
        }),
      ],
    });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(
      users.map((user: SnmpTrapReceiverUser) => {
        return `${user.userName} ${user.securityLevel} ${user.addresses.join(",")}`;
      }),
    ).toEqual([
      "san-monitor authPriv 10.20.0.50",
      "profile-user authNoPriv 10.20.0.50",
      "site-default noAuthNoPriv 10.20.0.50",
    ]);
  });

  test("a device polled over v2c still hands over its site's SNMPv3 trap user", async () => {
    const v2cDevice: NetworkDevice = device({
      snmpVersion: "V2c",
      snmpCommunityString: "public",
      hostname: "10.20.0.60",
      siteId: SITE,
    });
    const site: NetworkSite = new NetworkSite();
    site._id = SITE.toString();
    site.projectId = PROJECT;
    site.snmpCredentialProfileId = SITE_PROFILE;

    mockLookups({
      devices: [v2cDevice],
      sites: [site],
      profiles: [
        profile(SITE_PROFILE, { ...V3_COLUMNS, snmpV3Username: "traps" }),
      ],
    });

    expect(
      (await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).map(
        (user: SnmpTrapReceiverUser) => {
          return user.userName;
        },
      ),
    ).toEqual(["traps"]);
  });

  test("another project's profile is never handed over, whatever points at it", async () => {
    mockLookups({
      devices: [
        device({
          snmpVersion: "V2c",
          snmpCommunityString: "public",
          snmpCredentialProfileId: FOREIGN_PROFILE,
        }),
      ],
      profiles: [
        profile(FOREIGN_PROFILE, {
          ...V3_COLUMNS,
          projectId: OTHER_PROJECT,
          snmpV3Username: "someone-elses",
        }),
      ],
    });

    expect(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).toEqual([]);
  });

  test("the same credential on many devices is one user, at all their addresses", async () => {
    mockLookups({
      devices: [
        device({ ...V3_COLUMNS, hostname: "10.20.0.70" }),
        device({
          ...V3_COLUMNS,
          hostname: "10.20.0.71",
          otherAddresses: "10.99.0.71",
        }),
        device({
          ...V3_COLUMNS,
          hostname: "10.20.0.72",
          snmpV3PrivKey: "another",
        }),
      ],
    });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(users).toHaveLength(2);
    expect(users[0]!.addresses).toEqual([
      "10.20.0.70",
      "10.20.0.71",
      "10.99.0.71",
    ]);
    expect(users[1]!.privKey).toBe("another");
  });

  test("a failed profile lookup fails the answer: the probe keeps the users it has", async () => {
    mockLookups({
      devices: [
        device({ ...V3_COLUMNS, snmpCredentialProfileId: DEVICE_PROFILE }),
      ],
    });
    jest
      .spyOn(NetworkSnmpCredentialProfileService, "findBy")
      .mockRejectedValue(new Error("connection reset"));

    await expect(SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).rejects.toThrow(
      "connection reset",
    );
  });

  test("devices are read in chunks, with the credential columns and their addresses", async () => {
    const devices: Array<NetworkDevice> = Array.from({ length: 1001 }, () => {
      return device(V3_COLUMNS);
    });
    mockLookups({ devices: devices });
    const findBy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(NetworkDeviceService, "findBy")
      .mockResolvedValue([]);

    await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(findBy).toHaveBeenCalledTimes(2);
    expect(
      (findBy.mock.calls[0]![0] as { select: Record<string, boolean> }).select,
    ).toMatchObject({
      ...NetworkDeviceHydrationUtil.snmpConfigSelect,
      otherAddresses: true,
    });
    expect(
      (findBy.mock.calls[0]![0] as { props: { isRoot: boolean } }).props,
    ).toEqual({ isRoot: true });
  });
});

/*
 * How long a read of a probe's users may answer its asks while nothing it
 * was read from changes (#12308): what no write tells - a DNS name's answer,
 * a project no longer served - is read again after it.
 */
describe("readUsersForProbe", () => {
  test("a probe whose devices are all at their addresses keeps its read for an hour", async () => {
    mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: "10.20.0.70" })],
    });

    const read: SnmpTrapReceiverUsersRead =
      await SnmpTrapReceiverUsers.readUsersForProbe(PROBE);

    expect(SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS).toBe(60 * 60 * 1000);
    expect(read.keepForMs).toBe(SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS);
    expect(read.users).toEqual(
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE),
    );
  });

  test("a probe with no SNMPv3 device keeps its read for an hour too, and reads no device", async () => {
    mockLookups({ devices: [] });
    const findBy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      NetworkDeviceService,
      "findBy",
    );

    expect(await SnmpTrapReceiverUsers.readUsersForProbe(PROBE)).toEqual({
      users: [],
      keepForMs: SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS,
    });
    expect(findBy).not.toHaveBeenCalled();
  });

  test("a probe with a device added by its DNS name keeps it five minutes: the name's answer is looked up again that often", async () => {
    answers["dns-named.acme.example"] = ["10.20.0.71"];
    mockLookups({
      devices: [
        device({ ...V3_COLUMNS, hostname: "dns-named.acme.example" }),
        device({ ...V3_COLUMNS, hostname: "10.20.0.72" }),
      ],
    });

    const read: SnmpTrapReceiverUsersRead =
      await SnmpTrapReceiverUsers.readUsersForProbe(PROBE);

    expect(SNMP_TRAP_RECEIVER_DNS_USERS_KEPT_FOR_MS).toBe(5 * 60 * 1000);
    expect(read.keepForMs).toBe(SNMP_TRAP_RECEIVER_DNS_USERS_KEPT_FOR_MS);
  });

  test("so is one whose DNS name gave no answer yet: it is asked again soon", async () => {
    mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: "unanswered.acme.example" })],
    });

    expect(
      (await SnmpTrapReceiverUsers.readUsersForProbe(PROBE)).keepForMs,
    ).toBe(SNMP_TRAP_RECEIVER_DNS_USERS_KEPT_FOR_MS);
  });

  test("a DNS-named device that carries no SNMPv3 user is no reason to read sooner", async () => {
    mockLookups({
      devices: [
        device({
          ...V3_COLUMNS,
          snmpV3Username: null,
          hostname: "no-user.acme.example",
        }),
        device({ ...V3_COLUMNS, hostname: "10.20.0.73" }),
      ],
    });

    expect(
      (await SnmpTrapReceiverUsers.readUsersForProbe(PROBE)).keepForMs,
    ).toBe(SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS);
  });
});

/*
 * What POST /probe/snmp-trap/receiver hands a probe's replicas, which all
 * ask at once: one getUsersForProbe for all of them
 * (SnmpTrapReceiverUsersCache holds the sharing itself).
 */
describe("getSharedUsersForProbe", () => {
  // Its own address: device() numbers hostnames across the whole file.
  const SHARED_DEVICE_ADDRESS: string = "10.20.0.60";

  afterEach(() => {
    SnmpTrapReceiverUsers.clearSharedUsers();
  });

  test("requests for a probe at once share one read of its users, frozen, and equal to a fresh read's", async () => {
    const findIds: ReturnType<typeof jest.spyOn> = mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: SHARED_DEVICE_ADDRESS })],
    });

    const shared: Array<ReadonlyArray<SnmpTrapReceiverUser>> =
      await Promise.all([
        SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE),
        SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE),
        SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE),
      ]);

    expect(findIds).toHaveBeenCalledTimes(1);
    expect(findIds).toHaveBeenCalledWith({
      probeId: PROBE,
      limit: MAX_TRAP_RECEIVER_DEVICES,
    });

    const fresh: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(fresh).toEqual([
      {
        ...SAN_MONITOR,
        addresses: [SHARED_DEVICE_ADDRESS],
        heldBy: expect.any(Object),
      },
    ]);

    for (const users of shared) {
      expect(users).toEqual(fresh);
      expect(users).toBe(shared[0]);
      expect(Object.isFrozen(users)).toBe(true);
      expect(Object.isFrozen(users[0])).toBe(true);
    }
  });

  test("a fresh read is never answered from the shared one", async () => {
    const findIds: ReturnType<typeof jest.spyOn> = mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: SHARED_DEVICE_ADDRESS })],
    });

    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);
    await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);
    await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(findIds).toHaveBeenCalledTimes(3);
  });

  test("a read that fails fails the requests waiting for it, and the next request reads again", async () => {
    const findIds: ReturnType<typeof jest.spyOn> = mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: SHARED_DEVICE_ADDRESS })],
    });
    findIds.mockRejectedValueOnce(new Error("connection reset"));

    const together: Array<Promise<ReadonlyArray<SnmpTrapReceiverUser>>> = [
      SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE),
      SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE),
    ];

    for (const asked of together) {
      await expect(asked).rejects.toThrow("connection reset");
    }

    expect(await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE)).toEqual([
      {
        ...SAN_MONITOR,
        addresses: [SHARED_DEVICE_ADDRESS],
        heldBy: expect.any(Object),
      },
    ]);
    expect(findIds).toHaveBeenCalledTimes(2);
  });

  /*
   * Under the probe's generation (#12308): a probe that asks every thirty
   * seconds while nothing changed is answered from one read.
   */
  test("while the probe's generation stands, an ask ten minutes on is answered from the read before it", async () => {
    const findIds: ReturnType<typeof jest.spyOn> = mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: SHARED_DEVICE_ADDRESS })],
    });
    const startedAt: number = Date.now();
    jest
      .spyOn(SnmpTrapReceiverUsersGeneration, "get")
      .mockResolvedValue("generation-1" as never);
    const clock: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Date, "now")
      .mockReturnValue(startedAt);

    const first: ReadonlyArray<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);

    clock.mockReturnValue(startedAt + 10 * 60 * 1000);
    expect(await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE)).toBe(
      first,
    );
    expect(findIds).toHaveBeenCalledTimes(1);
  });

  test("a new generation of the probe's users is read again at its next ask", async () => {
    const findIds: ReturnType<typeof jest.spyOn> = mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: SHARED_DEVICE_ADDRESS })],
    });
    const generation: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SnmpTrapReceiverUsersGeneration, "get")
      .mockResolvedValue("generation-1" as never);

    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);
    generation.mockResolvedValue("generation-2" as never);
    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);

    expect(findIds).toHaveBeenCalledTimes(2);
    expect(generation).toHaveBeenCalledWith(PROBE);
  });

  test("with no generation to trust, a read answers for twenty seconds only", async () => {
    const findIds: ReturnType<typeof jest.spyOn> = mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: SHARED_DEVICE_ADDRESS })],
    });
    const startedAt: number = Date.now();
    jest
      .spyOn(SnmpTrapReceiverUsersGeneration, "get")
      .mockResolvedValue(null as never);
    const clock: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Date, "now")
      .mockReturnValue(startedAt);

    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);
    clock.mockReturnValue(startedAt + 19 * 1000);
    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);
    expect(findIds).toHaveBeenCalledTimes(1);

    clock.mockReturnValue(startedAt + 20 * 1000);
    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);
    expect(findIds).toHaveBeenCalledTimes(2);
  });

  test("clearSharedUsers forgets the shared read: the next request reads afresh", async () => {
    const findIds: ReturnType<typeof jest.spyOn> = mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: SHARED_DEVICE_ADDRESS })],
    });

    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);
    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);
    expect(findIds).toHaveBeenCalledTimes(1);

    SnmpTrapReceiverUsers.clearSharedUsers();

    await SnmpTrapReceiverUsers.getSharedUsersForProbe(PROBE);
    expect(findIds).toHaveBeenCalledTimes(2);
  });
});

test("resolveSnmpV3Carriers leaves out v2c rows and rows with no user name", async () => {
  jest
    .spyOn(NetworkSnmpCredentialProfileService, "findBy")
    .mockResolvedValue([
      profile(DEVICE_PROFILE, { snmpVersion: "V2c", snmpCommunityString: "x" }),
    ]);
  jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([]);

  const v3WithoutName: NetworkDevice = device({
    snmpVersion: "V3",
    snmpV3Username: "  ",
    snmpCredentialProfileId: DEVICE_PROFILE,
  });

  const carriers: Map<
    string,
    Array<SnmpConnectionCredentials>
  > = await NetworkDeviceHydrationUtil.resolveSnmpV3Carriers([v3WithoutName]);

  expect(carriers.get(v3WithoutName.id!.toString())).toEqual([]);
});

/*
 * WHO HOLDS EACH USER (#11172), AND A SITE'S DEFAULT PROFILE FOR THE PROBE
 * THAT IS ITS DEFAULT PROBE (#11174).
 */

function site(id: ObjectID, fields: Record<string, unknown> = {}): NetworkSite {
  const model: NetworkSite = new NetworkSite();
  model._id = id.toString();
  model.projectId = PROJECT;
  model.snmpCredentialProfileId = SITE_PROFILE;
  Object.assign(model, fields);
  return model;
}

function heldBy(
  users: Array<SnmpTrapReceiverUser>,
): Array<SnmpTrapReceiverUser["heldBy"]> {
  return users.map((user: SnmpTrapReceiverUser) => {
    return user.heldBy;
  });
}

describe("who holds each user", () => {
  test("a device's credential is held by its project and the device", async () => {
    const own: NetworkDevice = device({ ...V3_COLUMNS, hostname: "10.20.1.1" });
    mockLookups({ devices: [own] });

    expect(heldBy(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE))).toEqual(
      [
        {
          projectIds: [PROJECT.toString()],
          deviceIds: [own.id!.toString()],
          siteIds: [],
        },
      ],
    );
  });

  test("one credential on two devices is one user held by both; another is its own", async () => {
    const first: NetworkDevice = device({
      ...V3_COLUMNS,
      hostname: "10.20.1.2",
    });
    const second: NetworkDevice = device({
      ...V3_COLUMNS,
      hostname: "10.20.1.3",
    });
    const different: NetworkDevice = device({
      ...V3_COLUMNS,
      hostname: "10.20.1.4",
      snmpV3AuthKey: "different-auth-passphrase",
    });
    mockLookups({ devices: [first, second, different] });

    expect(heldBy(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE))).toEqual(
      [
        {
          projectIds: [PROJECT.toString()],
          deviceIds: [first.id!.toString(), second.id!.toString()],
          siteIds: [],
        },
        {
          projectIds: [PROJECT.toString()],
          deviceIds: [different.id!.toString()],
          siteIds: [],
        },
      ],
    );
  });

  test("the same user name with other keys is another user: the probe tells them apart by key", async () => {
    mockLookups({
      devices: [
        device({ ...V3_COLUMNS, hostname: "10.20.1.5" }),
        device({
          ...V3_COLUMNS,
          hostname: "10.20.1.6",
          snmpV3PrivKey: "blade-2-priv-passphrase",
        }),
      ],
    });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(
      users.map((user: SnmpTrapReceiverUser) => {
        return user.userName;
      }),
    ).toEqual(["san-monitor", "san-monitor"]);
    expect(users[0]!.heldBy?.deviceIds).not.toEqual(
      users[1]!.heldBy?.deviceIds,
    );
  });

  test("a device that carries its site's default holds that credential too", async () => {
    const inSite: NetworkDevice = device({
      snmpVersion: "V2c",
      snmpCommunityString: "public",
      hostname: "10.20.1.7",
      siteId: SITE,
    });
    mockLookups({
      devices: [inSite],
      sites: [site(SITE)],
      profiles: [
        profile(SITE_PROFILE, {
          ...V3_COLUMNS,
          snmpV3Username: "site-default",
        }),
      ],
    });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(users).toHaveLength(1);
    expect(users[0]!.heldBy?.deviceIds).toEqual([inSite.id!.toString()]);
  });
});

describe("a site's default credential profile, for the probe that is its Default Probe (#11174)", () => {
  test("is handed over, held by the site, used from no address yet", async () => {
    mockLookups({
      devices: [],
      defaultingSites: [site(SITE)],
      profiles: [
        profile(SITE_PROFILE, {
          ...V3_COLUMNS,
          snmpV3Username: "site-default",
        }),
      ],
    });

    expect(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).toEqual([
      {
        ...SAN_MONITOR,
        userName: "site-default",
        addresses: [],
        heldBy: {
          projectIds: [PROJECT.toString()],
          deviceIds: [],
          siteIds: [SITE.toString()],
        },
      },
    ]);
  });

  test("the same credential as a device's is one user, held by the device and the site", async () => {
    const withOwn: NetworkDevice = device({
      ...V3_COLUMNS,
      hostname: "10.20.2.1",
    });
    mockLookups({
      devices: [withOwn],
      defaultingSites: [site(SITE)],
      profiles: [profile(SITE_PROFILE, V3_COLUMNS)],
    });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(users).toHaveLength(1);
    expect(users[0]!.addresses).toEqual(["10.20.2.1"]);
    expect(users[0]!.heldBy).toEqual({
      projectIds: [PROJECT.toString()],
      deviceIds: [withOwn.id!.toString()],
      siteIds: [SITE.toString()],
    });
  });

  test("a profile of another project, whatever site names it, is never handed over", async () => {
    mockLookups({
      devices: [],
      defaultingSites: [
        site(SITE, { snmpCredentialProfileId: FOREIGN_PROFILE }),
      ],
      profiles: [
        profile(FOREIGN_PROFILE, {
          ...V3_COLUMNS,
          projectId: OTHER_PROJECT,
          snmpV3Username: "someone-elses",
        }),
      ],
    });

    expect(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).toEqual([]);
  });

  test("a default that is not SNMPv3 hands nothing", async () => {
    mockLookups({
      devices: [],
      defaultingSites: [site(SITE)],
      profiles: [
        profile(SITE_PROFILE, { snmpVersion: "V2c", snmpCommunityString: "x" }),
      ],
    });

    expect(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).toEqual([]);
  });

  test("a default with no user name hands nothing", async () => {
    mockLookups({
      devices: [],
      defaultingSites: [site(SITE)],
      profiles: [
        profile(SITE_PROFILE, { ...V3_COLUMNS, snmpV3Username: "   " }),
      ],
    });

    expect(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).toEqual([]);
  });

  test("a deleted profile, no longer read, hands nothing", async () => {
    mockLookups({ devices: [], defaultingSites: [site(SITE)], profiles: [] });

    expect(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).toEqual([]);
  });

  test("the sites are read for this probe, at most the limit", async () => {
    mockLookups({ devices: [] });

    await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(
      NetworkDeviceService.findSitesWithSnmpV3DefaultOnProbe,
    ).toHaveBeenCalledWith({
      probeId: PROBE,
      limit: MAX_TRAP_RECEIVER_SITES,
    });
  });

  test("a failed profile read fails the answer: the probe keeps the users it has", async () => {
    mockLookups({ devices: [], defaultingSites: [site(SITE)] });
    jest
      .spyOn(NetworkSnmpCredentialProfileService, "findBy")
      .mockRejectedValue(new Error("connection reset"));

    await expect(SnmpTrapReceiverUsers.getUsersForProbe(PROBE)).rejects.toThrow(
      "connection reset",
    );
  });

  test("each site is its own holder of one credential they share", async () => {
    const otherSite: ObjectID = new ObjectID(
      "11050000-0000-4000-8000-000000000008",
    );
    mockLookups({
      devices: [],
      defaultingSites: [site(SITE), site(otherSite)],
      profiles: [profile(SITE_PROFILE, V3_COLUMNS)],
    });

    expect(heldBy(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE))).toEqual(
      [
        {
          projectIds: [PROJECT.toString()],
          deviceIds: [],
          siteIds: [SITE.toString(), otherSite.toString()],
        },
      ],
    );
  });
});

test("getUserNamesByProject: each project's own user names, as a refusal shows them", () => {
  const names: Map<
    string,
    Set<string>
  > = SnmpTrapReceiverUsers.getUserNamesByProject([
    {
      ...SAN_MONITOR,
      heldBy: { projectIds: [PROJECT.toString()] },
    },
    {
      ...SAN_MONITOR,
      userName: "shared\u0007name",
      heldBy: {
        projectIds: [PROJECT.toString(), OTHER_PROJECT.toString()],
      },
    },
    // Held by nothing known: counted for nobody.
    { ...SAN_MONITOR, userName: "unknown-holders" },
  ]);

  expect(Array.from(names.get(PROJECT.toString()) || []).sort()).toEqual([
    "san-monitor",
    "shared?name",
  ]);
  expect(Array.from(names.get(OTHER_PROJECT.toString()) || [])).toEqual([
    "shared?name",
  ]);
  expect(names.size).toBe(2);
});

/*
 * A DEVICE ADDED BY ITS DNS NAME IS HANDED THE ADDRESS ITS NAME RESOLVES TO
 * (#11559).
 *
 * The probe tries the users of the devices at a trap's source address
 * first, then at most 64 users of the name in all. A fleet that shares a
 * user name across sites - a `monitor` user with a passphrase per site -
 * has more than 64 users of it on one probe, so the address a device's user
 * is handed with decides whether it is tried at all. A device added by its
 * DNS name sends from the address its name resolves to, through trap
 * matching's cache, bounded, refreshed behind the cache as it changes.
 */
describe("a device added by its DNS name gives its user the address its name resolves to (#11559)", () => {
  // A fleet device as OneUptime holds it: its own `monitor` credential.
  function fleetModel(fleetDevice: FleetDevice): NetworkDevice {
    const model: NetworkDevice = new NetworkDevice();
    model._id = fleetDevice.id;
    model.projectId = new ObjectID(fleetDevice.projectId);
    model.hostname = fleetDevice.hostname;
    Object.assign(model, {
      ...V3_COLUMNS,
      snmpV3Username: "monitor",
      snmpV3AuthKey: fleetDevice.authKey,
      snmpV3PrivKey: fleetDevice.privKey,
    });
    return model;
  }

  function addressesOf(
    users: Array<SnmpTrapReceiverUser>,
  ): Array<Array<string>> {
    return users.map((user: SnmpTrapReceiverUser): Array<string> => {
      return user.addresses;
    });
  }

  test("seventy users named monitor: the edge switch added by its DNS name is handed the address it sends from", async () => {
    for (const fleetDevice of FLEET_DEVICES) {
      if (fleetDevice.resolvesTo.length > 0) {
        answers[fleetDevice.hostname] = resolveFleetDevice(
          fleetDevice.hostname,
        );
      }
    }

    mockLookups({ devices: FLEET_DEVICES.map(fleetModel) });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(
        new ObjectID(FLEET_PROBE_ID),
      );

    // Exactly what the probe's suite replays the recorded traps against.
    expect(users).toEqual(fleetMonitorUsers({ withResolvedAddresses: true }));
    expect(users.length).toBeGreaterThan(64);
    expect(
      users.find((user: SnmpTrapReceiverUser): boolean => {
        return user.authKey === FLEET_ACME_EDGE_SWITCH.authKey;
      })!.addresses,
    ).toEqual([FLEET_SHARED_ADDRESS]);

    // Only the one DNS name was asked about, once.
    expect(asked).toEqual([FLEET_ACME_EDGE_SWITCH.hostname]);
  });

  test("its typed addresses first, then what its name resolves to, canonical and each once", async () => {
    answers["core-sw-01.acme.example"] = [
      "10.20.0.6",
      "2001:DB8:0:0::6",
      "10.20.0.99",
    ];

    mockLookups({
      devices: [
        device({
          ...V3_COLUMNS,
          hostname: "core-sw-01.acme.example",
          otherAddresses: "10.20.0.99",
        }),
      ],
    });

    expect(
      addressesOf(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)),
    ).toEqual([["10.20.0.99", "10.20.0.6", "2001:db8::6"]]);
  });

  test("a name that does not resolve still hands its user, with the addresses typed in, to be tried after those at a trap's address", async () => {
    mockLookups({
      devices: [
        device({
          ...V3_COLUMNS,
          hostname: "gone.acme.example",
          otherAddresses: "10.20.0.99",
        }),
        device({ ...V3_COLUMNS, hostname: "also-gone.acme.example" }),
      ],
    });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    // One credential on both: one user, at the one address typed in.
    expect(addressesOf(users)).toEqual([["10.20.0.99"]]);
    expect(asked.sort()).toEqual([
      "also-gone.acme.example",
      "gone.acme.example",
    ]);
  });

  test("only the names of devices that carry a user are asked about", async () => {
    answers["no-user.acme.example"] = ["10.20.0.7"];
    answers["v3.acme.example"] = ["10.20.0.8"];

    mockLookups({
      devices: [
        device({
          ...V3_COLUMNS,
          snmpV3Username: null,
          hostname: "no-user.acme.example",
        }),
        device({ ...V3_COLUMNS, hostname: "v3.acme.example" }),
        device({ ...V3_COLUMNS, hostname: "10.20.0.9" }),
      ],
    });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(asked).toEqual(["v3.acme.example"]);
    expect(addressesOf(users)).toEqual([["10.20.0.8", "10.20.0.9"]]);
  });

  test(`every DNS-named device the users are read from is asked about, as many as ${MAX_TRAP_RECEIVER_DEVICES}, in the order read`, async () => {
    const resolve: ReturnType<typeof jest.spyOn> = jest.spyOn(
      NetworkDeviceHydrationUtil,
      "resolveHostnames",
    );

    answers["a.acme.example"] = ["10.20.0.10"];
    answers["b.acme.example"] = ["10.20.0.11"];

    mockLookups({
      devices: [
        device({ ...V3_COLUMNS, hostname: "a.acme.example" }),
        device({ ...V3_COLUMNS, hostname: "B.acme.example" }),
      ],
    });

    await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(resolve).toHaveBeenCalledTimes(1);
    expect(resolve).toHaveBeenCalledWith({
      hostnames: ["a.acme.example", "B.acme.example"],
      maxHostnames: MAX_TRAP_RECEIVER_DEVICES,
    });
  });

  test("a probe with no DNS-named device asks nothing of the resolver", async () => {
    const resolve: ReturnType<typeof jest.spyOn> = jest.spyOn(
      NetworkDeviceHydrationUtil,
      "resolveHostnames",
    );

    mockLookups({
      devices: [
        device({
          ...V3_COLUMNS,
          hostname: "10.20.0.50",
          otherAddresses: "10.20.0.51",
        }),
      ],
    });

    expect(
      addressesOf(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)),
    ).toEqual([["10.20.0.50", "10.20.0.51"]]);
    expect(resolve).not.toHaveBeenCalled();
    expect(asked).toEqual([]);
  });

  test("each project's user is handed its own device's address, never another project's", async () => {
    answers["core.acme.example"] = ["10.1.0.1"];
    answers["core.globex.example"] = ["10.2.0.1"];

    const acme: NetworkDevice = device({
      ...V3_COLUMNS,
      snmpV3Username: "monitor",
      hostname: "core.acme.example",
    });
    const globex: NetworkDevice = device({
      ...V3_COLUMNS,
      snmpV3Username: "monitor",
      snmpV3AuthKey: "globex-auth-passphrase",
      snmpV3PrivKey: "globex-priv-passphrase",
      projectId: OTHER_PROJECT,
      hostname: "core.globex.example",
    });

    mockLookups({ devices: [acme, globex] });

    const users: Array<SnmpTrapReceiverUser> =
      await SnmpTrapReceiverUsers.getUsersForProbe(PROBE);

    expect(
      users.map((user: SnmpTrapReceiverUser) => {
        return {
          authKey: user.authKey,
          addresses: user.addresses,
          projectIds: user.heldBy?.projectIds,
        };
      }),
    ).toEqual([
      {
        authKey: "auth-passphrase",
        addresses: ["10.1.0.1"],
        projectIds: [PROJECT.toString()],
      },
      {
        authKey: "globex-auth-passphrase",
        addresses: ["10.2.0.1"],
        projectIds: [OTHER_PROJECT.toString()],
      },
    ]);
  });

  test("a device given another address is handed it within about five minutes, and no handover waits for the lookup", async () => {
    answers["core-sw-01.acme.example"] = ["10.20.0.6"];

    mockLookups({
      devices: [device({ ...V3_COLUMNS, hostname: "core-sw-01.acme.example" })],
    });

    const handOver: () => Promise<Array<Array<string>>> = async (): Promise<
      Array<Array<string>>
    > => {
      return addressesOf(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE));
    };

    expect(await handOver()).toEqual([["10.20.0.6"]]);

    // The device is moved to another address.
    answers["core-sw-01.acme.example"] = ["10.20.0.60"];

    // Thirty seconds on, from the cache.
    nowInMs += 30 * 1000;
    expect(await handOver()).toEqual([["10.20.0.6"]]);
    expect(asked).toHaveLength(1);

    // Five minutes on: the answer it had, and the name looked up behind it...
    nowInMs += 5 * 60 * 1000;
    expect(await handOver()).toEqual([["10.20.0.6"]]);
    expect(asked).toHaveLength(2);

    // ...so the next handover has the new address.
    nowInMs += 30 * 1000;
    expect(await handOver()).toEqual([["10.20.0.60"]]);
    expect(asked).toHaveLength(2);
  });

  test("an address that resolves for two devices of one credential is listed once", async () => {
    answers["a.acme.example"] = ["10.20.0.6"];
    answers["b.acme.example"] = ["10.20.0.6", "10.20.0.7"];

    mockLookups({
      devices: [
        device({ ...V3_COLUMNS, hostname: "a.acme.example" }),
        device({ ...V3_COLUMNS, hostname: "b.acme.example" }),
      ],
    });

    expect(
      addressesOf(await SnmpTrapReceiverUsers.getUsersForProbe(PROBE)),
    ).toEqual([["10.20.0.6", "10.20.0.7"]]);
  });

  test("getDeviceAddresses reads only a DNS name's own answer, and nothing for a device added by its address", () => {
    const resolved: Map<string, Array<string>> = new Map([
      ["core-sw-01.acme.example", ["10.20.0.6"]],
      ["10.20.0.5", ["10.20.0.66"]],
    ]);

    expect(
      SnmpTrapReceiverUsers.getDeviceAddresses(
        device({ hostname: "Core-SW-01.acme.example", otherAddresses: null }),
        resolved,
      ),
    ).toEqual(["10.20.0.6"]);
    expect(
      SnmpTrapReceiverUsers.getDeviceAddresses(
        device({ hostname: "10.20.0.5", otherAddresses: null }),
        resolved,
      ),
    ).toEqual(["10.20.0.5"]);
    expect(
      SnmpTrapReceiverUsers.getDeviceAddresses(
        device({ hostname: "edge.acme.example", otherAddresses: null }),
        resolved,
      ),
    ).toEqual([]);
  });
});

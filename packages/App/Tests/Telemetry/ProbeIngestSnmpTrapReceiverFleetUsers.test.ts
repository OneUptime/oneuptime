import { mockRouter } from "Common/Tests/Server/API/Helpers";
import {
  FLEET_ACME_EDGE_SWITCH,
  FLEET_DEVICES,
  FLEET_PROBE_ID,
  FLEET_SHARED_ADDRESS,
  FleetDevice,
  fleetMonitorUsers,
  resolveFleetDevice,
} from "Common/Tests/Helpers/Snmp/FleetMonitorSnmpV3Traps";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import Probe from "Common/Models/DatabaseModels/Probe";
import GlobalProbeSnmpTrapReportService from "Common/Server/Services/GlobalProbeSnmpTrapReportService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import NetworkSiteService from "Common/Server/Services/NetworkSiteService";
import NetworkSnmpCredentialProfileService from "Common/Server/Services/NetworkSnmpCredentialProfileService";
import ProbeService from "Common/Server/Services/ProbeService";
import DnsResolutionCache from "Common/Server/Utils/Monitor/DnsResolutionCache";
import NetworkDeviceHydrationUtil from "Common/Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import SnmpTrapReceiverUsers from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsers";
import Response from "Common/Server/Utils/Response";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { SnmpTrapReceiverUser } from "Common/Types/Probe/SnmpTrapReceiver";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Middleware/ProbeAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

import "../../FeatureSet/Telemetry/API/ProbeIngest/SnmpTrapReceiver";

/*
 * THE SNMPv3 USERS A PROBE IS HANDED BACK FOR ITS REPORT, WITH THE ADDRESS A
 * DNS-NAMED DEVICE'S NAME RESOLVES TO (OneUptime issue #11559).
 *
 * A probe posts its receiver's report to POST /probe/snmp-trap/receiver
 * every thirty seconds and is handed back the SNMPv3 users it may take
 * traps from, each with the addresses of the devices that carry it: the
 * probe tries those at a trap's address first. Here the real route and the
 * real SnmpTrapReceiverUsers build them for Acme's fleet-wide `monitor`
 * user, one passphrase per site, and Globex's
 * (Common/Tests/Helpers/Snmp/FleetMonitorSnmpV3Traps); only the database
 * reads and the resolver stand in. The users handed back are exactly those
 * the probe's SnmpTrapReceiverFleetMonitorUser replays Net-SNMP's recorded
 * traps against, and takes each with.
 */

type RouteStep = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

type HydrationInternals = { dnsCache: DnsResolutionCache };

const URI: string = "/probe/snmp-trap/receiver";

const internals: HydrationInternals =
  NetworkDeviceHydrationUtil as unknown as HydrationInternals;
const productionCache: DnsResolutionCache = internals.dnsCache;

const responseUtil: {
  sendErrorResponse: Mock;
  sendJsonObjectResponse: Mock;
} = Response as unknown as {
  sendErrorResponse: Mock;
  sendJsonObjectResponse: Mock;
};

let asked: Array<string>;

// A fleet device as the database holds it: its own `monitor` credential.
function asDevice(fleetDevice: FleetDevice): NetworkDevice {
  const device: NetworkDevice = new NetworkDevice(new ObjectID(fleetDevice.id));
  device.projectId = new ObjectID(fleetDevice.projectId);
  device.name = fleetDevice.name;
  device.hostname = fleetDevice.hostname;
  Object.assign(device, {
    snmpVersion: "V3",
    snmpV3SecurityLevel: "authPriv",
    snmpV3Username: "monitor",
    snmpV3AuthProtocol: "SHA",
    snmpV3AuthKey: fleetDevice.authKey,
    snmpV3PrivProtocol: "AES",
    snmpV3PrivKey: fleetDevice.privKey,
  });
  return device;
}

beforeEach(() => {
  asked = [];

  // The resolver: each DNS name to the address its device sends from.
  internals.dnsCache = NetworkDeviceHydrationUtil.createDnsCache({
    resolver: async (hostname: string): Promise<Array<string>> => {
      asked.push(hostname);
      return resolveFleetDevice(hostname);
    },
  });

  // The devices on the probe that carry SNMPv3 credentials, in the order read.
  jest
    .spyOn(NetworkDeviceService, "findDeviceIdsWithSnmpV3OnProbe")
    .mockResolvedValue(
      FLEET_DEVICES.map((fleetDevice: FleetDevice): ObjectID => {
        return new ObjectID(fleetDevice.id);
      }) as never,
    );
  jest
    .spyOn(NetworkDeviceService, "findBy")
    .mockResolvedValue(FLEET_DEVICES.map(asDevice) as never);
  jest
    .spyOn(NetworkDeviceService, "findSitesWithSnmpV3DefaultOnProbe")
    .mockResolvedValue([] as never);
  jest
    .spyOn(NetworkSnmpCredentialProfileService, "findBy")
    .mockResolvedValue([] as never);
  jest.spyOn(NetworkSiteService, "findBy").mockResolvedValue([] as never);

  jest.spyOn(ProbeService, "recordSnmpTrapReceiverReport").mockResolvedValue({
    isKept: true,
    isGlobalProbe: true,
  } as never);
  jest
    .spyOn(GlobalProbeSnmpTrapReportService, "recordShares")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  responseUtil.sendErrorResponse.mockReset();
  responseUtil.sendJsonObjectResponse.mockReset();
  internals.dnsCache = productionCache;
  NetworkDeviceHydrationUtil.clearSourceMatchCache();
  // Each test's users read afresh, not from another test's shared read.
  SnmpTrapReceiverUsers.clearSharedUsers();
});

// The users the route hands back for one report from the probe.
async function handedBack(): Promise<Array<SnmpTrapReceiverUser>> {
  const route: { handlerFunction: RouteStep } = mockRouter.match("post", URI);
  const req: JSONObject = {
    body: {
      snmpTrapReceiver: {
        isEnabled: true,
        port: 162,
        engineId: "8000B98380A1B2C3D4E5F60718293A4B",
        userCount: 0,
        refusals: [],
      },
    },
    probe: new Probe(new ObjectID(FLEET_PROBE_ID)),
  };

  await route.handlerFunction(
    req as unknown as ExpressRequest,
    {} as ExpressResponse,
    jest.fn() as unknown as NextFunction,
  );

  expect(responseUtil.sendErrorResponse).not.toHaveBeenCalled();

  const answer: JSONObject = responseUtil.sendJsonObjectResponse.mock.calls[
    responseUtil.sendJsonObjectResponse.mock.calls.length - 1
  ]![2] as JSONObject;

  // As the probe reads it: through JSON.
  return JSON.parse(
    JSON.stringify(answer["users"]),
  ) as Array<SnmpTrapReceiverUser>;
}

describe("the users a probe is handed back", () => {
  test("are exactly those the probe takes the recorded traps with: the edge switch's at the address its DNS name resolves to", async () => {
    const users: Array<SnmpTrapReceiverUser> = await handedBack();

    expect(users).toEqual(
      JSON.parse(
        JSON.stringify(fleetMonitorUsers({ withResolvedAddresses: true })),
      ),
    );
    expect(
      users.find((user: SnmpTrapReceiverUser): boolean => {
        return user.heldBy?.deviceIds?.[0] === FLEET_ACME_EDGE_SWITCH.id;
      })!.addresses,
    ).toEqual([FLEET_SHARED_ADDRESS]);
    expect(asked).toEqual([FLEET_ACME_EDGE_SWITCH.hostname]);
  });

  test("every thirty seconds from the cache: the name is not asked again", async () => {
    /*
     * Thirty seconds apart, past the twenty a read of the users is shared
     * for: each report reads them again, and the name comes from the cache.
     */
    for (let report: number = 0; report < 3; report++) {
      SnmpTrapReceiverUsers.clearSharedUsers();
      await handedBack();
    }

    expect(
      NetworkDeviceService.findDeviceIdsWithSnmpV3OnProbe,
    ).toHaveBeenCalledTimes(3);
    expect(asked).toEqual([FLEET_ACME_EDGE_SWITCH.hostname]);
  });

  test("each project's user carries its own devices' addresses and holders only", async () => {
    const users: Array<SnmpTrapReceiverUser> = await handedBack();

    for (const user of users) {
      const holder: FleetDevice | undefined = FLEET_DEVICES.find(
        (fleetDevice: FleetDevice): boolean => {
          return fleetDevice.id === user.heldBy?.deviceIds?.[0];
        },
      );

      expect(holder).toBeDefined();
      expect(user.heldBy?.projectIds).toEqual([holder!.projectId]);
      expect(user.addresses).toEqual(
        holder!.resolvesTo.length > 0 ? holder!.resolvesTo : [holder!.hostname],
      );
    }
  });

  test("a receiver that is off is handed no users, and nothing is resolved", async () => {
    const route: { handlerFunction: RouteStep } = mockRouter.match("post", URI);

    await route.handlerFunction(
      {
        body: { snmpTrapReceiver: { isEnabled: false } },
        probe: new Probe(new ObjectID(FLEET_PROBE_ID)),
      } as unknown as ExpressRequest,
      {} as ExpressResponse,
      jest.fn() as unknown as NextFunction,
    );

    expect(
      (responseUtil.sendJsonObjectResponse.mock.calls[0]![2] as JSONObject)[
        "users"
      ],
    ).toEqual([]);
    expect(asked).toEqual([]);
  });
});

/*
 * SNMP TRAPS WITH TELEMETRY INGESTION SWITCHED OFF (OneUptime issue #12637).
 *
 * DISABLE_TELEMETRY_INGESTION=true promises that OneUptime keeps none of the
 * logs it is sent. A trap a probe forwards does two things:
 *
 *   - it is kept as a log row: the device's trap history on its Logs page,
 *     and the network's Events page. That is telemetry, so with ingestion off
 *     no row is written, for a device or from an unknown source. Nothing is
 *     read to find where an unknown source's row would have gone, and no
 *     telemetry service is looked up or made for it;
 *   - the Network Device monitors that watch for it evaluate it, and raise
 *     incidents and alerts. That is monitoring, and it goes on: the trap is
 *     still queued, and still pages, timed from when OneUptime received it.
 *
 * Before #12637 a trap was kept as a log whatever the setting, while every
 * other source a probe forwards was not.
 *
 * Each trap goes the whole way: posted to the route a probe posts it to -
 * on its own, or in a batch (#12315) - queued by the real queue service,
 * and processed by the real trap ingest with the real trap log writer. The
 * queue, the database, the log table and the monitors' evaluation stand in.
 */

import { mockRouter } from "Common/Tests/Server/API/Helpers";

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
      sendEmptySuccessResponse: jest.fn(),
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
      trace: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(() => {
      return {};
    }),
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

jest.mock("Common/Server/Middleware/ClusterKeyAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

// BullMQ is pulled in at import time; only what is queued is under test.
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(),
      addJobs: jest.fn(),
    },
    QueueName: {
      Telemetry: "Telemetry",
      MonitorIngest: "MonitorIngest",
    },
  };
});

// A sender's traps wait here for its job: what is pushed is what the job processes.
jest.mock("../../FeatureSet/Telemetry/Utils/SnmpTrapPendingStore", () => {
  return {
    __esModule: true,
    default: {
      push: jest.fn(),
      pushMany: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: {
      monitorResource: jest.fn(),
    },
  };
});

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import "../../FeatureSet/Telemetry/API/ProbeIngest/Probe";
import { processSnmpTrapFromQueue } from "../../FeatureSet/Telemetry/Jobs/ProbeIngest/ProcessProbeIngest";
import { ProbeIngestJobData } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import SnmpTrapPendingStore from "../../FeatureSet/Telemetry/Utils/SnmpTrapPendingStore";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import LogService from "Common/Server/Services/LogService";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "Common/Server/Services/OpenTelemetryIngestService";
import ProbeService from "Common/Server/Services/ProbeService";
import TelemetryMilestones from "Common/Server/Utils/Activation/TelemetryMilestones";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import NetworkDeviceHydrationUtil from "Common/Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import NetworkDeviceWalkUtil from "Common/Server/Utils/Monitor/NetworkDeviceWalkUtil";
import SnmpTrapUnmatchedHome from "Common/Server/Utils/Monitor/SnmpTrapUnmatchedHome";
import Response from "Common/Server/Utils/Response";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import Probe from "Common/Models/DatabaseModels/Probe";
import { JSONObject } from "Common/Types/JSON";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import ObjectID from "Common/Types/ObjectID";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import ServiceType from "Common/Types/Telemetry/ServiceType";

type RouteStep = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

const PROBE_ID: ObjectID = new ObjectID("12637000-0000-4000-8000-0000000000f1");
const PROJECT_ID: ObjectID = new ObjectID(
  "12637000-0000-4000-8000-0000000000a1",
);
const DEVICE_ID: ObjectID = new ObjectID(
  "12637000-0000-4000-8000-0000000000d1",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "12637000-0000-4000-8000-0000000005e1",
);

const DEVICE_ADDRESS: string = "10.126.37.1";
const UNKNOWN_ADDRESS: string = "10.126.37.99";
const COLD_START: string = "1.3.6.1.6.3.1.1.5.1";

const URI: string = "/probe/snmp-trap";
const BATCH_URI: string = "/probe/snmp-trap/batch";

const monitorResource: Mock<(response: ProbeMonitorResponse) => Promise<void>> =
  MonitorResourceUtil.monitorResource as unknown as Mock<
    (response: ProbeMonitorResponse) => Promise<void>
  >;
const pushTrap: Mock<(data: { payload: ProbeIngestJobData }) => Promise<void>> =
  SnmpTrapPendingStore.push as unknown as Mock<
    (data: { payload: ProbeIngestJobData }) => Promise<void>
  >;
const pushTraps: Mock<
  (
    senders: Array<{
      sourceIpAddress: string;
      payloads: Array<ProbeIngestJobData>;
    }>,
  ) => Promise<void>
> = SnmpTrapPendingStore.pushMany as unknown as Mock<
  (
    senders: Array<{
      sourceIpAddress: string;
      payloads: Array<ProbeIngestJobData>;
    }>,
  ) => Promise<void>
>;
const sendJson: Mock<(...args: Array<unknown>) => void> =
  Response.sendJsonObjectResponse as unknown as Mock<
    (...args: Array<unknown>) => void
  >;

let writtenRows: Array<JSONObject> = [];
let insertRows: Mock<(rows: Array<JSONObject>) => Promise<void>>;
let findServiceByName: Mock<
  (data: { serviceName: string }) => Promise<TelemetryServiceMetadata>
>;
let findUnmatchedHome: Mock<(...args: Array<unknown>) => Promise<unknown>>;

// The middlewares and the handler a route is registered with, in order.
function routeSteps(uri: string = URI): Array<unknown> {
  const call: Array<unknown> | undefined = (
    mockRouter.post as unknown as Mock<(...args: Array<unknown>) => void>
  ).mock.calls.find((entry: Array<unknown>): boolean => {
    return entry[0] === uri;
  });

  if (!call) {
    throw new Error(`POST route not registered: ${uri}`);
  }

  return call.slice(1);
}

function telemetryIngestion(state: "on" | "off"): void {
  jest
    .spyOn(TelemetryIngestionDisabled, "isDisabled")
    .mockReturnValue(state === "off");
}

// What a probe's receiver forwards for a coldStart from this address.
function forwarded(sourceIpAddress: string): JSONObject {
  return {
    sourceIpAddress: sourceIpAddress,
    trapOid: COLD_START,
    snmpVersion: "2c",
    receivedAt: "2026-12-03T10:00:00.000Z",
    varbinds: [{ oid: "1.3.6.1.2.1.1.3.0", value: "42" }],
  };
}

/*
 * Posts the trap as its probe does, and hands what the route queued to the
 * trap ingest, as the sender's job does.
 */
async function aProbeForwards(sourceIpAddress: string): Promise<{
  queued: ProbeIngestJobData;
}> {
  const steps: Array<unknown> = routeSteps();
  const handler: RouteStep = steps[steps.length - 1] as RouteStep;
  const next: Mock<NextFunction> = jest.fn() as unknown as Mock<NextFunction>;

  await handler(
    {
      body: { snmpTrap: forwarded(sourceIpAddress) },
      probe: new Probe(PROBE_ID),
    } as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  expect(next).not.toHaveBeenCalled();
  expect(pushTrap).toHaveBeenCalledTimes(1);

  const queued: ProbeIngestJobData = pushTrap.mock.calls[0]![0].payload;

  await processSnmpTrapFromQueue(
    JSON.parse(JSON.stringify(queued)) as ProbeIngestJobData,
  );

  return { queued: queued };
}

/*
 * Posts traps from these addresses in one batch, as a probe does, and hands
 * each pushed onto its sender's list to the trap ingest, in order, as the
 * sender's job does.
 */
async function aProbeForwardsABatch(
  sourceIpAddresses: Array<string>,
): Promise<void> {
  const steps: Array<unknown> = routeSteps(BATCH_URI);
  const handler: RouteStep = steps[steps.length - 1] as RouteStep;
  const next: Mock<NextFunction> = jest.fn() as unknown as Mock<NextFunction>;

  await handler(
    {
      body: { snmpTraps: sourceIpAddresses.map(forwarded) },
      probe: new Probe(PROBE_ID),
    } as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  expect(next).not.toHaveBeenCalled();
  expect(pushTraps).toHaveBeenCalledTimes(1);

  for (const sender of pushTraps.mock.calls[0]![0]) {
    for (const payload of sender.payloads) {
      await processSnmpTrapFromQueue(
        JSON.parse(JSON.stringify(payload)) as ProbeIngestJobData,
      );
    }
  }
}

function device(): NetworkDevice {
  const networkDevice: NetworkDevice = new NetworkDevice(DEVICE_ID);
  networkDevice.projectId = PROJECT_ID;
  networkDevice.name = "core-switch-1";
  networkDevice.hostname = DEVICE_ADDRESS;
  return networkDevice;
}

function monitorWatching(networkDevice: NetworkDevice): Monitor {
  const monitor: Monitor = new Monitor(
    new ObjectID("12637000-0000-4000-8000-0000000000e1"),
  );
  monitor.projectId = networkDevice.projectId!;

  const step: MonitorStep = new MonitorStep();
  step.data!.networkDeviceMonitor = {
    networkDeviceId: networkDevice.id!.toString(),
    monitorInterfaces: true,
    oids: [],
  };

  const steps: MonitorSteps = new MonitorSteps();
  steps.data!.monitorStepsInstanceArray = [step];
  monitor.monitorSteps = steps;

  return monitor;
}

beforeEach(() => {
  writtenRows = [];
  monitorResource.mockReset();
  monitorResource.mockResolvedValue(undefined);
  pushTrap.mockReset();
  pushTrap.mockResolvedValue(undefined);
  pushTraps.mockReset();
  pushTraps.mockResolvedValue(undefined);
  sendJson.mockClear();
  NetworkDeviceHydrationUtil.clearSourceMatchCache();
  SnmpTrapUnmatchedHome.clearCache();

  // The probe's one device has the address the device traps come from.
  jest
    .spyOn(NetworkDeviceHydrationUtil, "findDevicesByProbeAndSource")
    .mockImplementation((async (data: {
      sourceIpAddress: string;
    }): Promise<Array<NetworkDevice>> => {
      return data.sourceIpAddress === DEVICE_ADDRESS ? [device()] : [];
    }) as never);
  jest
    .spyOn(NetworkDeviceWalkUtil, "findMonitorsWatchingDevices")
    .mockResolvedValue([monitorWatching(device())] as never);

  // A project's own probe: a trap from an address no device has is that project's.
  const probe: Probe = new Probe(PROBE_ID);
  probe.isGlobalProbe = false;
  probe.projectId = PROJECT_ID;
  jest.spyOn(ProbeService, "findOneById").mockResolvedValue(probe as never);
  findUnmatchedHome = jest.spyOn(
    SnmpTrapUnmatchedHome,
    "find",
  ) as unknown as Mock<(...args: Array<unknown>) => Promise<unknown>>;

  // Only the log table and the service lookup stand in for the writer.
  findServiceByName = jest
    .spyOn(OTelIngestService, "telemetryServiceFromName")
    .mockImplementation((async (data: {
      serviceName: string;
    }): Promise<TelemetryServiceMetadata> => {
      return {
        serviceName: data.serviceName,
        primaryEntityId: SERVICE_ID,
        primaryEntityType: ServiceType.OpenTelemetry,
        dataRententionInDays: 30,
        serviceRetentionConfig: null,
        serviceRetentionInDays: 30,
        projectRetentionConfig: null,
        projectRetentionInDays: 15,
      };
    }) as never) as unknown as Mock<
    (data: { serviceName: string }) => Promise<TelemetryServiceMetadata>
  >;
  insertRows = jest
    .spyOn(LogService, "insertJsonRows")
    .mockImplementation((async (rows: Array<JSONObject>): Promise<void> => {
      writtenRows.push(...rows);
    }) as never) as unknown as Mock<(rows: Array<JSONObject>) => Promise<void>>;
  jest
    .spyOn(TelemetryMilestones, "markInserted")
    .mockReturnValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  NetworkDeviceHydrationUtil.clearSourceMatchCache();
  SnmpTrapUnmatchedHome.clearCache();
});

describe("the route a probe posts a trap to", () => {
  /*
   * The telemetry routes answer an empty success with ingestion off and
   * read nothing (TelemetryIngestionDisabled.middleware). This one must not:
   * the trap it drops would page nobody.
   */
  test("is not answered unread with ingestion off: it still queues the trap, for its monitors", async () => {
    expect(routeSteps()).not.toContain(TelemetryIngestionDisabled.middleware);

    telemetryIngestion("off");

    await aProbeForwards(DEVICE_ADDRESS);

    expect(sendJson).toHaveBeenCalledTimes(1);
    expect(sendJson.mock.calls[0]![2]).toEqual({ result: "processing" });
  });
});

describe("the route a probe posts a batch of traps to (#12315)", () => {
  test("is not answered unread with ingestion off either: it still queues the traps, for their monitors", async () => {
    expect(routeSteps(BATCH_URI)).not.toContain(
      TelemetryIngestionDisabled.middleware,
    );

    telemetryIngestion("off");

    await aProbeForwardsABatch([DEVICE_ADDRESS, UNKNOWN_ADDRESS]);

    expect(sendJson).toHaveBeenCalledTimes(1);
    expect(sendJson.mock.calls[0]![2]).toEqual({
      result: "processing",
      accepted: 2,
    });
  });

  test("with ingestion off, its traps are kept nowhere, and a device's still raises its monitor's incidents and alerts", async () => {
    telemetryIngestion("off");

    await aProbeForwardsABatch([DEVICE_ADDRESS, UNKNOWN_ADDRESS]);

    expect(insertRows).not.toHaveBeenCalled();
    expect(findServiceByName).not.toHaveBeenCalled();
    expect(findUnmatchedHome).not.toHaveBeenCalled();
    expect(monitorResource).toHaveBeenCalledTimes(1);
    expect(
      monitorResource.mock.calls[0]![0].snmpTrapResponse?.sourceIpAddress,
    ).toBe(DEVICE_ADDRESS);
  });

  test("with ingestion on, its traps are kept as the same rows one trap at a time would be", async () => {
    telemetryIngestion("on");

    await aProbeForwardsABatch([DEVICE_ADDRESS, UNKNOWN_ADDRESS]);

    expect(
      writtenRows.map((row: JSONObject) => {
        const attributes: JSONObject = row["attributes"] as JSONObject;
        return [
          row["projectId"],
          attributes["snmpTrap.sourceIp"],
          attributes["snmpTrap.oid"],
        ];
      }),
    ).toEqual([
      [PROJECT_ID.toString(), DEVICE_ADDRESS, COLD_START],
      [PROJECT_ID.toString(), UNKNOWN_ADDRESS, COLD_START],
    ]);
    expect(monitorResource).toHaveBeenCalledTimes(1);
  });
});

describe("a trap from a device, with telemetry ingestion off", () => {
  test("is kept as no log row, and no telemetry service is looked up for it", async () => {
    telemetryIngestion("off");

    await aProbeForwards(DEVICE_ADDRESS);

    expect(insertRows).not.toHaveBeenCalled();
    expect(writtenRows).toEqual([]);
    expect(TelemetryMilestones.markInserted).not.toHaveBeenCalled();
    expect(findServiceByName).not.toHaveBeenCalled();
  });

  test("still raises its monitor's incidents and alerts, timed from when OneUptime received it", async () => {
    telemetryIngestion("off");

    const { queued } = await aProbeForwards(DEVICE_ADDRESS);

    expect(monitorResource).toHaveBeenCalledTimes(1);

    const evaluated: ProbeMonitorResponse = monitorResource.mock.calls[0]![0];

    expect(evaluated.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(evaluated.probeId.toString()).toBe(PROBE_ID.toString());
    expect(evaluated.snmpTrapResponse?.trapOid).toBe(COLD_START);
    expect(evaluated.snmpTrapResponse?.sourceIpAddress).toBe(DEVICE_ADDRESS);
    expect(evaluated.dataReceivedAt).toEqual(
      new Date(queued.ingestionTimestamp as unknown as string),
    );
  });
});

describe("a trap from an address no device has, with telemetry ingestion off", () => {
  test("is kept nowhere, and nothing is read to find where it would have been kept", async () => {
    telemetryIngestion("off");

    await aProbeForwards(UNKNOWN_ADDRESS);

    expect(insertRows).not.toHaveBeenCalled();
    expect(findUnmatchedHome).not.toHaveBeenCalled();
    expect(ProbeService.findOneById).not.toHaveBeenCalled();
    expect(monitorResource).not.toHaveBeenCalled();
  });
});

describe("with telemetry ingestion on, as before", () => {
  test("a trap from a device is kept as its log row, and raises its monitor's incidents and alerts", async () => {
    telemetryIngestion("on");

    await aProbeForwards(DEVICE_ADDRESS);

    expect(insertRows).toHaveBeenCalledTimes(1);
    expect(
      writtenRows.map((row: JSONObject) => {
        const attributes: JSONObject = row["attributes"] as JSONObject;
        return [
          row["projectId"],
          attributes["networkDevice.id"],
          attributes["snmpTrap.oid"],
        ];
      }),
    ).toEqual([[PROJECT_ID.toString(), DEVICE_ID.toString(), COLD_START]]);
    expect(monitorResource).toHaveBeenCalledTimes(1);
  });

  test("a trap from an address no device has is kept as from an unknown source", async () => {
    telemetryIngestion("on");

    await aProbeForwards(UNKNOWN_ADDRESS);

    expect(findUnmatchedHome).toHaveBeenCalledTimes(1);
    expect(
      writtenRows.map((row: JSONObject) => {
        const attributes: JSONObject = row["attributes"] as JSONObject;
        return [
          row["projectId"],
          attributes["snmpTrap.sourceIp"],
          attributes["snmpTrap.unmatched"],
        ];
      }),
    ).toEqual([[PROJECT_ID.toString(), UNKNOWN_ADDRESS, true]]);
  });
});

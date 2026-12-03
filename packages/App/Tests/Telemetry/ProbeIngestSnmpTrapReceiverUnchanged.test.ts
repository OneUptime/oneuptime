import { mockRouter } from "Common/Tests/Server/API/Helpers";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import GlobalProbeSnmpTrapReportService from "Common/Server/Services/GlobalProbeSnmpTrapReportService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import ProbeService from "Common/Server/Services/ProbeService";
import {
  SNMP_TRAP_RECEIVER_REFUSALS_RECORDED_FOR_SECONDS,
  SNMP_TRAP_RECEIVER_REPORT_RECORDED_FOR_SECONDS,
  getRecordedReportKey,
} from "Common/Server/Utils/Monitor/SnmpTrapReceiverReports";
import SnmpTrapReceiverUsers, {
  SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS,
} from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsers";
import SnmpTrapReceiverUsersGeneration from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import Probe from "Common/Models/DatabaseModels/Probe";
import Response from "Common/Server/Utils/Response";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SnmpAuthProtocol from "Common/Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "Common/Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "Common/Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import {
  SnmpTrapReceiverReport,
  SnmpTrapReceiverUser,
  SnmpTrapRefusal,
  SnmpTrapRefusalReason,
} from "Common/Types/Probe/SnmpTrapReceiver";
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
 * A PROBE WHOSE TRAP RECEIVER AND USERS DID NOT CHANGE COSTS NO STATEMENT
 * (OneUptime issue #12308).
 *
 * Every probe posts its SNMP trap receiver's report to POST
 * /probe/snmp-trap/receiver every thirty seconds and is handed back its
 * SNMPv3 users. Both used to cost Postgres every time: the users read, and
 * the report written (a statement that compares, even when nothing
 * changed). Now the users are read once while their generation stands
 * (SnmpTrapReceiverUsersGeneration) and a report that says what the last
 * one did, against the same users, is not written again
 * (SnmpTrapReceiverReports.recordUnlessUnchanged).
 *
 * Here the real route, the real shared read of the users, the real report
 * keeping and the real merge of a probe's replicas' reports run, over a
 * Valkey of the test's that keeps keys for their time. Only Postgres stands
 * in: each users read (readUsersForProbe) and each report written
 * (ProbeService.recordSnmpTrapReceiverReport) is counted, and the
 * generation is the one a write of a device, site, credential profile or
 * probe would start (SnmpTrapReceiverUsersWrites holds those writes).
 */

type RouteStep = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

const URI: string = "/probe/snmp-trap/receiver";
const PROBE_ID: ObjectID = new ObjectID("12308000-0000-4000-8000-00000000c001");
const STARTED_AT: number = Date.UTC(2026, 11, 3, 9, 0, 0);
const SECOND_MS: number = 1000;
const ASK_EVERY_MS: number = 30 * SECOND_MS;

const USERS: Array<SnmpTrapReceiverUser> = [
  {
    userName: "core-traps",
    securityLevel: SnmpSecurityLevel.AuthPriv,
    authProtocol: SnmpAuthProtocol.SHA256,
    authKey: "core-auth-passphrase",
    privProtocol: SnmpPrivProtocol.AES256,
    privKey: "core-priv-passphrase",
    addresses: ["10.20.0.5"],
  },
];

function refusal(data: Partial<SnmpTrapRefusal>): SnmpTrapRefusal {
  return {
    sourceAddress: "10.20.0.9",
    reason: SnmpTrapRefusalReason.UnknownUser,
    userName: "san-monitor",
    count: 3,
    firstSeenAt: "2026-12-03T08:10:00.000Z",
    lastSeenAt: "2026-12-03T08:40:00.000Z",
    ...data,
  };
}

const QUIET: SnmpTrapReceiverReport = {
  isEnabled: true,
  port: 162,
  engineId: "8000B98380A1B2C3D4E5F60718293A4B",
  userCount: 1,
  lastReceivedAt: "2026-12-03T08:59:00.000Z",
  refusals: [],
};

// A Valkey that keeps what it is given for as long as it is told to.
class FakeValkey {
  public readonly values: Map<string, { value: string; expiresAt: number }> =
    new Map();
  public readonly hashes: Map<string, Map<string, string>> = new Map();
  public sets: number = 0;

  public async get(key: string): Promise<string | null> {
    const kept: { value: string; expiresAt: number } | undefined =
      this.values.get(key);

    if (!kept || kept.expiresAt <= nowMs) {
      this.values.delete(key);
      return null;
    }

    return kept.value;
  }

  public async set(
    key: string,
    value: string,
    mode: string,
    seconds: number,
  ): Promise<"OK"> {
    expect(mode).toBe("EX");
    this.sets++;
    this.values.set(key, { value, expiresAt: nowMs + seconds * SECOND_MS });
    return "OK";
  }

  public async hset(
    key: string,
    field: string,
    value: string,
  ): Promise<number> {
    const hash: Map<string, string> = this.hashes.get(key) || new Map();
    hash.set(field, value);
    this.hashes.set(key, hash);
    return 1;
  }

  public async expire(): Promise<number> {
    return 1;
  }

  public async hgetall(key: string): Promise<Record<string, string>> {
    return Object.fromEntries(this.hashes.get(key) || new Map());
  }

  public async hdel(key: string, ...fields: Array<string>): Promise<number> {
    for (const field of fields) {
      this.hashes.get(key)?.delete(field);
    }

    return fields.length;
  }
}

const responseUtil: {
  sendErrorResponse: Mock;
  sendJsonObjectResponse: Mock;
} = Response as unknown as {
  sendErrorResponse: Mock;
  sendJsonObjectResponse: Mock;
};

let nowMs: number;
let valkey: FakeValkey;
let isValkeyConnected: boolean;
// The generation of the probe's users, as Valkey holds it; null: none to trust.
let generation: string | null;
// Postgres, counted: each read of the probe's users, each report written.
let usersRead: Mock;
let reportWritten: Mock;
let sharesWritten: Mock;
let refusalDevicesRead: Mock;

interface ReceiverBody {
  probeInstanceId?: string;
  snmpTrapReceiver: SnmpTrapReceiverReport;
}

// One report from the probe, answered.
async function post(
  body: ReceiverBody = { snmpTrapReceiver: QUIET },
): Promise<JSONObject> {
  const route: { handlerFunction: RouteStep } = mockRouter.match("post", URI);
  const next: Mock = jest.fn();
  const answered: number =
    responseUtil.sendJsonObjectResponse.mock.calls.length;

  await route.handlerFunction(
    {
      body: body as unknown as JSONObject,
      probe: new Probe(PROBE_ID),
    } as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  expect(next).not.toHaveBeenCalled();
  expect(responseUtil.sendJsonObjectResponse.mock.calls).toHaveLength(
    answered + 1,
  );

  return responseUtil.sendJsonObjectResponse.mock.calls[
    answered
  ]![2] as JSONObject;
}

// The probe asking every thirty seconds, from `fromMs` after the start.
async function askEveryThirtySeconds(data: {
  fromMs: number;
  asks: number;
  body?: ReceiverBody;
}): Promise<Array<JSONObject>> {
  const answers: Array<JSONObject> = [];

  for (let ask: number = 0; ask < data.asks; ask++) {
    nowMs = STARTED_AT + data.fromMs + ask * ASK_EVERY_MS;
    answers.push(await post(data.body));
  }

  return answers;
}

function reportsWritten(): Array<SnmpTrapReceiverReport> {
  return reportWritten.mock.calls.map(
    (call: Array<unknown>): SnmpTrapReceiverReport => {
      return (call[0] as { report: SnmpTrapReceiverReport }).report;
    },
  );
}

beforeEach(() => {
  nowMs = STARTED_AT;
  valkey = new FakeValkey();
  isValkeyConnected = true;
  generation = "every-probe-token.0/probe-token.0";

  jest.spyOn(Date, "now").mockImplementation((): number => {
    return nowMs;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isValkeyConnected;
  });
  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType => {
    return valkey as unknown as ClientType;
  });
  jest
    .spyOn(SnmpTrapReceiverUsersGeneration, "get")
    .mockImplementation((async (): Promise<string | null> => {
      return isValkeyConnected ? generation : null;
    }) as never);

  usersRead = jest
    .spyOn(SnmpTrapReceiverUsers, "readUsersForProbe")
    .mockImplementation((async () => {
      return { users: USERS, keepForMs: SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS };
    }) as never) as unknown as Mock;
  reportWritten = jest
    .spyOn(ProbeService, "recordSnmpTrapReceiverReport")
    .mockResolvedValue({
      isKept: true,
      isGlobalProbe: false,
    } as never) as unknown as Mock;
  sharesWritten = jest
    .spyOn(GlobalProbeSnmpTrapReportService, "recordShares")
    .mockResolvedValue(undefined as never) as unknown as Mock;
  refusalDevicesRead = jest
    .spyOn(NetworkDeviceService, "findDevicesAtAddressesOnProbe")
    .mockResolvedValue([] as never) as unknown as Mock;
  jest
    .spyOn(NetworkDeviceService, "findDnsNamedDevicesOnProbe")
    .mockResolvedValue([] as never);
});

afterEach(() => {
  SnmpTrapReceiverUsers.clearSharedUsers();
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a probe whose receiver and users did not change", () => {
  test("is read for and written for once; the rest of the hour's reports, every thirty seconds, cost Postgres nothing", async () => {
    const answers: Array<JSONObject> = await askEveryThirtySeconds({
      fromMs: 0,
      asks: 120,
    });

    expect(usersRead).toHaveBeenCalledTimes(1);
    expect(reportWritten).toHaveBeenCalledTimes(1);
    expect(refusalDevicesRead).not.toHaveBeenCalled();

    // And every one of them answered as the first was.
    for (const answer of answers) {
      expect(answer).toEqual({ users: USERS, isReportKept: true });
    }

    // Remembered for its probe, for an hour: nothing of the users in it.
    const remembered: string | null = await valkey.get(
      getRecordedReportKey(PROBE_ID),
    );
    expect(remembered).toMatch(/^[0-9a-f]{64}:kept$/);
    expect(valkey.values.get(getRecordedReportKey(PROBE_ID))!.expiresAt).toBe(
      STARTED_AT + SNMP_TRAP_RECEIVER_REPORT_RECORDED_FOR_SECONDS * SECOND_MS,
    );
    expect(valkey.sets).toBe(1);
  });

  test("the hour up, each is done again - once - though nothing changed", async () => {
    await askEveryThirtySeconds({ fromMs: 0, asks: 120 });
    await askEveryThirtySeconds({
      fromMs: SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS,
      asks: 10,
    });

    expect(usersRead).toHaveBeenCalledTimes(2);
    expect(reportWritten).toHaveBeenCalledTimes(2);
  });

  test("a probe that keeps no report is answered so every time, as it was when written", async () => {
    reportWritten.mockResolvedValue({
      isKept: false,
      isGlobalProbe: false,
    } as never);

    const answers: Array<JSONObject> = await askEveryThirtySeconds({
      fromMs: 0,
      asks: 4,
    });

    expect(reportWritten).toHaveBeenCalledTimes(1);

    for (const answer of answers) {
      expect(answer).toEqual({ users: USERS, isReportKept: false });
    }
  });
});

describe("what changes is written at the probe's next ask", () => {
  test("a trap refused: the report that says so, once - its users not read again", async () => {
    const refused: SnmpTrapReceiverReport = {
      ...QUIET,
      refusals: [refusal({})],
    };

    await askEveryThirtySeconds({ fromMs: 0, asks: 2 });
    await askEveryThirtySeconds({
      fromMs: 2 * ASK_EVERY_MS,
      asks: 3,
      body: { snmpTrapReceiver: refused },
    });

    expect(reportsWritten()).toEqual([QUIET, refused]);
    expect(refusalDevicesRead).toHaveBeenCalledTimes(1);
    expect(usersRead).toHaveBeenCalledTimes(1);
  });

  test("one with refusals is written again five minutes on: which devices they came from is worked out again", async () => {
    const refused: SnmpTrapReceiverReport = {
      ...QUIET,
      refusals: [refusal({})],
    };

    await askEveryThirtySeconds({
      fromMs: 0,
      asks: SNMP_TRAP_RECEIVER_REFUSALS_RECORDED_FOR_SECONDS / 30 + 1,
      body: { snmpTrapReceiver: refused },
    });

    expect(reportWritten).toHaveBeenCalledTimes(2);
    expect(refusalDevicesRead).toHaveBeenCalledTimes(2);
  });

  test("a trap taken in a later minute, or the receiver turned off: written", async () => {
    await post();
    nowMs += ASK_EVERY_MS;
    await post({
      snmpTrapReceiver: {
        ...QUIET,
        lastReceivedAt: "2026-12-03T09:00:00.000Z",
      },
    });
    nowMs += ASK_EVERY_MS;
    await post({ snmpTrapReceiver: { isEnabled: false, refusals: [] } });

    expect(reportWritten).toHaveBeenCalledTimes(3);
  });

  test("a new generation of its users - a device's credential changed: read again, and the same report written again against them", async () => {
    await askEveryThirtySeconds({ fromMs: 0, asks: 3 });

    generation = "every-probe-token.0/probe-token.1";
    await askEveryThirtySeconds({ fromMs: 3 * ASK_EVERY_MS, asks: 3 });

    expect(usersRead).toHaveBeenCalledTimes(2);
    expect(reportWritten).toHaveBeenCalledTimes(2);
  });

  test("a global probe's projects' shares are written with its report, and not again while it says the same", async () => {
    reportWritten.mockResolvedValue({
      isKept: true,
      isGlobalProbe: true,
    } as never);
    const refused: SnmpTrapReceiverReport = {
      ...QUIET,
      refusals: [refusal({})],
    };

    await askEveryThirtySeconds({
      fromMs: 0,
      asks: 4,
      body: { snmpTrapReceiver: refused },
    });

    expect(reportWritten).toHaveBeenCalledTimes(1);
    expect(sharesWritten).toHaveBeenCalledTimes(1);
  });
});

describe("a probe's replicas", () => {
  const REPLICA_A: SnmpTrapReceiverReport = {
    ...QUIET,
    refusals: [refusal({ lastSeenAt: "2026-12-03T08:41:00.000Z" })],
  };
  const REPLICA_B: SnmpTrapReceiverReport = {
    ...QUIET,
    lastReceivedAt: "2026-12-03T08:58:00.000Z",
    refusals: [
      refusal({
        sourceAddress: "10.20.0.17",
        reason: SnmpTrapRefusalReason.WrongDigest,
        userName: "core-traps",
        lastSeenAt: "2026-12-03T08:42:00.000Z",
      }),
    ],
  };

  test("whose reports together say the same: written while either says something new, then not at all", async () => {
    for (let round: number = 0; round < 4; round++) {
      await post({ probeInstanceId: "replica-a", snmpTrapReceiver: REPLICA_A });
      await post({ probeInstanceId: "replica-b", snmpTrapReceiver: REPLICA_B });
      nowMs += ASK_EVERY_MS;
    }

    // Replica A's alone, then both together - and never again.
    expect(reportWritten).toHaveBeenCalledTimes(2);
    expect(reportsWritten()[1]!.refusals).toHaveLength(2);
    expect(usersRead).toHaveBeenCalledTimes(1);
  });
});

describe("with no generation of its users to trust", () => {
  test("Valkey unreachable: every report is written, and its users shared for twenty seconds, as before", async () => {
    isValkeyConnected = false;

    await askEveryThirtySeconds({ fromMs: 0, asks: 3 });

    expect(reportWritten).toHaveBeenCalledTimes(3);
    expect(usersRead).toHaveBeenCalledTimes(3);
    expect(valkey.sets).toBe(0);
  });

  test("Valkey back: the next report is written once more, and the ones after it not", async () => {
    isValkeyConnected = false;
    await askEveryThirtySeconds({ fromMs: 0, asks: 2 });

    isValkeyConnected = true;
    await askEveryThirtySeconds({ fromMs: 2 * ASK_EVERY_MS, asks: 4 });

    expect(reportWritten).toHaveBeenCalledTimes(3);
  });
});

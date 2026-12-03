import { mockRouter } from "Common/Tests/Server/API/Helpers";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import SnmpTrapReceiverReports from "Common/Server/Utils/Monitor/SnmpTrapReceiverReports";
import SnmpTrapReceiverUsers from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsers";
import SnmpTrapReceiverUsersGeneration from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import Probe from "Common/Models/DatabaseModels/Probe";
import Response from "Common/Server/Utils/Response";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SnmpTrapReceiverUtil, {
  SnmpTrapReceiverReport,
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

jest.mock("Common/Server/Utils/Monitor/SnmpTrapReceiverReports", () => {
  return {
    __esModule: true,
    default: {
      recordUnlessUnchanged: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration", () => {
  return {
    __esModule: true,
    default: {
      get: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/SnmpTrapReceiverUsers", () => {
  return {
    __esModule: true,
    default: {
      getSharedUsersForProbe: jest.fn(),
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
 * POST /probe/snmp-trap/receiver from a probe with several replicas, through
 * the real SnmpTrapReceiverReplicaReports and a Valkey of hashes: each
 * replica sees only the traps that reach it, and what is kept for the probe
 * is all of theirs together - the same report whichever replica reported
 * last, where it used to be that replica's alone.
 */

const URI: string = "/probe/snmp-trap/receiver";
const PROBE_ID: ObjectID = new ObjectID("11050000-0000-4000-8000-00000000cccc");

const recordReport: Mock =
  SnmpTrapReceiverReports.recordUnlessUnchanged as unknown as Mock;
const getUsers: Mock =
  SnmpTrapReceiverUsers.getSharedUsersForProbe as unknown as Mock;
const sendJson: Mock = (Response as unknown as { sendJsonObjectResponse: Mock })
  .sendJsonObjectResponse;

class FakeValkey {
  public readonly hashes: Map<string, Map<string, string>> = new Map();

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

function refusal(data: Partial<SnmpTrapRefusal>): SnmpTrapRefusal {
  return {
    sourceAddress: "10.20.0.5",
    reason: SnmpTrapRefusalReason.UnknownUser,
    userName: "san-monitor",
    count: 1,
    firstSeenAt: "2026-11-24T10:00:00.000Z",
    lastSeenAt: "2026-11-24T11:00:00.000Z",
    ...data,
  };
}

// What each replica's receiver saw: a trap reaches one of them.
const REPLICA_A: SnmpTrapReceiverReport = {
  isEnabled: true,
  port: 162,
  engineId: "8000B98380A1B2C3D4E5F60718293A4B",
  userCount: 2,
  lastReceivedAt: "2026-11-24T11:58:00.000Z",
  refusals: [refusal({ count: 7 })],
};

const REPLICA_B: SnmpTrapReceiverReport = {
  isEnabled: true,
  port: 162,
  engineId: "8000B98380A1B2C3D4E5F60718293A4B",
  userCount: 2,
  lastReceivedAt: "2026-11-24T11:41:00.000Z",
  refusals: [
    refusal({ count: 5, lastSeenAt: "2026-11-24T11:20:00.000Z" }),
    refusal({
      sourceAddress: "10.20.0.9",
      reason: SnmpTrapRefusalReason.DecryptionError,
      userName: "core-switch",
      count: 2,
    }),
  ],
};

type RouteStep = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

// What a replica posts: its receiver, and which replica it is (none from an older probe).
interface ReceiverBody {
  probeInstanceId?: string;
  snmpTrapReceiver: SnmpTrapReceiverReport;
}

async function post(body: ReceiverBody): Promise<void> {
  const req: JSONObject = {
    body: body as unknown as JSONObject,
    probe: new Probe(PROBE_ID),
  };
  const route: { handlerFunction: RouteStep } = mockRouter.match("post", URI);
  const next: Mock = jest.fn();

  await route.handlerFunction(
    req as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  expect(next).not.toHaveBeenCalled();
}

// The report kept for the probe by the last request.
function lastKept(): SnmpTrapReceiverReport {
  const calls: Array<Array<unknown>> = recordReport.mock.calls;

  return (calls[calls.length - 1]![0] as { report: SnmpTrapReceiverReport })
    .report;
}

let valkey: FakeValkey;

beforeEach(() => {
  valkey = new FakeValkey();

  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(Redis, "getClient").mockImplementation(() => {
    return valkey as unknown as ClientType;
  });
  recordReport.mockResolvedValue(true as never);
  getUsers.mockResolvedValue([] as never);
  (SnmpTrapReceiverUsersGeneration.get as unknown as Mock).mockResolvedValue(
    "every-probe-token.0/probe-token.0" as never,
  );
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a probe with two replicas", () => {
  test("keeps the same report whichever replica reported last: theirs together", async () => {
    await post({ probeInstanceId: "replica-a", snmpTrapReceiver: REPLICA_A });
    await post({ probeInstanceId: "replica-b", snmpTrapReceiver: REPLICA_B });
    const afterB: SnmpTrapReceiverReport = lastKept();

    await post({ probeInstanceId: "replica-a", snmpTrapReceiver: REPLICA_A });
    const afterA: SnmpTrapReceiverReport = lastKept();

    expect(afterA).toEqual(afterB);
    expect(SnmpTrapReceiverUtil.countRefused(afterA.refusals)).toBe(14);
    expect(afterA.refusals).toEqual([
      refusal({ count: 12, lastSeenAt: "2026-11-24T11:20:00.000Z" }),
      refusal({
        sourceAddress: "10.20.0.9",
        reason: SnmpTrapRefusalReason.DecryptionError,
        userName: "core-switch",
        count: 2,
      }),
    ]);
    expect(afterA.lastReceivedAt).toBe("2026-11-24T11:58:00.000Z");
  });

  test("each replica's next report replaces its last: the counts are never added up twice", async () => {
    for (let round: number = 0; round < 5; round++) {
      await post({ probeInstanceId: "replica-a", snmpTrapReceiver: REPLICA_A });
      await post({ probeInstanceId: "replica-b", snmpTrapReceiver: REPLICA_B });
    }

    expect(SnmpTrapReceiverUtil.countRefused(lastKept().refusals)).toBe(14);
  });

  test("a replica's receiver that cannot listen is said, whichever replica reported last", async () => {
    await post({
      probeInstanceId: "replica-a",
      snmpTrapReceiver: { ...REPLICA_A, listenError: "EADDRINUSE" },
    });
    await post({ probeInstanceId: "replica-b", snmpTrapReceiver: REPLICA_B });

    expect(lastKept().listenError).toBe("EADDRINUSE");
  });

  test("each replica is handed the users it asked for, as before", async () => {
    await post({ probeInstanceId: "replica-a", snmpTrapReceiver: REPLICA_A });

    expect(getUsers).toHaveBeenCalledWith(PROBE_ID);
    expect(sendJson.mock.calls[0]![2]).toEqual({
      users: [],
      isReportKept: true,
    });
  });
});

describe("a probe that says no replica", () => {
  test("keeps what the last report said, as it always did", async () => {
    await post({ snmpTrapReceiver: REPLICA_A });
    await post({ snmpTrapReceiver: REPLICA_B });

    expect(lastKept()).toEqual(REPLICA_B);
    expect(valkey.hashes.size).toBe(0);
  });
});

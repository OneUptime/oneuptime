import { mockRouter } from "Common/Tests/Server/API/Helpers";
import SnmpTrapReceiverReports from "Common/Server/Utils/Monitor/SnmpTrapReceiverReports";
import SnmpTrapReceiverUsers, {
  SNMP_TRAP_RECEIVER_DNS_USERS_KEPT_FOR_MS,
  SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS,
} from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsers";
import SnmpTrapReceiverUsersGeneration from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import logger from "Common/Server/Utils/Logger";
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
// The route itself: registered on the mocked router as it loads.
import "../../FeatureSet/Telemetry/API/ProbeIngest/SnmpTrapReceiver";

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

jest.mock("../../FeatureSet/Telemetry/Middleware/ProbeAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

/*
 * POST /probe/snmp-trap/receiver, FROM EVERY REPLICA OF A PROBE AT ONCE.
 *
 * A probe's replicas report their receivers every thirty seconds, all at
 * the same moment, and each is handed the same SNMPv3 users: one read of
 * them answers every report of the probe to this process that comes while
 * it runs or within twenty seconds of its start. Here the real route and
 * the real shared read (SnmpTrapReceiverUsers.getSharedUsersForProbe) run,
 * with only the read itself (readUsersForProbe) and the report's keeping
 * standing in: twenty replicas cost one read, two probes never hear each
 * other's users, a failed read is kept for nobody, and what one replica is
 * handed no other request can change.
 *
 * With no generation of the probe's users to trust - Valkey unreachable,
 * as here unless a test says otherwise - that is all. Under one (#12308),
 * a read answers every ask while the generation stands, for as long as the
 * read says it may (SnmpTrapReceiverUsersGeneration, readUsersForProbe).
 */

type RouteStep = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

const URI: string = "/probe/snmp-trap/receiver";
const PROBE_ID: ObjectID = new ObjectID("11050000-0000-4000-8000-00000000cc01");
const OTHER_PROBE_ID: ObjectID = new ObjectID(
  "11050000-0000-4000-8000-00000000cc02",
);
const STARTED_AT: number = Date.UTC(2026, 11, 2, 12, 0, 0);

const REPORT: SnmpTrapReceiverReport = {
  isEnabled: true,
  port: 162,
  engineId: "8000B98380A1B2C3D4E5F60718293A4B",
  userCount: 1,
  refusals: [],
};

const recordReport: Mock =
  SnmpTrapReceiverReports.recordUnlessUnchanged as unknown as Mock;
const responseUtil: {
  sendErrorResponse: Mock;
  sendJsonObjectResponse: Mock;
} = Response as unknown as {
  sendErrorResponse: Mock;
  sendJsonObjectResponse: Mock;
};

// A probe's users, each probe's with passphrases of its own.
function usersOf(
  probe: ObjectID,
  version: string = "1",
): Array<SnmpTrapReceiverUser> {
  const name: string = `${probe.toString().slice(-2)}-${version}`;

  return [
    {
      userName: `san-monitor-${name}`,
      securityLevel: SnmpSecurityLevel.AuthPriv,
      authProtocol: SnmpAuthProtocol.SHA,
      authKey: `auth-passphrase-${name}`,
      privProtocol: SnmpPrivProtocol.AES,
      privKey: `priv-passphrase-${name}`,
      addresses: ["10.20.0.5"],
      heldBy: { projectIds: ["11050000-0000-4000-8000-00000000cc0a"] },
    },
  ];
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;

  const promise: Promise<T> = new Promise<T>(
    (
      resolveWith: (value: T) => void,
      rejectWith: (error: unknown) => void,
    ): void => {
      resolve = resolveWith;
      reject = rejectWith;
    },
  );

  return { promise: promise, resolve: resolve, reject: reject };
}

// Lets every promise that can move, move.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, 0);
  });
}

let nowMs: number;
// The read of a probe's users, as readUsersForProbe makes it: the users.
let readUsers: Mock;
// How long each read says it may answer under its generation.
let keepForMs: number;
let usersGenerationOf: Mock;

// One replica's report, as the authenticated probe.
async function report(
  probeId: ObjectID,
  body: JSONObject = { snmpTrapReceiver: REPORT as unknown as JSONObject },
): Promise<{ next: Mock }> {
  const next: Mock = jest.fn();
  const route: { handlerFunction: RouteStep } = mockRouter.match("post", URI);

  await route.handlerFunction(
    { body: body, probe: new Probe(probeId) } as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  return { next };
}

// The users each answered report was handed, by the probe that asked.
function handed(): Array<{
  probeId: string;
  users: Array<SnmpTrapReceiverUser>;
}> {
  return responseUtil.sendJsonObjectResponse.mock.calls.map(
    (
      call: Array<unknown>,
    ): { probeId: string; users: Array<SnmpTrapReceiverUser> } => {
      const req: { probe: Probe } = call[0] as { probe: Probe };

      return {
        probeId: req.probe.id!.toString(),
        users: (call[2] as JSONObject)[
          "users"
        ] as unknown as Array<SnmpTrapReceiverUser>,
      };
    },
  );
}

function probeIdsRead(): Array<string> {
  return readUsers.mock.calls.map((call: Array<unknown>): string => {
    return (call[0] as ObjectID).toString();
  });
}

beforeEach(() => {
  nowMs = STARTED_AT;
  jest.spyOn(Date, "now").mockImplementation((): number => {
    return nowMs;
  });

  readUsers = jest.fn(
    async (probeId: ObjectID): Promise<Array<SnmpTrapReceiverUser>> => {
      return usersOf(probeId);
    },
  ) as unknown as Mock;
  keepForMs = SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS;
  jest
    .spyOn(SnmpTrapReceiverUsers, "readUsersForProbe")
    .mockImplementation((async (probeId: ObjectID) => {
      return {
        users: (await readUsers(probeId)) as Array<SnmpTrapReceiverUser>,
        keepForMs: keepForMs,
      };
    }) as never);

  // Valkey unreachable: no generation to trust, as before #12308.
  usersGenerationOf = jest
    .spyOn(SnmpTrapReceiverUsersGeneration, "get")
    .mockResolvedValue(null as never) as unknown as Mock;

  recordReport.mockResolvedValue(true as never);
});

afterEach(() => {
  SnmpTrapReceiverUsers.clearSharedUsers();
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a probe's replicas reporting at once", () => {
  test("twenty of them cost one read, and each is handed the probe's users", async () => {
    const read: Deferred<Array<SnmpTrapReceiverUser>> =
      deferred<Array<SnmpTrapReceiverUser>>();
    readUsers.mockImplementation((() => {
      return read.promise;
    }) as never);

    const reports: Array<Promise<{ next: Mock }>> = [];

    for (let replica: number = 0; replica < 20; replica++) {
      reports.push(report(PROBE_ID));
    }

    await settle();
    expect(probeIdsRead()).toEqual([PROBE_ID.toString()]);

    read.resolve(usersOf(PROBE_ID));

    for (const { next } of await Promise.all(reports)) {
      expect(next).not.toHaveBeenCalled();
    }

    expect(responseUtil.sendErrorResponse).not.toHaveBeenCalled();
    expect(handed()).toHaveLength(20);

    for (const answer of handed()) {
      expect(answer.probeId).toBe(PROBE_ID.toString());
      expect(answer.users).toEqual(usersOf(PROBE_ID));
    }

    // Each report kept against the same users it was answered with.
    expect(recordReport).toHaveBeenCalledTimes(20);

    for (const call of recordReport.mock.calls) {
      expect(call[0]).toMatchObject({
        probeId: PROBE_ID,
        users: usersOf(PROBE_ID),
      });
    }

    expect(readUsers).toHaveBeenCalledTimes(1);
  });

  test("a replica reporting within twenty seconds of the read's start is answered by it; one thirty seconds on, by a new read", async () => {
    readUsers
      .mockResolvedValueOnce(usersOf(PROBE_ID, "before") as never)
      .mockResolvedValueOnce(usersOf(PROBE_ID, "after") as never);

    await report(PROBE_ID);

    nowMs = STARTED_AT + 19 * 1000;
    await report(PROBE_ID);

    nowMs = STARTED_AT + 30 * 1000;
    await report(PROBE_ID);

    expect(readUsers).toHaveBeenCalledTimes(2);
    expect(
      handed().map((answer: { users: Array<SnmpTrapReceiverUser> }): string => {
        return answer.users[0]!.userName;
      }),
    ).toEqual([
      usersOf(PROBE_ID, "before")[0]!.userName,
      usersOf(PROBE_ID, "before")[0]!.userName,
      usersOf(PROBE_ID, "after")[0]!.userName,
    ]);
  });

  test("a receiver that is off reads nothing and is handed nothing; the next that is on reads", async () => {
    await report(PROBE_ID, {
      snmpTrapReceiver: { isEnabled: false, refusals: [] },
    });

    expect(readUsers).not.toHaveBeenCalled();
    expect(handed()[0]!.users).toEqual([]);

    await report(PROBE_ID);

    expect(probeIdsRead()).toEqual([PROBE_ID.toString()]);
    expect(handed()[1]!.users).toEqual(usersOf(PROBE_ID));
  });
});

/*
 * Under a generation of the probe's users (#12308): a probe that reports
 * every thirty seconds while nothing its users are read from changed is
 * answered from one read, and from a new one at its first ask after a
 * change - or once the read's time is up.
 */
describe("a probe reporting every thirty seconds under a generation of its users", () => {
  test("is answered from one read for as long as it stands: an hour of asks, one read", async () => {
    usersGenerationOf.mockResolvedValue("every-probe.0/probe.0" as never);

    // Every thirty seconds, for just under the hour the read may answer.
    for (let ask: number = 0; ask < 120; ask++) {
      nowMs = STARTED_AT + ask * 30 * 1000;
      await report(PROBE_ID);
    }

    expect(readUsers).toHaveBeenCalledTimes(1);
    expect(handed()).toHaveLength(120);

    for (const answer of handed()) {
      expect(answer.users).toEqual(usersOf(PROBE_ID));
    }

    // The hour up: read again, though nothing changed.
    nowMs = STARTED_AT + SNMP_TRAP_RECEIVER_USERS_KEPT_FOR_MS;
    await report(PROBE_ID);
    expect(readUsers).toHaveBeenCalledTimes(2);
  });

  test("a change - a new generation - is handed over at the probe's next ask", async () => {
    usersGenerationOf.mockResolvedValue("every-probe.0/probe.0" as never);
    readUsers
      .mockResolvedValueOnce(usersOf(PROBE_ID, "before") as never)
      .mockResolvedValueOnce(usersOf(PROBE_ID, "after") as never);

    await report(PROBE_ID);
    nowMs = STARTED_AT + 30 * 1000;
    await report(PROBE_ID);

    // A device's credential changed: its probe's generation started anew.
    usersGenerationOf.mockResolvedValue("every-probe.0/probe.1" as never);
    nowMs = STARTED_AT + 60 * 1000;
    await report(PROBE_ID);

    expect(readUsers).toHaveBeenCalledTimes(2);
    expect(
      handed().map((answer: { users: Array<SnmpTrapReceiverUser> }): string => {
        return answer.users[0]!.userName;
      }),
    ).toEqual([
      usersOf(PROBE_ID, "before")[0]!.userName,
      usersOf(PROBE_ID, "before")[0]!.userName,
      usersOf(PROBE_ID, "after")[0]!.userName,
    ]);

    // Each report recorded against the generation its users were read under.
    expect(
      recordReport.mock.calls.map((call: Array<unknown>): unknown => {
        return (call[0] as { usersGeneration: string | null }).usersGeneration;
      }),
    ).toEqual([
      "every-probe.0/probe.0",
      "every-probe.0/probe.0",
      "every-probe.0/probe.1",
    ]);
  });

  test("another probe's change reads nothing for this one", async () => {
    usersGenerationOf.mockImplementation((async (probeId: ObjectID) => {
      return probeId.toString() === PROBE_ID.toString()
        ? "every-probe.0/probe.0"
        : "every-probe.0/other-probe.0";
    }) as never);

    await report(PROBE_ID);
    await report(OTHER_PROBE_ID);

    usersGenerationOf.mockImplementation((async (probeId: ObjectID) => {
      return probeId.toString() === PROBE_ID.toString()
        ? "every-probe.0/probe.0"
        : "every-probe.0/other-probe.1";
    }) as never);
    nowMs = STARTED_AT + 30 * 1000;

    await report(PROBE_ID);
    await report(OTHER_PROBE_ID);

    expect(probeIdsRead()).toEqual([
      PROBE_ID.toString(),
      OTHER_PROBE_ID.toString(),
      OTHER_PROBE_ID.toString(),
    ]);
  });

  test("a probe with a device added by its DNS name is read again every five minutes: what the name resolves to is looked up that often", async () => {
    usersGenerationOf.mockResolvedValue("every-probe.0/probe.0" as never);
    keepForMs = SNMP_TRAP_RECEIVER_DNS_USERS_KEPT_FOR_MS;

    await report(PROBE_ID);
    nowMs = STARTED_AT + SNMP_TRAP_RECEIVER_DNS_USERS_KEPT_FOR_MS - 30 * 1000;
    await report(PROBE_ID);
    expect(readUsers).toHaveBeenCalledTimes(1);

    nowMs = STARTED_AT + SNMP_TRAP_RECEIVER_DNS_USERS_KEPT_FOR_MS;
    await report(PROBE_ID);
    expect(readUsers).toHaveBeenCalledTimes(2);
  });

  test("Valkey gone meanwhile: the read answers for twenty seconds only, as before", async () => {
    usersGenerationOf.mockResolvedValue("every-probe.0/probe.0" as never);
    await report(PROBE_ID);

    usersGenerationOf.mockResolvedValue(null as never);
    nowMs = STARTED_AT + 19 * 1000;
    await report(PROBE_ID);
    expect(readUsers).toHaveBeenCalledTimes(1);

    nowMs = STARTED_AT + 30 * 1000;
    await report(PROBE_ID);
    expect(readUsers).toHaveBeenCalledTimes(2);
  });
});

describe("two probes reporting at once", () => {
  test("each is read for and handed its own users, whatever probe a body names", async () => {
    const reports: Array<Promise<{ next: Mock }>> = [];

    for (let replica: number = 0; replica < 5; replica++) {
      reports.push(
        report(PROBE_ID, {
          probeId: OTHER_PROBE_ID.toString(),
          snmpTrapReceiver: REPORT as unknown as JSONObject,
        }),
      );
      reports.push(
        report(OTHER_PROBE_ID, {
          probeId: PROBE_ID.toString(),
          snmpTrapReceiver: REPORT as unknown as JSONObject,
        }),
      );
    }

    await Promise.all(reports);

    expect(probeIdsRead().sort()).toEqual(
      [PROBE_ID.toString(), OTHER_PROBE_ID.toString()].sort(),
    );
    expect(handed()).toHaveLength(10);

    for (const answer of handed()) {
      expect(answer.users).toEqual(usersOf(new ObjectID(answer.probeId)));
    }

    // And the kept reads: still each probe's own.
    await report(PROBE_ID);
    await report(OTHER_PROBE_ID);

    expect(readUsers).toHaveBeenCalledTimes(2);
    expect(handed()[10]!.users).toEqual(usersOf(PROBE_ID));
    expect(handed()[11]!.users).toEqual(usersOf(OTHER_PROBE_ID));
  });
});

describe("a read that fails", () => {
  test("fails every report waiting for it, keeps nothing, and the next report reads again", async () => {
    const read: Deferred<Array<SnmpTrapReceiverUser>> =
      deferred<Array<SnmpTrapReceiverUser>>();
    readUsers.mockImplementationOnce((() => {
      return read.promise;
    }) as never);

    const reports: Array<Promise<{ next: Mock }>> = [];

    for (let replica: number = 0; replica < 5; replica++) {
      reports.push(report(PROBE_ID));
    }

    await settle();

    const failure: Error = new Error("database unavailable");
    read.reject(failure);

    // Each fails, so its replica keeps the users it has.
    for (const { next } of await Promise.all(reports)) {
      expect(next).toHaveBeenCalledWith(failure);
    }

    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
    expect(recordReport).not.toHaveBeenCalled();

    // At once: nothing of the failure is kept.
    const { next } = await report(PROBE_ID);

    expect(next).not.toHaveBeenCalled();
    expect(readUsers).toHaveBeenCalledTimes(2);
    expect(handed()[0]!.users).toEqual(usersOf(PROBE_ID));
  });
});

describe("what a replica is handed", () => {
  test("no other request can change: it is frozen, and the next replica is handed it unchanged", async () => {
    const readOnce: Array<SnmpTrapReceiverUser> = usersOf(PROBE_ID);
    readUsers.mockResolvedValueOnce(readOnce as never);

    await report(PROBE_ID);
    await report(PROBE_ID);

    const first: Array<SnmpTrapReceiverUser> = handed()[0]!.users;

    expect((): void => {
      first[0]!.authKey = "a passphrase of the caller's choosing";
    }).toThrow(TypeError);
    expect((): void => {
      first[0]!.addresses.push("192.0.2.1");
    }).toThrow(TypeError);
    expect((): void => {
      first.push(usersOf(OTHER_PROBE_ID)[0]!);
    }).toThrow(TypeError);

    expect(handed()[1]!.users).toEqual(usersOf(PROBE_ID));
    expect(readUsers).toHaveBeenCalledTimes(1);

    // The read's own objects were never handed out, nor frozen.
    expect(Object.isFrozen(readOnce)).toBe(false);
  });

  test("and nothing logged on the way carries a passphrase", async () => {
    readUsers.mockRejectedValueOnce(new Error("database unavailable") as never);

    await report(PROBE_ID);
    await report(PROBE_ID);
    await report(OTHER_PROBE_ID);

    const logged: string = JSON.stringify(
      ["debug", "info", "warn", "error"].map((level: string): unknown => {
        return (logger as unknown as Record<string, Mock>)[level]!.mock.calls;
      }),
    );

    for (const probe of [PROBE_ID, OTHER_PROBE_ID]) {
      expect(logged).not.toContain(usersOf(probe)[0]!.authKey!);
      expect(logged).not.toContain(usersOf(probe)[0]!.privKey!);
    }
  });
});

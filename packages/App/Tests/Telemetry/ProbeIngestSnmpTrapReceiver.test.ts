import { mockRouter } from "Common/Tests/Server/API/Helpers";
import SnmpTrapReceiverReplicaReports from "Common/Server/Utils/Monitor/SnmpTrapReceiverReplicaReports";
import SnmpTrapReceiverReports from "Common/Server/Utils/Monitor/SnmpTrapReceiverReports";
import SnmpTrapReceiverUsers from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsers";
import SnmpTrapReceiverUsersGeneration from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import Probe from "Common/Models/DatabaseModels/Probe";
import Response from "Common/Server/Utils/Response";
import BadDataException from "Common/Types/Exception/BadDataException";
import ProbeConnectionRefusals from "Common/Types/Probe/ProbeConnectionRefusals";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import SnmpAuthProtocol from "Common/Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpSecurityLevel from "Common/Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import {
  SnmpTrapReceiverReport,
  SnmpTrapReceiverUser,
  SnmpTrapRefusalReason,
} from "Common/Types/Probe/SnmpTrapReceiver";
import ProbeAuthorization from "../../FeatureSet/Telemetry/Middleware/ProbeAuthorization";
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

jest.mock("Common/Server/Utils/Monitor/SnmpTrapReceiverReplicaReports", () => {
  return {
    __esModule: true,
    default: {
      combine: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/SnmpTrapReceiverUsers", () => {
  return {
    __esModule: true,
    default: {
      getSharedUsersForProbe: jest.fn(),
      getUsersForProbe: jest.fn(),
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
 * POST /probe/snmp-trap/receiver (#11005, #11173, #11174): a probe reports
 * its trap receiver every thirty seconds and is handed the SNMPv3 users of
 * its own devices and of the sites whose Default Probe it is. Only the
 * AUTHENTICATED probe counts - one named in the body never does - so a probe
 * hears no other probe's users and writes no other probe's report. The
 * users are read first: a global probe's refusals are split by project
 * against the user names each project handed it. They come from the read
 * every request for the probe in the process shares (getSharedUsersForProbe:
 * ProbeIngestSnmpTrapReceiverSharedUsers holds the route to it), never from
 * a read of the route's own.
 */

import { INVALID_REPORT_MESSAGE } from "../../FeatureSet/Telemetry/API/ProbeIngest/SnmpTrapReceiver";

const recordReport: Mock =
  SnmpTrapReceiverReports.recordUnlessUnchanged as unknown as Mock;
const combineReports: Mock =
  SnmpTrapReceiverReplicaReports.combine as unknown as Mock;
const getUsers: Mock =
  SnmpTrapReceiverUsers.getSharedUsersForProbe as unknown as Mock;
const readUsersAfresh: Mock =
  SnmpTrapReceiverUsers.getUsersForProbe as unknown as Mock;
const usersGenerationOf: Mock =
  SnmpTrapReceiverUsersGeneration.get as unknown as Mock;
const responseUtil: {
  sendErrorResponse: Mock;
  sendJsonObjectResponse: Mock;
} = Response as unknown as {
  sendErrorResponse: Mock;
  sendJsonObjectResponse: Mock;
};

const URI: string = "/probe/snmp-trap/receiver";
const PROBE_ID: ObjectID = new ObjectID("11050000-0000-4000-8000-00000000aaaa");
const OTHER_PROBE_ID: ObjectID = new ObjectID(
  "11050000-0000-4000-8000-00000000bbbb",
);

// The generation of the probe's users each report is read against (#12308).
const GENERATION: string = "every-probe-token.0/probe-token.3";

const REPORT: SnmpTrapReceiverReport = {
  isEnabled: true,
  port: 162,
  engineId: "8000B98380A1B2C3D4E5F60718293A4B",
  userCount: 1,
  refusals: [
    {
      sourceAddress: "10.20.0.5",
      reason: SnmpTrapRefusalReason.UnknownUser,
      userName: "san-monitor",
      count: 12,
      firstSeenAt: "2026-11-24T10:00:00.000Z",
      lastSeenAt: "2026-11-24T11:00:00.000Z",
    },
  ],
};

const USERS: Array<SnmpTrapReceiverUser> = [
  {
    userName: "san-monitor",
    securityLevel: SnmpSecurityLevel.AuthNoPriv,
    authProtocol: SnmpAuthProtocol.SHA,
    authKey: "auth-passphrase",
    addresses: ["10.20.0.5"],
  },
];

type RouteStep = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

function request(data: {
  probeId?: ObjectID | null | undefined;
  body?: unknown;
}): ExpressRequest {
  const req: JSONObject = {
    body: (data.body === undefined ? {} : data.body) as JSONObject,
  };

  if (data.probeId !== null) {
    req["probe"] = new Probe(data.probeId || PROBE_ID);
  }

  return req as unknown as ExpressRequest;
}

async function call(req: ExpressRequest): Promise<{ next: Mock }> {
  const next: Mock = jest.fn();
  const route: { middlewares: Array<RouteStep>; handlerFunction: RouteStep } =
    mockRouter.match("post", URI);

  await route.handlerFunction(
    req,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  return { next };
}

function sentBody(): JSONObject {
  expect(responseUtil.sendErrorResponse).not.toHaveBeenCalled();
  expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
  return responseUtil.sendJsonObjectResponse.mock.calls[0]![2] as JSONObject;
}

beforeEach(() => {
  recordReport.mockResolvedValue(true as never);
  getUsers.mockResolvedValue(USERS as never);
  usersGenerationOf.mockResolvedValue(GENERATION as never);
  // A probe with one replica: its report is the probe's.
  combineReports.mockImplementation((async (data: {
    report: SnmpTrapReceiverReport;
  }) => {
    return data.report;
  }) as never);
});

afterEach(() => {
  jest.clearAllMocks();
});

test("is held to the probe's own key", () => {
  const route: { middlewares: Array<RouteStep> } = mockRouter.match(
    "post",
    URI,
  );

  expect(route.middlewares).toContain(
    ProbeAuthorization.isAuthorizedServiceMiddleware,
  );
});

describe("a report", () => {
  test("is kept for the authenticated probe, which is handed its devices' and sites' users", async () => {
    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(recordReport).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      report: REPORT,
      users: USERS,
      usersGeneration: GENERATION,
    });
    expect(getUsers).toHaveBeenCalledWith(PROBE_ID);
    expect(sentBody()).toEqual({ users: USERS, isReportKept: true });
  });

  test("the users come from the shared read, never from a read of the route's own", async () => {
    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(getUsers).toHaveBeenCalledTimes(1);
    expect(readUsersAfresh).not.toHaveBeenCalled();
  });

  test("the users are read before the report is kept, which splits by them", async () => {
    const order: Array<string> = [];
    getUsers.mockImplementation((async () => {
      order.push("users");
      return USERS;
    }) as never);
    recordReport.mockImplementation((async () => {
      order.push("report");
      return true;
    }) as never);

    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(order).toEqual(["users", "report"]);
  });

  test("a probe ID in the body is never the probe: the authenticated one is", async () => {
    await call(
      request({
        body: { probeId: OTHER_PROBE_ID.toString(), snmpTrapReceiver: REPORT },
      }),
    );

    expect(recordReport.mock.calls[0]![0]).toMatchObject({ probeId: PROBE_ID });
    expect(getUsers).toHaveBeenCalledWith(PROBE_ID);
    expect(usersGenerationOf).toHaveBeenCalledWith(PROBE_ID);
    expect(usersGenerationOf).not.toHaveBeenCalledWith(OTHER_PROBE_ID);
  });

  /*
   * The report is recorded against the generation of the users read for it
   * (#12308): one that says what the last did, against the same users, is
   * written once. The generation is read BEFORE the users, so a change made
   * between the two can only make the report be written again.
   */
  test("is recorded against the generation of the probe's users, read before them", async () => {
    const order: Array<string> = [];
    usersGenerationOf.mockImplementation((async () => {
      order.push("generation");
      return GENERATION;
    }) as never);
    getUsers.mockImplementation((async () => {
      order.push("users");
      return USERS;
    }) as never);
    recordReport.mockImplementation((async () => {
      order.push("report");
      return true;
    }) as never);

    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(order).toEqual(["generation", "users", "report"]);
    expect(usersGenerationOf).toHaveBeenCalledTimes(1);
    expect(recordReport.mock.calls[0]![0]).toMatchObject({
      usersGeneration: GENERATION,
    });
  });

  test("with no generation to trust - Valkey unreachable - it is recorded as before, against none", async () => {
    usersGenerationOf.mockResolvedValue(null as never);

    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(recordReport).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      report: REPORT,
      users: USERS,
      usersGeneration: null,
    });
    expect(sentBody()).toEqual({ users: USERS, isReportKept: true });
  });

  test("a report that said what the last one did is answered with whether it was kept then", async () => {
    recordReport.mockResolvedValue(false as never);

    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(sentBody()).toEqual({ users: USERS, isReportKept: false });
  });

  test("is kept only as what it can be", async () => {
    await call(
      request({
        body: {
          snmpTrapReceiver: {
            ...REPORT,
            engineId: "not hex",
            injected: "<script>",
            refusals: [...REPORT.refusals, { reason: "made-up" }],
          },
        },
      }),
    );

    const kept: SnmpTrapReceiverReport = (
      recordReport.mock.calls[0]![0] as { report: SnmpTrapReceiverReport }
    ).report;

    expect(kept).toEqual({
      isEnabled: true,
      port: 162,
      userCount: 1,
      refusals: REPORT.refusals,
    });
  });

  test("a probe that keeps no report still gets its users", async () => {
    recordReport.mockResolvedValue(false as never);

    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(sentBody()).toEqual({ users: USERS, isReportKept: false });
  });

  test("the users handed over never carry anything beyond what the probe takes", async () => {
    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(sentBody()["users"]).toBe(USERS);
  });

  test("a receiver that is off is handed no users, and none are read", async () => {
    await call(
      request({
        body: { snmpTrapReceiver: { isEnabled: false, refusals: [] } },
      }),
    );

    expect(getUsers).not.toHaveBeenCalled();
    expect(recordReport).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      report: { isEnabled: false, refusals: [] },
      users: [],
      usersGeneration: GENERATION,
    });
    expect(sentBody()).toEqual({ users: [], isReportKept: true });
  });
});

describe("a probe's replicas", () => {
  const COMBINED: SnmpTrapReceiverReport = {
    ...REPORT,
    lastReceivedAt: "2026-11-24T11:59:00.000Z",
    refusals: [
      ...REPORT.refusals,
      {
        sourceAddress: "10.20.0.9",
        reason: SnmpTrapRefusalReason.WrongDigest,
        userName: "core-switch",
        count: 3,
        firstSeenAt: "2026-11-24T10:30:00.000Z",
        lastSeenAt: "2026-11-24T10:40:00.000Z",
      },
    ],
  };

  test("the report kept is this replica's with the probe's other replicas', under the authenticated probe", async () => {
    combineReports.mockResolvedValue(COMBINED as never);

    await call(
      request({
        body: {
          probeId: OTHER_PROBE_ID.toString(),
          probeInstanceId: "6f1c2a64-5d1e-4f0a-9a43-1f1d3c2b5e77",
          snmpTrapReceiver: REPORT,
        },
      }),
    );

    expect(combineReports).toHaveBeenCalledTimes(1);
    expect(combineReports).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      instanceId: "6f1c2a64-5d1e-4f0a-9a43-1f1d3c2b5e77",
      report: REPORT,
    });
    expect(recordReport).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      report: COMBINED,
      users: USERS,
      usersGeneration: GENERATION,
    });
    expect(sentBody()).toEqual({ users: USERS, isReportKept: true });
  });

  test("a probe that says no replica - one older than this - keeps its own report as the probe's", async () => {
    await call(request({ body: { snmpTrapReceiver: REPORT } }));

    expect(combineReports).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      instanceId: null,
      report: REPORT,
    });
    expect(recordReport.mock.calls[0]![0]).toMatchObject({ report: REPORT });
  });

  test("an ID that is not one is no ID", async () => {
    for (const probeInstanceId of [
      "replica a",
      "replica/a",
      "x".repeat(65),
      42,
      { id: "replica-a" },
      "",
    ]) {
      jest.clearAllMocks();

      await call(
        request({ body: { probeInstanceId, snmpTrapReceiver: REPORT } }),
      );

      expect(combineReports.mock.calls[0]![0]).toMatchObject({
        instanceId: null,
      });
    }
  });

  test("the reports are put together before the users are read, and kept after", async () => {
    const order: Array<string> = [];
    combineReports.mockImplementation((async (data: {
      report: SnmpTrapReceiverReport;
    }) => {
      order.push("combine");
      return data.report;
    }) as never);
    getUsers.mockImplementation((async () => {
      order.push("users");
      return USERS;
    }) as never);
    recordReport.mockImplementation((async () => {
      order.push("report");
      return true;
    }) as never);

    await call(
      request({
        body: { probeInstanceId: "replica-a", snmpTrapReceiver: REPORT },
      }),
    );

    expect(order).toEqual(["combine", "users", "report"]);
  });

  test("a replica whose own receiver is off is handed no users, though they are read to split the probe's refusals", async () => {
    combineReports.mockResolvedValue(COMBINED as never);

    await call(
      request({
        body: {
          probeInstanceId: "replica-off",
          snmpTrapReceiver: { isEnabled: false, refusals: [] },
        },
      }),
    );

    expect(combineReports.mock.calls[0]![0]).toMatchObject({
      instanceId: "replica-off",
      report: { isEnabled: false, refusals: [] },
    });
    expect(getUsers).toHaveBeenCalledWith(PROBE_ID);
    expect(recordReport).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      report: COMBINED,
      users: USERS,
      usersGeneration: GENERATION,
    });
    expect(sentBody()).toEqual({ users: [], isReportKept: true });
  });

  test("every receiver of the probe off: no users read, and the probe's report says off", async () => {
    await call(
      request({
        body: {
          probeInstanceId: "replica-off",
          snmpTrapReceiver: { isEnabled: false, refusals: [] },
        },
      }),
    );

    expect(getUsers).not.toHaveBeenCalled();
    expect(recordReport).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      report: { isEnabled: false, refusals: [] },
      users: [],
      usersGeneration: GENERATION,
    });
  });

  test("reports that cannot be put together fail the request, and nothing is kept", async () => {
    const failure: Error = new Error("could not put the reports together");
    combineReports.mockRejectedValue(failure as never);

    const { next } = await call(
      request({
        body: { probeInstanceId: "replica-a", snmpTrapReceiver: REPORT },
      }),
    );

    expect(next).toHaveBeenCalledWith(failure);
    expect(recordReport).not.toHaveBeenCalled();
    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
  });
});

describe("refused", () => {
  test("a body with no report", async () => {
    for (const body of [
      {},
      { snmpTrapReceiver: "on" },
      { snmpTrapReceiver: { port: 162 } },
    ]) {
      jest.clearAllMocks();

      await call(request({ body: body }));

      expect(responseUtil.sendErrorResponse).toHaveBeenCalledTimes(1);
      const error: unknown = responseUtil.sendErrorResponse.mock.calls[0]![2];
      expect(error).toBeInstanceOf(BadDataException);
      expect((error as Error).message).toBe(INVALID_REPORT_MESSAGE);
      expect(recordReport).not.toHaveBeenCalled();
      expect(getUsers).not.toHaveBeenCalled();
    }
  });

  test("a request with no probe", async () => {
    await call(request({ probeId: null, body: { snmpTrapReceiver: REPORT } }));

    expect(
      (responseUtil.sendErrorResponse.mock.calls[0]![2] as Error).message,
    ).toBe(ProbeConnectionRefusals.unknownProbe);
    expect(recordReport).not.toHaveBeenCalled();
  });

  test("users that cannot be read fail the request, so the probe keeps the ones it has", async () => {
    getUsers.mockRejectedValue(new Error("database unavailable") as never);

    const { next } = await call(
      request({ body: { snmpTrapReceiver: REPORT } }),
    );

    expect(next).toHaveBeenCalledWith(expect.any(Error));
    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
    // Nothing is split against users that were never read.
    expect(recordReport).not.toHaveBeenCalled();
  });

  test("a report that cannot be kept fails the request too", async () => {
    recordReport.mockRejectedValue(new Error("database unavailable") as never);

    const { next } = await call(
      request({ body: { snmpTrapReceiver: REPORT } }),
    );

    expect(next).toHaveBeenCalledWith(expect.any(Error));
    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
  });
});

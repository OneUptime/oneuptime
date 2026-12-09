import { mockRouter } from "Common/Tests/Server/API/Helpers";
import ProbeService from "Common/Server/Services/ProbeService";
import Response from "Common/Server/Utils/Response";
import ObjectID from "Common/Types/ObjectID";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * Regression tests for POST /alive.
 *
 * The /alive heartbeat is what keeps a probe from being flagged
 * Disconnected, so its latency budget is the whole point: the handler used
 * to run a second, AWAITED ProbeService.updateLastAlive on top of the one
 * the auth middleware already schedules. That await chained the heartbeat's
 * response time to Postgres write latency — a briefly-starved pool made
 * /alive hang past the probe client's timeout and healthy probes were
 * marked Disconnected. The middleware now owns the stamp
 * (fire-and-forget); the handler must AWAIT no database work at all. The
 * one write it schedules - the probe's interface addresses (#10429) - is
 * fire-and-forget too, and pinned below.
 */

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
    },
    // The route module imports this named export for log attribution.
    getLogAttributesFromRequest: jest.fn(() => {
      return {};
    }),
  };
});

jest.mock("Common/Server/Services/ProbeService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      updateLastAlive: jest.fn(),
      recordInterfaceAddresses: jest.fn(),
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
 * The queue module pulls in BullMQ at import time; the /alive handler must
 * never touch it.
 */
jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addProbeIngestJob: jest.fn(),
        addSnmpTrapIngestJob: jest.fn(),
        getQueueStats: jest.fn(),
        getQueueSize: jest.fn(),
        getFailedJobs: jest.fn(),
      },
    };
  },
);

jest.mock("Common/Server/Middleware/ClusterKeyAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/MailService", () => {
  return {
    __esModule: true,
    default: {
      sendMail: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      getOwners: jest.fn(),
      getActiveProjectStatusQuery: jest.fn(() => {
        return {};
      }),
    },
  };
});

jest.mock("Common/Server/Services/MonitorProbeService", () => {
  return {
    __esModule: true,
    default: {
      countBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      getEnabledMonitorQuery: jest.fn(() => {
        return {};
      }),
    },
  };
});

/*
 * Importing the router module registers its routes on the mocked router so
 * each handler can be invoked directly. The probe-auth middleware is mocked
 * out; on the real server it runs before the handler and owns the lastAlive
 * stamp.
 */
import "../../FeatureSet/Telemetry/API/ProbeIngest/Probe";
import ProbeAuthorization from "../../FeatureSet/Telemetry/Middleware/ProbeAuthorization";
import ProbePendingWorkHints from "Common/Server/Utils/Probe/ProbePendingWorkHints";
import ProbeReplicaDiagnosticsStore from "Common/Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import {
  PROBE_PENDING_WORK_FIELD,
  PROBE_PENDING_WORK_DUE_IN_FIELD,
  PROBE_PENDING_WORK_REFRESH_FIELD,
  PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
  PROBE_PENDING_WORK_REFRESH_ROUTE,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";
import { PROBE_REPLICA_DIAGNOSTICS_FIELD } from "Common/Types/Probe/ProbeReplicaDiagnostics";
import ProbeRecentProblemsStore from "Common/Server/Utils/Probe/ProbeRecentProblemsStore";
import { PROBE_RECENT_PROBLEMS_FIELD } from "Common/Types/Probe/ProbeRecentProblems";
import ProbeRaisedLogLevel from "../../FeatureSet/Telemetry/Utils/ProbeRaisedLogLevel";
import ProbeCheckInLogLines from "../../FeatureSet/Telemetry/Utils/ProbeCheckInLogLines";
import { CHECK_IN_LOG_LINES_FIELD } from "Common/Types/Fleet/FleetLog";
import ProbeSelfMonitoring from "../../FeatureSet/Telemetry/Utils/ProbeSelfMonitoring";
import { RAISED_LOG_LEVEL_ANSWER_FIELD } from "Common/Types/AdminDashboard/RaisedLogLevel";
import { JSONObject } from "Common/Types/JSON";
import { toSelfMonitoringProbeAnswer } from "Common/Types/SelfMonitoring/SelfMonitoring";

const probeService: {
  findOneBy: jest.Mock;
  updateLastAlive: jest.Mock;
  recordInterfaceAddresses: jest.Mock;
} = ProbeService as unknown as {
  findOneBy: jest.Mock;
  updateLastAlive: jest.Mock;
  recordInterfaceAddresses: jest.Mock;
};

const responseUtil: {
  sendEmptySuccessResponse: jest.Mock;
  sendErrorResponse: jest.Mock;
  sendJsonObjectResponse: jest.Mock;
} = Response as unknown as {
  sendEmptySuccessResponse: jest.Mock;
  sendErrorResponse: jest.Mock;
  sendJsonObjectResponse: jest.Mock;
};

const mockResponse: ExpressResponse = {} as ExpressResponse;

type CallAliveEndpointFunction = (
  req: ExpressRequest,
) => Promise<{ next: NextFunction }>;

const callAliveEndpoint: CallAliveEndpointFunction = async (
  req: ExpressRequest,
): Promise<{ next: NextFunction }> => {
  const next: NextFunction = jest.fn() as unknown as NextFunction;
  await mockRouter
    .match("post", "/alive")
    .handlerFunction(req, mockResponse, next);
  return { next };
};

describe("POST /alive", () => {
  const probeId: ObjectID = ObjectID.generate();

  function makeRequest(): ExpressRequest {
    // The wire shape the probe sends; the handler must not need any of it.
    return {
      body: {
        probeId: probeId.toString(),
        probeKey: "test-probe-key",
      },
    } as unknown as ExpressRequest;
  }

  beforeEach(() => {
    jest.clearAllMocks();
  });

  /*
   * THE regression pin: the handler responds immediately and does ZERO
   * database work. A re-introduced (awaited) updateLastAlive here would
   * re-couple heartbeat latency to Postgres write latency — the exact
   * coupling that let a slow database mark healthy probes Disconnected
   * while they were successfully running their checks.
   */
  test("responds with empty success and never calls updateLastAlive itself", async () => {
    const { next } = await callAliveEndpoint(makeRequest());

    expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
    expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledWith(
      expect.anything(),
      mockResponse,
    );

    // The auth middleware owns the lastAlive stamp; the handler owns nothing.
    expect(probeService.updateLastAlive).not.toHaveBeenCalled();
    expect(probeService.findOneBy).not.toHaveBeenCalled();

    expect(next).not.toHaveBeenCalled();
    expect(responseUtil.sendErrorResponse).not.toHaveBeenCalled();
  });

  /*
   * The stamp only rides along because the auth middleware runs on this
   * route: /alive registered WITHOUT it would authenticate nobody and stamp
   * nothing, silently letting every probe go stale.
   */
  test("is registered with the probe-auth middleware", () => {
    expect(mockRouter.match("post", "/alive").middleware).toBe(
      ProbeAuthorization.isAuthorizedServiceMiddleware,
    );
  });

  test("does not call next with an error on the happy path", async () => {
    const { next } = await callAliveEndpoint(makeRequest());

    expect(next).not.toHaveBeenCalled();
  });
});

/*
 * A heartbeat lists the addresses on the probe's own network interfaces
 * (#10429), and OneUptime keeps them on the probe so Security Events knows
 * the probe's polls and checks in the project's flows. Kept as the liveness
 * stamp is: scheduled, never awaited, so a slow database never holds the
 * heartbeat.
 */
describe("POST /alive keeps the probe's interface addresses", () => {
  const probeId: ObjectID = ObjectID.generate();

  function makeRequest(body: Record<string, unknown>): ExpressRequest {
    return {
      body: {
        probeId: probeId.toString(),
        probeKey: "test-probe-key",
        ...body,
      },
      // Set by the probe-auth middleware: whose request it is.
      probe: { id: probeId },
    } as unknown as ExpressRequest;
  }

  beforeEach(() => {
    jest.clearAllMocks();
    probeService.recordInterfaceAddresses.mockImplementation(() => {
      return Promise.resolve(true);
    });
  });

  test("keeps what the heartbeat lists, read as OneUptime keeps it, for the probe that sent it", async () => {
    await callAliveEndpoint(
      makeRequest({
        probeInterfaceAddresses: [
          "10.0.0.5/24",
          "fe80::1/64",
          "127.0.0.1",
          "2001:db8::5",
        ],
      }),
    );

    expect(probeService.recordInterfaceAddresses).toHaveBeenCalledTimes(1);
    expect(probeService.recordInterfaceAddresses).toHaveBeenCalledWith({
      probeId,
      addresses: ["10.0.0.5", "2001:db8::5"],
    });
    expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
  });

  test("answers without waiting for the write", async () => {
    probeService.recordInterfaceAddresses.mockImplementation(() => {
      return new Promise<never>(() => {
        // A database that never answers.
      });
    });

    const { next } = await callAliveEndpoint(
      makeRequest({ probeInterfaceAddresses: ["10.0.0.5"] }),
    );

    expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
    expect(next).not.toHaveBeenCalled();
  });

  test("a write that fails is logged, and the heartbeat still succeeds", async () => {
    probeService.recordInterfaceAddresses.mockImplementation(() => {
      return Promise.reject(new Error("pool exhausted"));
    });

    const { next } = await callAliveEndpoint(
      makeRequest({ probeInterfaceAddresses: ["10.0.0.5"] }),
    );

    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });

    expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
    expect(next).not.toHaveBeenCalled();
  });

  test("an empty list is kept: the probe has no address worth keeping", async () => {
    await callAliveEndpoint(makeRequest({ probeInterfaceAddresses: [] }));

    expect(probeService.recordInterfaceAddresses).toHaveBeenCalledWith({
      probeId,
      addresses: [],
    });
  });

  test("a heartbeat that lists nothing - an older probe's - leaves what is kept", async () => {
    await callAliveEndpoint(makeRequest({}));
    await callAliveEndpoint(
      makeRequest({ probeInterfaceAddresses: "10.0.0.5" }),
    );

    expect(probeService.recordInterfaceAddresses).not.toHaveBeenCalled();
    expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(2);
  });

  test("a request the middleware did not make a probe's keeps nothing", async () => {
    await callAliveEndpoint({
      body: { probeInterfaceAddresses: ["10.0.0.5"] },
    } as unknown as ExpressRequest);

    expect(probeService.recordInterfaceAddresses).not.toHaveBeenCalled();
  });

  test("returns optional pendingWork hints when cached in Redis, with zero Postgres work (#11745)", async () => {
    const hintsSpy: SpyInstance<
      typeof ProbePendingWorkHints.getPendingWorkForProbe
    > = jest
      .spyOn(ProbePendingWorkHints, "getPendingWorkForProbe")
      .mockResolvedValue({
        flags: {
          [ProbePendingWorkFeature.VMware]: false,
          [ProbePendingWorkFeature.MonitorTests]: true,
        },
        dueAtMs: {},
      });

    try {
      const { next } = await callAliveEndpoint(makeRequest({}));

      expect(hintsSpy).toHaveBeenCalledWith(probeId);
      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
        expect.anything(),
        mockResponse,
        {
          [PROBE_PENDING_WORK_FIELD]: {
            [ProbePendingWorkFeature.VMware]: false,
            [ProbePendingWorkFeature.MonitorTests]: true,
          },
          // How often to ask for them between heartbeats (#12300).
          [PROBE_PENDING_WORK_REFRESH_FIELD]:
            PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
        },
      );
      expect(probeService.updateLastAlive).not.toHaveBeenCalled();
      expect(probeService.findOneBy).not.toHaveBeenCalled();
      expect(next).not.toHaveBeenCalled();
    } finally {
      hintsSpy.mockRestore();
    }
  });

  test("says how long until each idle feature's next work comes due (#12300)", async () => {
    const nowMs: number = Date.now();
    const hintsSpy: SpyInstance<
      typeof ProbePendingWorkHints.getPendingWorkForProbe
    > = jest
      .spyOn(ProbePendingWorkHints, "getPendingWorkForProbe")
      .mockResolvedValue({
        flags: {
          [ProbePendingWorkFeature.VMware]: false,
          [ProbePendingWorkFeature.NetworkDevices]: false,
          [ProbePendingWorkFeature.XcpNg]: true,
        },
        dueAtMs: {
          // Passed already: due now.
          [ProbePendingWorkFeature.NetworkDevices]: nowMs - 5_000,
          [ProbePendingWorkFeature.VMware]: nowMs + 3_600_000,
        },
      });

    try {
      await callAliveEndpoint(makeRequest({}));

      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
      const body: Record<string, Record<string, number | boolean>> = (
        responseUtil.sendJsonObjectResponse as unknown as jest.Mock
      ).mock.calls[0]![2] as Record<string, Record<string, number | boolean>>;

      expect(body[PROBE_PENDING_WORK_FIELD]).toEqual({
        [ProbePendingWorkFeature.VMware]: false,
        [ProbePendingWorkFeature.NetworkDevices]: false,
        [ProbePendingWorkFeature.XcpNg]: true,
      });

      const dueIn: Record<string, number | boolean> =
        body[PROBE_PENDING_WORK_DUE_IN_FIELD]!;
      expect(Object.keys(dueIn).sort()).toEqual(
        [
          ProbePendingWorkFeature.NetworkDevices,
          ProbePendingWorkFeature.VMware,
        ].sort(),
      );
      expect(dueIn[ProbePendingWorkFeature.NetworkDevices]).toBe(0);
      expect(dueIn[ProbePendingWorkFeature.VMware]).toBeGreaterThan(
        3_600_000 - 5_000,
      );
      expect(dueIn[ProbePendingWorkFeature.VMware]).toBeLessThanOrEqual(
        3_600_000,
      );
    } finally {
      hintsSpy.mockRestore();
    }
  });
});

describe("POST /alive records per-replica probe diagnostics (#12026)", () => {
  const probeId: ObjectID = ObjectID.generate();

  function makeRequest(body: Record<string, unknown>): ExpressRequest {
    return {
      body: {
        probeId: probeId.toString(),
        probeKey: "test-probe-key",
        ...body,
      },
      probe: { id: probeId },
    } as unknown as ExpressRequest;
  }

  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("validates and persists bounded replica diagnostics fire-and-forget without delaying /alive", async () => {
    const storeSpy: SpyInstance<
      typeof ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics
    > = jest
      .spyOn(ProbeReplicaDiagnosticsStore, "recordReplicaDiagnostics")
      .mockImplementation(() => {
        // Never settles — /alive must not await Valkey persistence.
        return new Promise<boolean>(() => {});
      });

    try {
      const { next } = await callAliveEndpoint(
        makeRequest({
          [PROBE_REPLICA_DIAGNOSTICS_FIELD]: {
            instanceId: "pod-abc-123",
            hostname: "global-probe-0",
            reportedVersion: "18.2.1",
            reportedAt: "2026-12-02T12:00:00.000Z",
            uptimeSeconds: 500,
            monitoringWorkers: 25,
            monitorFetchLimit: 4,
            icmpCapable: false,
            icmpError: "Operation not permitted",
            icmpFallbackActive: true,
            playwrightReady: true,
            playwrightError: null,
            devShmFreeBytes: 64 * 1024 * 1024,
          },
        }),
      );

      expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
      expect(next).not.toHaveBeenCalled();
      expect(storeSpy).toHaveBeenCalledTimes(1);
      expect(storeSpy).toHaveBeenCalledWith({
        probeId,
        diagnostics: expect.objectContaining({
          instanceId: "pod-abc-123",
          hostname: "global-probe-0",
          invertedBatching: true,
          icmpCapable: false,
          icmpFallbackActive: true,
          devShmFreeBytes: 64 * 1024 * 1024,
        }),
      });
    } finally {
      storeSpy.mockRestore();
    }
  });

  test("ignores malformed diagnostics and never fails /alive when store rejects", async () => {
    const storeSpy: SpyInstance<
      typeof ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics
    > = jest
      .spyOn(ProbeReplicaDiagnosticsStore, "recordReplicaDiagnostics")
      .mockRejectedValue(new Error("Valkey unavailable"));

    try {
      // Malformed diagnostics (no instanceId) -> store not even called.
      await callAliveEndpoint(
        makeRequest({
          [PROBE_REPLICA_DIAGNOSTICS_FIELD]: { hostname: "no-instance-id" },
        }),
      );
      expect(storeSpy).not.toHaveBeenCalled();

      // Valid diagnostics with rejecting store -> /alive still succeeds.
      const { next } = await callAliveEndpoint(
        makeRequest({
          [PROBE_REPLICA_DIAGNOSTICS_FIELD]: {
            instanceId: "pod-reject",
            hostname: "probe-reject",
          },
        }),
      );
      await new Promise<void>((resolve: () => void) => {
        setImmediate(resolve);
      });

      expect(storeSpy).toHaveBeenCalledTimes(1);
      expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(2);
      expect(next).not.toHaveBeenCalled();
    } finally {
      storeSpy.mockRestore();
    }
  });
});

describe("POST /alive keeps what went wrong on the probe (#12964)", () => {
  const probeId: ObjectID = ObjectID.generate();

  const report: JSONObject = {
    instanceId: "office-probe-0",
    hostname: "office-probe-0",
    startupSettings: null,
    lines: [],
    disconnections: [
      {
        from: "2026-12-04T10:02:00.000Z",
        to: "2026-12-04T10:12:00.000Z",
        failedRequestCount: 20,
        stalledAt: "TcpConnect",
        error: "timeout of 45000ms exceeded",
        selfTest: null,
      },
    ],
  };

  function makeRequest(body: Record<string, unknown>): ExpressRequest {
    return {
      body: {
        probeId: probeId.toString(),
        probeKey: "test-probe-key",
        ...body,
      },
      probe: { id: probeId },
    } as unknown as ExpressRequest;
  }

  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("hands what the check-in carried to the store for the probe that sent it, without waiting for Valkey", async () => {
    const storeSpy: SpyInstance<typeof ProbeRecentProblemsStore.record> = jest
      .spyOn(ProbeRecentProblemsStore, "record")
      .mockImplementation(() => {
        // Never settles: /alive must not wait for Valkey.
        return new Promise<boolean>(() => {});
      });

    try {
      const { next } = await callAliveEndpoint(
        makeRequest({ [PROBE_RECENT_PROBLEMS_FIELD]: report }),
      );

      expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
      expect(next).not.toHaveBeenCalled();
      expect(storeSpy).toHaveBeenCalledTimes(1);
      expect(storeSpy).toHaveBeenCalledWith({ probeId, report });
    } finally {
      storeSpy.mockRestore();
    }
  });

  test("a check-in that carries none, an older probe's or one started with PROBE_SEND_RECENT_LOGS=false, keeps nothing", async () => {
    const storeSpy: SpyInstance<typeof ProbeRecentProblemsStore.record> = jest
      .spyOn(ProbeRecentProblemsStore, "record")
      .mockResolvedValue(true);

    try {
      await callAliveEndpoint(makeRequest({}));

      expect(storeSpy).not.toHaveBeenCalled();
      expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
    } finally {
      storeSpy.mockRestore();
    }
  });

  test("a store that fails is logged, and the check-in still succeeds", async () => {
    const storeSpy: SpyInstance<typeof ProbeRecentProblemsStore.record> = jest
      .spyOn(ProbeRecentProblemsStore, "record")
      .mockRejectedValue(new Error("Valkey unavailable"));

    try {
      const { next } = await callAliveEndpoint(
        makeRequest({ [PROBE_RECENT_PROBLEMS_FIELD]: report }),
      );
      await new Promise<void>((resolve: () => void) => {
        setImmediate(resolve);
      });

      expect(storeSpy).toHaveBeenCalledTimes(1);
      expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
      expect(next).not.toHaveBeenCalled();
    } finally {
      storeSpy.mockRestore();
    }
  });
});

/*
 * A global probe's warnings and errors since its last check-in (#12827):
 * handed on with the probe that sent them, which keeps them only for a
 * global probe (ProbeCheckInLogLines) - scheduled, never awaited.
 */
describe("POST /alive hands on the log lines a probe sent (#12827)", () => {
  const probeId: ObjectID = ObjectID.generate();

  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("with the probe that sent them, and answers without waiting", async () => {
    const keep: SpyInstance<typeof ProbeCheckInLogLines.keep> = jest
      .spyOn(ProbeCheckInLogLines, "keep")
      .mockImplementation((): void => {
        return undefined;
      });
    const body: JSONObject = {
      probeId: probeId.toString(),
      probeKey: "test-probe-key",
      [CHECK_IN_LOG_LINES_FIELD]: {
        hostname: "oneuptime-probe-1-6c9d",
        lines: [],
      },
    };

    try {
      const { next } = await callAliveEndpoint({
        body,
        probe: { id: probeId },
      } as unknown as ExpressRequest);

      expect(keep).toHaveBeenCalledTimes(1);
      expect(keep.mock.calls[0]![0]!.toString()).toBe(probeId.toString());
      expect(keep.mock.calls[0]![1]).toBe(body);
      expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
      expect(next).not.toHaveBeenCalled();
    } finally {
      keep.mockRestore();
    }
  });
});

/*
 * The pending-work hints between heartbeats (#12300): POST /alive comes once
 * a minute, so a probe that /alive told how often asks this route for its
 * hints that often - one request for every feature - and work created from
 * the dashboard reaches it in seconds.
 */
describe("POST /probe/pending-work", () => {
  const probeId: ObjectID = ObjectID.generate();

  function makeRequest(): ExpressRequest {
    return {
      body: {
        probeId: probeId.toString(),
        probeKey: "test-probe-key",
      },
      probe: { id: probeId },
    } as unknown as ExpressRequest;
  }

  async function callPendingWorkEndpoint(
    req: ExpressRequest,
  ): Promise<{ next: NextFunction }> {
    const next: NextFunction = jest.fn() as unknown as NextFunction;
    await mockRouter
      .match("post", PROBE_PENDING_WORK_REFRESH_ROUTE)
      .handlerFunction(req, mockResponse, next);
    return { next };
  }

  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("is the route the probe asks, behind the probe-auth middleware", () => {
    expect(PROBE_PENDING_WORK_REFRESH_ROUTE).toBe("/probe/pending-work");
    expect(
      mockRouter.match("post", PROBE_PENDING_WORK_REFRESH_ROUTE).middleware,
    ).toBe(ProbeAuthorization.isAuthorizedServiceMiddleware);
  });

  test("answers what /alive answers of the hints, read fresh from Redis, with no Postgres work", async () => {
    const nowMs: number = Date.now();
    const hintsSpy: SpyInstance<
      typeof ProbePendingWorkHints.getPendingWorkForProbe
    > = jest
      .spyOn(ProbePendingWorkHints, "getPendingWorkForProbe")
      .mockResolvedValue({
        flags: {
          [ProbePendingWorkFeature.MonitorTests]: true,
          [ProbePendingWorkFeature.VMware]: false,
        },
        dueAtMs: { [ProbePendingWorkFeature.VMware]: nowMs + 60_000 },
      });

    try {
      const { next } = await callPendingWorkEndpoint(makeRequest());

      // Fresh: past this pod's few-second copy, to see a mark made on any pod.
      expect(hintsSpy).toHaveBeenCalledTimes(1);
      expect(String(hintsSpy.mock.calls[0]![0])).toBe(probeId.toString());
      expect(hintsSpy.mock.calls[0]![1]).toEqual({ fresh: true });

      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
      const body: Record<string, unknown> = (
        responseUtil.sendJsonObjectResponse as unknown as jest.Mock
      ).mock.calls[0]![2] as Record<string, unknown>;

      expect(body[PROBE_PENDING_WORK_FIELD]).toEqual({
        [ProbePendingWorkFeature.MonitorTests]: true,
        [ProbePendingWorkFeature.VMware]: false,
      });
      const dueIn: Record<string, number> = body[
        PROBE_PENDING_WORK_DUE_IN_FIELD
      ] as Record<string, number>;
      expect(dueIn[ProbePendingWorkFeature.VMware]).toBeGreaterThan(55_000);
      expect(dueIn[ProbePendingWorkFeature.VMware]).toBeLessThanOrEqual(60_000);
      expect(body[PROBE_PENDING_WORK_REFRESH_FIELD]).toBe(
        PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
      );

      expect(probeService.updateLastAlive).not.toHaveBeenCalled();
      expect(probeService.findOneBy).not.toHaveBeenCalled();
      expect(probeService.recordInterfaceAddresses).not.toHaveBeenCalled();
      expect(next).not.toHaveBeenCalled();
    } finally {
      hintsSpy.mockRestore();
    }
  });

  test("nothing recorded, or Redis unreachable: an empty answer, and the probe polls every feature", async () => {
    const hintsSpy: SpyInstance<
      typeof ProbePendingWorkHints.getPendingWorkForProbe
    > = jest
      .spyOn(ProbePendingWorkHints, "getPendingWorkForProbe")
      .mockResolvedValue(null);

    try {
      const { next } = await callPendingWorkEndpoint(makeRequest());

      expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
      expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
      expect(next).not.toHaveBeenCalled();
    } finally {
      hintsSpy.mockRestore();
    }
  });

  test("a read that throws goes to the error handler", async () => {
    const failure: Error = new Error("unexpected");
    const hintsSpy: SpyInstance<
      typeof ProbePendingWorkHints.getPendingWorkForProbe
    > = jest
      .spyOn(ProbePendingWorkHints, "getPendingWorkForProbe")
      .mockRejectedValue(failure);

    try {
      const { next } = await callPendingWorkEndpoint(makeRequest());

      expect(next).toHaveBeenCalledWith(failure);
    } finally {
      hintsSpy.mockRestore();
    }
  });
});

/*
 * While a master admin has raised the global probes' log level (#12835),
 * /alive tells a global probe so (ProbeRaisedLogLevel): beside the
 * pending-work hints, or alone. With nothing raised the answer is as it
 * was, so an older probe reads it as before.
 */
describe("POST /alive tells a global probe its raised log level", () => {
  const probeId: ObjectID = ObjectID.generate();
  const raised: JSONObject = {
    [RAISED_LOG_LEVEL_ANSWER_FIELD]: {
      service: "probe",
      level: "DEBUG",
      raisedAt: "2026-12-04T10:00:00.000Z",
      until: "2026-12-04T10:15:00.000Z",
      raisedByUserId: null,
    },
  };

  function makeRequest(): ExpressRequest {
    return {
      body: { probeId: probeId.toString(), probeKey: "test-probe-key" },
      probe: { id: probeId },
    } as unknown as ExpressRequest;
  }

  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("alone, when there are no pending-work hints", async () => {
    const raiseSpy: SpyInstance<typeof ProbeRaisedLogLevel.answerFor> = jest
      .spyOn(ProbeRaisedLogLevel, "answerFor")
      .mockResolvedValue(raised);

    try {
      const { next } = await callAliveEndpoint(makeRequest());

      expect(raiseSpy).toHaveBeenCalledWith(probeId);
      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
        expect.anything(),
        mockResponse,
        raised,
      );
      expect(responseUtil.sendEmptySuccessResponse).not.toHaveBeenCalled();
      expect(next).not.toHaveBeenCalled();
    } finally {
      raiseSpy.mockRestore();
    }
  });

  test("beside the pending-work hints", async () => {
    const raiseSpy: SpyInstance<typeof ProbeRaisedLogLevel.answerFor> = jest
      .spyOn(ProbeRaisedLogLevel, "answerFor")
      .mockResolvedValue(raised);
    const hintsSpy: SpyInstance<
      typeof ProbePendingWorkHints.getPendingWorkForProbe
    > = jest
      .spyOn(ProbePendingWorkHints, "getPendingWorkForProbe")
      .mockResolvedValue({
        flags: { [ProbePendingWorkFeature.MonitorTests]: true },
        dueAtMs: {},
      });

    try {
      await callAliveEndpoint(makeRequest());

      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
        expect.anything(),
        mockResponse,
        {
          [PROBE_PENDING_WORK_FIELD]: {
            [ProbePendingWorkFeature.MonitorTests]: true,
          },
          [PROBE_PENDING_WORK_REFRESH_FIELD]:
            PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
          ...raised,
        },
      );
    } finally {
      raiseSpy.mockRestore();
      hintsSpy.mockRestore();
    }
  });
});

/*
 * While a master admin has Monitor This OneUptime on (#12833), /alive tells
 * a global probe the key to send its own telemetry with
 * (ProbeSelfMonitoring): alone, beside a raised log level, or beside the
 * pending-work hints. While it is off the answer is as it was, so an older
 * probe reads it as before.
 */
describe("POST /alive tells a global probe the key to send its own telemetry with", () => {
  const probeId: ObjectID = ObjectID.generate();
  const told: JSONObject = toSelfMonitoringProbeAnswer("the-key");
  const raised: JSONObject = {
    [RAISED_LOG_LEVEL_ANSWER_FIELD]: {
      service: "probe",
      level: "DEBUG",
      raisedAt: "2026-12-04T10:00:00.000Z",
      until: "2026-12-04T10:15:00.000Z",
      raisedByUserId: null,
    },
  };

  function makeRequest(): ExpressRequest {
    return {
      body: { probeId: probeId.toString(), probeKey: "test-probe-key" },
      probe: { id: probeId },
    } as unknown as ExpressRequest;
  }

  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("alone, when nothing else is told", async () => {
    const selfSpy: SpyInstance<typeof ProbeSelfMonitoring.answerFor> = jest
      .spyOn(ProbeSelfMonitoring, "answerFor")
      .mockResolvedValue(told);
    const raiseSpy: SpyInstance<typeof ProbeRaisedLogLevel.answerFor> = jest
      .spyOn(ProbeRaisedLogLevel, "answerFor")
      .mockResolvedValue({});

    try {
      const { next } = await callAliveEndpoint(makeRequest());

      expect(selfSpy).toHaveBeenCalledWith(probeId);
      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
        expect.anything(),
        mockResponse,
        told,
      );
      expect(responseUtil.sendEmptySuccessResponse).not.toHaveBeenCalled();
      expect(next).not.toHaveBeenCalled();
    } finally {
      selfSpy.mockRestore();
      raiseSpy.mockRestore();
    }
  });

  test("beside a raised log level", async () => {
    const selfSpy: SpyInstance<typeof ProbeSelfMonitoring.answerFor> = jest
      .spyOn(ProbeSelfMonitoring, "answerFor")
      .mockResolvedValue(told);
    const raiseSpy: SpyInstance<typeof ProbeRaisedLogLevel.answerFor> = jest
      .spyOn(ProbeRaisedLogLevel, "answerFor")
      .mockResolvedValue(raised);

    try {
      await callAliveEndpoint(makeRequest());

      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
        expect.anything(),
        mockResponse,
        { ...raised, ...told },
      );
    } finally {
      selfSpy.mockRestore();
      raiseSpy.mockRestore();
    }
  });

  test("beside the pending-work hints", async () => {
    const selfSpy: SpyInstance<typeof ProbeSelfMonitoring.answerFor> = jest
      .spyOn(ProbeSelfMonitoring, "answerFor")
      .mockResolvedValue(told);
    const raiseSpy: SpyInstance<typeof ProbeRaisedLogLevel.answerFor> = jest
      .spyOn(ProbeRaisedLogLevel, "answerFor")
      .mockResolvedValue({});
    const hintsSpy: SpyInstance<
      typeof ProbePendingWorkHints.getPendingWorkForProbe
    > = jest
      .spyOn(ProbePendingWorkHints, "getPendingWorkForProbe")
      .mockResolvedValue({
        flags: { [ProbePendingWorkFeature.MonitorTests]: true },
        dueAtMs: {},
      });

    try {
      await callAliveEndpoint(makeRequest());

      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
        expect.anything(),
        mockResponse,
        {
          [PROBE_PENDING_WORK_FIELD]: {
            [ProbePendingWorkFeature.MonitorTests]: true,
          },
          [PROBE_PENDING_WORK_REFRESH_FIELD]:
            PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
          ...told,
        },
      );
    } finally {
      selfSpy.mockRestore();
      raiseSpy.mockRestore();
      hintsSpy.mockRestore();
    }
  });

  test("while it is off, an empty answer, as before", async () => {
    const selfSpy: SpyInstance<typeof ProbeSelfMonitoring.answerFor> = jest
      .spyOn(ProbeSelfMonitoring, "answerFor")
      .mockResolvedValue({});
    const raiseSpy: SpyInstance<typeof ProbeRaisedLogLevel.answerFor> = jest
      .spyOn(ProbeRaisedLogLevel, "answerFor")
      .mockResolvedValue({});

    try {
      await callAliveEndpoint(makeRequest());

      expect(responseUtil.sendEmptySuccessResponse).toHaveBeenCalled();
      expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
    } finally {
      selfSpy.mockRestore();
      raiseSpy.mockRestore();
    }
  });
});

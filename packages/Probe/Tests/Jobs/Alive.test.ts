// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import { toSelfMonitoringProbeAnswer } from "Common/Types/SelfMonitoring/SelfMonitoring";
import type { SpyInstance } from "jest-mock";
import Register from "../../Services/Register";
import ProbeClockCheck from "../../Utils/ProbeClockCheck";
import * as NetworkInterfaces from "../../Utils/PacketCapture/NetworkInterfaces";
import ProbeCapabilityCheck from "../../Utils/ProbeCapabilityCheck";
import * as ProbeReplicaDiagnosticsCollector from "../../Utils/ProbeReplicaDiagnosticsCollector";
import {
  PROBE_REPLICA_DIAGNOSTICS_FIELD,
  ProbeReplicaDiagnostics,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";
import {
  checkAliveAndReport,
  readDiagnosticsForCheckIn,
  readInterfaceAddressesForCheckIn,
  resetAliveCheckInProgress,
} from "../../Jobs/Alive";

/*
 * The alive heartbeat is what keeps a probe out of the Disconnected state:
 * the server stamps lastAlive on every POST /probe-ingest/alive, and a
 * worker flips any probe silent for 3 minutes to Disconnected. In the field
 * an unresponsive server hung this request forever (axios default timeout is
 * 0 = infinite) while node-cron stacked a brand-new hung request every
 * minute — the probe looked Disconnected on the dashboard while it was
 * perfectly healthy. These tests pin the two fixes: an explicit request
 * deadline, and a one-heartbeat-at-a-time overlap guard.
 */

// eslint-disable-next-line @typescript-eslint/typedef
let postSpy = jest.spyOn(API, "post");

function makeSuccessResponse(): unknown {
  return {
    isSuccess: (): boolean => {
      return true;
    },
  };
}

beforeEach(() => {
  // A wedged in-flight heartbeat from a previous test must never leak in.
  resetAliveCheckInProgress();
  postSpy = jest
    .spyOn(API, "post")
    .mockResolvedValue(makeSuccessResponse() as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function flushMicrotasks(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
}

type PostCall = {
  url: string;
  body: JSONObject;
  options: JSONObject;
};

function postCalls(): Array<PostCall> {
  return postSpy.mock.calls.map((call: Array<unknown>) => {
    const arg: JSONObject = call[0] as JSONObject;
    return {
      url: String(arg["url"]),
      body: arg["data"] as JSONObject,
      options: arg["options"] as JSONObject,
    };
  });
}

/*
 * LocalCache has no delete, so once a test stamps PROBE.PROBE_ID it stays
 * set for the rest of this file. The unregistered case therefore MUST run
 * first; the registered describe below sets the cache key in its beforeEach.
 */
describe("checkAliveAndReport — before the probe is registered", () => {
  test("re-registers instead of posting a heartbeat", async () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
      // Keep test output clean.
    });
    // eslint-disable-next-line @typescript-eslint/typedef
    const registerSpy = jest
      .spyOn(Register, "registerProbe")
      .mockResolvedValue(undefined as never);

    await checkAliveAndReport();

    expect(registerSpy).toHaveBeenCalledTimes(1);
    expect(postSpy).not.toHaveBeenCalled();
    expect(warnSpy).toHaveBeenCalled();
  });
});

describe("checkAliveAndReport — registered probe", () => {
  beforeEach(() => {
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );
  });

  test("posts one heartbeat to the alive endpoint, authenticated as this probe, with an explicit deadline", async () => {
    await checkAliveAndReport();

    const calls: Array<PostCall> = postCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]!.url).toBe(
      "https://oneuptime.example.com/probe-ingest/alive",
    );
    expect(calls[0]!.body["probeId"]).toBe(
      "11111111-2222-3333-4444-555555555555",
    );
    expect(calls[0]!.body["probeKey"]).toBe("test-probe-key");

    /*
     * THE timeout pin: axios's default timeout is 0 — infinite — and this
     * heartbeat used to be sent with no options at all. A server that
     * accepted the TCP connection but never answered wedged the request
     * forever, the probe's lastAlive went stale, and the dashboard flagged a
     * healthy probe as Disconnected. Every heartbeat must carry a deadline.
     */
    expect(calls[0]!.options["timeout"]).toBe(45000);
  });

  test("a tick that arrives while the previous heartbeat is still in flight is skipped", async () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
      // Keep test output clean.
    });

    postSpy.mockReturnValue(
      new Promise<never>(() => {
        // Never settles — a heartbeat stuck on an unresponsive server.
      }) as never,
    );

    /*
     * First tick starts and hangs on the POST; the second tick must return
     * without posting instead of stacking another hung request (the old
     * behavior piled one on every minute until the process was restarted).
     */
    const firstTick: Promise<void> = checkAliveAndReport();
    await flushMicrotasks();

    await checkAliveAndReport();

    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(warnSpy).toHaveBeenCalledWith(
      "Previous alive check is still in progress. Skipping this tick.",
    );

    // Never settles by design; the beforeEach guard reset un-wedges the file.
    void firstTick;
  });

  test("a failed heartbeat rejects but releases the guard — the next tick posts again", async () => {
    postSpy.mockRejectedValueOnce(new Error("ingest unreachable") as never);

    /*
     * The rejection propagates (BasicCron catches and logs it in
     * production); what matters is the finally releases the guard so one
     * failed heartbeat cannot permanently wedge the job.
     */
    await expect(checkAliveAndReport()).rejects.toThrow("ingest unreachable");

    await checkAliveAndReport();

    expect(postSpy).toHaveBeenCalledTimes(2);
  });

  test("sequential heartbeats each post — the guard releases after success", async () => {
    await checkAliveAndReport();
    await checkAliveAndReport();

    expect(postSpy).toHaveBeenCalledTimes(2);
  });

  test("an answer dated 3 minutes past this probe's clock: it warns that its clock is behind, at any LOG_LEVEL (#12967)", async () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const warnSpy = jest.spyOn(logger, "warn").mockImplementation(() => {
      // Keep test output clean.
    });
    ProbeClockCheck.reset();
    postSpy.mockResolvedValue({
      isSuccess: (): boolean => {
        return true;
      },
      // The header's whole seconds: 3 minutes past, at the least.
      headers: {
        date: new Date(Date.now() + 3 * 60 * 1000 + 2000).toUTCString(),
      },
    } as never);

    await checkAliveAndReport();

    expect(warnSpy).toHaveBeenCalledWith(
      expect.stringContaining(
        "This probe's clock is 3 minutes behind OneUptime's",
      ),
      OPERATOR_NOTICE,
    );
    ProbeClockCheck.reset();
  });
});

/*
 * A probe says, when it checks in, the addresses on its own network
 * interfaces (#10429): the flows its devices export show its polls coming
 * from them, and Security Events reads them to know the probe's own work
 * from a scan. Whatever its packet capture setting.
 */
describe("checkAliveAndReport — the probe's own addresses", () => {
  beforeEach(() => {
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );
  });

  test("the heartbeat lists them, as OneUptime keeps them", async () => {
    jest
      .spyOn(NetworkInterfaces, "listInterfaceAddresses")
      .mockReturnValue([
        "10.0.0.2/24",
        "fe80::1/64",
        "10.20.0.2/24",
        "2001:db8::2/64",
        "10.0.0.2/24",
      ]);

    await checkAliveAndReport();

    const calls: Array<PostCall> = postCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]!.body["probeInterfaceAddresses"]).toEqual([
      "10.0.0.2",
      "10.20.0.2",
      "2001:db8::2",
    ]);
    // Still the probe's own heartbeat.
    expect(calls[0]!.body["probeId"]).toBe(
      "11111111-2222-3333-4444-555555555555",
    );
  });

  test("a probe with no address worth keeping says so: an empty list", () => {
    jest
      .spyOn(NetworkInterfaces, "listInterfaceAddresses")
      .mockReturnValue(["fe80::1/64", "169.254.10.1/16"]);

    expect(readInterfaceAddressesForCheckIn()).toEqual({
      probeInterfaceAddresses: [],
    });
  });

  test("interfaces that cannot be read leave the field out, and the heartbeat still goes", async () => {
    jest.spyOn(logger, "debug").mockImplementation(() => {
      // Keep test output clean.
    });
    jest
      .spyOn(NetworkInterfaces, "listInterfaceAddresses")
      .mockImplementation(() => {
        throw new Error("EACCES: /sys/class/net");
      });

    await checkAliveAndReport();

    const calls: Array<PostCall> = postCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]!.body).not.toHaveProperty("probeInterfaceAddresses");
    expect(calls[0]!.body["probeKey"]).toBe("test-probe-key");
  });
});

/*
 * A probe without host networking (#10633) - a Kubernetes pod, a container
 * on a Docker bridge network - holds an address of its own network, and its
 * polls leave the host source-NATed to the host's address. Told its host's
 * addresses (PROBE_HOST_IP_ADDRESSES), it lists them beside its interfaces'.
 */
describe("checkAliveAndReport — the host's addresses, for a probe without host networking", () => {
  test("a probe told its host's address lists it beside its interfaces'", () => {
    jest
      .spyOn(NetworkInterfaces, "listInterfaceAddresses")
      .mockReturnValue(["10.244.1.7/24", "fe80::a8b9:1/64"]);

    expect(readInterfaceAddressesForCheckIn(["10.0.0.4"])).toEqual({
      probeInterfaceAddresses: ["10.0.0.4", "10.244.1.7"],
    });
  });

  test("a dual-stack node's two addresses, as status.hostIPs gives them", () => {
    jest
      .spyOn(NetworkInterfaces, "listInterfaceAddresses")
      .mockReturnValue(["10.244.1.7/24", "fd00:10:244:1::7/64"]);

    // IPv4 first, then IPv6, each in OneUptime's one order.
    expect(readInterfaceAddressesForCheckIn(["10.0.0.4", "fd00::4"])).toEqual({
      probeInterfaceAddresses: [
        "10.0.0.4",
        "10.244.1.7",
        "fd00:10:244:1::7",
        "fd00::4",
      ],
    });
  });

  test("one told nothing lists only its interfaces', as before", () => {
    jest
      .spyOn(NetworkInterfaces, "listInterfaceAddresses")
      .mockReturnValue(["172.17.0.2/16"]);

    // This probe's environment sets no PROBE_HOST_IP_ADDRESSES.
    expect(readInterfaceAddressesForCheckIn()).toEqual({
      probeInterfaceAddresses: ["172.17.0.2"],
    });
    expect(readInterfaceAddressesForCheckIn([])).toEqual({
      probeInterfaceAddresses: ["172.17.0.2"],
    });
  });

  test("a host address an interface already holds is listed once", () => {
    jest
      .spyOn(NetworkInterfaces, "listInterfaceAddresses")
      .mockReturnValue(["10.0.0.4/24"]);

    expect(readInterfaceAddressesForCheckIn(["10.0.0.4"])).toEqual({
      probeInterfaceAddresses: ["10.0.0.4"],
    });
  });

  test("interfaces that cannot be read leave the field out even so: the host's alone would replace the interfaces' OneUptime kept", () => {
    jest.spyOn(logger, "debug").mockImplementation(() => {
      // Keep test output clean.
    });
    jest
      .spyOn(NetworkInterfaces, "listInterfaceAddresses")
      .mockImplementation(() => {
        throw new Error("EACCES: /sys/class/net");
      });

    expect(readInterfaceAddressesForCheckIn(["10.0.0.4"])).toEqual({});
  });
});

/*
 * Per-replica self-diagnostics on POST /alive (#12026): reports a stable
 * per-process instanceId, config batching, slot utilization, batcher health,
 * event-loop drift, memory, and ICMP/Playwright readiness without ever
 * blocking or failing the heartbeat.
 */
describe("checkAliveAndReport — per-replica self-diagnostics (#12026)", () => {
  beforeEach(() => {
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );
    ProbeCapabilityCheck.resetForTests();
  });

  afterEach(() => {
    ProbeCapabilityCheck.resetForTests();
  });

  test("includes compact diagnostics with a stable per-process instanceId across heartbeats", async () => {
    await checkAliveAndReport();
    await checkAliveAndReport();

    const calls: Array<PostCall> = postCalls();
    expect(calls).toHaveLength(2);

    const firstDiag: ProbeReplicaDiagnostics = calls[0]!.body[
      PROBE_REPLICA_DIAGNOSTICS_FIELD
    ] as unknown as ProbeReplicaDiagnostics;
    const secondDiag: ProbeReplicaDiagnostics = calls[1]!.body[
      PROBE_REPLICA_DIAGNOSTICS_FIELD
    ] as unknown as ProbeReplicaDiagnostics;

    expect(firstDiag).toBeDefined();
    expect(firstDiag.instanceId).toBe(
      ProbeReplicaDiagnosticsCollector.getProbeInstanceId(),
    );
    expect(secondDiag.instanceId).toBe(firstDiag.instanceId);
    expect(typeof firstDiag.hostname).toBe("string");
    expect(typeof firstDiag.monitoringWorkers).toBe("number");
    expect(typeof firstDiag.monitorFetchLimit).toBe("number");
    expect(typeof firstDiag.invertedBatching).toBe("boolean");
    expect(firstDiag.monitorSlotsTotal).toBeGreaterThan(0);
    expect(firstDiag.syntheticSlotsTotal).toBeGreaterThan(0);
    expect(firstDiag.devicePollSlotsTotal).toBeGreaterThan(0);
    expect(firstDiag.rssBytes).toBeGreaterThan(0);
    expect(firstDiag.heapUsedBytes).toBeGreaterThan(0);
    expect(firstDiag.icmpCapable).toBe(true);
    expect(firstDiag.icmpFallbackActive).toBe(false);
  });

  test("surfaces degraded ICMP capability status in POST /alive diagnostics", async () => {
    ProbeCapabilityCheck.markIcmpDegraded({
      error: "ICMP ping lacks CAP_NET_RAW",
      fallbackActive: true,
    });

    await checkAliveAndReport();

    const diag: ProbeReplicaDiagnostics = postCalls()[0]!.body[
      PROBE_REPLICA_DIAGNOSTICS_FIELD
    ] as unknown as ProbeReplicaDiagnostics;

    expect(diag.icmpCapable).toBe(false);
    expect(diag.icmpError).toBe("ICMP ping lacks CAP_NET_RAW");
    expect(diag.icmpFallbackActive).toBe(true);
  });

  test("leaves diagnostics out if collector throws, and the heartbeat still succeeds", async () => {
    jest.spyOn(logger, "debug").mockImplementation(() => {});
    jest
      .spyOn(ProbeReplicaDiagnosticsCollector, "collectProbeReplicaDiagnostics")
      .mockImplementation(() => {
        throw new Error("collector fault");
      });

    expect(readDiagnosticsForCheckIn()).toEqual({});

    await checkAliveAndReport();

    const calls: Array<PostCall> = postCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]!.body).not.toHaveProperty(PROBE_REPLICA_DIAGNOSTICS_FIELD);
  });
});

/*
 * While a master admin has Monitor This OneUptime on (#12833), a global
 * probe's /alive answer holds the key to send its own telemetry with, and
 * the probe sends it to OneUptime's OTLP endpoint at the address it reaches
 * OneUptime at; an answer without it stops it. A heartbeat that fails
 * changes nothing.
 */
describe("checkAliveAndReport — the probe's own telemetry (#12833)", () => {
  beforeEach(() => {
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );
  });

  test("an answer with the key sends to /otlp at ONEUPTIME_URL; one without it stops", async () => {
    const applySpy: SpyInstance<typeof Telemetry.applySelfMonitoring> = jest
      .spyOn(Telemetry, "applySelfMonitoring")
      .mockResolvedValue(undefined);

    postSpy.mockResolvedValueOnce({
      isSuccess: (): boolean => {
        return true;
      },
      data: toSelfMonitoringProbeAnswer("the-key"),
    } as never);

    await checkAliveAndReport();
    await checkAliveAndReport();

    expect(applySpy.mock.calls).toEqual([
      [
        {
          endpoint: "https://oneuptime.example.com/otlp",
          ingestionKey: "the-key",
        },
      ],
      [null],
    ]);
  });

  test("a heartbeat that fails changes nothing", async () => {
    const applySpy: SpyInstance<typeof Telemetry.applySelfMonitoring> = jest
      .spyOn(Telemetry, "applySelfMonitoring")
      .mockResolvedValue(undefined);
    jest.spyOn(logger, "error").mockImplementation(() => {});

    postSpy.mockResolvedValueOnce({
      isSuccess: (): boolean => {
        return false;
      },
      statusCode: 502,
    } as never);
    await checkAliveAndReport();

    postSpy.mockRejectedValueOnce(new Error("ingest unreachable") as never);
    await expect(checkAliveAndReport()).rejects.toThrow("ingest unreachable");

    expect(applySpy).not.toHaveBeenCalled();
  });
});

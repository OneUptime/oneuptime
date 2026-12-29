import ProbeSelfChecksUtil, {
  ProbeBrowserSelfCheck,
  ProbeClockSelfCheck,
  ProbeIcmpSelfCheck,
  ProbeInternetAccessSelfCheck,
  ProbeReplicaSelfChecks,
  ProbeSelfCheckState,
  ProbeSelfChecks,
} from "../../../Types/Probe/ProbeSelfChecks";
import { ProbeEgress } from "../../../Types/Probe/ProbeEgress";
import PingFallback, {
  PingFallbackCause,
  PingFallbackUtil,
} from "../../../Types/Probe/PingFallback";
import {
  ProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * A CUSTOM PROBE'S SELF-CHECKS, AS ITS PAGE READS THEM (#12955), AND A PING
 * CHECKED OVER TCP PORT 80, AS ITS RESULT SAYS IT.
 *
 * Of each replica's diagnostics only its two self-checks and /dev/shm's
 * free space leave the server; a self-check fails as OneUptime Health's
 * finding says, with the same reason.
 */

const MIB: number = 1024 * 1024;

function diagnostics(
  overrides: Partial<ProbeReplicaDiagnostics> = {},
): ProbeReplicaDiagnostics {
  const parsed: ProbeReplicaDiagnostics | null = parseProbeReplicaDiagnostics(
    {
      instanceId: "replica-1",
      hostname: "office-probe-7d9f",
      reportedVersion: "10.0.1",
      reportedAt: new Date().toISOString(),
      uptimeSeconds: 60,
      monitoringWorkers: 1,
      monitorFetchLimit: 10,
      monitorSlotsUsed: 1,
      monitorSlotsTotal: 10,
      syntheticSlotsUsed: 0,
      syntheticSlotsTotal: 2,
      icmpCapable: true,
      icmpError: null,
      icmpFallbackActive: false,
      playwrightReady: true,
      playwrightError: null,
      devShmFreeBytes: 512 * MIB,
      rssBytes: 200 * MIB,
      heapUsedBytes: 100 * MIB,
    },
    new Date(),
  );

  expect(parsed).not.toBeNull();

  return { ...parsed!, ...overrides };
}

function selfChecks(
  replicas: Array<Partial<ProbeReplicaDiagnostics>>,
): ProbeSelfChecks {
  return ProbeSelfChecksUtil.fromReplicaDiagnostics(
    replicas.map((overrides: Partial<ProbeReplicaDiagnostics>) => {
      return diagnostics(overrides);
    }),
  );
}

describe("ProbeSelfChecksUtil.fromReplicaDiagnostics", () => {
  test("hands on only the self-checks: no host name, version, settings or load", () => {
    const checks: ProbeSelfChecks = selfChecks([
      {
        icmpCapable: false,
        icmpError: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
        icmpFallbackActive: true,
      },
    ]);

    expect(checks.replicas).toEqual([
      {
        icmpCapable: false,
        icmpFallbackActive: true,
        icmpError: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
        playwrightReady: true,
        playwrightError: null,
        devShmFreeBytes: 512 * MIB,
        clockSkewMs: null,
      },
    ]);

    const json: string = JSON.stringify(ProbeSelfChecksUtil.toJSON(checks));
    expect(json).not.toContain("office-probe-7d9f");
    expect(json).not.toContain("replica-1");
    expect(json).not.toContain("10.0.1");
  });

  test("hands on how far each replica's clock was off, and no time it was received (#12967)", () => {
    const checks: ProbeSelfChecks = selfChecks([
      {
        receivedAt: "2026-12-04T12:00:00.000Z",
        clockSkewMs: 2 * 60 * 1000,
      },
    ]);

    expect(checks.replicas[0]!.clockSkewMs).toBe(2 * 60 * 1000);
    expect(JSON.stringify(ProbeSelfChecksUtil.toJSON(checks))).not.toContain(
      "2026-12-04",
    );
  });

  test("reads back what it hands on, and nothing that is not its shape", () => {
    const checks: ProbeSelfChecks = selfChecks([
      {
        playwrightReady: false,
        playwrightError: "Chromium is missing",
        clockSkewMs: -45 * 1000,
      },
    ]);

    expect(
      ProbeSelfChecksUtil.fromJSON(
        JSON.parse(JSON.stringify(ProbeSelfChecksUtil.toJSON(checks))),
      ),
    ).toEqual(checks);

    expect(ProbeSelfChecksUtil.fromJSON(null)).toEqual({ replicas: [] });
    expect(ProbeSelfChecksUtil.fromJSON({ replicas: "all" })).toEqual({
      replicas: [],
    });
    expect(
      ProbeSelfChecksUtil.fromJSON({
        replicas: [{ icmpCapable: "yes" }, 7, null],
      } as unknown as JSONObject),
    ).toEqual({ replicas: [] });
  });
});

describe("ProbeSelfChecksUtil.getIcmp", () => {
  test("a probe whose replicas can ping passes", () => {
    const icmp: ProbeIcmpSelfCheck = ProbeSelfChecksUtil.getIcmp(
      selfChecks([{}, {}]),
    );

    expect(icmp.state).toBe(ProbeSelfCheckState.Passing);
    expect(icmp.reason).toBeNull();
    expect(icmp.replicaCount).toBe(2);
  });

  test("a probe without CAP_NET_RAW fails, with the probe's own reason, checking ping monitors over TCP port 80", () => {
    const icmp: ProbeIcmpSelfCheck = ProbeSelfChecksUtil.getIcmp(
      selfChecks([
        {},
        {
          icmpCapable: false,
          icmpError: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
          icmpFallbackActive: true,
        },
      ]),
    );

    expect(icmp).toEqual({
      state: ProbeSelfCheckState.Failing,
      reason: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
      fallbackActive: true,
      failingReplicaCount: 1,
      replicaCount: 2,
    });
  });

  test("a replica that gave no reason is given Health's", () => {
    expect(
      ProbeSelfChecksUtil.getIcmp(
        selfChecks([{ icmpCapable: false, icmpFallbackActive: true }]),
      ).reason,
    ).toBe("native ICMP unavailable; falling back to TCP port 80.");
    expect(
      ProbeSelfChecksUtil.getIcmp(selfChecks([{ icmpCapable: false }])).reason,
    ).toBe("native ICMP sockets are unavailable.");
  });

  test("no replica is not reported", () => {
    expect(ProbeSelfChecksUtil.getIcmp({ replicas: [] }).state).toBe(
      ProbeSelfCheckState.NotReported,
    );
  });
});

describe("ProbeSelfChecksUtil.getBrowser", () => {
  test("a ready browser passes, and says /dev/shm's free space", () => {
    const browser: ProbeBrowserSelfCheck = ProbeSelfChecksUtil.getBrowser(
      selfChecks([
        { devShmFreeBytes: 900 * MIB },
        { devShmFreeBytes: 600 * MIB },
      ]),
    );

    expect(browser.state).toBe(ProbeSelfCheckState.Passing);
    expect(browser.devShmFreeBytes).toBe(600 * MIB);
  });

  test("a browser that is not ready fails, with the probe's reason and its /dev/shm figure", () => {
    const browser: ProbeBrowserSelfCheck = ProbeSelfChecksUtil.getBrowser(
      selfChecks([
        {
          playwrightReady: false,
          playwrightError:
            "/dev/shm has 64 MiB free; Chromium needs at least 128 MiB.",
          devShmFreeBytes: 64 * MIB,
        },
      ]),
    );

    expect(browser).toEqual({
      state: ProbeSelfCheckState.Failing,
      reason: "/dev/shm has 64 MiB free; Chromium needs at least 128 MiB.",
      devShmFreeBytes: 64 * MIB,
      failingReplicaCount: 1,
      replicaCount: 1,
    });
  });

  test("too little /dev/shm fails, as Health says it does", () => {
    const replica: ProbeReplicaSelfChecks = selfChecks([
      { devShmFreeBytes: 100 * MIB },
    ]).replicas[0]!;

    expect(ProbeSelfChecksUtil.isBrowserFailing(replica)).toBe(true);
  });
});

describe("ProbeSelfChecksUtil.getClock (#12967)", () => {
  test("clocks within 30 seconds of OneUptime's pass", () => {
    const clock: ProbeClockSelfCheck = ProbeSelfChecksUtil.getClock(
      selfChecks([{ clockSkewMs: 800 }, { clockSkewMs: -20 * 1000 }]),
    );

    expect(clock.state).toBe(ProbeSelfCheckState.Passing);
    expect(clock.verdict).toBeNull();
  });

  test("a clock 2 minutes behind fails, saying how far and which way", () => {
    const clock: ProbeClockSelfCheck = ProbeSelfChecksUtil.getClock(
      selfChecks([{ clockSkewMs: 0 }, { clockSkewMs: 2 * 60 * 1000 }]),
    );

    expect(clock).toEqual({
      state: ProbeSelfCheckState.Failing,
      verdict: { skewMs: 2 * 60 * 1000, isProbeAhead: false, isFix: false },
      failingReplicaCount: 1,
      replicaCount: 2,
    });
  });

  test("a clock ahead fails as one behind does", () => {
    expect(
      ProbeSelfChecksUtil.getClock(
        selfChecks([{ clockSkewMs: -10 * 60 * 1000 }]),
      ).verdict,
    ).toEqual({ skewMs: 10 * 60 * 1000, isProbeAhead: true, isFix: true });
  });

  test("replicas whose clocks were not compared yet are not reported", () => {
    expect(ProbeSelfChecksUtil.getClock(selfChecks([{}])).state).toBe(
      ProbeSelfCheckState.NotReported,
    );
    expect(ProbeSelfChecksUtil.getClock({ replicas: [] }).state).toBe(
      ProbeSelfCheckState.NotReported,
    );
  });
});

describe("ProbeSelfChecksUtil.getInternetAccess (#12957, #16655)", () => {
  const CONNECTED: ProbeEgress = {
    reachable: true,
    hasReached: true,
    lostAt: null,
    error: null,
    holdsResults: true,
    heldMonitorCount: 0,
    checkedAt: "2026-12-05T10:39:30.000Z",
  };
  const LOST: ProbeEgress = {
    ...CONNECTED,
    reachable: false,
    lostAt: "2026-12-05T10:32:00.000Z",
    error: "google.com: getaddrinfo EAI_AGAIN google.com",
    heldMonitorCount: 3,
  };

  test("a probe told not to check it is turned off, neither failing nor unknown", () => {
    const internet: ProbeInternetAccessSelfCheck =
      ProbeSelfChecksUtil.getInternetAccess(
        selfChecks([
          { internetAccessCheckEnabled: false },
          { internetAccessCheckEnabled: false },
        ]),
      );

    expect(internet).toEqual({
      state: ProbeSelfCheckState.TurnedOff,
      hasReached: false,
      loss: null,
      failingReplicaCount: 0,
      replicaCount: 2,
    });
  });

  test("a replica that still asks decides, while the others are restarted with the check off", () => {
    const connected: ProbeInternetAccessSelfCheck =
      ProbeSelfChecksUtil.getInternetAccess(
        selfChecks([
          { internetAccessCheckEnabled: false },
          { egress: CONNECTED },
        ]),
      );

    expect(connected.state).toBe(ProbeSelfCheckState.Passing);
    expect(connected.hasReached).toBe(true);

    const lost: ProbeInternetAccessSelfCheck =
      ProbeSelfChecksUtil.getInternetAccess(
        selfChecks([{ internetAccessCheckEnabled: false }, { egress: LOST }]),
      );

    expect(lost.state).toBe(ProbeSelfCheckState.Failing);
    expect(lost.loss?.lostAt).toBe(LOST.lostAt);
    expect(lost.failingReplicaCount).toBe(1);
  });

  test("a probe that checks it and has not asked yet is not reported", () => {
    for (const checks of [
      selfChecks([{}]),
      selfChecks([{ internetAccessCheckEnabled: true }]),
      { replicas: [] },
    ]) {
      expect(ProbeSelfChecksUtil.getInternetAccess(checks).state).toBe(
        ProbeSelfCheckState.NotReported,
      );
    }
  });

  test("the page is told that the check is turned off, and reads it back", () => {
    const checks: ProbeSelfChecks = selfChecks([
      { internetAccessCheckEnabled: false },
      { egress: CONNECTED },
    ]);

    expect(checks.replicas[0]!.internetAccessCheckEnabled).toBe(false);
    expect(checks.replicas[1]).not.toHaveProperty("internetAccessCheckEnabled");
    expect(
      ProbeSelfChecksUtil.fromJSON(
        JSON.parse(JSON.stringify(ProbeSelfChecksUtil.toJSON(checks))),
      ),
    ).toEqual(checks);

    // The server says it of every replica, checked or not.
    const answered: ProbeSelfChecks = ProbeSelfChecksUtil.fromJSON({
      replicas: [false, true].map((isEnabled: boolean): JSONObject => {
        return {
          icmpCapable: true,
          playwrightReady: true,
          internetAccessCheckEnabled: isEnabled,
        };
      }),
    });

    expect(answered.replicas[0]!.internetAccessCheckEnabled).toBe(false);
    expect(answered.replicas[1]).not.toHaveProperty(
      "internetAccessCheckEnabled",
    );
  });
});

describe("PingFallbackUtil.read", () => {
  test("reads a fallback as a probe marks it", () => {
    const fallback: PingFallback = {
      port: 80,
      cause: PingFallbackCause.NoIcmpOnProbe,
      reason: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
    };

    // Without a port in the result of a network device nobody connected to.
    for (const read of [
      fallback,
      { cause: fallback.cause, reason: fallback.reason },
    ]) {
      expect(PingFallbackUtil.read(JSON.parse(JSON.stringify(read)))).toEqual(
        read,
      );
    }
  });

  test("anything else is no fallback", () => {
    expect(PingFallbackUtil.read(undefined)).toBeUndefined();
    expect(PingFallbackUtil.read("tcp-80")).toBeUndefined();
    expect(
      PingFallbackUtil.read({ port: 80, cause: "magic", reason: "" }),
    ).toBeUndefined();
    expect(
      PingFallbackUtil.read({
        port: 0,
        cause: PingFallbackCause.NoIcmpOnProbe,
      }),
    ).toBeUndefined();
  });

  test("a reason too long is cut", () => {
    expect(
      PingFallbackUtil.read({
        port: 80,
        cause: PingFallbackCause.IcmpBlockedOutbound,
        reason: "x".repeat(2000),
      })?.reason,
    ).toHaveLength(500);
  });

  test("reads a global probe's result as one only when it says so exactly (#13049)", () => {
    const globalProbes: PingFallback = {
      port: 80,
      cause: PingFallbackCause.NoIcmpOnProbe,
      reason: "",
      isGlobalProbe: true,
    };

    expect(
      PingFallbackUtil.read(JSON.parse(JSON.stringify(globalProbes))),
    ).toEqual(globalProbes);

    for (const isGlobalProbe of [false, "true", 1, null]) {
      expect(
        PingFallbackUtil.read({
          port: 80,
          cause: PingFallbackCause.NoIcmpOnProbe,
          reason: "",
          isGlobalProbe: isGlobalProbe,
        }),
      ).toEqual({
        port: 80,
        cause: PingFallbackCause.NoIcmpOnProbe,
        reason: "",
      });
    }
  });
});

describe("a silent host that answered before (#17751)", () => {
  test("is read as one only when the result says so exactly", () => {
    const silent: JSONObject = {
      port: 80,
      cause: PingFallbackCause.NoIcmpOnProbe,
      reason: "",
    };

    expect(
      PingFallbackUtil.read({ ...silent, hasAnsweredBefore: true }),
    ).toEqual({ ...silent, hasAnsweredBefore: true });
    expect(
      PingFallbackUtil.read({ ...silent, hasAnsweredBefore: "true" }),
    ).toEqual(silent);
  });
});

describe("PingFallbackUtil.toKept, as OneUptime keeps a result (#13049)", () => {
  const SENT: JSONObject = {
    port: 80,
    cause: PingFallbackCause.NoIcmpOnProbe,
    reason: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
  };

  test("a project's own probe's keeps what its self-check found", () => {
    expect(PingFallbackUtil.toKept(SENT, { isGlobalProbe: false })).toEqual(
      SENT,
    );
  });

  test("a global probe's leaves it out, and says it is a global probe's", () => {
    expect(PingFallbackUtil.toKept(SENT, { isGlobalProbe: true })).toEqual({
      port: 80,
      cause: PingFallbackCause.NoIcmpOnProbe,
      reason: "",
      isGlobalProbe: true,
    });
  });

  test("one whose probe could not be told leaves it out, and says nothing of whose it is", () => {
    expect(PingFallbackUtil.toKept(SENT, { isGlobalProbe: null })).toEqual({
      port: 80,
      cause: PingFallbackCause.NoIcmpOnProbe,
      reason: "",
    });
  });

  test("a probe that marks its own result as a global probe's is not taken at its word", () => {
    expect(
      PingFallbackUtil.toKept(
        { ...SENT, isGlobalProbe: true },
        { isGlobalProbe: false },
      ),
    ).toEqual(SENT);
  });

  test("anything that is no fallback is kept as none", () => {
    expect(
      PingFallbackUtil.toKept("tcp-80", { isGlobalProbe: true }),
    ).toBeUndefined();
    expect(
      PingFallbackUtil.toKept(
        { port: 80, cause: "magic", reason: "" },
        { isGlobalProbe: false },
      ),
    ).toBeUndefined();
  });
});

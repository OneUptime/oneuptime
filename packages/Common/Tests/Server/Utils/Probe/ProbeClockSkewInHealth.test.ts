import ProbeReplicaDiagnosticsStore from "../../../../Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../../Types/InstallationHealth/InstallationHealth";
import ObjectID from "../../../../Types/ObjectID";
import ProbeClockSkewUtil, {
  PROBE_CLOCK_SKEW_AHEAD_WORDS,
  ProbeClockSkewVerdict,
} from "../../../../Types/Probe/ProbeClockSkew";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeReplicaDiagnostics,
} from "../../../../Types/Probe/ProbeReplicaDiagnostics";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * A PROBE'S CLOCK AGAINST ONEUPTIME'S, IN ONEUPTIME HEALTH (#12967).
 *
 * Each replica's check-in is kept with when OneUptime received it, on its
 * own clock, and how far the probe's clock was off then. A probe whose
 * clock is 2 minutes behind gets a Warn naming how far; one 10 minutes
 * behind gets a Fix, and stays in every fleet finding: its check-ins are
 * kept by when they arrived, not by the time its slow clock stamped on
 * them, which looked older than five minutes and was dropped.
 */

const mockHashes: Map<string, Record<string, string>> = new Map();

jest.mock("../../../../Server/Infrastructure/Redis", () => {
  const client: Record<string, unknown> = {
    hset: async (key: string, field: string, value: string) => {
      mockHashes.set(key, { ...(mockHashes.get(key) || {}), [field]: value });
      return 1;
    },
    expire: async () => {
      return 1;
    },
    hlen: async (key: string) => {
      return Object.keys(mockHashes.get(key) || {}).length;
    },
    hgetall: async (key: string) => {
      return { ...(mockHashes.get(key) || {}) };
    },
    hdel: async () => {
      return 0;
    },
  };

  return {
    __esModule: true,
    default: {
      getClient: () => {
        return client;
      },
      isConnected: () => {
        return true;
      },
    },
  };
});

jest.mock("../../../../Server/Utils/Logger", () => {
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

// OneUptime's clock as the probe checks in.
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const MINUTE: number = 60 * 1000;

const PROBE_ID: ObjectID = new ObjectID("5d1c2b3a-4e5f-4a6b-8c7d-9e0f1a2b3c4d");

// What a replica sends with its check-in, its own clock reading `clock`.
function checkIn(
  clock: Date,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    instanceId: "office-probe-0",
    hostname: "office-probe-0",
    reportedVersion: "18.4.0",
    reportedAt: clock.toISOString(),
    uptimeSeconds: 600,
    monitoringWorkers: 1,
    monitorFetchLimit: 10,
    icmpCapable: true,
    icmpError: null,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 512 * 1024 * 1024,
    ...overrides,
  };
}

async function receive(
  diagnostics: Record<string, unknown>,
  receivedAt: Date = NOW,
): Promise<void> {
  expect(
    await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
      probeId: PROBE_ID,
      diagnostics: diagnostics,
      now: receivedAt,
    }),
  ).toBe(true);
}

// OneUptime Health's fleet findings, as read `readAt`.
async function fleetFindings(readAt: Date): Promise<{
  fleet: ProbeFleetDiagnosticsSummary;
  findings: Array<InstallationHealthFinding>;
}> {
  const fleet: ProbeFleetDiagnosticsSummary =
    await ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics(
      [{ id: PROBE_ID, name: "Office" }],
      readAt,
    );

  const facts: InstallationHealthFacts = {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    probeFleetDiagnostics: fleet,
  };

  return {
    fleet: fleet,
    findings: InstallationHealthUtil.probeFleetFindings(facts),
  };
}

function clockFinding(
  findings: Array<InstallationHealthFinding>,
): InstallationHealthFinding | undefined {
  return findings.find((finding: InstallationHealthFinding): boolean => {
    return (
      finding.id ===
      `${InstallationHealthFindingId.ProbeClockSkew}-${PROBE_ID.toString()}`
    );
  });
}

beforeEach(() => {
  mockHashes.clear();
});

describe("a probe's clock, in OneUptime Health", () => {
  test("2 minutes behind: a Warn naming the probe and how far, with the fix", async () => {
    await receive(checkIn(new Date(NOW.getTime() - 2 * MINUTE)));

    const finding: InstallationHealthFinding | undefined = clockFinding(
      (await fleetFindings(new Date(NOW.getTime() + 20 * 1000))).findings,
    );

    expect(finding).toBeDefined();
    expect(finding!.level).toBe(InstallationHealthLevel.Warn);
    expect(finding!.title).toBe("Probe clock");
    expect(finding!.sentence).toBe(
      "Probe Office's clock is 2 minutes behind OneUptime's. One-time codes it makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much.",
    );
    expect(finding!.fixSentence).toBe(
      "Turn on NTP (chrony, systemd-timesyncd) on its host.",
    );
    expect(finding!.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.probes);
    // The Admin Dashboard words the amount in its reader's plural.
    expect(finding!.plurals?.["amount"]).toEqual({
      count: 2,
      one: "{{count}} minute",
      other: "{{count}} minutes",
    });
  });

  test("10 minutes behind: still in the fleet's findings, with its other findings, and the clock a Fix", async () => {
    await receive(
      checkIn(new Date(NOW.getTime() - 10 * MINUTE), {
        icmpCapable: false,
        icmpError: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
      }),
    );

    // A minute later, when its own time looks 11 minutes old.
    const { fleet, findings } = await fleetFindings(
      new Date(NOW.getTime() + MINUTE),
    );

    expect(fleet.totalReplicaCount).toBe(1);
    expect(fleet.probes[0]!.replicas[0]!.clockSkewMs).toBe(10 * MINUTE);
    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      `${InstallationHealthFindingId.ProbeIcmpUnavailable}-${PROBE_ID.toString()}`,
      `${InstallationHealthFindingId.ProbeClockSkew}-${PROBE_ID.toString()}`,
    ]);

    const finding: InstallationHealthFinding = clockFinding(findings)!;

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toContain("10 minutes behind OneUptime's");
  });

  test("ahead: says so, and how far, in seconds under a minute", async () => {
    await receive(checkIn(new Date(NOW.getTime() + 45 * 1000)));

    const finding: InstallationHealthFinding = clockFinding(
      (await fleetFindings(NOW)).findings,
    )!;

    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.words).toBe(PROBE_CLOCK_SKEW_AHEAD_WORDS);
    expect(finding.sentence).toContain(
      "Probe Office's clock is 45 seconds ahead of OneUptime's.",
    );
  });

  test("a clock within 30 seconds, as a slow check-in also makes one look, is no finding", async () => {
    await receive(checkIn(new Date(NOW.getTime() - 20 * 1000)));

    const { findings } = await fleetFindings(NOW);

    expect(clockFinding(findings)).toBeUndefined();
  });

  test("the replica furthest off speaks for the probe", async () => {
    await receive(checkIn(new Date(NOW.getTime() - 40 * 1000)));
    await receive(
      checkIn(new Date(NOW.getTime() - 3 * 60 * 60 * 1000), {
        instanceId: "office-probe-1",
        hostname: "office-probe-1",
      }),
    );

    const finding: InstallationHealthFinding = clockFinding(
      (await fleetFindings(NOW)).findings,
    )!;

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toContain("3 hours behind OneUptime's");
  });

  test("a probe cannot say when it was received, or how far off it is", async () => {
    await receive(
      checkIn(new Date(NOW.getTime() - 2 * MINUTE), {
        receivedAt: new Date(NOW.getTime() + 60 * MINUTE).toISOString(),
        clockSkewMs: 0,
      }),
    );

    const replica: ProbeReplicaDiagnostics = (await fleetFindings(NOW)).fleet
      .probes[0]!.replicas[0]!;

    expect(replica.receivedAt).toBe(NOW.toISOString());
    expect(replica.clockSkewMs).toBe(2 * MINUTE);
  });

  test("a check-in not heard from in five minutes is still dropped, by when it arrived", async () => {
    await receive(checkIn(NOW), new Date(NOW.getTime() - 6 * MINUTE));

    expect((await fleetFindings(NOW)).fleet.totalReplicaCount).toBe(0);
  });
});

describe("ProbeClockSkewUtil", () => {
  test("a skew is OneUptime's time less the probe's: positive when the probe is behind", () => {
    expect(
      ProbeClockSkewUtil.getSkewMs({
        reportedAt: "2026-12-04T11:58:00.000Z",
        receivedAt: NOW,
      }),
    ).toBe(2 * MINUTE);
    expect(
      ProbeClockSkewUtil.getSkewMs({
        reportedAt: "2026-12-04T12:00:30.000Z",
        receivedAt: NOW,
      }),
    ).toBe(-30 * 1000);
    expect(
      ProbeClockSkewUtil.getSkewMs({ reportedAt: "never", receivedAt: NOW }),
    ).toBeNull();
  });

  test("past 30 seconds is worth a look, past five minutes something to fix", () => {
    expect(ProbeClockSkewUtil.getVerdict([30 * 1000, -30 * 1000])).toBeNull();
    expect(ProbeClockSkewUtil.getVerdict([])).toBeNull();

    const verdict: ProbeClockSkewVerdict | null = ProbeClockSkewUtil.getVerdict(
      [31 * 1000, null, undefined],
    );

    expect(verdict).toEqual({
      skewMs: 31 * 1000,
      isProbeAhead: false,
      isFix: false,
    });
    expect(ProbeClockSkewUtil.getVerdict([-(5 * MINUTE + 1)])).toEqual({
      skewMs: 5 * MINUTE + 1,
      isProbeAhead: true,
      isFix: true,
    });
  });

  test("reads a kept skew strictly", () => {
    expect(ProbeClockSkewUtil.readSkewMs(1500.4)).toBe(1500);
    expect(ProbeClockSkewUtil.readSkewMs("120000")).toBeNull();
    expect(ProbeClockSkewUtil.readSkewMs(Number.NaN)).toBeNull();
    expect(ProbeClockSkewUtil.readSkewMs(Number.MAX_SAFE_INTEGER)).toBeNull();
  });

  test("says how far as Health says a datastore's clock is off", () => {
    expect(ProbeClockSkewUtil.getAmount(-45 * 1000)).toEqual({
      unit: "second",
      count: 45,
    });
    expect(ProbeClockSkewUtil.getAmount(10 * MINUTE)).toEqual({
      unit: "minute",
      count: 10,
    });
  });

  test("the words behind and ahead differ only in which way", () => {
    expect(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ProbeClockSkew]
        .words,
    ).toBe(PROBE_CLOCK_SKEW_AHEAD_WORDS.replace("ahead of", "behind"));
  });
});

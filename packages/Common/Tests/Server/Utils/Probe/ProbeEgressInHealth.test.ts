import ProbeAgreementStore from "../../../../Server/Utils/Probe/ProbeAgreementStore";
import ProbeReplicaDiagnosticsStore from "../../../../Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../../Types/InstallationHealth/InstallationHealth";
import ObjectID from "../../../../Types/ObjectID";
import { ProbeDisagreement } from "../../../../Types/Probe/ProbeDisagreement";
import { PROBE_EGRESS_LOST_NOT_HOLDING_WORDS } from "../../../../Types/Probe/ProbeEgress";
import { ProbeFleetDiagnosticsSummary } from "../../../../Types/Probe/ProbeReplicaDiagnostics";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * A PROBE THAT LOST ITS WAY OUT, AND ONE THAT FAILS WHAT THE OTHERS PASS,
 * IN ONEUPTIME HEALTH (#12957).
 *
 * A probe that reached the internet and then cannot says so with its
 * check-ins (egress): Health names it, when it lost its access and why,
 * and how many monitors of public addresses it is holding. One that never
 * reached it - air-gapped - is not named. A probe that, for ten minutes,
 * fails 95% of its checks of monitors another probe saw up is named too.
 */

const mockHashes: Map<string, Record<string, string>> = new Map();

jest.mock("../../../../Server/Infrastructure/Redis", () => {
  const mockCommands: Record<string, (...args: Array<never>) => unknown> = {
    hset: (key: string, field: string, value: string) => {
      mockHashes.set(key, { ...(mockHashes.get(key) || {}), [field]: value });
      return 1;
    },
    hincrby: (key: string, field: string, by: number) => {
      const hash: Record<string, string> = { ...(mockHashes.get(key) || {}) };
      hash[field] = String(Number(hash[field] || 0) + by);
      mockHashes.set(key, hash);
      return Number(hash[field]);
    },
    hdel: (key: string, ...fields: Array<string>) => {
      const hash: Record<string, string> = { ...(mockHashes.get(key) || {}) };

      for (const field of fields) {
        delete hash[field];
      }

      mockHashes.set(key, hash);
      return fields.length;
    },
    hgetall: (key: string) => {
      return { ...(mockHashes.get(key) || {}) };
    },
    hlen: (key: string) => {
      return Object.keys(mockHashes.get(key) || {}).length;
    },
    expire: () => {
      return 1;
    },
  };

  const client: Record<string, unknown> = {};

  for (const [name, command] of Object.entries(mockCommands)) {
    client[name] = async (...args: Array<never>) => {
      return command(...args);
    };
  }

  client["pipeline"] = () => {
    const queued: Array<() => unknown> = [];
    const pipeline: Record<string, unknown> = {};

    for (const [name, command] of Object.entries(mockCommands)) {
      pipeline[name] = (...args: Array<never>) => {
        queued.push(() => {
          return command(...args);
        });
        return pipeline;
      };
    }

    pipeline["exec"] = async () => {
      return queued.map((run: () => unknown) => {
        return [null, run()];
      });
    };

    return pipeline;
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

const NOW: Date = new Date("2026-12-05T10:40:00.000Z");
const MINUTE: number = 60 * 1000;

const OFFICE: ObjectID = new ObjectID("5d1c2b3a-4e5f-4a6b-8c7d-9e0f1a2b3c4d");
const CLOUD: ObjectID = new ObjectID("6e2d3c4b-5f60-4b7c-9d8e-0f1a2b3c4d5e");

function checkIn(egress: Record<string, unknown> | undefined): JSONLike {
  return {
    instanceId: "office-probe-0",
    hostname: "office-probe-0",
    reportedVersion: "18.4.0",
    reportedAt: NOW.toISOString(),
    uptimeSeconds: 3600,
    monitoringWorkers: 1,
    monitorFetchLimit: 10,
    icmpCapable: true,
    icmpError: null,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 512 * 1024 * 1024,
    ...(egress ? { egress: egress } : {}),
  };
}

type JSONLike = Record<string, unknown>;

const LOST: JSONLike = {
  reachable: false,
  hasReached: true,
  lostAt: "2026-12-05T10:32:00.000Z",
  error: "google.com: getaddrinfo EAI_AGAIN google.com",
  holdsResults: true,
  heldMonitorCount: 41,
  checkedAt: "2026-12-05T10:39:30.000Z",
};

async function fleetFindings(
  probes: Array<{ id: ObjectID; name: string }>,
): Promise<{
  fleet: ProbeFleetDiagnosticsSummary;
  findings: Array<InstallationHealthFinding>;
}> {
  const fleet: ProbeFleetDiagnosticsSummary =
    await ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics(probes, NOW);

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

function findingOf(
  findings: Array<InstallationHealthFinding>,
  id: InstallationHealthFindingId,
  probeId: ObjectID,
): InstallationHealthFinding | undefined {
  return findings.find((finding: InstallationHealthFinding): boolean => {
    return finding.id === `${id}-${probeId.toString()}`;
  });
}

async function receive(
  probeId: ObjectID,
  diagnostics: JSONLike,
): Promise<void> {
  expect(
    await ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
      probeId: probeId,
      diagnostics: diagnostics,
      now: NOW,
    }),
  ).toBe(true);
}

beforeEach(() => {
  mockHashes.clear();
});

describe("a probe that lost its internet access, in OneUptime Health", () => {
  test("is named, with when and why, and the monitors of public addresses it holds", async () => {
    await receive(OFFICE, checkIn(LOST));

    const finding: InstallationHealthFinding | undefined = findingOf(
      (await fleetFindings([{ id: OFFICE, name: "Office" }])).findings,
      InstallationHealthFindingId.ProbeEgressLost,
      OFFICE,
    );

    expect(finding).toBeDefined();
    expect(finding!.level).toBe(InstallationHealthLevel.Fix);
    expect(finding!.title).toBe("Probe internet access");
    expect(finding!.sentence).toBe(
      "Probe Office lost its internet access at 2026-12-05 10:32 UTC (google.com: getaddrinfo EAI_AGAIN google.com). Until it is back, it holds the results of failed checks of public addresses, so their monitors keep their status: 41 monitors so far.",
    );
    expect(finding!.fixSentence).toBe(
      "Restore the probe's way out to the internet: its firewall rules, proxy (HTTP_PROXY, HTTPS_PROXY), DNS resolver and NAT gateway. Its checks of private addresses are still judged.",
    );
    expect(finding!.times).toEqual({ time: "2026-12-05T10:32:00.000Z" });
    expect(finding!.plurals?.["monitors"]).toEqual({
      count: 41,
      one: "{{count}} monitor",
      other: "{{count}} monitors",
    });
    expect(finding!.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.probes);
  });

  test("says its checks of public addresses fail when it does not hold their results", async () => {
    await receive(OFFICE, checkIn({ ...LOST, holdsResults: false }));

    const finding: InstallationHealthFinding | undefined = findingOf(
      (await fleetFindings([{ id: OFFICE, name: "Office" }])).findings,
      InstallationHealthFindingId.ProbeEgressLost,
      OFFICE,
    );

    expect(finding!.words).toBe(PROBE_EGRESS_LOST_NOT_HOLDING_WORDS);
    expect(finding!.sentence).toBe(
      "Probe Office lost its internet access at 2026-12-05 10:32 UTC (google.com: getaddrinfo EAI_AGAIN google.com). Its checks of public addresses fail until it is back, and their monitors read as down.",
    );
  });

  test.each([
    [
      "that never reached the internet (air-gapped)",
      { ...LOST, hasReached: false, lostAt: null, heldMonitorCount: 0 },
    ],
    [
      "that reaches it",
      {
        ...LOST,
        reachable: true,
        lostAt: null,
        error: null,
        heldMonitorCount: 0,
      },
    ],
    ["from before it reported its internet access", undefined],
  ])(
    "names no probe %s",
    async (_label: string, egress: JSONLike | undefined) => {
      await receive(OFFICE, checkIn(egress));

      expect(
        findingOf(
          (await fleetFindings([{ id: OFFICE, name: "Office" }])).findings,
          InstallationHealthFindingId.ProbeEgressLost,
          OFFICE,
        ),
      ).toBeUndefined();
    },
  );
});

describe("a probe that fails what the other probes pass, in OneUptime Health", () => {
  /*
   * Two probes check the same 20 monitors every minute for ten minutes:
   * Cloud sees them all up, Office fails 95% of its checks of them.
   */
  async function tenMinutesOfChecks(): Promise<void> {
    for (let minute: number = 9; minute >= 0; minute--) {
      const at: Date = new Date(NOW.getTime() - minute * MINUTE);

      for (let monitor: number = 0; monitor < 20; monitor++) {
        const monitorId: string = `00000000-0000-4000-8000-${String(monitor).padStart(12, "0")}`;

        await ProbeAgreementStore.record({
          probeId: CLOUD.toString(),
          monitorId: monitorId,
          isOnline: true,
          monitorProbeCount: 2,
          now: at,
        });

        await ProbeAgreementStore.record({
          probeId: OFFICE.toString(),
          monitorId: monitorId,
          // One check in twenty passes, each minute of another monitor.
          isOnline: (minute + monitor) % 20 === 0,
          monitorProbeCount: 2,
          now: new Date(at.getTime() + 1000),
        });
      }
    }
  }

  test("names the failing probe in a Warn, and not the other", async () => {
    await tenMinutesOfChecks();
    await receive(OFFICE, checkIn(undefined));
    await receive(CLOUD, checkIn(undefined));

    const { fleet, findings } = await fleetFindings([
      { id: OFFICE, name: "Office" },
      { id: CLOUD, name: "Cloud" },
    ]);

    const disagreement: ProbeDisagreement | null | undefined =
      fleet.probes[0]!.disagreement;

    expect(disagreement).toEqual({
      checkCount: 200,
      failedCheckCount: 190,
      monitorCount: 20,
      failedPercent: 95,
    });
    expect(fleet.probes[1]!.disagreement).toBeUndefined();

    const finding: InstallationHealthFinding | undefined = findingOf(
      findings,
      InstallationHealthFindingId.ProbeDisagreement,
      OFFICE,
    );

    expect(finding).toBeDefined();
    expect(finding!.level).toBe(InstallationHealthLevel.Warn);
    expect(finding!.title).toBe("Probe agreement");
    expect(finding!.sentence).toBe(
      "Probe Office failed 95% of its checks of 20 monitors in the last 10 minutes while other probes saw the same monitors up.",
    );
    expect(
      findingOf(findings, InstallationHealthFindingId.ProbeDisagreement, CLOUD),
    ).toBeUndefined();
  });

  test("names no probe when all of them fail the same monitors", async () => {
    for (let minute: number = 9; minute >= 0; minute--) {
      for (let monitor: number = 0; monitor < 20; monitor++) {
        for (const probeId of [CLOUD, OFFICE]) {
          await ProbeAgreementStore.record({
            probeId: probeId.toString(),
            monitorId: `00000000-0000-4000-8000-${String(monitor).padStart(12, "0")}`,
            isOnline: false,
            monitorProbeCount: 2,
            now: new Date(NOW.getTime() - minute * MINUTE),
          });
        }
      }
    }

    expect(
      await ProbeAgreementStore.getDisagreement(OFFICE.toString(), NOW),
    ).toBeNull();
    expect(
      await ProbeAgreementStore.getDisagreement(CLOUD.toString(), NOW),
    ).toBeNull();
  });

  test("writes nothing for a monitor that one probe checks", async () => {
    expect(
      await ProbeAgreementStore.record({
        probeId: OFFICE.toString(),
        monitorId: "00000000-0000-4000-8000-000000000001",
        isOnline: false,
        monitorProbeCount: 1,
        now: NOW,
      }),
    ).toBe(false);
    expect(mockHashes.size).toBe(0);
  });
});

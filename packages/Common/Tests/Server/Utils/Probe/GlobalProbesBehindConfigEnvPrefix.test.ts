import GlobalProbesBehind from "../../../../Server/Utils/Probe/GlobalProbesBehind";
import { LIVE_COPY_WITHIN_MS } from "../../../../Server/Utils/Probe/ProbeDevicePollCapacityReader";
import ProbeReplicaDiagnosticsStore from "../../../../Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import ProbeService from "../../../../Server/Services/ProbeService";
import Probe, {
  ProbeConnectionStatus,
} from "../../../../Models/DatabaseModels/Probe";
import InstallationHealthUtil, {
  InstallationHealthFinding,
  InstallationHealthProbeBehind,
} from "../../../../Types/InstallationHealth/InstallationHealth";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import { ProbeBehindWork } from "../../../../Types/Probe/ProbeBehind";
import {
  ProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "../../../../Types/Probe/ProbeReplicaDiagnostics";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * WHOSE SETTINGS IN CONFIG.ENV A GLOBAL PROBE THAT IS BEHIND IS SET BY, FOR
 * ONEUPTIME HEALTH (follow-up to #12675, OneUptime issue #11880).
 *
 * docker-compose.base.yml runs two global probes, probe-1 and probe-2, each
 * set by its own settings, and each says whose on /alive
 * (PROBE_CONFIG_ENV_PREFIX). When OneUptime Health asks, GlobalProbesBehind
 * reads it from the copies of each probe that is behind, so the fix names
 * that probe's own setting. Only a prefix every copy heard from lately
 * agrees on counts: one copy without it - run by hand, or from before - or
 * one that says another, and OneUptime cannot tell, so the fix names both.
 * The master admins' notifications never read it.
 */

// GlobalProbesBehind reads the probes through it; these tests never do.
jest.mock("../../../../Server/Services/ProbeService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

const PROBE_1: string = "11111111-1111-4111-8111-111111111111";
const PROBE_2: string = "22222222-2222-4222-8222-222222222222";

// Behind on its network devices since 11:20, and on its monitor checks since 11:40.
function behindProbe(id: string, name: string): Probe {
  const probe: Probe = new Probe();
  probe.id = new ObjectID(id);
  probe.name = name;
  probe.connectionStatus = ProbeConnectionStatus.Connected;
  probe.devicePollsLateSince = new Date("2026-12-03T11:20:00.000Z");
  probe.devicePollsLastLateAt = new Date("2026-12-03T11:59:00.000Z");
  probe.checksLateSince = new Date("2026-12-03T11:40:00.000Z");
  probe.checksLastLateAt = new Date("2026-12-03T11:59:00.000Z");
  return probe;
}

/*
 * A copy as the server keeps it, heard from `agoMs` before NOW, saying
 * `configEnvPrefix` as given: past the parser, so what is read from it is
 * held to a probe's prefix again.
 */
function copy(data: {
  instanceId: string;
  configEnvPrefix?: string | undefined;
  agoMs?: number | undefined;
}): ProbeReplicaDiagnostics {
  const kept: ProbeReplicaDiagnostics = parseProbeReplicaDiagnostics({
    instanceId: data.instanceId,
    hostname: data.instanceId,
    reportedAt: new Date(
      NOW.getTime() - (data.agoMs ?? 30 * 1000),
    ).toISOString(),
    devicePollSlotsTotal: 25,
  })!;

  return data.configEnvPrefix !== undefined
    ? { ...kept, configEnvPrefix: data.configEnvPrefix }
    : kept;
}

function entry(
  id: string,
  work: ProbeBehindWork,
  name: string = "Probe-2",
): InstallationHealthProbeBehind {
  return {
    id: id,
    name: name,
    since: "2026-12-03T11:20:00.000Z",
    work: work,
  };
}

let readCopies: SpyInstance<
  typeof ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics
>;

function copiesOf(
  copies: Record<string, Array<ProbeReplicaDiagnostics>>,
): void {
  readCopies.mockImplementation(
    async (
      probeId: ObjectID | string,
    ): Promise<Array<ProbeReplicaDiagnostics>> => {
      return copies[probeId.toString()] || [];
    },
  );
}

async function prefixOf(
  copies: Array<ProbeReplicaDiagnostics>,
): Promise<string | undefined> {
  copiesOf({ [PROBE_2]: copies });

  const entries: Array<InstallationHealthProbeBehind> =
    await GlobalProbesBehind.withConfigEnvPrefixes({
      behind: [entry(PROBE_2, ProbeBehindWork.DevicePolls)],
      now: NOW,
    });

  return entries[0]!.configEnvPrefix;
}

beforeEach(() => {
  // The copies are heard from as of NOW.
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  readCopies = jest
    .spyOn(ProbeReplicaDiagnosticsStore, "getProbeReplicaDiagnostics")
    .mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
  (ProbeService.findBy as unknown as Mock).mockReset();
});

describe("the global probes behind, for OneUptime Health", () => {
  test("probe-2, behind on its devices and its monitors, carries GLOBAL_PROBE_2 on both: one read of its copies", async () => {
    (ProbeService.findBy as unknown as Mock).mockResolvedValueOnce([
      behindProbe(PROBE_2, "Probe-2"),
    ] as never);
    copiesOf({
      [PROBE_2]: [copy({ instanceId: "a", configEnvPrefix: "GLOBAL_PROBE_2" })],
    });

    const entries: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.read({ withConfigEnvPrefix: true });

    expect(entries).toHaveLength(2);
    expect(
      entries.map((behind: InstallationHealthProbeBehind) => {
        return [behind.work, behind.configEnvPrefix];
      }),
    ).toEqual(
      expect.arrayContaining([
        [ProbeBehindWork.DevicePolls, "GLOBAL_PROBE_2"],
        [ProbeBehindWork.MonitorChecks, "GLOBAL_PROBE_2"],
      ]),
    );
    expect(readCopies).toHaveBeenCalledTimes(1);
    expect(readCopies.mock.calls[0]![0]!.toString()).toBe(PROBE_2);
  });

  test("probe-1 and probe-2 each carry their own", async () => {
    (ProbeService.findBy as unknown as Mock).mockResolvedValueOnce([
      behindProbe(PROBE_1, "Probe-1"),
      behindProbe(PROBE_2, "Probe-2"),
    ] as never);
    copiesOf({
      [PROBE_1]: [copy({ instanceId: "a", configEnvPrefix: "GLOBAL_PROBE_1" })],
      [PROBE_2]: [copy({ instanceId: "b", configEnvPrefix: "GLOBAL_PROBE_2" })],
    });

    const entries: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.read({ withConfigEnvPrefix: true });

    for (const behind of entries) {
      expect(behind.configEnvPrefix).toBe(
        behind.id === PROBE_1 ? "GLOBAL_PROBE_1" : "GLOBAL_PROBE_2",
      );
    }
    expect(readCopies).toHaveBeenCalledTimes(2);
  });

  test("its finding then names probe-2's own setting", async () => {
    (ProbeService.findBy as unknown as Mock).mockResolvedValueOnce([
      behindProbe(PROBE_2, "Probe-2"),
    ] as never);
    copiesOf({
      [PROBE_2]: [copy({ instanceId: "a", configEnvPrefix: "GLOBAL_PROBE_2" })],
    });

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.probeFindings({
        isPostgresConnected: true,
        isClickhouseConnected: true,
        isValkeyConnected: true,
        migrations: { pending: 0, failure: null },
        clickhouseDisks: [],
        queues: [],
        globalProbesBehind: await GlobalProbesBehind.read({
          withConfigEnvPrefix: true,
        }),
        version: {
          current: "18.3.0",
          latest: null,
          isUpdateAvailable: false,
          isUpdateCheckDisabled: false,
        },
        serverSetup: null,
      });

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return finding.fixSentence;
      }),
    ).toEqual(
      expect.arrayContaining([
        "Let the probe poll more devices at once, and give it the CPU to match: raise GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env.",
        "Give the probe more CPU and memory, or let it check more monitors at once: raise GLOBAL_PROBE_2_MONITORING_WORKERS in config.env.",
      ]),
    );
  });

  test("the master admins' notifications, which read without it, never read the copies", async () => {
    (ProbeService.findBy as unknown as Mock).mockResolvedValueOnce([
      behindProbe(PROBE_2, "Probe-2"),
    ] as never);

    const entries: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.read();

    expect(readCopies).not.toHaveBeenCalled();
    for (const behind of entries) {
      expect(behind).not.toHaveProperty("configEnvPrefix");
    }
  });
});

describe("whose settings a probe is set by, from its copies", () => {
  test("every copy heard from lately says the same: that one", async () => {
    expect(
      await prefixOf([
        copy({ instanceId: "a", configEnvPrefix: "GLOBAL_PROBE_2" }),
        copy({ instanceId: "b", configEnvPrefix: "GLOBAL_PROBE_2" }),
      ]),
    ).toBe("GLOBAL_PROBE_2");
  });

  test.each([
    ["no copy was heard from", []],
    [
      "one copy says none: run by hand, or from before it was reported",
      [
        copy({ instanceId: "a", configEnvPrefix: "GLOBAL_PROBE_2" }),
        copy({ instanceId: "b" }),
      ],
    ],
    [
      "its copies say different ones",
      [
        copy({ instanceId: "a", configEnvPrefix: "GLOBAL_PROBE_2" }),
        copy({ instanceId: "b", configEnvPrefix: "GLOBAL_PROBE_1" }),
      ],
    ],
    [
      "the one it says is not a probe's prefix",
      [copy({ instanceId: "a", configEnvPrefix: "GLOBAL_PROBE_2_X" })],
    ],
    [
      "the only copy that said one was last heard from too long ago",
      [
        copy({
          instanceId: "a",
          configEnvPrefix: "GLOBAL_PROBE_2",
          agoMs: LIVE_COPY_WITHIN_MS + 1000,
        }),
      ],
    ],
  ])(
    "OneUptime cannot tell when %s",
    async (_what: string, copies: Array<ProbeReplicaDiagnostics>) => {
      expect(await prefixOf(copies)).toBeUndefined();
    },
  );

  test("a copy last heard from too long ago - gone in a restart - does not count against the one running", async () => {
    expect(
      await prefixOf([
        copy({
          instanceId: "old",
          configEnvPrefix: "GLOBAL_PROBE_1",
          agoMs: LIVE_COPY_WITHIN_MS + 1000,
        }),
        copy({ instanceId: "new", configEnvPrefix: "GLOBAL_PROBE_2" }),
      ]),
    ).toBe("GLOBAL_PROBE_2");
  });

  test("an entry it cannot tell for is left as it was", async () => {
    copiesOf({});
    const behind: InstallationHealthProbeBehind = entry(
      PROBE_2,
      ProbeBehindWork.MonitorChecks,
    );

    const entries: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.withConfigEnvPrefixes({
        behind: [behind],
        now: NOW,
      });

    expect(entries).toEqual([behind]);
    expect(entries[0]).not.toHaveProperty("configEnvPrefix");
  });
});

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  DEFAULT_INSTALLATION_HEALTH_READERS,
  getInstallationHealthFacts,
  InstallationHealthReaders,
} from "../../API/AdminHealth";
import logger from "Common/Server/Utils/Logger";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { GlobalProbesDisconnected } from "Common/Types/Probe/GlobalProbesDisconnected";

/*
 * THE GLOBAL PROBES THAT STOPPED REPORTING, AS THE DOCTOR'S FACTS (#12953):
 * read from PostgreSQL beside whether the global probes are behind, only
 * while PostgreSQL answers, and a read that fails is said as not checked,
 * never as every probe reporting.
 */

const PROBE_1: string = "11111111-1111-4111-8111-111111111111";
const PROBE_2: string = "22222222-2222-4222-8222-222222222222";

// Probe-2 stopped at 11:54 UTC, while Probe-1 reports.
const STOPPED: GlobalProbesDisconnected = {
  disconnected: [
    {
      id: PROBE_2,
      name: "Probe-2",
      lastAlive: "2026-12-04T11:54:00.000Z",
      monitors: 15,
      unchecked: 12,
    },
  ],
  reporting: [{ id: PROBE_1, name: "Probe-1" }],
};

// A server with nothing else wrong.
const readers: (
  overrides?: Partial<InstallationHealthReaders>,
) => InstallationHealthReaders = (
  overrides: Partial<InstallationHealthReaders> = {},
): InstallationHealthReaders => {
  return {
    isPostgresConnected: async (): Promise<boolean> => {
      return true;
    },
    isClickhouseConnected: async (): Promise<boolean> => {
      return true;
    },
    isValkeyConnected: async (): Promise<boolean> => {
      return true;
    },
    migrations: async (): Promise<JSONObject> => {
      return {
        postgres: { connected: true, totalPending: 0, pendingMigrations: [] },
        dataMigrations: {
          connected: true,
          totalPending: 0,
          pendingMigrations: [],
        },
      };
    },
    clickhouseDisks: async (): Promise<
      InstallationHealthFacts["clickhouseDisks"]
    > => {
      return [];
    },
    queues: async (): Promise<JSONArray> => {
      return [];
    },
    latestVersion: async (): Promise<string | null> => {
      return null;
    },
    serverSetup: async () => {
      return { checks: [], openRequired: [], isHiddenForReader: false };
    },
    serverProducts: async () => {
      throw new Error("not read here");
    },
    globalProbesBehind: async () => {
      return [];
    },
    probeWorkRefusals: async () => {
      return null;
    },
    ...overrides,
  };
};

const idsOf: (facts: InstallationHealthFacts) => Array<string> = (
  facts: InstallationHealthFacts,
): Array<string> => {
  return InstallationHealthUtil.evaluate(facts).map(
    (finding: InstallationHealthFinding): string => {
      return `${finding.level} ${finding.id}`;
    },
  );
};

beforeEach(() => {
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the findings' facts", () => {
  test("OneUptime Health reads which global probes stopped reporting by default", () => {
    expect(
      DEFAULT_INSTALLATION_HEALTH_READERS.globalProbesDisconnected,
    ).toEqual(expect.any(Function));
  });

  test("are read while PostgreSQL answers, and a probe that stopped while another reports is a finding naming it", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalProbesDisconnected:
          async (): Promise<GlobalProbesDisconnected> => {
            return STOPPED;
          },
      }),
    );

    expect(facts.globalProbesDisconnected).toBe(STOPPED);
    expect(idsOf(facts)).toEqual([
      `${InstallationHealthLevel.Fix} ${InstallationHealthFindingId.GlobalProbeDisconnected}-${PROBE_2}`,
    ]);
    expect(InstallationHealthUtil.evaluate(facts)[0]!.sentence).toBe(
      "Global probe Probe-2 has not reported since 2026-12-04 11:54 UTC. 12 monitors are checked by no other probe, and 3 monitors are checked from fewer probes than set.",
    );
  });

  test("a read that fails is not checked, never every probe reporting", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalProbesDisconnected:
          async (): Promise<GlobalProbesDisconnected> => {
            throw new Error("relation MonitorProbe does not exist");
          },
      }),
    );

    expect(facts.globalProbesDisconnected).toBe(null);
    expect(idsOf(facts)).toEqual([
      `${InstallationHealthLevel.Warn} unchecked-global-probes`,
    ]);
    expect(InstallationHealthUtil.evaluate(facts)[0]!.sentence).toBe(
      "Could not be checked: relation MonitorProbe does not exist",
    );
    expect(logger.error).toHaveBeenCalledWith(
      "AdminHealth: could not read which global probes stopped reporting for the doctor",
    );
  });

  test("while PostgreSQL does not answer, it is not asked: PostgreSQL's own finding says why", async () => {
    let asked: boolean = false;

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        globalProbesDisconnected:
          async (): Promise<GlobalProbesDisconnected> => {
            asked = true;
            return STOPPED;
          },
      }),
    );

    expect(asked).toBe(false);
    expect(facts.globalProbesDisconnected).toBe(null);
    expect(
      InstallationHealthUtil.globalProbeDisconnectedFindings(facts),
    ).toEqual([]);
  });
});

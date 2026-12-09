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
import {
  ClockReading,
  ClockSource,
} from "Common/Types/InstallationHealth/ClockSkew";
import { JSONArray, JSONObject } from "Common/Types/JSON";

/*
 * EACH DATASTORE'S CLOCK AGAINST THE APP'S, AS THE DOCTOR'S FACTS (#12781):
 * read beside the other facts, only of the datastores that answer, and a
 * read that fails is said as not checked, never as clocks that agree.
 */

// The app 45 s ahead of PostgreSQL, and in step with Valkey.
const READINGS: Array<ClockReading> = [
  { source: ClockSource.Postgres, offsetMs: -45_000, roundTripMs: 3 },
  { source: ClockSource.Valkey, offsetMs: 1, roundTripMs: 1 },
];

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

beforeEach(() => {
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the findings' facts", () => {
  test("OneUptime Health reads the datastores' clocks by default", () => {
    expect(DEFAULT_INSTALLATION_HEALTH_READERS.clockReadings).toEqual(
      expect.any(Function),
    );
  });

  test("the clocks of the datastores that answer are read, and 45 s apart is a fix naming both", async () => {
    const askedFor: Array<Array<ClockSource>> = [];

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isClickhouseConnected: async (): Promise<boolean> => {
          return false;
        },
        clockReadings: async (
          sources: Array<ClockSource>,
        ): Promise<Array<ClockReading> | null> => {
          askedFor.push(sources);
          return READINGS;
        },
      }),
    );

    // ClickHouse does not answer, and queues share the one Valkey.
    expect(askedFor).toEqual([[ClockSource.Postgres, ClockSource.Valkey]]);
    expect(facts.clockReadings).toBe(READINGS);

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.clockFindings(facts);

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level, finding.values["datastore"]];
      }),
    ).toEqual([
      [
        InstallationHealthFindingId.ClockSkew,
        InstallationHealthLevel.Fix,
        "PostgreSQL",
      ],
    ]);
  });

  test("a separate queue Valkey's clock is read when it answers", async () => {
    const askedFor: Array<Array<ClockSource>> = [];

    await getInstallationHealthFacts(
      readers({
        isQueueValkeySeparate: (): boolean => {
          return true;
        },
        isQueueValkeyConnected: async (): Promise<boolean> => {
          return true;
        },
        clockReadings: async (
          sources: Array<ClockSource>,
        ): Promise<Array<ClockReading> | null> => {
          askedFor.push(sources);
          return [];
        },
      }),
    );

    expect(askedFor).toEqual([
      [
        ClockSource.Postgres,
        ClockSource.Clickhouse,
        ClockSource.Valkey,
        ClockSource.QueueValkey,
      ],
    ]);
  });

  test("a read that fails is not checked, never clocks that agree", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        clockReadings: async (): Promise<Array<ClockReading> | null> => {
          throw new Error("Connection terminated unexpectedly");
        },
      }),
    );

    expect(facts.clockReadings).toBe(null);
    expect(InstallationHealthUtil.clockFindings(facts)).toEqual([
      expect.objectContaining({
        id: InstallationHealthFindingId.ClockSkewUnchecked,
        level: InstallationHealthLevel.Warn,
      }),
    ]);
    expect(logger.error).toHaveBeenCalledWith(
      "AdminHealth: could not read the datastores' clocks for the doctor",
    );
  });

  test("while no datastore answers, no clock is read: their own findings say why", async () => {
    let asked: boolean = false;

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        isClickhouseConnected: async (): Promise<boolean> => {
          return false;
        },
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        clockReadings: async (): Promise<Array<ClockReading> | null> => {
          asked = true;
          return READINGS;
        },
      }),
    );

    expect(asked).toBe(false);
    expect(facts.clockReadings).toBeUndefined();
    expect(InstallationHealthUtil.clockFindings(facts)).toEqual([]);
  });
});

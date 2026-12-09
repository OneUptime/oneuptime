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
import { InstallationHealthPostgresDiskFullWrite } from "Common/Types/InstallationHealth/PostgresDisk";
import { JSONArray, JSONObject } from "Common/Types/JSON";

/*
 * A WRITE POSTGRESQL REFUSED FOR ITS DISK, AS THE DOCTOR'S FACTS (#12766):
 * read from what the processes it refused wrote to Valkey, while Valkey
 * answers, whether PostgreSQL does or not - it is what says why PostgreSQL
 * stopped.
 */

const REFUSED: InstallationHealthPostgresDiskFullWrite = {
  at: "2026-12-05T09:58:00.000Z",
  error: 'could not extend file "base/16384/2619": No space left on device',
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

beforeEach(() => {
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a write PostgreSQL refused for its disk, in the doctor's facts", () => {
  test("OneUptime Health reads it by default", () => {
    expect(DEFAULT_INSTALLATION_HEALTH_READERS.postgresDiskFullWrite).toEqual(
      expect.any(Function),
    );
  });

  test("read while Valkey answers: PostgreSQL's disk is a finding to fix", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        postgresDiskFullWrite:
          async (): Promise<InstallationHealthPostgresDiskFullWrite | null> => {
            return REFUSED;
          },
      }),
    );

    expect(facts.postgresDiskFullWrite).toBe(REFUSED);
    expect(
      InstallationHealthUtil.evaluate(facts)
        .filter((finding: InstallationHealthFinding): boolean => {
          return finding.id === InstallationHealthFindingId.PostgresDisk;
        })
        .map((finding: InstallationHealthFinding) => {
          return finding.level;
        }),
    ).toEqual([InstallationHealthLevel.Fix]);
  });

  test("read while PostgreSQL does not answer, which it says why", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        postgresDiskFullWrite:
          async (): Promise<InstallationHealthPostgresDiskFullWrite | null> => {
            return REFUSED;
          },
      }),
    );

    expect(facts.postgresDiskFullWrite).toBe(REFUSED);
    expect(
      InstallationHealthUtil.evaluate(facts).find(
        (finding: InstallationHealthFinding): boolean => {
          return finding.id === InstallationHealthFindingId.Postgres;
        },
      )?.sentence,
    ).toContain("because its disk is full");
  });

  test("while Valkey does not answer, it is not asked", async () => {
    let asked: boolean = false;

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        postgresDiskFullWrite:
          async (): Promise<InstallationHealthPostgresDiskFullWrite | null> => {
            asked = true;
            return REFUSED;
          },
      }),
    );

    expect(asked).toBe(false);
    expect(facts.postgresDiskFullWrite).toBeUndefined();
  });
});

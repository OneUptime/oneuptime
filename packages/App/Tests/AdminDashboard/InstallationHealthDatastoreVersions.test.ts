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
import {
  DatastoresAnswering,
  readDatastoreVersions,
} from "Common/Server/Utils/InstanceHealth/DatastoreVersions";
import logger from "Common/Server/Utils/Logger";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { InstallationHealthDatastoreVersions } from "Common/Types/InstallationHealth/DatastoreVersionHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { ProbeWorkRefusals } from "Common/Types/Probe/ProbeWorkRefusals";
import { ServerProductsAnswer } from "Common/Types/Product/ServerProductsAnswer";
import { ServerSetupChecklistAnswer } from "Common/Types/ServerSetup/ServerSetupChecklist";

/*
 * THE DOCTOR READS WHAT EACH DATASTORE RUNS (#12893).
 *
 * The version PostgreSQL, ClickHouse and Valkey each say they run, asked of
 * those that answered OneUptime Health's ping, so OneUptime Health - the
 * Admin Dashboard, npm run doctor, diagnose.sh - compares them with the
 * versions OneUptime runs on. A read that fails is none: nothing is said.
 */

// PostgreSQL 15, as Docker Compose runs it, read once its end of life is near.
const POSTGRES_15: InstallationHealthDatastoreVersions = {
  postgres: "15.10 (Debian 15.10-1.pgdg120+1)",
  clickhouse: null,
  valkey: "9.1.0",
  readOn: "2027-06-01",
};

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
      return false;
    },
    isValkeyConnected: async (): Promise<boolean> => {
      return true;
    },
    migrations: async (): Promise<JSONObject> => {
      return {};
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
    serverSetup: async (): Promise<ServerSetupChecklistAnswer> => {
      return { checks: [], openRequired: [], isHiddenForReader: false };
    },
    serverProducts: async (): Promise<ServerProductsAnswer> => {
      throw new Error("not needed here");
    },
    globalProbesBehind: async () => {
      return [];
    },
    probeWorkRefusals: async (): Promise<ProbeWorkRefusals | null> => {
      return { replicas: [], replicasReporting: 1 };
    },
    ...overrides,
  };
};

const versionFindings: (
  facts: InstallationHealthFacts,
) => Array<InstallationHealthFinding> = (
  facts: InstallationHealthFacts,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(facts).filter(
    (finding: InstallationHealthFinding): boolean => {
      return finding.id.startsWith("datastore-version-");
    },
  );
};

describe("what each datastore runs", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the server reads it from the datastores themselves", () => {
    expect(DEFAULT_INSTALLATION_HEALTH_READERS.datastoreVersions).toBe(
      readDatastoreVersions,
    );
  });

  test("is asked of the datastores that answered, and its end of life is a warning", async () => {
    const asked: Array<DatastoresAnswering> = [];

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        datastoreVersions: async (
          answering: DatastoresAnswering,
        ): Promise<InstallationHealthDatastoreVersions> => {
          asked.push(answering);
          return POSTGRES_15;
        },
      }),
    );

    expect(asked).toEqual([
      { postgres: true, clickhouse: false, valkey: true },
    ]);
    expect(facts.datastoreVersions).toEqual(POSTGRES_15);

    const findings: Array<InstallationHealthFinding> = versionFindings(facts);

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: `${InstallationHealthFindingId.DatastoreVersionEndOfLife}-postgresql`,
      level: InstallationHealthLevel.Warn,
      values: { datastore: "PostgreSQL", version: "15", date: "2027-11-11" },
    });
  });

  test("is not asked while no datastore answers", async () => {
    let wasAsked: boolean = false;

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        datastoreVersions:
          async (): Promise<InstallationHealthDatastoreVersions> => {
            wasAsked = true;
            return POSTGRES_15;
          },
      }),
    );

    expect(wasAsked).toBe(false);
    expect(facts.datastoreVersions).toBeNull();
    expect(versionFindings(facts)).toEqual([]);
  });

  test("a read that fails is none, and is logged: never a finding", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        datastoreVersions:
          async (): Promise<InstallationHealthDatastoreVersions> => {
            throw new Error("PostgreSQL went away");
          },
      }),
    );

    expect(facts.datastoreVersions).toBeNull();
    expect(versionFindings(facts)).toEqual([]);
    expect(logger.error).toHaveBeenCalledWith(
      "AdminHealth: could not read the datastores' versions for the doctor",
    );
  });
});

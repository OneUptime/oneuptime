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
import {
  TelemetryIngestRefusalSignal,
  TelemetryIngestRefusals,
} from "Common/Types/Telemetry/TelemetryIngestRefusals";

/*
 * THE TELEMETRY ONEUPTIME REFUSES NOW, AS THE DOCTOR'S FACTS (#12764):
 * read from what every process that takes telemetry writes to Valkey, only
 * while Valkey answers, and a read that fails is said as not checked, never
 * as nothing refused.
 */

const ACME: string = "863451e2-ca8c-4511-9e8b-322596eea195";

// One project's logs refused by the processes that take telemetry.
const REFUSALS: TelemetryIngestRefusals = {
  valkeyMemoryLimitPercent: 85,
  projectQueueLimit: 10_000,
  isRead: true,
  refusingAll: null,
  projects: [
    {
      projectId: ACME,
      projectName: "Acme",
      signal: TelemetryIngestRefusalSignal.Logs,
      estimatedQueuedBatches: 25_000,
      projectQueueLimit: 10_000,
    },
  ],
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

describe("the findings' facts", () => {
  test("OneUptime Health reads what the processes refuse by default", () => {
    expect(DEFAULT_INSTALLATION_HEALTH_READERS.telemetryIngestRefusals).toEqual(
      expect.any(Function),
    );
  });

  test("are read while Valkey answers, and a refused project is a finding naming it", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        telemetryIngestRefusals:
          async (): Promise<TelemetryIngestRefusals | null> => {
            return REFUSALS;
          },
      }),
    );

    expect(facts.telemetryIngestRefusals).toBe(REFUSALS);

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(facts);

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level, finding.values["project"]];
      }),
    ).toEqual([
      [
        `telemetry-refused-project-${ACME}-logs`,
        InstallationHealthLevel.Warn,
        "Acme",
      ],
    ]);
  });

  test("a read that fails is not checked, never nothing refused", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        telemetryIngestRefusals:
          async (): Promise<TelemetryIngestRefusals | null> => {
            throw new Error("Connection is closed.");
          },
      }),
    );

    expect(facts.telemetryIngestRefusals).toBe(null);
    expect(InstallationHealthUtil.telemetryRefusedFindings(facts)).toEqual([
      expect.objectContaining({
        id: InstallationHealthFindingId.TelemetryRefusedUnchecked,
        level: InstallationHealthLevel.Warn,
      }),
    ]);
    expect(logger.error).toHaveBeenCalledWith(
      "AdminHealth: could not read the telemetry OneUptime refuses for the doctor",
    );
  });

  test("while Valkey does not answer, it is not asked: Valkey's own finding says why", async () => {
    let asked: boolean = false;

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        telemetryIngestRefusals:
          async (): Promise<TelemetryIngestRefusals | null> => {
            asked = true;
            return REFUSALS;
          },
      }),
    );

    expect(asked).toBe(false);
    expect(facts.telemetryIngestRefusals).toBeUndefined();
    expect(InstallationHealthUtil.telemetryRefusedFindings(facts)).toEqual([]);
  });
});

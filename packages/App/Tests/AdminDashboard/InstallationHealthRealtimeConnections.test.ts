import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import {
  DEFAULT_INSTALLATION_HEALTH_READERS,
  getInstallationHealthFacts,
  InstallationHealthReaders,
} from "../../API/AdminHealth";
import RealtimeConnectionErrors from "Common/Server/Utils/Realtime/RealtimeConnectionErrors";
import logger from "Common/Server/Utils/Logger";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { ProbeWorkRefusals } from "Common/Types/Probe/ProbeWorkRefusals";
import RealtimeConnectionErrorsUtil, {
  RealtimeConnectionErrorCounts,
} from "Common/Types/Realtime/RealtimeConnectionErrors";
import { ServerProductsAnswer } from "Common/Types/Product/ServerProductsAnswer";
import { ServerSetupChecklistAnswer } from "Common/Types/ServerSetup/ServerSetupChecklist";

/*
 * THE DOCTOR READS THE LIVE UPDATES CONNECTIONS THE APP SERVERS REFUSED (#12776).
 *
 * Every App server counts them in Valkey; the doctor - the Admin
 * Dashboard's What needs attention, `npm run doctor`, diagnose.sh and the
 * support bundle - reads the last hour's, while Valkey answers. A read that
 * fails is none: it never says there were none, and never says there were
 * many.
 */

const MANY: RealtimeConnectionErrorCounts = RealtimeConnectionErrorsUtil.add([
  { "upgrade-not-forwarded": 150, "unknown-session": 4 },
]);

const readers: (
  overrides?: Partial<InstallationHealthReaders>,
) => InstallationHealthReaders = (
  overrides: Partial<InstallationHealthReaders> = {},
): InstallationHealthReaders => {
  return {
    isPostgresConnected: async (): Promise<boolean> => {
      return false;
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
      throw new Error("not read while PostgreSQL is down");
    },
    serverProducts: async (): Promise<ServerProductsAnswer> => {
      throw new Error("not read while PostgreSQL is down");
    },
    globalProbesBehind: async () => {
      return [];
    },
    probeWorkRefusals: async (): Promise<ProbeWorkRefusals | null> => {
      return { replicas: [], replicasReporting: 1 };
    },
    realtimeConnectionErrors:
      async (): Promise<RealtimeConnectionErrorCounts | null> => {
        return MANY;
      },
    ...overrides,
  };
};

const realtimeFindings: (
  facts: InstallationHealthFacts,
) => Array<InstallationHealthFinding> = (
  facts: InstallationHealthFacts,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(facts).filter(
    (finding: InstallationHealthFinding): boolean => {
      return (
        finding.id === InstallationHealthFindingId.RealtimeConnectionErrors
      );
    },
  );
};

describe("the live updates connections the App servers refused", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("are read while Valkey answers, and many are a warning", async () => {
    const facts: InstallationHealthFacts =
      await getInstallationHealthFacts(readers());

    expect(facts.realtimeConnectionErrors).toEqual(MANY);

    const findings: Array<InstallationHealthFinding> = realtimeFindings(facts);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.sentence).toContain(
      "154 live updates connections to /realtime/ failed in the last hour, most of them WebSocket requests that reached OneUptime without their Upgrade header",
    );
  });

  test("are not asked for while Valkey does not answer", async () => {
    let asked: boolean = false;

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        realtimeConnectionErrors:
          async (): Promise<RealtimeConnectionErrorCounts | null> => {
            asked = true;
            return MANY;
          },
      }),
    );

    expect(asked).toBe(false);
    expect(facts.realtimeConnectionErrors).toBeNull();
    expect(realtimeFindings(facts)).toEqual([]);
  });

  test("a read that fails is none, and is logged: never a finding either way", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        realtimeConnectionErrors:
          async (): Promise<RealtimeConnectionErrorCounts | null> => {
            throw new Error("Valkey is unreachable");
          },
      }),
    );

    expect(facts.realtimeConnectionErrors).toBeNull();
    expect(realtimeFindings(facts)).toEqual([]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("the doctor's own reader reads what every App server counted", async () => {
    const read: SpyInstance = jest
      .spyOn(RealtimeConnectionErrors, "read")
      .mockResolvedValue(MANY);

    expect(
      await DEFAULT_INSTALLATION_HEALTH_READERS.realtimeConnectionErrors!(),
    ).toEqual(MANY);
    expect(read).toHaveBeenCalledTimes(1);
  });
});

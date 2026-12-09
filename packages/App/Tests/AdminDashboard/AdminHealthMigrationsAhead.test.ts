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
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import SchemaMigrationList from "Common/Server/Infrastructure/Postgres/SchemaMigrationList";
import logger from "Common/Server/Utils/Logger";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { ServerSetupChecklistAnswer } from "Common/Types/ServerSetup/ServerSetupChecklist";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

/*
 * A database a newer OneUptime migrated, on the Health page and in POST
 * /api/admin/health/doctor (#12775): a row in the migrations table this
 * build does not define, later than its newest, is named with how many,
 * and the newer version that ran on it from when, where it recorded that
 * in DataMigrations. Read from the rows the migrations status reads anyway.
 */

const DEFINED: Array<string> = [
  "InitialMigration1717605043663",
  "AddRecordCreatedBy1809187400000",
];

const APPLIED: Array<{ name: string; timestamp: string }> = DEFINED.map(
  (name: string): { name: string; timestamp: string } => {
    return { name: name, timestamp: name.slice(-13) };
  },
);

let queries: Array<string> = [];

const useDatabase: (data: {
  migrations: Array<{ name: string; timestamp: string }>;
  dataMigrations: Array<{ name: string; executedAt: string | Date | null }>;
}) => void = (data: {
  migrations: Array<{ name: string; timestamp: string }>;
  dataMigrations: Array<{ name: string; executedAt: string | Date | null }>;
}): void => {
  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
    query: async (sql: string): Promise<unknown> => {
      queries.push(sql.replace(/\s+/g, " ").trim());

      if (sql.includes("FROM migrations")) {
        return data.migrations;
      }

      if (sql.includes('FROM "DataMigrations"')) {
        return data.dataMigrations;
      }

      return [];
    },
  } as unknown as ReturnType<typeof PostgresAppInstance.getDataSource>);
};

const readers: (migrations: JSONObject) => InstallationHealthReaders = (
  migrations: JSONObject,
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
      return migrations;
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
  } as InstallationHealthReaders;
};

const aheadFinding: (
  facts: InstallationHealthFacts,
) => InstallationHealthFinding | undefined = (
  facts: InstallationHealthFacts,
): InstallationHealthFinding | undefined => {
  return InstallationHealthUtil.databaseAheadFindings(facts)[0];
};

beforeEach(() => {
  queries = [];
  jest.spyOn(SchemaMigrationList, "getNames").mockResolvedValue([...DEFINED]);
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the migrations status", () => {
  test("in a normal state: nothing ahead, no finding, and no query the status did not run before", async () => {
    useDatabase({
      migrations: APPLIED,
      dataMigrations: [
        {
          name: "MigratedBy:1809187400000:14.0.108",
          executedAt: "2026-11-01T10:00:00.000Z",
        },
      ],
    });

    const status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    expect((status["postgres"] as JSONObject)["migrationsAhead"]).toEqual([]);
    expect((status["dataMigrations"] as JSONObject)["migratedBy"]).toBe(null);

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers(status),
    );

    // The facts as before it: no "ahead" at all.
    expect(facts.migrations).not.toHaveProperty("ahead");
    expect(aheadFinding(facts)).toBe(undefined);
    // The two statuses read at once: in either order.
    expect(
      queries
        .filter((sql: string): boolean => {
          return !sql.includes('FROM "MigrationFailure"');
        })
        .sort(),
    ).toEqual([
      'SELECT name, "executedAt" FROM "DataMigrations" WHERE executed = true',
      "SELECT name, timestamp FROM migrations ORDER BY timestamp ASC",
    ]);
  });

  test("a row this build does not define: how many, and the newer version that ran on it from when", async () => {
    useDatabase({
      migrations: [
        ...APPLIED,
        { name: "AddProbeRegion1809250000000", timestamp: "1809250000000" },
        { name: "AddMonitorNotes1809300000000", timestamp: "1809300000000" },
      ],
      dataMigrations: [
        {
          name: "MigratedBy:1809187400000:14.0.108",
          executedAt: "2026-11-01T10:00:00.000Z",
        },
        {
          name: "MigratedBy:1809300000000:14.0.110",
          executedAt: new Date("2026-12-02T09:30:00.000Z"),
        },
      ],
    });

    const status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    expect((status["postgres"] as JSONObject)["migrationsAhead"]).toEqual([
      "AddProbeRegion1809250000000",
      "AddMonitorNotes1809300000000",
    ]);
    // Nothing this build ships is pending: the card still says it is up to date.
    expect((status["postgres"] as JSONObject)["isUpToDate"]).toBe(true);

    const finding: InstallationHealthFinding | undefined = aheadFinding(
      await getInstallationHealthFacts(readers(status)),
    );

    expect(finding?.id).toBe(InstallationHealthFindingId.DatabaseNewerThanApp);
    expect(finding?.sentence).toBe(
      "The database was migrated by a newer version of OneUptime than this one: it has 2 migrations this version does not know, and OneUptime 14.0.110 ran on it from 2026-12-02 09:30 UTC.",
    );
  });

  test("a database a version from before the records migrated: how many, without which or when", async () => {
    useDatabase({
      migrations: [
        ...APPLIED,
        { name: "AddMonitorNotes1809300000000", timestamp: "1809300000000" },
      ],
      dataMigrations: [
        {
          name: "ClearStoredLogScreenshots:Alert",
          executedAt: "2026-12-03T00:00:00.000Z",
        },
      ],
    });

    const finding: InstallationHealthFinding | undefined = aheadFinding(
      await getInstallationHealthFacts(
        readers(await DEFAULT_INSTALLATION_HEALTH_READERS.migrations()),
      ),
    );

    expect(finding?.sentence).toBe(
      "The database was migrated by a newer version of OneUptime than this one: it has 1 migration this version does not know.",
    );
  });
});

describe("why a migration failed, in words (#13393)", () => {
  test("a failed attempt's error and stack, and why a status could not be read, keep the word after a keyword, with the secret out", async () => {
    const stack: (message: string) => string = (message: string): string => {
      return `Error: ${message}\n    at migrate (Migration.ts:1:1)`;
    };
    let isReadable: boolean = true;

    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      query: async (sql: string): Promise<unknown> => {
        if (sql.includes('FROM "MigrationFailure"')) {
          return [
            {
              migrationName: "AddRecordCreatedBy1809187400000",
              errorMessage: MESSAGE_WITH_A_SECRET,
              errorStack: stack(MESSAGE_WITH_A_SECRET),
              attemptedAt: "2026-12-04T09:00:00.000Z",
              hostName: "oneuptime-app-1",
              appVersion: "14.0.108",
            },
          ];
        }

        if (!isReadable) {
          throw new Error(MESSAGE_WITH_A_SECRET);
        }

        return sql.includes("FROM migrations") ? APPLIED : [];
      },
    } as unknown as ReturnType<typeof PostgresAppInstance.getDataSource>);

    let status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    for (const kind of ["postgres", "dataMigrations"]) {
      expect(
        ((status[kind] as JSONObject)["recentFailures"] as JSONArray)[0],
      ).toMatchObject({
        errorMessage: MESSAGE_WITH_A_SECRET_SCRUBBED,
        errorStack: stack(MESSAGE_WITH_A_SECRET_SCRUBBED),
      });
    }

    isReadable = false;
    status = await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    expect((status["postgres"] as JSONObject)["error"]).toBe(
      MESSAGE_WITH_A_SECRET_SCRUBBED,
    );
    expect((status["dataMigrations"] as JSONObject)["error"]).toBe(
      MESSAGE_WITH_A_SECRET_SCRUBBED,
    );
  });
});

/*
 * A failed attempt's stack on the Health page: each frame keeps where it
 * ran, though its function is named ...Token, and "Bearer token" its words
 * (#13400); the password of the ClickHouse statement its error quotes is
 * hidden, whatever its type (#13399).
 */
describe("why a migration failed: the frames of its stack, and the statement it quotes with its password out", () => {
  test("a frame's location and the word after Bearer are kept, the password of IDENTIFIED WITH sha256_password BY is hidden", async () => {
    const message: (password: string) => string = (
      password: string,
    ): string => {
      return `Code: 516. DB::Exception: CREATE USER app IDENTIFIED WITH sha256_password BY ${password}: a Bearer token is required`;
    };
    const stack: (password: string) => string = (password: string): string => {
      return [
        `Error: ${message(password)}`,
        "    at validateToken (/usr/src/app/Server/Utils/Auth.js:12:7)",
        "    at async Object.getAccessToken (node:internal/process/task_queues:95:5)",
      ].join("\n");
    };

    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      query: async (sql: string): Promise<unknown> => {
        if (sql.includes('FROM "MigrationFailure"')) {
          return [
            {
              migrationName: "AddRecordCreatedBy1809187400000",
              errorMessage: message("'hunter2'"),
              errorStack: stack("'hunter2'"),
              attemptedAt: "2026-12-04T09:00:00.000Z",
              hostName: "oneuptime-app-1",
              appVersion: "14.0.108",
            },
          ];
        }

        return sql.includes("FROM migrations") ? APPLIED : [];
      },
    } as unknown as ReturnType<typeof PostgresAppInstance.getDataSource>);

    const status: JSONObject =
      await DEFAULT_INSTALLATION_HEALTH_READERS.migrations();

    for (const kind of ["postgres", "dataMigrations"]) {
      expect(
        ((status[kind] as JSONObject)["recentFailures"] as JSONArray)[0],
      ).toMatchObject({
        errorMessage: message("'***REDACTED***'"),
        errorStack: stack("'***REDACTED***'"),
      });
    }
  });
});

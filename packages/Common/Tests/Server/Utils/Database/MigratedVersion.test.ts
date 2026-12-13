import MigratedVersion, {
  MajorVersionJump,
  MajorVersionRefusal,
  MajorVersionSkipError,
  UPGRADING_DOCS_URL,
} from "../../../../Server/Utils/Database/MigratedVersion";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import path from "path";
import { DataSource, DataSourceOptions } from "typeorm";

/*
 * One major version at a time, on Kubernetes too (#12864).
 *
 * `npm run update` refuses an upgrade across several major versions under
 * Docker Compose; helm upgrade checked nothing, and the migrate Job ran
 * whatever the new image carried. The Job now reads the version this
 * database is migrated to and refuses such an upgrade before it migrates
 * anything, with the steps to take, unless ONEUPTIME_ALLOW_MAJOR_SKIP
 * (migrate.allowMajorSkip) is set. What these pin, with the database stubbed:
 *
 *  - versions are read as npm run update reads them, with its chain of steps;
 *  - what a refusal says to run: the Helm chart's in a Kubernetes pod, npm
 *    run upgrade's on Docker Compose, which runs the check too (#13238);
 *  - one major at a time, minor and patch upgrades, going back, a new
 *    installation and a version that names none all go through;
 *  - the record is read on a connection of its own, closed again, and is
 *    null, silently, before the table or the column exists;
 *  - the record only moves forward, and a failure to write it never fails
 *    the boot that finished the migrations.
 */

type Query = { sql: string; parameters: Array<unknown> };

const ZERO_ID: string = ObjectID.getZeroObjectID().toString();

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const updateScript: {
  parseMajorVersion: (version: string | null | undefined) => number | null;
  checkMajorVersionJump: (
    currentVersion: string,
    targetVersion: string,
    allowMajorSkip: boolean,
  ) => { blocked: boolean; message: string | null; steps: Array<string> };
} = require(
  path.join(__dirname, "../../../../../..", "Scripts/Install/Update.js"),
);
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

const MAJORS: Array<[string | null | undefined, number | null]> = [
  ["18.3.0", 18],
  ["v18.3.0", 18],
  ["V18.3.0", 18],
  ["enterprise-18.3.0", 18],
  ["18.3", 18],
  ["  17.0.1  ", 17],
  ["release", null],
  ["enterprise-release", null],
  ["unknown", null],
  ["0.4.0", null],
  ["", null],
  [null, null],
  [undefined, null],
];

const NEWER: Array<[string, string | null, boolean]> = [
  ["18.3.1", "18.3.0", true],
  ["18.4.0", "18.3.9", true],
  ["19.0.0", "enterprise-18.9.9", true],
  ["18.0", "17.99.99", true],
  ["18.3.0", null, true],
  ["18.3.0", "unknown", true],
  ["18.3.0", "18.3.0", false],
  ["enterprise-18.3.0", "18.3.0", false],
  ["18.2.9", "18.3.0", false],
  ["release", "18.3.0", false],
  ["release", null, false],
];

const ALLOW_SKIP: Array<[string | undefined, boolean]> = [
  ["true", true],
  ["TRUE ", true],
  ["1", true],
  ["yes", true],
  ["false", false],
  ["0", false],
  ["", false],
  [undefined, false],
];

const UNCHECKED: Array<[string | null, string]> = [
  ["18.0.0", "18.3.0"],
  ["18.3.0", "18.3.0"],
  ["18.3.0", "16.0.0"],
  [null, "18.3.0"],
  ["release", "18.3.0"],
  ["16.0.0", "unknown"],
];

let warn: SpyInstance<(...args: Array<unknown>) => void>;

function warned(): Array<string> {
  return warn.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

beforeEach(() => {
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  }) as unknown as SpyInstance<(...args: Array<unknown>) => void>;
});

afterEach(() => {
  jest.restoreAllMocks();
  delete process.env["ONEUPTIME_ALLOW_MAJOR_SKIP"];
});

describe("reading versions", () => {
  test.each(MAJORS)(
    "%j is major %j, as npm run update reads it",
    (version: string | null | undefined, major: number | null) => {
      expect(MigratedVersion.parseMajorVersion(version)).toBe(major);
      expect(updateScript.parseMajorVersion(version)).toBe(major);
    },
  );

  test.each(NEWER)(
    "%j is newer than %j: %j",
    (version: string, than: string | null, newer: boolean) => {
      expect(MigratedVersion.isNewer(version, than)).toBe(newer);
    },
  );

  test.each(ALLOW_SKIP)(
    "ONEUPTIME_ALLOW_MAJOR_SKIP=%j allows a skip: %j",
    (value: string | undefined, allowed: boolean) => {
      expect(
        MigratedVersion.isMajorSkipAllowed({
          ONEUPTIME_ALLOW_MAJOR_SKIP: value,
        }),
      ).toBe(allowed);
    },
  );
});

describe("an upgrade from the version the database is migrated to", () => {
  test("refuses a skip, with the steps npm run update gives", () => {
    const jump: MajorVersionJump = MigratedVersion.checkMajorVersionJump({
      migratedVersion: "16.2.0",
      targetVersion: "18.3.0",
      allowMajorSkip: false,
      onKubernetes: true,
    });

    expect(jump).toEqual({
      blocked: true,
      message: `Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 16.2.0, and this is 18.3.0. Upgrade one major version at a time (v16 -> v17 -> v18) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (v17, v18) with helm upgrade --version, and let its migrate Job finish between steps. Nothing was migrated. See ${UPGRADING_DOCS_URL}. To override this safety check anyway, set migrate.allowMajorSkip: true for this one upgrade (ONEUPTIME_ALLOW_MAJOR_SKIP=true on the migrate Job), with a verified database backup.`,
      warning: null,
    });

    const compose: { message: string | null; steps: Array<string> } =
      updateScript.checkMajorVersionJump("16.2.0", "18.3.0", false);

    // npm run update refuses the same skip (#12882), and the Job names the releases it would take in turn.
    expect(compose.message).toContain("skipping 17");
    expect(jump.message).toContain(`(${compose.steps.join(", ")})`);
  });

  /*
   * On Docker Compose, npm run upgrade runs the same check in a one-off
   * app container (#13238): what it says to run is npm run upgrade's, which
   * takes each major version's newest release by its major, not the Helm
   * chart's values, which that server has none of.
   */
  test("refuses a skip on Docker Compose with npm run upgrade's commands, not the Helm chart's (#13238)", () => {
    const jump: MajorVersionJump = MigratedVersion.checkMajorVersionJump({
      migratedVersion: "16.2.0",
      targetVersion: "18.3.0",
      allowMajorSkip: false,
      onKubernetes: false,
    });

    expect(jump).toEqual({
      blocked: true,
      message: `Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 16.2.0, and this is 18.3.0. Upgrade one major version at a time (v16 -> v17 -> v18) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (v17, v18) with ONEUPTIME_UPDATE_TO=17 npm run upgrade, then ONEUPTIME_UPDATE_TO=18 npm run upgrade. Nothing was migrated. See ${UPGRADING_DOCS_URL}. To override this safety check anyway, with a verified database backup, run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade.`,
      warning: null,
    });
    expect(jump.message).not.toContain("helm");
    expect(jump.message).not.toContain("migrate.allowMajorSkip");
    expect(jump.message).not.toContain("migrate Job");
  });

  test("lets one major at a time through, pointing at its notes", () => {
    const jump: MajorVersionJump = MigratedVersion.checkMajorVersionJump({
      migratedVersion: "17.9.2",
      targetVersion: "enterprise-18.0.0",
      allowMajorSkip: false,
      onKubernetes: true,
    });

    expect(jump).toEqual({
      blocked: false,
      message: null,
      warning: `Upgrading to a new major version (17.9.2 -> enterprise-18.0.0). Its notes say what it asks of you: ${UPGRADING_DOCS_URL}`,
    });
  });

  test("lets a skip through on purpose, saying so", () => {
    const jump: MajorVersionJump = MigratedVersion.checkMajorVersionJump({
      migratedVersion: "15.0.0",
      targetVersion: "18.3.0",
      allowMajorSkip: true,
      onKubernetes: true,
    });

    expect(jump).toEqual({
      blocked: false,
      message: null,
      warning:
        "Skipping multiple major versions (15.0.0 -> 18.3.0: v15 -> v16 -> v17 -> v18) because migrate.allowMajorSkip / ONEUPTIME_ALLOW_MAJOR_SKIP=true is set. Ensure you have a verified database backup first.",
    });

    // On Docker Compose, the variable npm run upgrade was run with (#13238).
    expect(
      MigratedVersion.checkMajorVersionJump({
        migratedVersion: "15.0.0",
        targetVersion: "18.3.0",
        allowMajorSkip: true,
        onKubernetes: false,
      }).warning,
    ).toBe(
      "Skipping multiple major versions (15.0.0 -> 18.3.0: v15 -> v16 -> v17 -> v18) because ONEUPTIME_ALLOW_MAJOR_SKIP=true is set. Ensure you have a verified database backup first.",
    );
  });

  test.each(UNCHECKED)(
    "from %j to %j says nothing",
    (migratedVersion: string | null, targetVersion: string) => {
      for (const onKubernetes of [true, false]) {
        expect(
          MigratedVersion.checkMajorVersionJump({
            migratedVersion: migratedVersion,
            targetVersion: targetVersion,
            allowMajorSkip: false,
            onKubernetes: onKubernetes,
          }),
        ).toEqual({ blocked: false, message: null, warning: null });
      }
    },
  );
});

describe("the migrate Job's check, before it migrates anything", () => {
  const OPTIONS: DataSourceOptions = {
    type: "postgres",
    host: "db",
  } as DataSourceOptions;

  let read: SpyInstance<(options: DataSourceOptions) => Promise<string | null>>;

  function readsAs(version: string | null): void {
    read = jest
      .spyOn(MigratedVersion, "read")
      .mockResolvedValue(version) as unknown as SpyInstance<
      (options: DataSourceOptions) => Promise<string | null>
    >;
  }

  test("refuses a skip with the steps, reading the record with the options it is given", async () => {
    readsAs("16.2.0");

    const refusal: Promise<void> = MigratedVersion.refuseMajorVersionSkip({
      options: OPTIONS,
      targetVersion: "18.3.0",
      allowMajorSkip: false,
    });

    await expect(refusal).rejects.toBeInstanceOf(MajorVersionSkipError);
    await expect(refusal).rejects.toThrow(
      "Upgrade one major version at a time (v16 -> v17 -> v18)",
    );
    expect(read).toHaveBeenCalledWith(OPTIONS);
  });

  /*
   * Where it runs says what to run (#13238): the Helm chart's values in a
   * Kubernetes pod, which is handed the API server's address; npm run
   * upgrade in npm run upgrade's one-off container on Docker Compose.
   */
  test("names the Helm chart's values in a Kubernetes pod, and npm run upgrade anywhere else (#13238)", async () => {
    const given: Record<string, string | undefined> = {
      KUBERNETES_SERVICE_HOST: process.env["KUBERNETES_SERVICE_HOST"],
      POD_NAME: process.env["POD_NAME"],
    };
    const refusal: () => Promise<void> = (): Promise<void> => {
      return MigratedVersion.refuseMajorVersionSkip({
        options: OPTIONS,
        targetVersion: "18.3.0",
        allowMajorSkip: false,
      });
    };

    readsAs("16.2.0");

    try {
      delete process.env["KUBERNETES_SERVICE_HOST"];
      delete process.env["POD_NAME"];
      await expect(refusal()).rejects.toThrow(
        "with ONEUPTIME_UPDATE_TO=17 npm run upgrade, then ONEUPTIME_UPDATE_TO=18 npm run upgrade.",
      );
      await expect(refusal()).rejects.toThrow(
        "run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade.",
      );

      process.env["KUBERNETES_SERVICE_HOST"] = "10.96.0.1";
      await expect(refusal()).rejects.toThrow(
        "set migrate.allowMajorSkip: true for this one upgrade",
      );
    } finally {
      for (const name of Object.keys(given)) {
        if (given[name] === undefined) {
          delete process.env[name];
        } else {
          process.env[name] = given[name];
        }
      }
    }
  });

  test("lets ONEUPTIME_ALLOW_MAJOR_SKIP through, with a warning", async () => {
    readsAs("16.2.0");
    process.env["ONEUPTIME_ALLOW_MAJOR_SKIP"] = "true";

    await expect(
      MigratedVersion.refuseMajorVersionSkip({
        options: OPTIONS,
        targetVersion: "18.3.0",
      }),
    ).resolves.toBeUndefined();
    expect(warned()[0]).toContain(
      "Skipping multiple major versions (16.2.0 -> 18.3.0",
    );
  });

  test("lets one major at a time through, with a word on its notes", async () => {
    readsAs("17.9.2");

    await expect(
      MigratedVersion.refuseMajorVersionSkip({
        options: OPTIONS,
        targetVersion: "18.3.0",
        allowMajorSkip: false,
      }),
    ).resolves.toBeUndefined();
    expect(warned()[0]).toContain(
      "Upgrading to a new major version (17.9.2 -> 18.3.0)",
    );
  });

  test("lets a new installation through, saying nothing", async () => {
    readsAs(null);

    await expect(
      MigratedVersion.refuseMajorVersionSkip({
        options: OPTIONS,
        targetVersion: "18.3.0",
        allowMajorSkip: false,
      }),
    ).resolves.toBeUndefined();
    expect(warned()).toEqual([]);
  });

  test("reads nothing for an image that names no version", async () => {
    readsAs("16.2.0");

    await expect(
      MigratedVersion.refuseMajorVersionSkip({
        options: OPTIONS,
        targetVersion: "unknown",
        allowMajorSkip: false,
      }),
    ).resolves.toBeUndefined();
    expect(read).not.toHaveBeenCalled();
  });

  /*
   * #13116: a refusal is handed over before it is thrown, with a
   * connection of its own - no pool is connected yet - for the Job's run
   * to keep it where OneUptime Health reads it.
   */
  describe("a refusal, kept for OneUptime Health (#13116)", () => {
    let events: Array<string>;
    let opened: Array<Record<string, unknown>>;
    let failOpen: Error | null;

    beforeEach(() => {
      events = [];
      opened = [];
      failOpen = null;

      jest
        .spyOn(DataSource.prototype, "initialize")
        .mockImplementation(async function (this: DataSource) {
          opened.push(this.options as unknown as Record<string, unknown>);
          events.push("open");
          if (failOpen) {
            throw failOpen;
          }
          Object.assign(this, { isInitialized: true });
          return this;
        });
      jest
        .spyOn(DataSource.prototype, "destroy")
        .mockImplementation(async function (this: DataSource) {
          events.push("close");
          Object.assign(this, { isInitialized: false });
        });
    });

    test("is handed over on a connection of its own, closed again, before it is thrown", async () => {
      readsAs("16.2.0");

      const handedOver: Array<MajorVersionRefusal> = [];
      const refusal: Promise<void> = MigratedVersion.refuseMajorVersionSkip({
        options: OPTIONS,
        targetVersion: "18.3.0",
        allowMajorSkip: false,
        onRefused: async (data: MajorVersionRefusal): Promise<void> => {
          expect(data.dataSource.isInitialized).toBe(true);
          events.push("write");
          handedOver.push(data);
        },
      });

      await expect(refusal).rejects.toBeInstanceOf(MajorVersionSkipError);
      expect(events).toEqual(["open", "write", "close"]);
      expect(opened[0]).toMatchObject({
        entities: [],
        migrations: [],
        migrationsRun: false,
        extra: { max: 1 },
      });
      // What is written is what is thrown.
      expect(handedOver).toHaveLength(1);
      await expect(refusal).rejects.toBe(handedOver[0]!.error);
      expect(handedOver[0]!.error.message).toContain(
        "Upgrade one major version at a time (v16 -> v17 -> v18)",
      );
    });

    test("a write that fails, or a connection that does not open, never stands in the way of the refusal", async () => {
      readsAs("16.2.0");

      await expect(
        MigratedVersion.refuseMajorVersionSkip({
          options: OPTIONS,
          targetVersion: "18.3.0",
          allowMajorSkip: false,
          onRefused: async (): Promise<void> => {
            throw new Error('relation "MigrationRun" does not exist');
          },
        }),
      ).rejects.toBeInstanceOf(MajorVersionSkipError);
      expect(events).toEqual(["open", "close"]);

      failOpen = new Error("ECONNRESET");

      await expect(
        MigratedVersion.refuseMajorVersionSkip({
          options: OPTIONS,
          targetVersion: "18.3.0",
          allowMajorSkip: false,
          onRefused: async (): Promise<void> => {
            events.push("write");
          },
        }),
      ).rejects.toBeInstanceOf(MajorVersionSkipError);
      expect(events).toEqual(["open", "close", "open"]);
      expect(warned()).toEqual([
        'Could not keep this refusal where OneUptime Health reads it, so only this log says it: relation "MigrationRun" does not exist',
        "Could not keep this refusal where OneUptime Health reads it, so only this log says it: ECONNRESET",
      ]);
    });

    test("an upgrade let through hands nothing over, and opens nothing more", async () => {
      readsAs("17.9.2");

      const onRefused: () => Promise<void> = jest.fn(
        async (): Promise<void> => {
          return undefined;
        },
      );

      await expect(
        MigratedVersion.refuseMajorVersionSkip({
          options: OPTIONS,
          targetVersion: "18.3.0",
          allowMajorSkip: false,
          onRefused: onRefused,
        }),
      ).resolves.toBeUndefined();
      expect(onRefused).not.toHaveBeenCalled();
      expect(events).toEqual([]);
    });
  });
});

describe("reading the record", () => {
  const OPTIONS: DataSourceOptions = {
    type: "postgres",
    host: "db",
    entities: ["SomeEntity"],
    migrations: ["SomeMigration"],
    migrationsRun: true,
    replication: { master: { host: "db" }, slaves: [{ host: "replica" }] },
    extra: { max: 20, options: "-c idle_session_timeout=300000" },
  } as unknown as DataSourceOptions;

  let events: Array<string>;
  let opened: Array<Record<string, unknown>>;
  let queries: Array<Query>;
  let answer: () => Promise<Array<unknown>>;
  let failOpen: Error | null;

  function postgresError(code: string): Error {
    return Object.assign(new Error(`postgres error ${code}`), { code: code });
  }

  beforeEach(() => {
    events = [];
    opened = [];
    queries = [];
    failOpen = null;
    answer = async (): Promise<Array<unknown>> => {
      return [{ version: "17.1.0" }];
    };

    jest
      .spyOn(DataSource.prototype, "initialize")
      .mockImplementation(async function (this: DataSource) {
        opened.push(this.options as unknown as Record<string, unknown>);
        events.push("open");
        if (failOpen) {
          throw failOpen;
        }
        Object.assign(this, { isInitialized: true });
        return this;
      });
    jest
      .spyOn(DataSource.prototype, "destroy")
      .mockImplementation(async function (this: DataSource) {
        events.push("close");
        Object.assign(this, { isInitialized: false });
      });
    jest.spyOn(DataSource.prototype, "query").mockImplementation((async (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<Array<unknown>> => {
      queries.push({ sql: sql, parameters: parameters || [] });
      return await answer();
    }) as unknown as DataSource["query"]);
  });

  test("on a connection of its own: one connection, no entities, no replicas, closed again", async () => {
    await expect(MigratedVersion.read(OPTIONS)).resolves.toBe("17.1.0");

    expect(events).toEqual(["open", "close"]);
    expect(opened[0]).toMatchObject({
      entities: [],
      migrations: [],
      subscribers: [],
      migrationsRun: false,
      synchronize: false,
      extra: { max: 1, options: "-c idle_session_timeout=300000" },
    });
    expect(opened[0]!["replication"]).toBeUndefined();
    expect(queries).toEqual([
      {
        sql: `SELECT "lastMigratedVersion" AS "version" FROM "GlobalConfig" WHERE "_id" = $1`,
        parameters: [ZERO_ID],
      },
    ]);
    // The options it was given are left as they were.
    expect(
      (OPTIONS as unknown as Record<string, unknown>)["replication"],
    ).toBeDefined();
  });

  test.each([[[{ version: null }]], [[{ version: "  " }]], [[]]])(
    "nothing recorded (%j) is null",
    async (rows: Array<unknown>) => {
      answer = async (): Promise<Array<unknown>> => {
        return rows;
      };

      await expect(MigratedVersion.read(OPTIONS)).resolves.toBeNull();
    },
  );

  test.each([["42P01"], ["42703"]])(
    "before the table or the column exists (%s): null, silently, and closed",
    async (code: string) => {
      answer = async (): Promise<Array<unknown>> => {
        throw postgresError(code);
      };

      await expect(MigratedVersion.read(OPTIONS)).resolves.toBeNull();
      expect(warned()).toEqual([]);
      expect(events).toEqual(["open", "close"]);
    },
  );

  test("TypeORM's wrapped error is read by its driver's code", async () => {
    answer = async (): Promise<Array<unknown>> => {
      throw Object.assign(new Error("QueryFailedError"), {
        driverError: { code: "42703" },
      });
    };

    await expect(MigratedVersion.read(OPTIONS)).resolves.toBeNull();
    expect(warned()).toEqual([]);
  });

  test("a database it cannot reach: null, and it says the check is skipped", async () => {
    failOpen = postgresError("ECONNREFUSED");

    await expect(MigratedVersion.read(OPTIONS)).resolves.toBeNull();
    expect(warned()).toEqual([
      "Could not read the version this database is migrated to, so whether this upgrade skips a major version is not checked: postgres error ECONNREFUSED",
    ]);
    // Never opened, so nothing to close.
    expect(events).toEqual(["open"]);
  });
});

describe("recording the version whose migrations completed", () => {
  let queries: Array<Query>;
  let recorded: string | null;
  let failing: boolean;
  let dataSource: DataSource;

  function updates(): Array<Query> {
    return queries.filter((query: Query): boolean => {
      return query.sql.startsWith("UPDATE");
    });
  }

  beforeEach(() => {
    queries = [];
    recorded = "17.1.0";
    failing = false;
    dataSource = {
      query: async (
        sql: string,
        parameters?: Array<unknown>,
      ): Promise<Array<unknown>> => {
        queries.push({ sql: sql, parameters: parameters || [] });

        if (failing) {
          throw new Error("connection terminated");
        }

        return sql.startsWith("SELECT") ? [{ version: recorded }] : [];
      },
    } as unknown as DataSource;
  });

  test("a newer version is recorded, unless the record changed since it was read", async () => {
    await MigratedVersion.record(dataSource, "18.3.0");

    expect(updates()).toEqual([
      {
        sql: `UPDATE "GlobalConfig" SET "lastMigratedVersion" = $1 WHERE "_id" = $2 AND TRIM(COALESCE("lastMigratedVersion", '')) IS NOT DISTINCT FROM $3`,
        parameters: ["18.3.0", ZERO_ID, "17.1.0"],
      },
    ]);
  });

  test("the first record", async () => {
    recorded = null;

    await MigratedVersion.record(dataSource, "18.3.0");

    expect(updates()[0]!.parameters).toEqual(["18.3.0", ZERO_ID, ""]);
  });

  test.each([
    [" 17.1.0 ", "17.1.0"],
    ["", null],
    ["   ", null],
  ])(
    "a stored value padded or blank (%j) is replaced like any other: read as %j",
    async (stored: string, read: string | null) => {
      recorded = stored;

      await MigratedVersion.record(dataSource, "18.3.0");

      const update: Query | undefined = updates()[0];
      expect(update?.sql).toBe(
        `UPDATE "GlobalConfig" SET "lastMigratedVersion" = $1 WHERE "_id" = $2 AND TRIM(COALESCE("lastMigratedVersion", '')) IS NOT DISTINCT FROM $3`,
      );
      // The guard compares the trimmed column against the value as it was
      // read, with a blank read as none: it matches what the row carries.
      expect(update?.parameters).toEqual(["18.3.0", ZERO_ID, read ?? ""]);
    },
  );

  test.each([["18.3.0"], ["enterprise-18.3.0"], ["18.4.0"], ["19.0.0"]])(
    "%j recorded already is left as it is: an older version finishing later changes nothing",
    async (newer: string) => {
      recorded = newer;

      await MigratedVersion.record(dataSource, "18.3.0");

      expect(updates()).toEqual([]);
    },
  );

  test("an image that names no version records nothing", async () => {
    await MigratedVersion.record(dataSource, "unknown");

    expect(queries).toEqual([]);
  });

  test("a failure to record never fails the boot that finished the migrations", async () => {
    failing = true;

    await expect(
      MigratedVersion.record(dataSource, "18.3.0"),
    ).resolves.toBeUndefined();
    expect(warned()).toEqual([
      "Could not record 18.3.0 as the version this database is migrated to: connection terminated",
    ]);
  });
});

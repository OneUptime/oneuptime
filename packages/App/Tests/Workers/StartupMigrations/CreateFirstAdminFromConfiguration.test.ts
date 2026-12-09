import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import FirstAdminFromConfiguration, {
  FirstAdminOutcome,
} from "Common/Server/Utils/FirstAdmin/FirstAdminFromConfiguration";
import CreateFirstAdminFromConfiguration from "../../../FeatureSet/Workers/StartupMigrations/CreateFirstAdminFromConfiguration";
import fs from "fs";
import path from "path";

/*
 * The first admin account from the server's configuration (#1358, #12837):
 * ONEUPTIME_FIRST_ADMIN_EMAIL and ONEUPTIME_FIRST_ADMIN_PASSWORD, or
 * firstAdmin in the Helm chart. A startup migration, so it runs on every
 * start: the migrate Job runs it on Kubernetes before the app starts, and the
 * app on Docker Compose, which has no migrate Job. Common's
 * FirstAdminFromConfiguration.test.ts holds what a start does, and
 * UserServiceFirstMasterAdminElection.test.ts the election it runs.
 */

const WORKERS_DIR: string = path.join(__dirname, "../../../FeatureSet/Workers");

const MIGRATION_NAME: string = "CreateFirstAdminFromConfiguration";

const INSTANTIATION: RegExp = /new\s+(\w+)\(\)/g;

afterEach(() => {
  jest.restoreAllMocks();
});

describe("registration", () => {
  const indexSource: string = fs.readFileSync(
    path.join(WORKERS_DIR, "StartupMigrations/Index.ts"),
    "utf8",
  );

  test("is imported and instantiated once in StartupMigrations/Index.ts", () => {
    expect(indexSource).toContain(
      `import ${MIGRATION_NAME} from "./${MIGRATION_NAME}";`,
    );

    const instantiated: Array<string> = Array.from(
      indexSource.matchAll(INSTANTIATION),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(
      instantiated.filter((name: string): boolean => {
        return name === MIGRATION_NAME;
      }),
    ).toHaveLength(1);
  });

  test("carries its own name, which the startup runner logs", () => {
    expect(new CreateFirstAdminFromConfiguration().name).toBe(MIGRATION_NAME);
  });

  test("the migrate Job runs the startup migrations, so Kubernetes creates the admin before the app starts", () => {
    const migrate: string = fs.readFileSync(
      path.join(__dirname, "../../../Migrate.ts"),
      "utf8",
    );

    expect(migrate).toContain("await RunStartupMigrations();");
  });
});

describe("a start", () => {
  test("hands the work to FirstAdminFromConfiguration", async () => {
    const run: SpyInstance<typeof FirstAdminFromConfiguration.run> = jest
      .spyOn(FirstAdminFromConfiguration, "run")
      .mockResolvedValue(FirstAdminOutcome.Created);

    await new CreateFirstAdminFromConfiguration().migrate();

    expect(run).toHaveBeenCalledTimes(1);
  });
});

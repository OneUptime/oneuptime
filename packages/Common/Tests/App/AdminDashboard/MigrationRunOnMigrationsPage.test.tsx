import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE LATEST RUN OF THE MIGRATIONS, ON THE MIGRATIONS PAGE (#12883).
 *
 * During a Kubernetes upgrade the old release answers this page while the
 * new release's migrate Job applies its migrations: its own are all
 * applied, so the page read "Up to date" while the upgrade was stuck. Now
 * it shows the run the Job keeps in MigrationRun - the release it goes to,
 * the migration it is on and its place, how long it has run - and reads it
 * again every 15 seconds while it goes on. A run that went silent for more
 * than 2 minutes reads as stopped, one that failed shows its error.
 */

const mockApiGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockApiGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

import MigrationRunBlock, {
  getMigrationRunStoppedWords,
  isMigrationRunGoingOn,
  MIGRATION_RUN_REFRESH_MS,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/MigrationRunBlock";
import { SERVER_INSTALL_KIND_ENVIRONMENT_KEY } from "../../../Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import MigrationStatus from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/MigrationStatus";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import {
  MIGRATION_RUN_HEARTBEAT_INTERVAL_MS,
  MigrationRunPhase,
  MigrationRunRunner,
  MigrationRunSnapshot,
  MigrationRunStatus,
} from "../../../Types/Database/MigrationRun";
import { JSONObject } from "../../../Types/JSON";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function drawIn(language: string, element: ReactElement): Promise<void> {
  render(
    <I18nextProvider i18n={await instanceFor(language)}>
      {element}
    </I18nextProvider>,
  );

  await flush();
}

// When the page's server read the run, by the database's clock.
const READ_AT: string = "2026-12-04T12:00:00.000Z";
const MINUTE_MS: number = 60 * 1000;

function ago(ms: number): string {
  return new Date(Date.parse(READ_AT) - ms).toISOString();
}

// The 18.4.0 migrate Job, 15 minutes in: migration 12 of 31, for 9 of them.
function runOf(
  overrides: Partial<MigrationRunSnapshot> = {},
): MigrationRunSnapshot {
  return {
    appVersion: "18.4.0",
    runner: MigrationRunRunner.MigrateJob,
    hostName: "oneuptime-migrate-7-x2k9q",
    status: MigrationRunStatus.Running,
    phase: MigrationRunPhase.PostgresSchema,
    migrationName: "AddFooIndex1809270000000",
    migrationIndex: 12,
    migrationTotal: 31,
    errorMessage: null,
    startedAt: ago(15 * MINUTE_MS),
    heartbeatAt: ago(10 * 1000),
    migrationStartedAt: ago(9 * MINUTE_MS),
    finishedAt: null,
    readAt: READ_AT,
    ...overrides,
  };
}

// What a row says, without its label.
function valueOf(testId: string): string {
  return withoutIsolateMarks(
    screen.getByTestId(testId).lastElementChild?.textContent || "",
  );
}

function labelOf(testId: string): string {
  return screen.getByTestId(testId).firstElementChild?.textContent || "";
}

function block(): HTMLElement {
  return screen.getByTestId("migration-run");
}

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("the latest run, as the Migrations page draws it", () => {
  test("one that goes on: the release, who applies it, the step, the migration and its place, how long, and how far along", async () => {
    await drawIn("en", <MigrationRunBlock run={runOf()} />);

    expect(block()).toHaveAttribute("data-status", "Running");
    expect(block()).toHaveTextContent("Latest migration run");
    expect(valueOf("migration-run-release")).toBe("18.4.0");
    expect(valueOf("migration-run-runner")).toBe(
      "The migrate Job on oneuptime-migrate-7-x2k9q",
    );
    expect(valueOf("migration-run-step")).toBe("PostgreSQL schema migrations");
    expect(valueOf("migration-run-migration")).toBe(
      "AddFooIndex1809270000000 (12 of 31)",
    );
    expect(labelOf("migration-run-elapsed")).toBe("Running for");
    expect(valueOf("migration-run-elapsed")).toBe("15m 00s");
    expect(valueOf("migration-run-migration-elapsed")).toBe("9m 00s");
    expect(valueOf("migration-run-heartbeat")).toBe("10s ago");
    expect(
      withoutIsolateMarks(
        within(screen.getByTestId("migration-run-progress")).getByTestId(
          "progress-bar-count",
        ).textContent || "",
      ),
    ).toBe("11 of 31 migrations applied");

    for (const testId of [
      "migration-run-stopped",
      "migration-run-error",
      "migration-run-finished",
    ]) {
      expect(screen.queryByTestId(testId)).toBe(null);
    }
  });

  test("one silent for more than 2 minutes reads as stopped, and says what to do", async () => {
    await drawIn(
      "en",
      <MigrationRunBlock run={runOf({ heartbeatAt: ago(3 * MINUTE_MS) })} />,
    );

    expect(block()).toHaveAttribute("data-status", "Stopped");
    expect(screen.getByTestId("migration-run-stopped")).toHaveTextContent(
      "delete the Job and run helm upgrade again",
    );
    // It ran until it went silent.
    expect(labelOf("migration-run-elapsed")).toBe("Ran for");
    expect(valueOf("migration-run-elapsed")).toBe("12m 00s");
    expect(valueOf("migration-run-heartbeat")).toBe("3m ago");
  });

  /*
   * A run OneUptime applied as it started (Docker Compose, or Kubernetes
   * with migrate.enabled: false) had no migrate Job: the block once told
   * its admin to describe and delete one all the same. The app applies the
   * migrations that are left when it starts again, so that is the fix.
   */
  test("one OneUptime applied as it started, gone silent, says to restart the app, not to run a migrate Job that never ran it", async () => {
    await drawIn(
      "en",
      <MigrationRunBlock
        run={runOf({
          runner: MigrationRunRunner.AppBoot,
          hostName: "oneuptime-app-7f9b6c5d8-k2xzq",
          heartbeatAt: ago(3 * MINUTE_MS),
        })}
      />,
    );

    expect(block()).toHaveAttribute("data-status", "Stopped");
    expect(valueOf("migration-run-runner")).toBe(
      "OneUptime, as it started on oneuptime-app-7f9b6c5d8-k2xzq",
    );

    const stopped: string =
      screen.getByTestId("migration-run-stopped").textContent || "";

    expect(stopped).toContain("restart the app");
    // Docker Compose's way, then Kubernetes', naming the pod it shows.
    expect(stopped).toContain(
      "npm run logs --services=app, then npm stop and npm start",
    );
    expect(stopped).toContain(
      "kubectl describe pod on the pod under Applied by, then kubectl rollout restart on the app's Deployment",
    );

    for (const jobWords of ["migrate Job", "kubectl describe job", "helm"]) {
      expect(stopped).not.toContain(jobWords);
    }
  });

  /*
   * #13059: the standalone quickstart has neither npm nor kubectl. Its
   * app's log and its restart are commands of compose.quickstart.yml.
   */
  test("on the standalone quickstart, one OneUptime applied as it started says the quickstart's commands, in every language, and no npm or kubectl", async () => {
    process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] =
      ServerInstallKind.DockerComposeQuickstart;

    try {
      await drawIn(
        "en",
        <MigrationRunBlock
          run={runOf({
            runner: MigrationRunRunner.AppBoot,
            heartbeatAt: ago(3 * MINUTE_MS),
          })}
        />,
      );

      const stopped: string = withoutIsolateMarks(
        screen.getByTestId("migration-run-stopped").textContent || "",
      );

      expect(stopped).toBe(
        getMigrationRunStoppedWords(
          MigrationRunRunner.AppBoot,
          ServerInstallKind.DockerComposeQuickstart,
        ),
      );
      expect(stopped).toContain(
        "docker compose -f compose.quickstart.yml logs app",
      );
      expect(stopped).toContain(
        "docker compose -f compose.quickstart.yml restart app",
      );
      expect(stopped).not.toMatch(/\bnpm\b|kubectl|\bhelm\b/i);

      for (const language of fs
        .readdirSync(LOCALES_DIR)
        .filter((name: string): boolean => {
          return name.endsWith(".json");
        })
        .map((name: string): string => {
          return name.replace(/\.json$/, "");
        })) {
        expect({
          language,
          has: typeof readLocale(language)[stopped],
        }).toEqual({ language, has: "string" });
      }
    } finally {
      delete process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY];
    }

    // Every other install reads what it read before.
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
      undefined,
    ]) {
      expect(
        getMigrationRunStoppedWords(MigrationRunRunner.AppBoot, installKind),
      ).toContain("npm run logs --services=app, then npm stop and npm start");
    }
  });

  test("each runner's words for a stopped run are an entry of every Admin Dashboard language", async () => {
    const english: Record<string, unknown> = readLocale("en");
    const languages: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((name: string): boolean => {
        return name.endsWith(".json");
      })
      .map((name: string): string => {
        return name.replace(/\.json$/, "");
      });

    for (const runner of [
      MigrationRunRunner.MigrateJob,
      MigrationRunRunner.AppBoot,
    ]) {
      await drawIn(
        "en",
        <MigrationRunBlock
          run={runOf({ runner, heartbeatAt: ago(3 * MINUTE_MS) })}
        />,
      );

      const words: string = withoutIsolateMarks(
        screen.getByTestId("migration-run-stopped").textContent || "",
      );

      expect(english[words]).toBe(words);

      for (const language of languages) {
        expect({ language, has: typeof readLocale(language)[words] }).toEqual({
          language,
          has: "string",
        });
      }

      cleanup();
    }
  });

  test("one that failed shows its error and when it ended", async () => {
    await drawIn(
      "en",
      <MigrationRunBlock
        run={runOf({
          status: MigrationRunStatus.Failed,
          errorMessage: 'column "foo" of relation "Monitor" already exists',
          heartbeatAt: ago(5 * MINUTE_MS),
          finishedAt: ago(5 * MINUTE_MS),
        })}
      />,
    );

    expect(block()).toHaveAttribute("data-status", "Failed");
    expect(screen.getByTestId("migration-run-error")).toHaveTextContent(
      'column "foo" of relation "Monitor" already exists',
    );
    expect(valueOf("migration-run-elapsed")).toBe("10m 00s");
    expect(valueOf("migration-run-finished")).not.toBe("");
    // The migration it failed on, without a progress bar or a heartbeat.
    expect(valueOf("migration-run-migration")).toBe(
      "AddFooIndex1809270000000 (12 of 31)",
    );

    for (const testId of [
      "migration-run-progress",
      "migration-run-heartbeat",
      "migration-run-migration-elapsed",
      "migration-run-stopped",
    ]) {
      expect(screen.queryByTestId(testId)).toBe(null);
    }
  });

  test("one that is done says so, and who applied it", async () => {
    await drawIn(
      "en",
      <MigrationRunBlock
        run={runOf({
          runner: MigrationRunRunner.AppBoot,
          hostName: "oneuptime-app",
          status: MigrationRunStatus.Done,
          phase: MigrationRunPhase.StartupMigration,
          migrationName: null,
          migrationIndex: null,
          migrationTotal: null,
          migrationStartedAt: null,
          heartbeatAt: ago(MINUTE_MS),
          finishedAt: ago(MINUTE_MS),
        })}
      />,
    );

    expect(block()).toHaveAttribute("data-status", "Done");
    expect(valueOf("migration-run-runner")).toBe(
      "OneUptime, as it started on oneuptime-app",
    );
    expect(valueOf("migration-run-step")).toBe("Startup migrations");
    expect(valueOf("migration-run-elapsed")).toBe("14m 00s");

    for (const testId of [
      "migration-run-migration",
      "migration-run-progress",
      "migration-run-heartbeat",
      "migration-run-stopped",
      "migration-run-error",
    ]) {
      expect(screen.queryByTestId(testId)).toBe(null);
    }
  });

  test("before a run was ever written, or from a server before #12883, nothing is drawn", async () => {
    for (const run of [undefined, null, {}, { appVersion: "18.4.0" }]) {
      await drawIn("en", <MigrationRunBlock run={run} />);

      expect(screen.queryByTestId("migration-run")).toBe(null);

      cleanup();
    }
  });

  test("its counts and how long, in the reader's digits", async () => {
    await drawIn("fa", <MigrationRunBlock run={runOf()} />);

    // Its place, as the fa locale words it, in Persian digits.
    expect(valueOf("migration-run-migration")).toBe(
      String(readLocale("fa")["{{name}} ({{index}} of {{total}})"])
        .replace("{{name}}", "AddFooIndex1809270000000")
        .replace("{{index}}", "۱۲")
        .replace("{{total}}", "۳۱"),
    );
    // The figure kept with its unit by a no-break space.
    expect(valueOf("migration-run-heartbeat").replace(/\u00A0/g, " ")).toBe(
      String(readLocale("fa")["{{count}}s ago"]).replace("{{count}}", "۱۰"),
    );
    expect(valueOf("migration-run-elapsed")).not.toMatch(/[0-9]/);
    expect(valueOf("migration-run-migration-elapsed")).not.toMatch(/[0-9]/);
    expect(
      within(screen.getByTestId("migration-run-progress")).getByTestId(
        "progress-bar-count",
      ),
    ).toHaveTextContent("۱۱ از ۳۱");
  });
});

describe("the Migrations page, while a run goes on", () => {
  const STATUS: JSONObject = {
    postgres: {
      connected: true,
      isUpToDate: true,
      totalApplied: 2,
      totalDefined: 2,
      totalPending: 0,
      pendingMigrations: [],
      recentFailures: [],
    },
    dataMigrations: {
      connected: true,
      isUpToDate: true,
      totalApplied: 1,
      totalDefined: 1,
      totalPending: 0,
      pendingMigrations: [],
      recentFailures: [],
    },
    upgrade: null,
  };

  const answer: (run: MigrationRunSnapshot | null) => void = (
    run: MigrationRunSnapshot | null,
  ): void => {
    mockApiGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        JSON.parse(
          JSON.stringify({ ...STATUS, run: run as unknown as JSONObject }),
        ) as JSONObject,
        {},
      ),
    );
  };

  async function after(ms: number): Promise<void> {
    await act(async () => {
      jest.advanceTimersByTime(ms);
    });
    await flush();
  }

  beforeEach(() => {
    mockApiGet.mockReset();
    jest.useFakeTimers();
  });

  test("reads it again every 15 seconds, at most every 30, and stops once it is done", async () => {
    // Fresher than a heartbeat, so what it shows is never older than two.
    expect(MIGRATION_RUN_REFRESH_MS).toBeLessThanOrEqual(30 * 1000);
    expect(MIGRATION_RUN_REFRESH_MS).toBeGreaterThanOrEqual(
      MIGRATION_RUN_HEARTBEAT_INTERVAL_MS,
    );

    answer(runOf());
    await drawIn("en", <MigrationStatus />);

    expect(mockApiGet).toHaveBeenCalledTimes(1);
    expect(block()).toHaveAttribute("data-status", "Running");

    // The Job moved on to the next migration.
    answer(
      runOf({
        migrationName: "AddBarIndex1809270010000",
        migrationIndex: 13,
        migrationStartedAt: ago(5 * 1000),
      }),
    );
    await after(MIGRATION_RUN_REFRESH_MS);

    expect(mockApiGet).toHaveBeenCalledTimes(2);
    expect(valueOf("migration-run-migration")).toBe(
      "AddBarIndex1809270010000 (13 of 31)",
    );

    // It finished: the page shows so, and reads no more.
    answer(
      runOf({
        status: MigrationRunStatus.Done,
        migrationName: null,
        migrationIndex: null,
        migrationTotal: null,
        migrationStartedAt: null,
        finishedAt: ago(1000),
      }),
    );
    await after(MIGRATION_RUN_REFRESH_MS);

    expect(mockApiGet).toHaveBeenCalledTimes(3);
    expect(block()).toHaveAttribute("data-status", "Done");

    await after(4 * MIGRATION_RUN_REFRESH_MS);

    expect(mockApiGet).toHaveBeenCalledTimes(3);
  });

  test("without a run going on, it is read once", async () => {
    answer(null);
    await drawIn("en", <MigrationStatus />);
    await after(4 * MIGRATION_RUN_REFRESH_MS);

    expect(mockApiGet).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("migration-run")).toBe(null);
    expect(isMigrationRunGoingOn(null)).toBe(false);
    expect(isMigrationRunGoingOn(runOf())).toBe(true);
    expect(
      isMigrationRunGoingOn(runOf({ status: MigrationRunStatus.Failed })),
    ).toBe(false);
  });
});

import StartupMigrations from "../../../FeatureSet/Workers/StartupMigrations/Index";
import StartupMigrationBase from "../../../FeatureSet/Workers/StartupMigrations/StartupMigrationBase";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * NO STARTUP MIGRATION READS THE WORKER QUEUE'S SCHEDULES (#12164).
 *
 * Startup migrations run on every boot of every pod: app, worker and each
 * scale-out. Three of them looked for crons retired months before -
 * "SentinelInsight:ScanForInsights", two AIAgentTask sweepers and
 * "SecurityEvents:PollGoogleSecOpsConnections" - by reading the Worker
 * queue's whole schedule set once for each of the four names
 * (Queue.removeRepeatableByName), on every boot, forever, to find nothing.
 *
 * A schedule no running server claims is retired by the first of its runs
 * that reaches a worker (UnknownWorkerJob, Queue.retireUnclaimedSchedule,
 * which UnknownWorkerJobValkey.test.ts runs on a real Valkey), so those
 * cleanups had nothing left to do, and are gone. This keeps a startup
 * migration from reading the schedules again.
 */

const STARTUP_MIGRATIONS_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Workers/StartupMigrations",
);

// What reads or changes the Worker queue's schedule set.
const READS_SCHEDULES: RegExp =
  /getRepeatableJobs|getJobSchedulers|removeRepeatable|retireUnclaimedSchedule/;

describe("startup migrations", () => {
  test("none reads or removes the Worker queue's schedules on boot", () => {
    const files: Array<string> = fs
      .readdirSync(STARTUP_MIGRATIONS_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".ts");
      });

    expect(files.length).toBeGreaterThan(2);

    const reading: Array<string> = files.filter((file: string): boolean => {
      return READS_SCHEDULES.test(
        fs.readFileSync(path.join(STARTUP_MIGRATIONS_DIR, file), "utf8"),
      );
    });

    expect(reading).toEqual([]);
  });

  test("are the seeds alone: the legacy cron cleanups are gone", () => {
    expect(
      StartupMigrations.map((migration: StartupMigrationBase): string => {
        return migration.name;
      }),
    ).toEqual([
      "SeedGlobalLlmProviderFromEnv",
      "SeedBundledGlobalRunner",
      "SeedHelpAndSupportFromConfiguration",
      "CreateFirstAdminFromConfiguration",
    ]);
  });
});

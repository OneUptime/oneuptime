import {
  INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS,
  INSTALLATION_HEALTH_MIGRATIONS,
} from "../../../Types/InstallationHealth/DatabaseAheadHealth";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { describe, expect, test } from "@jest/globals";

/*
 * A database a newer OneUptime migrated (#12775): after a rollback, or an
 * old APP_TAG left in config.env, the database has migrations this version
 * does not know. Worth a look - a documented rollback is one - naming how
 * many, and the newer version that ran on it from when, where it recorded
 * that.
 */

function facts(
  migrations: InstallationHealthFacts["migrations"],
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: migrations,
    clickhouseDisks: [],
    queues: [{ name: "WorkerCritical", waiting: 0, workers: 2, overdue: 0 }],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };
}

const byId: (
  findings: Array<InstallationHealthFinding>,
) => InstallationHealthFinding | undefined = (
  findings: Array<InstallationHealthFinding>,
): InstallationHealthFinding | undefined => {
  return findings.find((finding: InstallationHealthFinding): boolean => {
    return finding.id === InstallationHealthFindingId.DatabaseNewerThanApp;
  });
};

describe("a database a newer OneUptime migrated", () => {
  test("says nothing in a normal state, from a server from before it, or where PostgreSQL did not answer", () => {
    for (const migrations of [
      { pending: 0, failure: null },
      { pending: 0, failure: null, ahead: null },
      { pending: 0, failure: null, ahead: { count: 0, migratedBy: null } },
      null,
    ]) {
      expect(byId(InstallationHealthUtil.evaluate(facts(migrations)))).toBe(
        undefined,
      );
    }
  });

  test("names how many migrations this version does not know, worth a look, with its fix", () => {
    const finding: InstallationHealthFinding | undefined = byId(
      InstallationHealthUtil.evaluate(
        facts({
          pending: 0,
          failure: null,
          ahead: { count: 4, migratedBy: null },
        }),
      ),
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Warn,
      title: "Database migrations",
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.DatabaseNewerThanApp
        ].words,
      plurals: {
        migrations: { count: 4, ...INSTALLATION_HEALTH_MIGRATIONS },
      },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
      guidePath: INSTALLATION_HEALTH_GUIDES.upgrading,
      sentence:
        "The database was migrated by a newer version of OneUptime than this one: it has 4 migrations this version does not know.",
    });
    expect(finding?.times).toBe(undefined);
    expect(finding?.fixSentence).toContain(
      "If you rolled back on purpose and the release notes say that rollback is safe",
    );
    expect(finding?.fixSentence).toContain(
      "restore the backup taken before the upgrade",
    );
  });

  test("names the newer version that ran on it, and from when, where it recorded that", () => {
    const finding: InstallationHealthFinding | undefined = byId(
      InstallationHealthUtil.evaluate(
        facts({
          pending: 0,
          failure: null,
          ahead: {
            count: 1,
            migratedBy: {
              version: "14.0.110",
              at: "2026-12-02T09:30:00.000Z",
            },
          },
        }),
      ),
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Warn,
      words: INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS,
      values: { version: "14.0.110" },
      times: { time: "2026-12-02T09:30:00.000Z" },
      sentence:
        "The database was migrated by a newer version of OneUptime than this one: it has 1 migration this version does not know, and OneUptime 14.0.110 ran on it from 2026-12-02 09:30 UTC.",
    });
  });

  test("is said beside migrations still pending, never in their place", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          pending: 2,
          failure: null,
          ahead: { count: 1, migratedBy: null },
        }),
      );

    expect(
      findings
        .map((finding: InstallationHealthFinding): string => {
          return finding.id;
        })
        .filter((id: string): boolean => {
          return id.includes("migration") || id.includes("database");
        }),
    ).toEqual([
      InstallationHealthFindingId.MigrationsPending,
      InstallationHealthFindingId.DatabaseNewerThanApp,
    ]);
  });
});

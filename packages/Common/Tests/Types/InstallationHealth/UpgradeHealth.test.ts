import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import UpgradeHealthUtil, {
  INSTALLATION_HEALTH_UPGRADE_STUCK_FIX,
  InstallationHealthUpgrade,
  InstallationHealthUpgradeState,
  UPGRADE_FAILURE_SHOWN_FOR_MS,
  UPGRADE_NO_ERROR_RECORDED,
  UpgradeMigrationFailure,
} from "../../../Types/InstallationHealth/UpgradeHealth";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";

/*
 * AN UPGRADE THAT STOPPED, AS ONEUPTIME HEALTH SAYS IT (#12883).
 *
 * While a Kubernetes upgrade is stuck, the old release's pods answer
 * OneUptime Health, and they judge the migrations by their own list: they
 * had nothing pending and read "Up to date", though the new release's
 * migrate Job had failed. What the new release's runners recorded
 * (MigrationFailure, with the release that ran them) says it instead: a
 * failure of a newer release, of a migration the database has not applied,
 * in the last 48 hours, is an upgrade that stopped there. It is read from
 * PostgreSQL, so it outlives the migrate Job and its log.
 */

const NOW_MS: number = Date.parse("2026-12-04T12:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;

function at(hoursAgo: number): string {
  return new Date(NOW_MS - hoursAgo * HOUR_MS).toISOString();
}

function failure(
  overrides: Partial<UpgradeMigrationFailure> = {},
): UpgradeMigrationFailure {
  return {
    migrationName: "AddFooIndex1809270000000",
    errorMessage: 'column "foo" of relation "Monitor" already exists',
    attemptedAt: at(1),
    appVersion: "18.4.0",
    isApplied: false,
    ...overrides,
  };
}

function fromFailures(
  failures: Array<UpgradeMigrationFailure>,
  currentVersion: string = "18.3.0",
): InstallationHealthUpgrade | null {
  return UpgradeHealthUtil.fromFailures({
    currentVersion: currentVersion,
    failures: failures,
    nowMs: NOW_MS,
  });
}

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    // The old release's own migrations: all applied.
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [{ name: "WorkerCritical", waiting: 0, workers: 2, overdue: 0 }],
    version: {
      current: "18.3.0",
      latest: "18.4.0",
      isUpdateAvailable: true,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

const STOPPED: InstallationHealthUpgrade = {
  targetVersion: "18.4.0",
  state: InstallationHealthUpgradeState.Failed,
  migrationName: "AddFooIndex1809270000000",
  reason: 'column "foo" of relation "Monitor" already exists',
  failedAt: "2026-12-04T11:00:00.000Z",
};

function queueWorkersOn(
  installKind: ServerInstallKind,
): Pick<InstallationHealthFacts, "queueWorkers"> {
  return { queueWorkers: { installKind: installKind, queuesWorkedHere: [] } };
}

describe("an upgrade that stopped, from the failures the runners recorded", () => {
  test("a newer release's failed migration the database has not applied is the upgrade to that release, stopped there", () => {
    expect(fromFailures([failure()])).toEqual(STOPPED);
  });

  test("the latest such failure names it, of either runner, whatever order they come in", () => {
    const upgrade: InstallationHealthUpgrade | null = fromFailures([
      failure({ migrationName: "Earlier", attemptedAt: at(5) }),
      failure({
        migrationName: "MigrateFooData",
        attemptedAt: at(0.5),
        errorMessage: "boom",
        appVersion: "v18.4.1",
      }),
      failure({ migrationName: "Between", attemptedAt: at(2) }),
    ]);

    expect(upgrade).toMatchObject({
      targetVersion: "18.4.1",
      migrationName: "MigrateFooData",
      reason: "boom",
    });
  });

  test("a failure of a migration the database has applied since is no upgrade stopped", () => {
    expect(fromFailures([failure({ isApplied: true })])).toBe(null);
  });

  test("a failure of this release, or of an older one, is no upgrade: this release's own is MigrationFailed's", () => {
    expect(fromFailures([failure({ appVersion: "18.3.0" })])).toBe(null);
    expect(fromFailures([failure({ appVersion: "18.2.9" })])).toBe(null);
  });

  test("a failure older than 48 hours is left out, so an upgrade given up for this release leaves nothing behind", () => {
    expect(
      fromFailures([
        failure({
          attemptedAt: new Date(
            NOW_MS - UPGRADE_FAILURE_SHOWN_FOR_MS - 1000,
          ).toISOString(),
        }),
      ]),
    ).toBe(null);
    expect(fromFailures([failure({ attemptedAt: at(47) })])).not.toBe(null);
  });

  test("a version that cannot be compared is never newer: not the row's, and not this server's", () => {
    expect(fromFailures([failure({ appVersion: null })])).toBe(null);
    expect(fromFailures([failure({ appVersion: "unknown" })])).toBe(null);
    expect(fromFailures([failure()], "unknown")).toBe(null);
  });

  test("a failure that says neither when nor why is told by what it does say", () => {
    expect(fromFailures([failure({ attemptedAt: null })])).toBe(null);
    expect(fromFailures([failure({ errorMessage: "  " })])).toMatchObject({
      reason: UPGRADE_NO_ERROR_RECORDED,
    });
  });

  test("the failures of a runner's status are read strictly", () => {
    expect(
      UpgradeHealthUtil.readFailures([
        {
          migrationName: " AddFooIndex1809270000000 ",
          errorMessage: "boom",
          attemptedAt: "2026-12-04T11:00:00.000Z",
          appVersion: "18.4.0",
          isApplied: false,
        },
        // A server from before isApplied: never taken for applied.
        { migrationName: "Other", attemptedAt: "not a date" },
        { migrationName: "" },
        null,
        "AddFooIndex",
      ]),
    ).toEqual([
      {
        migrationName: "AddFooIndex1809270000000",
        errorMessage: "boom",
        attemptedAt: "2026-12-04T11:00:00.000Z",
        appVersion: "18.4.0",
        isApplied: false,
      },
      {
        migrationName: "Other",
        errorMessage: "",
        attemptedAt: null,
        appVersion: null,
        isApplied: false,
      },
    ]);
    expect(UpgradeHealthUtil.readFailures(undefined)).toEqual([]);
  });

  test("an upgrade a server answered is read strictly", () => {
    expect(UpgradeHealthUtil.read(JSON.parse(JSON.stringify(STOPPED)))).toEqual(
      STOPPED,
    );
    expect(UpgradeHealthUtil.read(null)).toBe(null);
    expect(UpgradeHealthUtil.read({ ...STOPPED, targetVersion: "next" })).toBe(
      null,
    );
    expect(UpgradeHealthUtil.read({ ...STOPPED, state: "lost" })).toBe(null);
    // Between two migrations it names none (#12883); without a name at all, it is none.
    expect(UpgradeHealthUtil.read({ ...STOPPED, migrationName: " " })).toEqual({
      ...STOPPED,
      migrationName: "",
    });
    expect(
      UpgradeHealthUtil.read({ ...STOPPED, migrationName: undefined }),
    ).toBe(null);
    expect(
      UpgradeHealthUtil.read({ ...STOPPED, reason: "", failedAt: "never" }),
    ).toEqual({
      ...STOPPED,
      reason: UPGRADE_NO_ERROR_RECORDED,
      failedAt: null,
    });
  });
});

describe("OneUptime Health, answered by the old release while the upgrade is stuck", () => {
  test("is something to fix that names the release, the migration and its error, and the release that still runs", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(facts({ upgrade: STOPPED }));

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.UpgradeStuck,
      level: InstallationHealthLevel.Fix,
      title: "Upgrade",
      words:
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpgradeStuck]
          .words,
      values: {
        target: "18.4.0",
        current: "18.3.0",
        name: "AddFooIndex1809270000000",
        reason: 'column "foo" of relation "Monitor" already exists',
      },
      times: { time: "2026-12-04T11:00:00.000Z" },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
    });
    expect(findings[0]!.sentence).toBe(
      'The upgrade to 18.4.0 stopped: its database migration AddFooIndex1809270000000 failed on 2026-12-04 11:00 UTC, so OneUptime still runs 18.3.0. The error: column "foo" of relation "Monitor" already exists',
    );
  });

  test("and not that a newer release is out, whose fix would start over what stopped", () => {
    const ids: Array<string> = InstallationHealthUtil.evaluate(
      facts({ upgrade: STOPPED }),
    ).map((finding: InstallationHealthFinding): string => {
      return finding.id;
    });

    expect(ids).not.toContain(InstallationHealthFindingId.UpdateAvailable);

    // A release newer than the one it stopped on is still out.
    expect(
      InstallationHealthUtil.evaluate(
        facts({
          upgrade: STOPPED,
          version: {
            current: "18.3.0",
            latest: "18.5.0",
            isUpdateAvailable: true,
            isUpdateCheckDisabled: false,
          },
        }),
      ).map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      InstallationHealthFindingId.UpgradeStuck,
      InstallationHealthFindingId.UpdateAvailable,
    ]);
  });

  test("its fix is the install's own: a new migrate Job on Kubernetes, npm run update on Docker Compose, both when it cannot tell", () => {
    const fixOn: (installKind: ServerInstallKind | null) => string | null = (
      installKind: ServerInstallKind | null,
    ): string | null => {
      return InstallationHealthUtil.evaluate(
        facts({
          upgrade: STOPPED,
          ...(installKind ? queueWorkersOn(installKind) : {}),
        }),
      )[0]!.fix;
    };

    expect(fixOn(ServerInstallKind.Kubernetes)).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetes,
    );
    expect(fixOn(ServerInstallKind.DockerCompose)).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.dockerCompose,
    );
    expect(fixOn(ServerInstallKind.Unknown)).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpgradeStuck].fix,
    );
    expect(fixOn(null)).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpgradeStuck].fix,
    );
    // A pod the chart did not tell its release leaves names to fill in (#12889).
    expect(
      InstallationHealthUtil.evaluate(
        facts({
          upgrade: STOPPED,
          ...queueWorkersOn(ServerInstallKind.Kubernetes),
        }),
      )[0]!.fixSentence,
    ).toContain(
      "kubectl delete job -n <namespace> -l app=<release>-migrate, then helm upgrade <release> oneuptime/oneuptime -n <namespace> --version 18.4.0 --reset-then-reuse-values",
    );
  });

  test("on Kubernetes its fix runs the migrate Job of the release it upgrades to again, in a failed migration's own words (#12889)", () => {
    const finding: InstallationHealthFinding = InstallationHealthUtil.evaluate(
      facts({
        upgrade: STOPPED,
        installKind: ServerInstallKind.Kubernetes,
        migrateJob: { release: "ou", namespace: "oneuptime" },
      }),
    )[0]!;

    expect(finding.id).toBe(InstallationHealthFindingId.UpgradeStuck);
    expect(finding.fix).toBe(INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetes);
    // The chart of 18.4.0, whose migrate Job failed: not 18.3.0's, which serves.
    expect(finding.fixSentence).toBe(
      "Fix what the error names, then run the migrate Job again (restarting pods does not): kubectl delete job -n oneuptime -l app=ou-migrate, then helm upgrade ou oneuptime/oneuptime -n oneuptime --version 18.4.0 --reset-then-reuse-values. Under Argo CD, delete the Job and sync. Its log: kubectl logs -n oneuptime -l app=ou-migrate --prefix --tail=-1.",
    );

    // Read as getInstallKindWords reads them: each install's own, where it has them.
    const migrationFailedFixOn:
      | Readonly<Partial<Record<ServerInstallKind, string>>>
      | undefined =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.MigrationFailed]
        .fixOn;

    expect(INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetes).toBe(
      migrationFailedFixOn?.[ServerInstallKind.Kubernetes],
    );
  });

  /*
   * #13067: with migrate.enabled: false the chart renders no migrate Job
   * (getMigrateJob is null), and the app's pods run the migrations as they
   * start. Restarting them is what runs it again, and their log holds the
   * error: no Job to delete, and no log of one to read.
   */
  test("on Kubernetes without a migrate Job, its fix restarts the app's pods, which run the migration as they start (#13067)", () => {
    const finding: InstallationHealthFinding = InstallationHealthUtil.evaluate(
      facts({
        upgrade: STOPPED,
        installKind: ServerInstallKind.Kubernetes,
        migrateJob: null,
      }),
    )[0]!;

    expect(finding.id).toBe(InstallationHealthFindingId.UpgradeStuck);
    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetesWithoutMigrateJob,
    );
    expect(finding.fixSentence).toBe(
      "Fix what the error names, then restart the app's pods, which run the migration again as they start (migrate.enabled: false): kubectl rollout restart deployment -n <namespace> <release>-app. Their log: kubectl logs -n <namespace> -l app=<release>-app --prefix --tail=-1.",
    );
    expect(finding.fixSentence).not.toContain("Job");
    expect(finding.fixSentence).not.toContain("-migrate");
    expect(finding.fixSentence).not.toContain("restarting pods does not");

    // A reader that did not ask is told the Job's, which the chart runs.
    expect(
      InstallationHealthUtil.evaluate(
        facts({
          upgrade: STOPPED,
          installKind: ServerInstallKind.Kubernetes,
        }),
      )[0]!.fix,
    ).toBe(INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetes);
    // Docker Compose has no migrate Job either way.
    expect(
      InstallationHealthUtil.evaluate(
        facts({
          upgrade: STOPPED,
          installKind: ServerInstallKind.DockerCompose,
          migrateJob: null,
        }),
      )[0]!.fix,
    ).toBe(INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.dockerCompose);
  });

  test("a failure without a time says so, in words a terminal reads", () => {
    const finding: InstallationHealthFinding = InstallationHealthUtil.evaluate(
      facts({ upgrade: { ...STOPPED, failedAt: null } }),
    )[0]!;

    expect(finding.values["time"]).toBe("an unknown date");
    expect(finding.times).toBeUndefined();
  });

  test("a server with no upgrade under way says nothing of one", () => {
    expect(
      InstallationHealthUtil.evaluate(
        facts({
          version: {
            current: "18.3.0",
            latest: "18.3.0",
            isUpdateAvailable: false,
            isUpdateCheckDisabled: false,
          },
        }),
      ),
    ).toEqual([]);
    expect(InstallationHealthUtil.upgradeFindings(facts())).toEqual([]);
    expect(
      InstallationHealthUtil.upgradeFindings(facts({ upgrade: null })),
    ).toEqual([]);
  });

  test("its words and fixes fill every placeholder they name", () => {
    const values: Record<string, string> = {
      target: "18.4.0",
      current: "18.3.0",
      name: "AddFooIndex",
      reason: "boom",
      time: "2026-12-04 11:00 UTC",
      // On Kubernetes, the migrate Job's and its chart's (#12889).
      release: "ou",
      namespace: "oneuptime",
      chartVersion: "18.4.0",
    };

    for (const words of [
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpgradeStuck].words,
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpgradeStuck].fix,
      ...Object.values(INSTALLATION_HEALTH_UPGRADE_STUCK_FIX),
    ]) {
      for (const placeholder of getTemplatePlaceholders(words)) {
        expect({ words, placeholder, has: placeholder in values }).toEqual({
          words,
          placeholder,
          has: true,
        });
      }
    }
  });
});

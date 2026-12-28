import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import UpgradeHealthUtil, {
  INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS,
  INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS,
  INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX,
  INSTALLATION_HEALTH_UPGRADE_STUCK_FIX,
  INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS,
  InstallationHealthUpgrade,
  InstallationHealthUpgradeState,
  UpgradeMigrationFailure,
} from "../../../Types/InstallationHealth/UpgradeHealth";
import {
  MigrationRunPhase,
  MigrationRunRunner,
  MigrationRunSnapshot,
  MigrationRunStatus,
} from "../../../Types/Database/MigrationRun";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";

/*
 * AN UPGRADE UNDER WAY, FROM THE RUNS OF ITS MIGRATIONS (#12883).
 *
 * The new release's migrate Job keeps a row of MigrationRun up to date
 * while it goes: the migration it is on, its place, and a heartbeat every 15
 * seconds. The old release's pods, which answer OneUptime Health meanwhile,
 * read the latest run of a newer release: being applied while its heartbeat
 * goes on, stopped once it has been silent for more than 2 minutes, failed
 * with its error, over once done. Without one, the failures it recorded
 * say whether it stopped (UpgradeHealth.test.ts).
 */

const READ_AT_MS: number = Date.parse("2026-12-04T12:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;

function ago(ms: number): string {
  return new Date(READ_AT_MS - ms).toISOString();
}

// The 18.4.0 migrate Job, 9 minutes into its twelfth schema migration of 31.
function run(
  overrides: Partial<MigrationRunSnapshot> = {},
): MigrationRunSnapshot {
  return {
    appVersion: "18.4.0",
    runner: MigrationRunRunner.MigrateJob,
    hostName: "oneuptime-migrate-7-x2k4p",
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
    readAt: ago(0),
    ...overrides,
  };
}

function failure(
  overrides: Partial<UpgradeMigrationFailure> = {},
): UpgradeMigrationFailure {
  return {
    migrationName: "AddFooIndex1809270000000",
    errorMessage: 'column "foo" of relation "Monitor" already exists',
    attemptedAt: ago(60 * MINUTE_MS),
    appVersion: "18.4.0",
    isApplied: false,
    ...overrides,
  };
}

function fromRuns(
  runs: Array<MigrationRunSnapshot>,
  failures: Array<UpgradeMigrationFailure> = [],
): InstallationHealthUpgrade | null {
  return UpgradeHealthUtil.fromRuns({
    currentVersion: "18.3.0",
    runs: runs,
    failures: failures,
    nowMs: READ_AT_MS,
  });
}

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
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

function onlyFinding(
  upgrade: InstallationHealthUpgrade | null,
  installKind?: ServerInstallKind,
): InstallationHealthFinding {
  const findings: Array<InstallationHealthFinding> =
    InstallationHealthUtil.evaluate(
      facts({
        upgrade: upgrade,
        ...(installKind
          ? { queueWorkers: { installKind: installKind, queuesWorkedHere: [] } }
          : {}),
      }),
    );

  expect(findings).toHaveLength(1);

  return findings[0]!;
}

describe("the upgrade, from the latest run of a newer release", () => {
  test("a run whose heartbeat goes on is being applied: the migration, its place and how long it has run", () => {
    expect(fromRuns([run()])).toEqual({
      targetVersion: "18.4.0",
      state: InstallationHealthUpgradeState.Running,
      migrationName: "AddFooIndex1809270000000",
      reason: "no error was recorded",
      failedAt: null,
      migrationIndex: 12,
      migrationTotal: 31,
      runningForMs: 9 * MINUTE_MS,
    });
  });

  test("one silent for more than 2 minutes has stopped, however it is marked", () => {
    expect(fromRuns([run({ heartbeatAt: ago(2 * MINUTE_MS) })])).toMatchObject({
      state: InstallationHealthUpgradeState.Running,
    });
    expect(fromRuns([run({ heartbeatAt: ago(3 * MINUTE_MS) })])).toMatchObject({
      state: InstallationHealthUpgradeState.Stopped,
      migrationName: "AddFooIndex1809270000000",
      silentForMs: 3 * MINUTE_MS,
    });
  });

  test("one that failed says where, why and when, and one between two migrations names none", () => {
    expect(
      fromRuns([
        run({
          status: MigrationRunStatus.Failed,
          errorMessage: 'column "foo" of relation "Monitor" already exists',
          finishedAt: ago(5 * MINUTE_MS),
        }),
      ]),
    ).toMatchObject({
      state: InstallationHealthUpgradeState.Failed,
      migrationName: "AddFooIndex1809270000000",
      reason: 'column "foo" of relation "Monitor" already exists',
      failedAt: ago(5 * MINUTE_MS),
    });
    expect(
      fromRuns([
        run({
          status: MigrationRunStatus.Failed,
          migrationName: null,
          migrationIndex: null,
          migrationTotal: null,
          errorMessage: null,
          finishedAt: ago(MINUTE_MS),
        }),
      ]),
    ).toMatchObject({
      state: InstallationHealthUpgradeState.Failed,
      migrationName: "",
      reason: "no error was recorded",
    });
  });

  test("one that is done is no upgrade to tell, whatever failures it recorded on the way", () => {
    expect(
      fromRuns(
        [
          run({
            status: MigrationRunStatus.Done,
            migrationName: null,
            finishedAt: ago(MINUTE_MS),
          }),
        ],
        [failure()],
      ),
    ).toBe(null);
  });

  test("the latest run of a newer release tells, past this release's own and older ones", () => {
    expect(
      fromRuns([
        run({ appVersion: "18.3.0", status: MigrationRunStatus.Done }),
        run({ appVersion: "18.2.0", status: MigrationRunStatus.Done }),
        run({
          status: MigrationRunStatus.Failed,
          errorMessage: "boom",
          finishedAt: ago(10 * MINUTE_MS),
        }),
        run({ status: MigrationRunStatus.Done }),
      ]),
    ).toMatchObject({
      targetVersion: "18.4.0",
      state: InstallationHealthUpgradeState.Failed,
      reason: "boom",
    });
  });

  test("without a newer release's run, the failures it recorded tell", () => {
    expect(
      fromRuns([run({ appVersion: "18.3.0" })], [failure()]),
    ).toMatchObject({
      state: InstallationHealthUpgradeState.Failed,
      migrationName: "AddFooIndex1809270000000",
    });
    expect(fromRuns([], [])).toBe(null);
  });

  test("a run that stopped or failed more than 48 hours ago leaves nothing behind; one that goes on is told however long it runs", () => {
    expect(
      fromRuns([
        run({
          status: MigrationRunStatus.Failed,
          finishedAt: ago(49 * 60 * MINUTE_MS),
        }),
      ]),
    ).toBe(null);
    expect(fromRuns([run({ heartbeatAt: ago(49 * 60 * MINUTE_MS) })])).toBe(
      null,
    );
    expect(
      fromRuns([
        run({
          startedAt: ago(50 * 60 * MINUTE_MS),
          migrationStartedAt: ago(50 * 60 * MINUTE_MS),
        }),
      ]),
    ).toMatchObject({
      state: InstallationHealthUpgradeState.Running,
      runningForMs: 50 * 60 * MINUTE_MS,
    });
  });

  test("an upgrade under way, as a server answered it, reads back as it was, its extras checked", () => {
    const upgrade: InstallationHealthUpgrade = fromRuns([run()])!;

    expect(UpgradeHealthUtil.read(JSON.parse(JSON.stringify(upgrade)))).toEqual(
      upgrade,
    );
    expect(
      UpgradeHealthUtil.read({
        ...upgrade,
        migrationIndex: -1,
        migrationTotal: "31",
        runningForMs: Number.NaN,
      }),
    ).toEqual({
      targetVersion: "18.4.0",
      state: InstallationHealthUpgradeState.Running,
      migrationName: "AddFooIndex1809270000000",
      reason: "no error was recorded",
      failedAt: null,
    });
  });
});

describe("OneUptime Health, answered by the old release during the upgrade", () => {
  test("while the migrate Job applies a migration: a warning that names it, its place and how long it has run", () => {
    const finding: InstallationHealthFinding = onlyFinding(fromRuns([run()]));

    expect(finding).toMatchObject({
      id: InstallationHealthFindingId.UpgradeInProgress,
      level: InstallationHealthLevel.Warn,
      title: "Upgrade",
      words:
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpgradeInProgress]
          .words,
      fix: INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.UpgradeInProgress
      ].fix,
      plurals: {
        elapsed: {
          count: 9,
          one: "{{count}} minute",
          other: "{{count}} minutes",
        },
      },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
    });
    expect(finding.sentence).toBe(
      "Upgrading to 18.4.0: migration 12 of 31 (AddFooIndex1809270000000) has run for 9 minutes. OneUptime keeps serving on 18.3.0 until it finishes.",
    );
    expect(finding.fixSentence).toBe(
      // Where on the Migrations page to read (FixPagesShowWhatTheyName, #12791).
      "Nothing to do while it runs: OneUptime moves to 18.4.0 once its migrations are applied. Follow it under Database migrations on the Migrations page.",
    );
  });

  test("on a migration whose place is not known, and between two migrations, it says what it knows", () => {
    expect(
      onlyFinding(
        fromRuns([
          run({
            phase: MigrationRunPhase.DataMigration,
            migrationName: "MigrateFooData",
            migrationIndex: null,
          }),
        ]),
      ).sentence,
    ).toBe(
      "Upgrading to 18.4.0: migration MigrateFooData has run for 9 minutes. OneUptime keeps serving on 18.3.0 until it finishes.",
    );

    const between: InstallationHealthFinding = onlyFinding(
      fromRuns([
        run({
          phase: MigrationRunPhase.ClickhouseSchema,
          migrationName: null,
          migrationIndex: null,
          migrationTotal: null,
          migrationStartedAt: null,
          startedAt: ago(2 * 60 * MINUTE_MS + 5 * MINUTE_MS),
        }),
      ]),
    );

    expect(between.words).toBe(
      INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS.betweenMigrations,
    );
    expect(between.sentence).toBe(
      "Upgrading to 18.4.0: its migrations have run for 2 hours. OneUptime keeps serving on 18.3.0 until they finish.",
    );
  });

  test("a run whose heartbeat stopped is something to fix: how long it has been silent, in which migration", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      fromRuns([run({ heartbeatAt: ago(3 * MINUTE_MS) })]),
      ServerInstallKind.Kubernetes,
    );

    expect(finding).toMatchObject({
      id: InstallationHealthFindingId.UpgradeStuck,
      level: InstallationHealthLevel.Fix,
      words: INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.stopped,
      fix: INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.kubernetes,
    });
    expect(finding.sentence).toBe(
      "The upgrade to 18.4.0 stopped reporting 3 minutes ago, in its database migration AddFooIndex1809270000000, so OneUptime still runs 18.3.0. What applied it stopped without saying why: it was killed, or lost the database.",
    );
    expect(
      onlyFinding(
        fromRuns([
          run({ heartbeatAt: ago(3 * MINUTE_MS), migrationName: null }),
        ]),
      ).words,
    ).toBe(INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.stoppedBetweenMigrations);
  });

  test("a stopped run's fix is the install's own, and both ways when it cannot tell", () => {
    const stopped: InstallationHealthUpgrade = fromRuns([
      run({ heartbeatAt: ago(3 * MINUTE_MS) }),
    ])!;

    expect(onlyFinding(stopped, ServerInstallKind.DockerCompose).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.dockerCompose,
    );
    expect(onlyFinding(stopped, ServerInstallKind.Unknown).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.anyInstall,
    );
    expect(onlyFinding(stopped).fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.anyInstall,
    );
  });

  test("on Kubernetes a stopped run's fix names the migrate Job of the release it upgrades to, and how to run it again (#12889)", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          upgrade: fromRuns([run({ heartbeatAt: ago(3 * MINUTE_MS) })]),
          installKind: ServerInstallKind.Kubernetes,
          migrateJob: { release: "ou", namespace: "oneuptime" },
        }),
      );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.kubernetes,
    );
    expect(findings[0]!.fixSentence).toBe(
      "See why the migrate Job stopped: kubectl describe job -n oneuptime -l app=ou-migrate, or diagnose.sh. Then run it again (restarting pods does not): kubectl delete job -n oneuptime -l app=ou-migrate, then helm upgrade ou oneuptime/oneuptime -n oneuptime --version 18.4.0 --reset-then-reuse-values. Under Argo CD, delete the Job and sync. It applies the migrations that are left.",
    );
  });

  /*
   * #13067: with migrate.enabled: false there is no migrate Job: what
   * stopped is a pod that applied the migrations as it started, and the
   * app's pods apply what is left when they start again.
   */
  test("on Kubernetes without a migrate Job, a stopped or failed run's fix restarts the app's pods, and names no Job (#13067)", () => {
    const withoutJob: (
      upgrade: InstallationHealthUpgrade | null,
    ) => InstallationHealthFinding = (
      upgrade: InstallationHealthUpgrade | null,
    ): InstallationHealthFinding => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          facts({
            upgrade: upgrade,
            installKind: ServerInstallKind.Kubernetes,
            migrateJob: null,
          }),
        );

      expect(findings).toHaveLength(1);

      return findings[0]!;
    };

    const stopped: InstallationHealthFinding = withoutJob(
      fromRuns([run({ heartbeatAt: ago(3 * MINUTE_MS) })]),
    );

    expect(stopped.words).toBe(INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.stopped);
    expect(stopped.fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.kubernetesWithoutMigrateJob,
    );
    expect(stopped.fixSentence).toBe(
      "See why the pod applying the migrations stopped: kubectl get pods -n <namespace> shows the pods that restarted, and kubectl describe pod -n <namespace> with a pod's name says why. Then restart the app's pods, which apply the migrations that are left as they start (migrate.enabled: false): kubectl rollout restart deployment -n <namespace> <release>-app.",
    );

    const failed: InstallationHealthFinding = withoutJob(
      fromRuns([
        run({
          status: MigrationRunStatus.Failed,
          migrationName: null,
          errorMessage:
            "ENCRYPTION_SECRET is not the key this database was encrypted with",
          finishedAt: "2026-12-04T11:00:00.000Z",
        }),
      ]),
    );

    expect(failed.words).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.failedBetweenMigrations,
    );
    expect(failed.fix).toBe(
      INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetesWithoutMigrateJob,
    );

    for (const finding of [stopped, failed]) {
      expect(finding.fixSentence).not.toContain("Job");
      expect(finding.fixSentence).not.toContain("-migrate");
      expect(finding.fixSentence).not.toContain("restarting pods does not");
    }
  });

  /*
   * #13116: the migrate Job refused the upgrade, as it skips a major
   * version, before it migrated anything. Its fix is not to run the same
   * upgrade again, which is refused again, but to take the major versions
   * in turn.
   */
  test("a run the migrate Job refused for skipping a major version says so, and its fix takes the major versions in turn", () => {
    const refusal: string =
      "Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 18.3.0, and this is 20.1.0.";
    const upgrade: InstallationHealthUpgrade = fromRuns([
      run({
        appVersion: "20.1.0",
        status: MigrationRunStatus.Failed,
        phase: MigrationRunPhase.MajorVersionCheck,
        migrationName: null,
        migrationIndex: null,
        migrationTotal: null,
        errorMessage: refusal,
        finishedAt: "2026-12-04T11:00:00.000Z",
      }),
    ])!;

    expect(upgrade).toMatchObject({
      targetVersion: "20.1.0",
      state: InstallationHealthUpgradeState.Failed,
      migrationName: "",
      reason: refusal,
      isMajorVersionSkip: true,
    });

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          upgrade: upgrade,
          installKind: ServerInstallKind.Kubernetes,
          migrateJob: { release: "ou", namespace: "oneuptime" },
          version: {
            current: "18.3.0",
            latest: "20.1.0",
            isUpdateAvailable: true,
            isUpdateCheckDisabled: false,
          },
        }),
      );

    // The finding of the upgrade alone: not that 20.1.0 is out, too.
    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.UpgradeStuck,
      level: InstallationHealthLevel.Fix,
      words: INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS.words,
      fix: INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS.fix,
      times: { time: "2026-12-04T11:00:00.000Z" },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.migrations,
    });
    expect(findings[0]!.sentence).toBe(
      "The migrate Job refused the upgrade to 20.1.0 on 2026-12-04 11:00 UTC, before it migrated anything, as it skips a major version: OneUptime still runs 18.3.0.",
    );
    // Never the same upgrade again: the major versions, in turn.
    expect(findings[0]!.fixSentence).toBe(
      "Upgrade one major version at a time (18 → 19 → 20), with the latest chart of each in turn: helm upgrade ou oneuptime/oneuptime -n oneuptime --version <chart version> --reset-then-reuse-values, and let its migrate Job finish before the next. Under Argo CD, set the chart version and sync, one major version at a time. To skip one anyway, with a backup you have checked, set migrate.allowMajorSkip: true for that upgrade.",
    );
    expect(findings[0]!.fixSentence).not.toContain("--version 20.1.0");
  });

  test("a refused upgrade reads back as a server answered it, and only a failed one was refused", () => {
    const refused: InstallationHealthUpgrade = {
      targetVersion: "20.1.0",
      state: InstallationHealthUpgradeState.Failed,
      migrationName: "",
      reason: "Refusing to skip multiple major versions in one upgrade.",
      failedAt: "2026-12-04T11:00:00.000Z",
      isMajorVersionSkip: true,
    };

    expect(UpgradeHealthUtil.read(JSON.parse(JSON.stringify(refused)))).toEqual(
      refused,
    );
    expect(
      UpgradeHealthUtil.read({
        ...refused,
        state: InstallationHealthUpgradeState.Stopped,
      })?.isMajorVersionSkip,
    ).toBeUndefined();
    expect(
      UpgradeHealthUtil.read({ ...refused, isMajorVersionSkip: "yes" })
        ?.isMajorVersionSkip,
    ).toBeUndefined();

    // A run that failed in another step, or in none, is no refusal.
    for (const phase of [MigrationRunPhase.PostgresSchema, null]) {
      expect(
        fromRuns([
          run({
            status: MigrationRunStatus.Failed,
            phase: phase,
            errorMessage: "boom",
            finishedAt: "2026-12-04T11:00:00.000Z",
          }),
        ])?.isMajorVersionSkip,
      ).toBeUndefined();
    }
  });

  test("a refused upgrade's fix names the major versions in turn, a pod not told its release leaves names to fill in, and a long way says only its ends", () => {
    const stepsOf: (current: string, target: string) => string = (
      current: string,
      target: string,
    ): string => {
      return UpgradeHealthUtil.describe({
        upgrade: {
          targetVersion: target,
          state: InstallationHealthUpgradeState.Failed,
          migrationName: "",
          reason: "Refusing to skip multiple major versions in one upgrade.",
          failedAt: null,
          isMajorVersionSkip: true,
        },
        currentVersion: current,
        installKind: ServerInstallKind.Kubernetes,
      }).values["steps"]!;
    };

    expect(stepsOf("18.3.0", "20.1.0")).toBe("18 → 19 → 20");
    expect(stepsOf("16.0.0", "19.2.3")).toBe("16 → 17 → 18 → 19");
    expect(stepsOf("18.3.0", "40.0.0")).toBe("18 → … → 40");

    const values: Record<string, string> = UpgradeHealthUtil.describe({
      upgrade: {
        targetVersion: "20.1.0",
        state: InstallationHealthUpgradeState.Failed,
        migrationName: "",
        reason: "Refusing to skip multiple major versions in one upgrade.",
        failedAt: null,
        isMajorVersionSkip: true,
      },
      currentVersion: "18.3.0",
      installKind: ServerInstallKind.Kubernetes,
    }).values;

    expect(values).toMatchObject({
      release: "<release>",
      namespace: "<namespace>",
    });
  });

  test("a run that failed between two migrations says when, and the error", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      fromRuns([
        run({
          status: MigrationRunStatus.Failed,
          migrationName: null,
          errorMessage:
            "ENCRYPTION_SECRET is not the key this database was encrypted with",
          finishedAt: "2026-12-04T11:00:00.000Z",
        }),
      ]),
      ServerInstallKind.Kubernetes,
    );

    expect(finding).toMatchObject({
      id: InstallationHealthFindingId.UpgradeStuck,
      level: InstallationHealthLevel.Fix,
      words: INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.failedBetweenMigrations,
      fix: INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetes,
      times: { time: "2026-12-04T11:00:00.000Z" },
    });
    expect(finding.sentence).toBe(
      "The upgrade to 18.4.0 stopped on 2026-12-04 11:00 UTC, so OneUptime still runs 18.3.0. The error: ENCRYPTION_SECRET is not the key this database was encrypted with",
    );
  });

  test("while an upgrade to the latest release is under way, that a newer release is out is not said", () => {
    const ids: Array<string> = InstallationHealthUtil.evaluate(
      facts({ upgrade: fromRuns([run()]) }),
    ).map((finding: InstallationHealthFinding): string => {
      return finding.id;
    });

    expect(ids).toEqual([InstallationHealthFindingId.UpgradeInProgress]);
  });

  test("its words and fixes fill every placeholder they name", () => {
    const values: Record<string, string> = {
      target: "18.4.0",
      current: "18.3.0",
      name: "AddFooIndex",
      index: "12",
      total: "31",
      elapsed: "9 minutes",
      silence: "3 minutes",
      reason: "boom",
      time: "2026-12-04 11:00 UTC",
      // On Kubernetes, the migrate Job's and its chart's (#12889).
      release: "ou",
      namespace: "oneuptime",
      chartVersion: "18.4.0",
      // A refused upgrade's major versions, in turn (#13116).
      steps: "18 → 19 → 20",
    };

    for (const words of [
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpgradeInProgress]
        .words,
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpgradeInProgress]
        .fix,
      ...Object.values(INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS),
      ...Object.values(INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS),
      ...Object.values(INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX),
      ...Object.values(INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS),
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

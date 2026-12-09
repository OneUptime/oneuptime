import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  InstallationHealthMigrateJob,
  MIGRATE_JOB_UNKNOWN_VALUES,
  getMigrationFixOn,
} from "../../../Types/InstallationHealth/MigrateJob";
import {
  HELM_RELEASE_NAME_ENVIRONMENT_KEY,
  getMigrateJob,
} from "../../../Server/Utils/ServerSetup/MigrateJob";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  createTranslator,
  fillTemplate,
  getTemplatePlaceholders,
  Translator,
} from "../../../Types/Translator";
import fs from "fs";
import path from "path";

/*
 * A FAILED MIGRATION RUNS AGAIN THE WAY ITS INSTALL RUNS MIGRATIONS
 * (#12889).
 *
 * The Helm chart's runtime pods skip migrations: its migrate Job runs them,
 * once per helm upgrade. "Restart OneUptime", the fix OneUptime Health gave
 * everywhere, runs none there. Now:
 *
 *   - on Kubernetes, while that Job runs them, the fixes name the Job's log
 *     and the commands that run it again, with the release, namespace and
 *     chart version filled in;
 *   - on Docker Compose they still say to restart, and name the app's log;
 *   - with migrate.enabled: false, or on a server that cannot tell, the
 *     restart they always named.
 */

const EARLIER: string = "2026-11-10T09:30:00.000Z";

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const ENGLISH: Translator = createTranslator(undefined, "en");

const JOB: InstallationHealthMigrateJob = {
  release: "ou",
  namespace: "oneuptime",
};

const FAILED: InstallationHealthFacts["migrations"] = {
  pending: 2,
  failure: {
    name: "BackfillMonitorOwners1809110968240",
    reason: 'relation "x" does not exist',
    at: EARLIER,
  },
};

const PENDING: InstallationHealthFacts["migrations"] = {
  pending: 3,
  failure: null,
};

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: FAILED,
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

// The migration finding of these facts.
function migrationFinding(
  overrides: Partial<InstallationHealthFacts>,
): InstallationHealthFinding {
  const findings: Array<InstallationHealthFinding> =
    InstallationHealthUtil.evaluate(facts(overrides)).filter(
      (finding: InstallationHealthFinding): boolean => {
        return (
          finding.id === InstallationHealthFindingId.MigrationFailed ||
          finding.id === InstallationHealthFindingId.MigrationsPending
        );
      },
    );

  expect(findings).toHaveLength(1);

  return findings[0]!;
}

const KUBERNETES_FAILED_FIX: string =
  "Fix what the error names, then run the migrate Job again (restarting pods does not): kubectl delete job -n oneuptime -l app=ou-migrate, then helm upgrade ou oneuptime/oneuptime -n oneuptime --version 18.4.0 --reset-then-reuse-values. Under Argo CD, delete the Job and sync. Its log: kubectl logs -n oneuptime -l app=ou-migrate --prefix --tail=-1.";

describe("a migration that failed, or has not finished", () => {
  test("on Kubernetes, the migrate Job runs it again, with this release's names", () => {
    const failed: InstallationHealthFinding = migrationFinding({
      installKind: ServerInstallKind.Kubernetes,
      migrateJob: JOB,
    });

    expect(failed.fixSentence).toBe(KUBERNETES_FAILED_FIX);
    expect(failed.fixSentence).not.toContain("restart OneUptime");

    const pending: InstallationHealthFinding = migrationFinding({
      installKind: ServerInstallKind.Kubernetes,
      migrateJob: JOB,
      migrations: PENDING,
    });

    expect(pending.fixSentence).toBe(
      "Wait a few minutes: the migrate Job runs them. If they do not finish, read its log with kubectl logs -n oneuptime -l app=ou-migrate --prefix --tail=-1, then run it again (restarting pods does not): kubectl delete job -n oneuptime -l app=ou-migrate, then helm upgrade ou oneuptime/oneuptime -n oneuptime --version 18.4.0 --reset-then-reuse-values. Under Argo CD, delete the Job and sync.",
    );
  });

  test("a chart that did not name its release leaves a name to fill in", () => {
    const finding: InstallationHealthFinding = migrationFinding({
      installKind: ServerInstallKind.Kubernetes,
      migrateJob: { release: null, namespace: null },
    });

    expect(finding.fixSentence).toContain(
      "kubectl delete job -n <namespace> -l app=<release>-migrate, then helm upgrade <release> oneuptime/oneuptime -n <namespace> --version 18.4.0 --reset-then-reuse-values",
    );
    expect(finding.fixSentence).not.toContain("{{");
  });

  test("on Docker Compose, a restart runs it again, and the app's log says why", () => {
    const failed: InstallationHealthFinding = migrationFinding({
      installKind: ServerInstallKind.DockerCompose,
    });

    expect(failed.fixSentence).toBe(
      "Fix what the error names, then restart OneUptime so the migration runs again: npm stop, then npm start. The app's log: npm run logs --services=app.",
    );

    const pending: InstallationHealthFinding = migrationFinding({
      installKind: ServerInstallKind.DockerCompose,
      migrations: PENDING,
    });

    expect(pending.fixSentence).toBe(
      "Wait a few minutes. If they do not finish, read the app's log with npm run logs --services=app, then restart OneUptime: npm stop, then npm start.",
    );

    for (const finding of [failed, pending]) {
      expect(finding.fixSentence).not.toMatch(/helm|kubectl/);
    }
  });

  test("with migrate.enabled false, or on a server that cannot tell, the restart it always named", () => {
    for (const overrides of [
      // The chart's pods migrate as they start: no Job to run again.
      { installKind: ServerInstallKind.Kubernetes, migrateJob: null },
      { installKind: ServerInstallKind.Unknown, migrateJob: JOB },
      { installKind: ServerInstallKind.Unknown },
      {},
    ] as Array<Partial<InstallationHealthFacts>>) {
      expect(migrationFinding(overrides).fix).toBe(
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.MigrationFailed]
          .fix,
      );
      expect(migrationFinding({ ...overrides, migrations: PENDING }).fix).toBe(
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.MigrationsPending]
          .fix,
      );
    }
  });

  test("keeps its id, level, words and page on every install, and links to the guide that runs them again", () => {
    for (const overrides of [
      { installKind: ServerInstallKind.Kubernetes, migrateJob: JOB },
      { installKind: ServerInstallKind.DockerCompose },
      {},
    ] as Array<Partial<InstallationHealthFacts>>) {
      const failed: InstallationHealthFinding = migrationFinding(overrides);
      const pending: InstallationHealthFinding = migrationFinding({
        ...overrides,
        migrations: PENDING,
      });

      expect([failed.id, failed.level]).toEqual([
        InstallationHealthFindingId.MigrationFailed,
        InstallationHealthLevel.Fix,
      ]);
      expect([pending.id, pending.level]).toEqual([
        InstallationHealthFindingId.MigrationsPending,
        InstallationHealthLevel.Warn,
      ]);
      expect(failed.sentence).toBe(
        'The database migration BackfillMonitorOwners1809110968240 failed on 2026-11-10 09:30 UTC: relation "x" does not exist',
      );
      expect(pending.sentence).toBe(
        "Database migrations are still running: 3 left. They run while OneUptime starts.",
      );

      for (const finding of [failed, pending]) {
        expect(finding.adminPath).toBe("/admin/health/migrations");
        expect(finding.guidePath).toBe(
          INSTALLATION_HEALTH_GUIDES.runMigrationsAgain,
        );
      }
    }
  });

  test("the Admin Dashboard words the fix as the terminals do, from the finding's own values", () => {
    for (const overrides of [
      { installKind: ServerInstallKind.Kubernetes, migrateJob: JOB },
      { installKind: ServerInstallKind.DockerCompose },
    ] as Array<Partial<InstallationHealthFacts>>) {
      for (const migrations of [FAILED, PENDING]) {
        const finding: InstallationHealthFinding = migrationFinding({
          ...overrides,
          migrations,
        });

        for (const placeholder of getTemplatePlaceholders(finding.fix!)) {
          expect(finding.values).toHaveProperty(placeholder);
        }

        expect(ENGLISH.translateTemplate(finding.fix!, finding.values)).toBe(
          finding.fixSentence,
        );
      }
    }
  });
});

describe("the migrate Job a server is told of", () => {
  test("is the chart's while its pods do not migrate as they start", () => {
    expect(
      getMigrateJob({
        RUN_DATABASE_MIGRATIONS_ON_BOOT: "false",
        [HELM_RELEASE_NAME_ENVIRONMENT_KEY]: "ou",
        POD_NAMESPACE: "oneuptime",
      }),
    ).toEqual(JOB);

    // A chart from before #12889 names no release.
    expect(
      getMigrateJob({
        RUN_DATABASE_MIGRATIONS_ON_BOOT: "false",
        POD_NAMESPACE: "oneuptime",
      }),
    ).toEqual({ release: null, namespace: "oneuptime" });
  });

  test("is none while the server migrates as it starts: Docker Compose, migrate.enabled false", () => {
    for (const value of [undefined, "true", "", "FALSE "]) {
      expect(
        getMigrateJob({
          RUN_DATABASE_MIGRATIONS_ON_BOOT: value,
          [HELM_RELEASE_NAME_ENVIRONMENT_KEY]: "ou",
        }),
      ).toBeNull();
    }
  });

  test("puts no name in a command that Kubernetes would not take", () => {
    for (const name of [
      "ou; rm -rf /",
      "$(id)",
      "OU",
      "-ou",
      "ou-",
      "a".repeat(254),
    ]) {
      expect(
        getMigrateJob({
          RUN_DATABASE_MIGRATIONS_ON_BOOT: "false",
          [HELM_RELEASE_NAME_ENVIRONMENT_KEY]: name,
          POD_NAMESPACE: name,
        }),
      ).toEqual({ release: null, namespace: null });
    }

    expect(
      getMigrateJob({
        RUN_DATABASE_MIGRATIONS_ON_BOOT: "false",
        [HELM_RELEASE_NAME_ENVIRONMENT_KEY]: " my-oneuptime ",
        POD_NAMESPACE: "team.oneuptime-2",
      }),
    ).toEqual({ release: "my-oneuptime", namespace: "team.oneuptime-2" });
  });

  test("only Kubernetes, with a Job, has values of its own", () => {
    expect(
      getMigrationFixOn({
        installKind: ServerInstallKind.Kubernetes,
        migrateJob: { release: null, namespace: null },
        version: "",
      }),
    ).toEqual({
      installKind: ServerInstallKind.Kubernetes,
      values: MIGRATE_JOB_UNKNOWN_VALUES,
    });

    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Unknown,
      undefined,
    ]) {
      expect(
        getMigrationFixOn({ installKind, migrateJob: JOB, version: "18.4.0" }),
      ).toEqual({ installKind, values: {} });
    }
  });
});

describe("what the fix names is what the chart and the guide have", () => {
  const read: (relativePath: string) => string = (
    relativePath: string,
  ): string => {
    return fs.readFileSync(path.join(REPOSITORY_ROOT, relativePath), "utf8");
  };

  test("the app is told its release, and the Job and its pods carry the label the fix selects them by", () => {
    const app: string = read("HelmChart/Public/oneuptime/templates/app.yaml");
    const job: string = read(
      "HelmChart/Public/oneuptime/templates/migrate-job.yaml",
    );

    expect(app).toContain(
      `- name: ${HELM_RELEASE_NAME_ENVIRONMENT_KEY}\n              value: {{ $.Release.Name | quote }}`,
    );
    // On the Job, and on the pods of its template (the file's other documents, such as its keys' Secret, aside).
    const isJob: RegExp = /^kind: Job$/m;
    const jobDocument: string | undefined = job
      .split(/\n---\n/)
      .find((document: string): boolean => {
        return isJob.test(document);
      });

    expect(
      (jobDocument || "").match(
        /^\s+app: \{\{ \.Release\.Name \}\}-migrate$/gm,
      ),
    ).toHaveLength(2);
  });

  test("the guide's Kubernetes steps are the fix's commands, and its anchor is the guide's heading", () => {
    const guide: string = read(
      "packages/App/FeatureSet/Docs/Content/en/installation/upgrading.md",
    );
    const [page, anchor] = INSTALLATION_HEALTH_GUIDES.runMigrationsAgain.split(
      "#",
    ) as [string, string];

    expect(page).toBe("/docs/installation/upgrading");
    expect(guide).toContain(`\n### Run the migrations again\n`);
    expect(anchor).toBe("run-the-migrations-again");

    // Read as getInstallKindWords reads them: each install's own, where it has them.
    const fixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.MigrationFailed]
        .fixOn || {};
    const unknown: string = fillTemplate(
      fixOn[ServerInstallKind.Kubernetes]!,
      MIGRATE_JOB_UNKNOWN_VALUES,
    );

    for (const command of [
      "kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1",
      "kubectl delete job -n <namespace> -l app=<release>-migrate",
      "helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values",
    ]) {
      expect(unknown).toContain(command);
      expect(guide).toContain(`\n${command}\n`);
    }

    expect(guide).toContain("\nnpm run logs --services=app\n");
  });
});

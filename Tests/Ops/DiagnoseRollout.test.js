"use strict";

/**
 * HelmChart/Public/diagnose.sh says when a Kubernetes upgrade is stuck
 * (#12807). With the chart's default migrate.hook: false, helm upgrade
 * returns at once, the migrate Job applies the release's migrations in the
 * background, and each new pod waits for them, unready, while the old pods
 * keep serving: safe, and silent when a migration fails or runs on.
 *
 * - a migrate Job that failed is critical: the finding names the Job and
 *   what its log says went wrong, the report shows the last 30 lines of its
 *   newest pod's log, and the fix runs it again as OneUptime Health says
 *   to (#12889): delete the Job, then helm upgrade the release, pinned to
 *   the chart of the Job's version, with --reset-then-reuse-values;
 * - one running for over 15 minutes, or trying again after a pod of it
 *   failed, is a warning, with its log;
 * - a Deployment whose new pods have not been Ready for over five minutes,
 *   while pods of an older ReplicaSet keep serving, is a finding that names
 *   both images and quotes what a new pod says it waits for: critical, or a
 *   warning while the migrate Job runs;
 * - OneUptime's own checks (POST /doctor) are asked of a Ready pod, an old
 *   one, and the stuck upgrade its server reports (#12883) is printed;
 * - Jobs, Deployments and ReplicaSets it may not list are checks it could
 *   not run, and the troubleshooting guide's Role lets it list them.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js).
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");

const {
  HOUR,
  MINUTE,
  ago,
  component,
  deployment,
  healthyCluster,
  migrateJob,
  pod,
  podOf,
  replicaSet,
  runDiagnose,
  status,
  terminated,
} = require("./Utils/FakeKubectl");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const GUIDE = fs.readFileSync(
  path.join(REPO_ROOT, "HelmChart/Public/oneuptime/docs/troubleshooting.md"),
  "utf8",
);
const IMAGES = [
  "public.ecr.aws/docker/library/bash:3.2",
  "public.ecr.aws/docker/library/bash:4.2",
];
const RUN_IMAGES = process.env.RUN_DIAGNOSE_OLD_BASH_TESTS === "1";
const BUSYBOX = spawnSync("bash", ["--norc", "-c", "command -v busybox"], {
  encoding: "utf8",
}).stdout.trim();

const OLD_IMAGE = "oneuptime/app:18.4.0";
const NEW_IMAGE = "oneuptime/app:18.5.0";
// The healthy cluster's app pod is of this ReplicaSet: oneuptime-app-6d9c7b8f5-3x9q.
const OLD_SET = "oneuptime-app-6d9c7b8f5";
const NEW_SET = "oneuptime-app-7f9b6c5d8";
const NEW_POD = `${NEW_SET}-k2xzq`;
const JOB = "oneuptime-migrate-7";
const PENDING = "AddMonitorArchive1809270020000, AddMigrationRun1809270000000";

// How a finding says to run the migrate Job again (#12889): `jobs` deleted
// first, then the release upgraded to the chart of `version`.
const rerun = (version, jobs, context) => {
  return `kubectl${context ? ` --context ${context}` : ""} -n oneuptime delete job ${jobs || JOB}, then helm upgrade oneuptime oneuptime/oneuptime -n oneuptime --version ${version} --reset-then-reuse-values${context ? ` --kube-context ${context}` : ""}. Under Argo CD, delete the Job and sync.`;
};

const severities = (result) => {
  return result.findings.map((finding) => {
    return `${finding.severity} ${finding.component}`;
  });
};

const findingOf = (result, component) => {
  return result.findings.find((finding) => {
    return finding.component === component;
  });
};

// What the report prints under "== <name> ==", up to the next section.
const sectionOf = (report, name) => {
  const heading = `== ${name} ==\n`;
  const start = report.indexOf(heading);

  expect({ name, found: start !== -1 }).toEqual({ name, found: true });

  const rest = report.slice(start + heading.length);
  const end = rest.search(/\n== |\n={20}/);

  return end === -1 ? rest : rest.slice(0, end);
};

// Lines as OneUptime logs them (LOG_FORMAT=text), a second apart.
const logLines = (messages) => {
  return `${messages
    .map((message, index) => {
      return message.startsWith(" ")
        ? message
        : `2026-12-04T10:${String(Math.floor(index / 60)).padStart(2, "0")}:${String(index % 60).padStart(2, "0")}.000Z ${message}`;
    })
    .join("\n")}\n`;
};

// The log of a migrate Job pod whose schema migration failed: 40 lines,
// the error and its stack last.
const FAILED_MIGRATION_LOG = [
  "INFO OneUptime migrate: connecting to PostgreSQL directly",
  ...Array.from({ length: 33 }, (_, index) => {
    return `INFO Applying schema migration ${index + 1} of 40`;
  }),
  "ERROR Migrate failed:",
  'ERROR QueryFailedError: column "isArchived" of relation "Monitor" already exists',
  "    at PostgresQueryRunner.query (/usr/src/app/node_modules/typeorm/driver/postgres/PostgresQueryRunner.js:219:19)",
  "    at async AddMonitorArchive1809270020000.up (/usr/src/Common/Server/Infrastructure/Postgres/SchemaMigrations/1809270020000-AddMonitorArchive.ts:9:5)",
  "    at async MigrationExecutor.executePendingMigrations (/usr/src/app/node_modules/typeorm/migration/MigrationExecutor.js:225:17)",
  "WARN Telemetry: nothing to flush",
];

// The migrate Job's refusal of an upgrade from 16.2.0 to 18.5.0, which
// skips a major version, as MigratedVersion words it (#12864).
const MAJOR_SKIP_REFUSAL =
  "Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 16.2.0, and this is 18.5.0. Upgrade one major version at a time (v16 -> v17 -> v18) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (v17, v18) with helm upgrade --version, and let its migrate Job finish between steps. Nothing was migrated. See https://oneuptime.com/docs/installation/upgrading. To override this safety check anyway, set migrate.allowMajorSkip: true for this one upgrade (ONEUPTIME_ALLOW_MAJOR_SKIP=true on the migrate Job), with a verified database backup.";

// The log of a migrate Job pod that refused it, before it migrated anything.
const REFUSED_UPGRADE_LOG = [
  "INFO OneUptime migrate: checking the version this database is migrated to",
  "ERROR Migrate failed:",
  `ERROR MajorVersionSkipError: ${MAJOR_SKIP_REFUSAL}`,
  "    at MigratedVersion.refuseMajorVersionSkip (/usr/src/Common/Server/Utils/Database/MigratedVersion.ts:230:13)",
];

// What a finding says to do about it: the major versions in turn (#13116's words).
const majorSteps = (context) => {
  return `Upgrade one major version at a time (v16 -> v17 -> v18), with the latest chart of each in turn: helm upgrade oneuptime oneuptime/oneuptime -n oneuptime --version <chart version> --reset-then-reuse-values${context ? ` --kube-context ${context}` : ""}, and let its migrate Job finish before the next. Under Argo CD, set the chart version and sync, one major version at a time. To skip one anyway, with a backup you have checked, set migrate.allowMajorSkip: true for that upgrade.`;
};

// A pod of migrate Job `job`, made `created` seconds ago.
const jobPod = (job, suffix, data) => {
  const running = data.phase === "Running";

  return pod({
    name: `${job}-${suffix}`,
    labels: {
      app: "oneuptime-migrate",
      "app.kubernetes.io/component": "migrate",
      appname: "oneuptime",
      "batch.kubernetes.io/job-name": job,
      "job-name": job,
    },
    owner: { kind: "Job", name: job },
    phase: data.phase,
    created: ago(data.created),
    containers: [
      status("oneuptime-migrate", {
        image: NEW_IMAGE,
        state: running
          ? undefined
          : terminated("Error", 1, ago(Math.max(0, data.created - 60))),
        ready: running,
      }),
    ],
    initContainers: [
      status("wait-for-postgres", {
        image: NEW_IMAGE,
        state: terminated("Completed", 0, ago(data.created)),
        ready: true,
      }),
    ],
  });
};

/*
 * The healthy cluster, rolled out: its app pod made by the ReplicaSet of
 * 18.4.0, an older ReplicaSet of 18.3.0 scaled to 0, and the migrate Job of
 * 18.4.0, complete.
 */
const rolledOut = () => {
  const cluster = healthyCluster();
  const app = podOf(cluster, `${OLD_SET}-`);

  app.metadata.labels["pod-template-hash"] = "6d9c7b8f5";
  app.metadata.ownerReferences = [
    {
      apiVersion: "apps/v1",
      kind: "ReplicaSet",
      name: OLD_SET,
      controller: true,
    },
  ];
  cluster.deployments = [
    deployment({ name: "oneuptime-app", revision: 6 }),
    deployment({ name: "oneuptime-worker", revision: 4 }),
  ];
  cluster.replicasets = [
    replicaSet("oneuptime-app", {
      hash: "5c8b7d6f4",
      revision: 5,
      replicas: 0,
      image: "oneuptime/app:18.3.0",
    }),
    replicaSet("oneuptime-app", {
      hash: "6d9c7b8f5",
      revision: 6,
      replicas: 1,
      ready: 1,
      image: OLD_IMAGE,
    }),
    replicaSet("oneuptime-worker", {
      hash: "6d9c7b8f5",
      revision: 4,
      replicas: 1,
      ready: 1,
      image: OLD_IMAGE,
    }),
  ];
  cluster.jobs = [
    migrateJob("oneuptime", {
      name: "oneuptime-migrate-6",
      state: "Complete",
      started: 3 * HOUR,
    }),
  ];
  return cluster;
};

/*
 * The upgrade to 18.5.0, its migrate Job `job` (a migrateJob's data, or
 * null when Kubernetes has deleted it), and the app's new pod, Running and
 * not Ready for `notReadyFor` seconds, waiting for the migrations, listed
 * before the old pod, which keeps serving. With `wait` its log, and with
 * `previous` the log of its run before.
 */
const upgrade = (options) => {
  const given = options || {};
  const cluster = rolledOut();
  const notReadyFor =
    given.notReadyFor === undefined ? 12 * MINUTE : given.notReadyFor;
  const fresh = component("oneuptime", "app", {
    name: NEW_POD,
    labels: {
      app: "oneuptime-app",
      appname: "oneuptime",
      "pod-template-hash": "7f9b6c5d8",
    },
    owner: { kind: "ReplicaSet", name: NEW_SET },
    created: ago(notReadyFor),
    containers: [
      status("oneuptime-app", {
        image: NEW_IMAGE,
        ready: false,
        restartCount: given.previous ? 1 : 0,
      }),
    ],
  });

  cluster.pods.unshift(fresh);
  cluster.logs[NEW_POD] = logLines(
    given.wait || [
      `INFO Waiting for 2 schema migration(s) to be applied before starting: ${PENDING}. This process does not apply them itself (RUN_DATABASE_MIGRATIONS_ON_BOOT=false; in the Helm chart the migrate Job does), and its code needs them. Waiting up to 900 s (DATABASE_MIGRATION_WAIT_TIMEOUT_MS).`,
      `INFO Still waiting, after 60 s, for 2 schema migration(s): ${PENDING}.`,
      `INFO Still waiting, after 660 s, for 2 schema migration(s): ${PENDING}.`,
    ],
  );
  if (given.previous) {
    cluster.logs[`${NEW_POD}:previous`] = logLines(given.previous);
  }

  cluster.deployments[0] = deployment({
    name: "oneuptime-app",
    revision: 7,
    replicas: 1,
    updated: 1,
    ready: 1,
    available: 1,
    total: 2,
    progressing: "ReplicaSetUpdated",
  });
  cluster.replicasets.push(
    replicaSet("oneuptime-app", {
      hash: "7f9b6c5d8",
      revision: 7,
      replicas: 1,
      ready: 0,
      image: NEW_IMAGE,
      created: ago(notReadyFor),
    }),
  );
  if (given.job !== null) {
    cluster.jobs.push(
      migrateJob(
        "oneuptime",
        Object.assign(
          {
            name: JOB,
            state: "Failed",
            started: notReadyFor + MINUTE,
            image: NEW_IMAGE,
          },
          given.job || {},
        ),
      ),
    );
  }
  return cluster;
};

// The upgrade's migrate Job failed: its two pods, the newer one's log last.
const withFailedJobPods = (cluster) => {
  const older = jobPod(JOB, "x7k2p", { phase: "Failed", created: 20 * MINUTE });
  const newer = jobPod(JOB, "q4m9z", { phase: "Failed", created: 6 * MINUTE });

  cluster.pods.push(older, newer);
  cluster.logs[older.metadata.name] = logLines([
    "INFO OneUptime migrate: connecting to PostgreSQL directly",
    "ERROR An older try's error, not the newest pod's",
  ]);
  cluster.logs[newer.metadata.name] = logLines(FAILED_MIGRATION_LOG);
  return cluster;
};

// The upgrade's migrate Job refused it (#12864): each of its pods the same way.
const withRefusedJobPods = (cluster) => {
  const older = jobPod(JOB, "x7k2p", { phase: "Failed", created: 4 * MINUTE });
  const newer = jobPod(JOB, "q4m9z", { phase: "Failed", created: 2 * MINUTE });

  cluster.pods.push(older, newer);
  cluster.logs[older.metadata.name] = logLines(REFUSED_UPGRADE_LOG);
  cluster.logs[newer.metadata.name] = logLines(REFUSED_UPGRADE_LOG);
  return cluster;
};

// What the old app pod's server says of the stuck upgrade (#12883).
const STUCK_UPGRADE_LINE =
  'fix|Upgrade|The upgrade to 18.5.0 stopped: its database migration AddMonitorArchive1809270020000 failed on Dec 4, 2026, 10:00 UTC, so OneUptime still runs 18.4.0. The error: column "isArchived" of relation "Monitor" already exists|Fix what the error names, then run the migrate Job again (restarting pods does not): kubectl delete job -n oneuptime -l app=oneuptime-migrate, then helm upgrade oneuptime oneuptime/oneuptime -n oneuptime --version 18.5.0 --reset-then-reuse-values. Under Argo CD, delete the Job and sync. Its log: kubectl logs -n oneuptime -l app=oneuptime-migrate --prefix --tail=-1.';

const serverSaysTheUpgradeStopped = (cluster) => {
  cluster.exec.unshift(
    {
      pod: `^${OLD_SET}-`,
      command: "admin/health/doctor",
      stdout: `${STUCK_UPGRADE_LINE}\nVERSION|18.4.0\n`,
    },
    // The new pod, were it asked, has no server yet.
    {
      pod: `^${NEW_SET}-`,
      command: "admin/health/doctor",
      stdout: "ERROR|connect ECONNREFUSED 127.0.0.1:3002\n",
    },
  );
  return cluster;
};

// The Role and RoleBinding the troubleshooting guide gives.
/*
 * The guide's Role: the one YAML block of it that holds a Role. Its other
 * YAML blocks are the chart's values, such as the extraEnv that keeps pods
 * running after an uncaught exception (#12922).
 */
const guideRole = () => {
  const fences = (GUIDE.match(/```yaml\n[\s\S]*?```/g) || []).filter(
    (fence) => {
      return /^kind: Role$/m.test(fence);
    },
  );

  expect(fences).toHaveLength(1);

  return yaml
    .loadAll(fences[0].replace(/^```yaml\n|```$/g, ""))
    .find((document) => {
      return document.kind === "Role";
    });
};

describe("diagnose.sh's migrate Job check", () => {
  test("a migrate Job that failed is critical: it names the Job and its error, shows the last 30 lines of its newest pod's log, and says how to run it again", () => {
    const cluster = withFailedJobPods(rolledOut());

    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Failed",
        started: 25 * MINUTE,
        failed: 7,
        image: NEW_IMAGE,
      }),
    );

    const result = runDiagnose(cluster, []);
    const section = sectionOf(result.report, "Upgrade rollout");
    const shown = logLines(FAILED_MIGRATION_LOG).trimEnd().split("\n");

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: `job/${JOB}`,
        message: `The migrate Job ${JOB} failed (BackoffLimitExceeded), so the upgrade stopped: the new release's pods wait for its migrations while the old ones keep serving. Its log says: QueryFailedError: column "isArchived" of relation "Monitor" already exists`,
        // As OneUptime Health's fix of a failed migration says it (#12889).
        action: `Fix what the error names: its log, above, says it, and OneUptime Health > Migrations keeps it once Kubernetes deletes the Job, unless the Job could not reach PostgreSQL. Then run the migrate Job again (restarting pods does not): ${rerun("18.5.0")}`,
      },
    ]);
    // The newest pod's log, its last 30 lines alone.
    expect(section).toContain(
      `The last lines of its log (kubectl -n oneuptime logs ${JOB}-q4m9z):`,
    );
    expect(shown).toHaveLength(40);
    for (const line of shown.slice(-30)) {
      expect(section).toContain(`          ${line}\n`);
    }
    expect(section).not.toContain(shown[9]);
    expect(section).not.toContain("An older try's error");
    expect(result.calls).toContain(
      `-n oneuptime logs ${JOB}-q4m9z --tail=30\n`,
    );
  });

  test("one that ran as a Helm hook (migrate.hook: true) says helm stopped the upgrade before the new pods rolled out", () => {
    const cluster = withFailedJobPods(rolledOut());

    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Failed",
        started: 25 * MINUTE,
        failed: 7,
        hook: "pre-upgrade",
        // The enterprise image, from a registry of its own, by digest.
        image:
          "registry.example.com:5000/oneuptime/app:enterprise-18.5.0@sha256:0123abcd",
      }),
    );

    const result = runDiagnose(cluster, []);
    const job = findingOf(result, `job/${JOB}`);

    expect(job.message).toBe(
      `The migrate Job ${JOB} failed (BackoffLimitExceeded), so helm stopped the upgrade at its migrations (a pre-upgrade hook, migrate.hook: true), before the new release's pods rolled out. Its log says: QueryFailedError: column "isArchived" of relation "Monitor" already exists`,
    );
    // The chart of its version: a release publishes both.
    expect(job.action).toContain(rerun("18.5.0"));
  });

  test("one that ran past migrate.activeDeadlineSeconds says to raise it", () => {
    const cluster = withFailedJobPods(rolledOut());

    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Failed",
        reason: "DeadlineExceeded",
        started: 2 * HOUR,
        failed: 1,
        // A tag that names no version.
        image: "oneuptime/app:release",
      }),
    );

    const result = runDiagnose(cluster, []);
    const job = findingOf(result, `job/${JOB}`);

    expect(job.message).toContain(
      `The migrate Job ${JOB} failed (DeadlineExceeded), so the upgrade stopped`,
    );
    expect(job.action).toBe(
      `It ran longer than migrate.activeDeadlineSeconds lets it: raise that, or take it out of your values. Then run the migrate Job again (restarting pods does not): ${rerun("<chart version>")}`,
    );
  });

  test("with --context, the commands that run it again name that context", () => {
    const cluster = withFailedJobPods(rolledOut());

    cluster.contexts = ["fake-context", "staging"];
    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Failed",
        started: 25 * MINUTE,
        failed: 7,
        image: NEW_IMAGE,
      }),
    );

    const result = runDiagnose(cluster, ["--context", "staging"]);

    expect(findingOf(result, `job/${JOB}`).action).toContain(
      rerun("18.5.0", JOB, "staging"),
    );
  });

  test("one running for over 15 minutes is a warning, with the last line of its log", () => {
    const cluster = rolledOut();
    const running = jobPod(JOB, "r5t8w", {
      phase: "Running",
      created: 40 * MINUTE,
    });

    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Running",
        started: 40 * MINUTE,
      }),
    );
    cluster.pods.push(running);
    cluster.logs[running.metadata.name] = logLines([
      "INFO Applying schema migration 40 of 40",
      "INFO Running data migration MigrateMonitorStatusTimeline: 2400000 of 9800000 rows",
    ]);

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(result.findings).toEqual([
      {
        severity: "WARN",
        component: `job/${JOB}`,
        message: `The migrate Job ${JOB} has run for 40 minutes: until it is done, the new release's pods wait for its migrations while the old ones keep serving. The last line of its log: Running data migration MigrateMonitorStatusTimeline: 2400000 of 9800000 rows`,
        action: expect.stringContaining(
          `Follow it: kubectl -n oneuptime logs -f job/${JOB}.`,
        ),
      },
    ]);
    expect(sectionOf(result.report, "Upgrade rollout")).toContain(
      `The last lines of its log (kubectl -n oneuptime logs ${running.metadata.name}):`,
    );
  });

  test("one trying again after its pods failed is a warning, with the newest failed pod's error", () => {
    const cluster = withFailedJobPods(rolledOut());
    const retry = jobPod(JOB, "z1n3b", { phase: "Running", created: MINUTE });

    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Running",
        started: 8 * MINUTE,
        failed: 2,
        image: NEW_IMAGE,
      }),
    );
    cluster.pods.push(retry);
    cluster.logs[retry.metadata.name] = logLines([
      "INFO OneUptime migrate: connecting to PostgreSQL directly",
    ]);

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([
      {
        severity: "WARN",
        component: `job/${JOB}`,
        message: `The migrate Job ${JOB} is trying its migrations again: its pods failed 2 times. Its log says: QueryFailedError: column "isArchived" of relation "Monitor" already exists`,
        action: expect.stringContaining(
          `fix what it names, then run the migrate Job again: ${rerun("18.5.0")}`,
        ),
      },
    ]);
    expect(result.calls).toContain(
      `-n oneuptime logs ${JOB}-q4m9z --tail=30\n`,
    );
    expect(result.calls).not.toContain(`logs ${JOB}-z1n3b --tail=30`);
  });

  /*
   * The migrate Job refuses an upgrade that skips a major version before it
   * migrates anything (#12864), and refuses the same upgrade each time it
   * runs: running it again, as the fix of any other failure says, cannot
   * help. Its fix takes the major versions in turn, as its log names them,
   * as OneUptime Health's does (#13116).
   */
  test("one that refused the upgrade as it skips a major version says to take the major versions in turn, not to run the same upgrade again", () => {
    const cluster = withRefusedJobPods(rolledOut());

    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Failed",
        started: 5 * MINUTE,
        failed: 7,
        image: NEW_IMAGE,
      }),
    );

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: `job/${JOB}`,
        message: expect.stringContaining(
          `The migrate Job ${JOB} failed (BackoffLimitExceeded), so the upgrade stopped: the new release's pods wait for its migrations while the old ones keep serving. Its log says: MajorVersionSkipError: Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 16.2.0, and this is 18.5.0.`,
        ),
        action: `It refused the upgrade before it migrated anything, as it skips a major version, and refuses it again each time it runs. ${majorSteps()}`,
      },
    ]);
    // Not the same chart again, nor the Job deleted to run it again.
    expect(result.findings[0].action).not.toContain("--version 18.5.0");
    expect(result.findings[0].action).not.toContain("delete job");
  });

  test("one trying again after its pods were refused says each try is refused, with the major versions to take in turn", () => {
    const cluster = withRefusedJobPods(rolledOut());
    const retry = jobPod(JOB, "z1n3b", { phase: "Running", created: 10 });

    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Running",
        started: 5 * MINUTE,
        failed: 2,
        image: NEW_IMAGE,
      }),
    );
    cluster.pods.push(retry);
    cluster.logs[retry.metadata.name] = logLines([
      "INFO OneUptime migrate: checking the version this database is migrated to",
    ]);

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([
      {
        severity: "WARN",
        component: `job/${JOB}`,
        message: expect.stringContaining(
          `The migrate Job ${JOB} is trying its migrations again: its pods failed 2 times. Its log says: MajorVersionSkipError: Refusing to skip multiple major versions in one upgrade`,
        ),
        action: `It refuses the upgrade before it migrates anything, as it skips a major version, and each of its tries, up to migrate.backoffLimit, refuses it again. ${majorSteps()}`,
      },
    ]);
  });

  test("with --context, the refusal's helm upgrade names that context", () => {
    const cluster = withRefusedJobPods(rolledOut());

    cluster.contexts = ["fake-context", "staging"];
    cluster.jobs.push(
      migrateJob("oneuptime", {
        name: JOB,
        state: "Failed",
        started: 5 * MINUTE,
        failed: 7,
        image: NEW_IMAGE,
      }),
    );

    const result = runDiagnose(cluster, ["--context", "staging"]);

    expect(findingOf(result, `job/${JOB}`).action).toContain(
      majorSteps("staging"),
    );
  });

  test.each([
    [
      "running for less than 15 minutes",
      { state: "Running", started: 5 * MINUTE },
      new RegExp(
        `info  The migrate Job ${JOB} has run for 5 minutes: the new release's pods wait for its migrations\\.`,
      ),
    ],
    [
      "complete",
      { state: "Complete", started: 30 * MINUTE },
      new RegExp(
        `OK {4}The migrate Job ${JOB} applied its release's migrations \\d+ seconds ago`,
      ),
    ],
  ])("one %s is no finding (control)", (what, data, line) => {
    const cluster = rolledOut();

    cluster.jobs.push(
      migrateJob("oneuptime", Object.assign({ name: JOB }, data)),
    );

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([]);
    expect(result.status).toBe(0);
    expect(sectionOf(result.report, "Upgrade rollout")).toMatch(line);
  });

  test("with no migrate Job, says Kubernetes deletes it a day after it finishes", () => {
    const cluster = rolledOut();

    cluster.jobs = [];

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([]);
    expect(sectionOf(result.report, "Upgrade rollout")).toContain(
      "info  No migrate Job: Kubernetes deletes it a day after it finishes (migrate.ttlSecondsAfterFinished).",
    );
  });
});

describe("diagnose.sh's rollout check", () => {
  test("app pods Running and not Ready for over five minutes while an older ReplicaSet serves: a finding naming both images, and what the new pod waits for", () => {
    const cluster = withFailedJobPods(upgrade());
    const result = runDiagnose(cluster, []);
    const section = sectionOf(result.report, "Upgrade rollout");

    expect(result.status).toBe(1);
    expect(severities(result)).toEqual([
      `CRIT ${NEW_POD}`,
      `CRIT job/${JOB}`,
      "CRIT deployment/oneuptime-app",
    ]);
    expect(findingOf(result, "deployment/oneuptime-app")).toEqual({
      severity: "CRIT",
      component: "deployment/oneuptime-app",
      message: `The rollout of oneuptime-app to ${NEW_IMAGE} has stalled: the pods of its new ReplicaSet ${NEW_SET} have not been Ready for 12 minutes, while 1 pod of the older ReplicaSet ${OLD_SET} (${OLD_IMAGE}) keeps serving. A new pod says: Still waiting, after 660 s, for 2 schema migration(s): ${PENDING}.`,
      action: `The migrate Job ${JOB} failed (its finding says why): fix what its error names, then run it again as that finding says. The new pods start once the migrations they wait for are applied.`,
    });
    expect(section).toContain(
      `CRIT  The rollout of oneuptime-app to ${NEW_IMAGE} has stalled`,
    );
    expect(section).toContain(
      `${NEW_POD} says: Still waiting, after 660 s, for 2 schema migration(s): ${PENDING}.`,
    );
    // The ReplicaSet of 18.3.0 has no pods left: not one the rollout is from.
    expect(result.report).not.toContain("oneuptime/app:18.3.0");
  });

  test("while the migrate Job runs, a warning that says to follow it", () => {
    const cluster = upgrade({
      job: { state: "Running", started: 13 * MINUTE },
    });
    const result = runDiagnose(cluster, []);

    expect(findingOf(result, "deployment/oneuptime-app")).toEqual({
      severity: "WARN",
      component: "deployment/oneuptime-app",
      message: expect.stringContaining(
        `while 1 pod of the older ReplicaSet ${OLD_SET} (${OLD_IMAGE}) keeps serving`,
      ),
      action: `The new pods start once the migrate Job ${JOB} has applied the migrations they wait for, and the old ones serve until then. Follow it: kubectl -n oneuptime logs -f job/${JOB}`,
    });
    expect(findingOf(result, `job/${JOB}`)).toBeUndefined();
  });

  test.each([
    ["failed", { state: "Failed" }],
    ["tries again", { state: "Running", started: 13 * MINUTE, failed: 2 }],
  ])(
    "while the migrate Job that refused the upgrade as it skips a major version %s, says the migrations never run, and to take the major versions in turn",
    (_state, job) => {
      const cluster = withRefusedJobPods(upgrade({ job }));
      const result = runDiagnose(cluster, []);

      expect(findingOf(result, "deployment/oneuptime-app")).toEqual({
        severity: "CRIT",
        component: "deployment/oneuptime-app",
        message: expect.stringContaining(
          `The rollout of oneuptime-app to ${NEW_IMAGE} has stalled`,
        ),
        action: `The migrate Job ${JOB} refused this upgrade, as it skips a major version, so the migrations these pods wait for never run: take the major versions in turn, as its finding says.`,
      });
      expect(findingOf(result, `job/${JOB}`).action).toContain(majorSteps());
    },
  );

  test("with no migrate Job left, quotes the run before the pod's restart, and says no Job applies the migrations", () => {
    const gaveUp = `SchemaMigrationWaitTimeoutError: Gave up after 900 s waiting for 2 schema migration(s) to be applied: ${PENDING}. This process does not apply schema migrations (RUN_DATABASE_MIGRATIONS_ON_BOOT=false), and it does not start on a schema older than its code. Whatever applies them - in the Helm chart, the migrate Job - has not finished: check its log.`;
    const cluster = upgrade({
      job: null,
      notReadyFor: 40 * MINUTE,
      wait: ["INFO Server starting"],
      previous: [`ERROR ${gaveUp}`],
    });
    const result = runDiagnose(cluster, []);
    const rollout = findingOf(result, "deployment/oneuptime-app");

    expect(rollout.severity).toBe("CRIT");
    // A finding quotes 300 characters of a line at most.
    expect(gaveUp.length).toBeGreaterThan(300);
    expect(rollout.message).toBe(
      `The rollout of oneuptime-app to ${NEW_IMAGE} has stalled: the pods of its new ReplicaSet ${NEW_SET} have not been Ready for 40 minutes, while 1 pod of the older ReplicaSet ${OLD_SET} (${OLD_IMAGE}) keeps serving. A new pod says: ${gaveUp.slice(0, 300)}`.trimEnd(),
    );
    /*
     * The release's migrate Jobs, whichever are left, and the new pods'
     * chart - unless OneUptime Health says the Job refused the upgrade as
     * it skips a major version (#13116): that one is refused again.
     */
    expect(rollout.action).toBe(
      `The new pods wait for migrations, and no migrate Job is running to apply them. See OneUptime Health > Migrations for a migration that failed, then run the migrate Job again (restarting pods does not): ${rerun("18.5.0", "-l app=oneuptime-migrate")} If it says the migrate Job refused the upgrade as it skips a major version, take the major versions in turn instead: the same upgrade is refused again.`,
    );
    expect(result.calls).toContain(
      `-n oneuptime logs ${NEW_POD} --previous --tail=200\n`,
    );
  });

  test("new pods that are not ready for another reason: the old ReplicaSet's image, and where to look", () => {
    const cluster = upgrade({
      job: { state: "Complete" },
      wait: ["INFO Server starting"],
    });

    cluster.deployments[1] = deployment({
      name: "oneuptime-worker",
      revision: 5,
      replicas: 2,
      updated: 1,
      ready: 0,
      available: 0,
      total: 3,
      progressing: "ProgressDeadlineExceeded",
    });
    cluster.replicasets[2] = replicaSet("oneuptime-worker", {
      hash: "6d9c7b8f5",
      revision: 4,
      replicas: 2,
      ready: 0,
      image: OLD_IMAGE,
    });
    cluster.replicasets.push(
      replicaSet("oneuptime-worker", {
        hash: "8a7b6c5d4",
        revision: 5,
        replicas: 1,
        image: NEW_IMAGE,
      }),
    );

    const result = runDiagnose(cluster, []);

    expect(findingOf(result, "deployment/oneuptime-app").action).toBe(
      `Read why the new pods are not ready: kubectl -n oneuptime describe pod ${NEW_POD}, and its log. The old pods serve until they are.`,
    );
    // Past its progress deadline, with no pod of the new ReplicaSet to read,
    // and none of the old one ready.
    expect(findingOf(result, "deployment/oneuptime-worker")).toEqual({
      severity: "CRIT",
      component: "deployment/oneuptime-worker",
      message: `The rollout of oneuptime-worker to ${NEW_IMAGE} has stalled past its progress deadline: 1 of 2 pods updated, 0 of them ready, and no pod of the older ReplicaSet oneuptime-worker-6d9c7b8f5 (${OLD_IMAGE}) is ready either`,
      action:
        "Read why the new pods are not ready: kubectl -n oneuptime describe replicaset oneuptime-worker-8a7b6c5d4 shows the events of its pods, or why it could not make them.",
    });
  });

  test("a rollout two minutes in is no finding (control)", () => {
    const cluster = upgrade({
      notReadyFor: 2 * MINUTE,
      job: { state: "Running", started: 3 * MINUTE },
    });
    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([]);
    expect(sectionOf(result.report, "Upgrade rollout")).toContain(
      `info  oneuptime-app is rolling out to ${NEW_IMAGE}: 1 of 1 pods updated, 1 available.`,
    );
    /*
     * Its old and new pods run different images, and the migrate Job's pod
     * the new one: the images check leaves them to the rollout (#12822).
     */
    expect(sectionOf(result.report, "Images")).toContain(
      "The pods of oneuptime-app, which roll out, are left to Upgrade rollout above",
    );
  });

  test("a cluster rolled out is no finding (control)", () => {
    const result = runDiagnose(rolledOut(), []);

    expect(result.findings).toEqual([]);
    expect(sectionOf(result.report, "Upgrade rollout")).toContain(
      "OK    OneUptime's Deployments have rolled out: no pod of an older ReplicaSet is left",
    );
  });
});

describe("diagnose.sh during a stuck upgrade, asking OneUptime", () => {
  test("asks a Ready pod - the old release's - and prints the stuck upgrade its server reports (#12883)", () => {
    const cluster = serverSaysTheUpgradeStopped(withFailedJobPods(upgrade()));
    const old = podOf(cluster, `${OLD_SET}-`).metadata.name;
    const result = runDiagnose(cluster, []);

    // The new pod is listed first, and is Running: not the one asked.
    expect(cluster.pods[0].metadata.name).toBe(NEW_POD);
    expect(result.calls).toContain(`-n oneuptime exec ${old} -- node -e `);
    expect(result.calls).not.toContain(`exec ${NEW_POD} `);
    expect(sectionOf(result.report, "OneUptime's own checks")).toContain(
      `pod: ${old}`,
    );
    expect(findingOf(result, "Upgrade")).toEqual({
      severity: "CRIT",
      component: "Upgrade",
      message: STUCK_UPGRADE_LINE.split("|")[2],
      action: STUCK_UPGRADE_LINE.split("|")[3],
    });
    expect(severities(result)).toEqual([
      `CRIT ${NEW_POD}`,
      `CRIT job/${JOB}`,
      "CRIT deployment/oneuptime-app",
      "CRIT Upgrade",
    ]);
  });
});

describe("diagnose.sh's upgrade checks, when Kubernetes does not let them read", () => {
  test.each([
    [
      "list jobs.batch",
      "list Jobs",
      "whether the migrate Job of an upgrade failed or runs on",
      'jobs.batch is forbidden: User "jane@example.com" cannot list resource "jobs" in API group "batch" in the namespace "oneuptime"',
    ],
    [
      "list deployments.apps",
      "list Deployments",
      "whether an upgrade's rollout has stalled",
      'deployments.apps is forbidden: User "jane@example.com" cannot list resource "deployments" in API group "apps" in the namespace "oneuptime"',
    ],
    [
      "list replicasets.apps",
      "list ReplicaSets",
      "whether an upgrade's rollout has stalled",
      'replicasets.apps is forbidden: User "jane@example.com" cannot list resource "replicasets" in API group "apps" in the namespace "oneuptime"',
    ],
  ])(
    "without %s, names what it could not check, and exits 2",
    (refused, may, checks, refusal) => {
      const cluster = upgrade({
        notReadyFor: 2 * MINUTE,
        job: { state: "Running", started: 3 * MINUTE },
      });

      cluster.refused.push(refused);

      const result = runDiagnose(cluster, []);
      const skipped = {
        severity: "SKIP",
        component: "access",
        message: `Kubernetes does not let you ${may} in namespace oneuptime (Error from server (Forbidden): ${refusal}), so these were not checked: ${checks}`,
        action: expect.stringContaining(
          `kubectl auth can-i ${refused} -n oneuptime`,
        ),
      };

      expect(result.status).toBe(2);
      /*
       * Without the Deployments, the images check cannot tell a rollout
       * from pods left on another image (#12822), so it says the app's
       * pods run two.
       */
      expect(result.findings).toEqual(
        refused === "list deployments.apps"
          ? [
              expect.objectContaining({
                severity: "WARN",
                component: "images",
              }),
              skipped,
            ]
          : [skipped],
      );
    },
  );

  test("a read that fails for another reason is a check that could not run, with kubectl's error", () => {
    const cluster = rolledOut();
    const error =
      "Unable to connect to the server: net/http: TLS handshake timeout";

    cluster.failures.push({ match: "^-n oneuptime get jobs ", stderr: error });

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(2);
    expect(result.findings).toEqual([
      {
        severity: "SKIP",
        component: "migrate",
        message: `Could not list the migrate Jobs (${error})`,
        action: expect.any(String),
      },
    ]);
  });

  test("the troubleshooting guide's Role lets it read them: run under it alone, the stuck upgrade is found and nothing skipped", () => {
    const cluster = withFailedJobPods(upgrade());

    cluster.rules = guideRole().rules;
    // A Role cannot list pods in every namespace: the context names its own.
    cluster.contextNamespace = "oneuptime";

    const result = runDiagnose(cluster, []);

    expect(severities(result)).toEqual([
      `CRIT ${NEW_POD}`,
      `CRIT job/${JOB}`,
      "CRIT deployment/oneuptime-app",
    ]);
    expect(result.status).toBe(1);
  });
});

// Findings without the times they give in words: two runs of one cluster
// are seconds apart.
const timeless = (findings) => {
  return JSON.parse(
    JSON.stringify(findings).replace(
      /\b\d+ (seconds|minutes|hours|days)\b/g,
      "N $1",
    ),
  );
};

describe("diagnose.sh's upgrade checks, under other tools", () => {
  (BUSYBOX ? test : test.skip)(
    "with BusyBox's tools, those of the bash images, to the same findings by the same calls",
    () => {
      const cluster = serverSaysTheUpgradeStopped(withFailedJobPods(upgrade()));
      const here = runDiagnose(cluster, []);
      const result = runDiagnose(cluster, [], { userland: "busybox" });

      expect(severities(here)).toHaveLength(4);
      expect(timeless(result.findings)).toEqual(timeless(here.findings));
      expect(result.calls).toBe(here.calls);
    },
  );
});

(RUN_IMAGES ? describe.each(IMAGES) : describe.skip.each(IMAGES))(
  "diagnose.sh's upgrade checks in %s",
  (image) => {
    beforeAll(() => {
      const found = spawnSync(
        "docker",
        ["image", "inspect", "--format", "{{.Id}}", image],
        { encoding: "utf8" },
      );

      if (found.status !== 0) {
        throw new Error(
          `RUN_DIAGNOSE_OLD_BASH_TESTS=1, but ${image} is not in docker's image store (Ops Config Test warms it): ${found.stderr}`,
        );
      }
    });

    test("a stuck upgrade, to the same findings by the same calls", () => {
      const cluster = serverSaysTheUpgradeStopped(withFailedJobPods(upgrade()));
      const result = runDiagnose(cluster, [], { image: image });
      const text = `${result.report}\n${result.stdout}\n${result.stderr}`;

      expect(result.error).toBeUndefined();
      expect(result.report).toContain(
        `bash         : ${image.slice(image.lastIndexOf(":") + 1)}.`,
      );
      expect(severities(result)).toEqual([
        `CRIT ${NEW_POD}`,
        `CRIT job/${JOB}`,
        "CRIT deployment/oneuptime-app",
        "CRIT Upgrade",
      ]);
      expect(result.calls).toBe(result.here.calls);
      expect(timeless(result.findings)).toEqual(timeless(result.here.findings));
      expect(result.status).toBe(result.here.status);
      expect(text).not.toContain("unbound variable");
      expect(text).not.toMatch(
        /command not found|bad substitution|syntax error/,
      );
    });
  },
);

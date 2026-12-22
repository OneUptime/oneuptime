"use strict";

/**
 * HelmChart/Public/diagnose.sh says why a container keeps stopping, as
 * `npm run doctor` shows a restarting service's last lines on Docker
 * Compose (#12814):
 *
 * - a container in CrashLoopBackOff, an init container's too, or one that
 *   restarted in the last hour: its finding says how its last run ended and
 *   quotes the first error line of that run's log (kubectl logs
 *   --previous), whose last lines are printed under it, error lines first;
 *   when Kubernetes does not let it read logs, the message the container
 *   left instead;
 * - one in CrashLoopBackOff for its memory gets the OOMKilled finding,
 *   which says what to raise;
 * - the checks that run in a pod (OneUptime's own, the address people open,
 *   the logs) run in a Ready replica when there is one: a crash-looping
 *   replica is Running too.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js).
 */

const {
  HOUR,
  MINUTE,
  ago,
  component,
  healthyCluster,
  podOf,
  runDiagnose,
  status,
  terminated,
  waiting,
} = require("./Utils/FakeKubectl");

const PASSWORD_REFUSED =
  'error: password authentication failed for user "postgres"';
const FRAMES = [
  "    at Parser.parseErrorMessage (/usr/src/app/node_modules/pg-protocol/dist/parser.js:283:98)",
  "    at Parser.handlePacket (/usr/src/app/node_modules/pg-protocol/dist/parser.js:122:29)",
];
const MODULES = Array.from({ length: 30 }, (_value, index) => {
  return `Loading module ${index + 1} of 30`;
});

// The log of an app container PostgreSQL turned away, as node writes it.
const APP_LOG = [
  "> app@18.4.0 start",
  "Server starting on port 3002",
  ...MODULES,
  "Connecting to PostgreSQL at oneuptime-postgresql:5432",
  PASSWORD_REFUSED,
  ...FRAMES,
  "",
  "Node.js v22.11.0",
  "",
].join("\n");

// An app replica in CrashLoopBackOff, its last run ended `seconds` ago.
const crashingApp = (name, seconds) => {
  return component("oneuptime", "app", {
    name: name,
    namespace: "oneuptime",
    readySince: ago(HOUR),
    containers: [
      status("oneuptime-app", {
        state: waiting(
          "CrashLoopBackOff",
          `back-off 2m40s restarting failed container=oneuptime-app pod=${name}`,
        ),
        lastState: terminated("Error", 1, ago(seconds)),
        restartCount: 4,
        ready: false,
      }),
    ],
  });
};

// The cluster with its one app replica crash-looping on PostgreSQL's
// password, and that replica.
const appCrashLooping = () => {
  const cluster = healthyCluster();
  const app = podOf(cluster, "oneuptime-app-");
  const crashing = crashingApp(app.metadata.name, 3 * MINUTE);

  cluster.pods[cluster.pods.indexOf(app)] = crashing;
  cluster.logs[`${app.metadata.name}/oneuptime-app:previous`] = APP_LOG;
  return { cluster: cluster, app: crashing };
};

// The lines the report prints under `header`, as far as they are indented.
const linesUnder = (report, header) => {
  const after = report.slice(report.indexOf(`${header}\n`) + header.length);

  return after
    .split("\n")
    .slice(1)
    .filter((line, index, lines) => {
      return lines.slice(0, index + 1).every((above) => {
        return above.startsWith("          ");
      });
    });
};

const indented = (lines) => {
  return lines.map((line) => {
    return `          ${line}`;
  });
};

describe("diagnose.sh, when a container keeps stopping", () => {
  test("an app pod crash-looping on PostgreSQL's password: its finding quotes the error line of its previous run's log", () => {
    const { cluster, app } = appCrashLooping();
    const name = app.metadata.name;
    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toContainEqual({
      severity: "CRIT",
      component: name,
      message: `Container oneuptime-app is in CrashLoopBackOff: its last run ended with exit code 1. Its log says: ${PASSWORD_REFUSED}`,
      action: expect.stringContaining(
        `kubectl -n oneuptime logs ${name} -c oneuptime-app --previous`,
      ),
    });
    expect(result.calls).toContain(
      `-n oneuptime logs ${name} -c oneuptime-app --previous --tail=200`,
    );
  });

  test("...and prints that run's last lines under it, its error lines first, and 20 at most", () => {
    const { cluster, app } = appCrashLooping();
    const name = app.metadata.name;
    const result = runDiagnose(cluster, []);
    const header = `        Its last lines, errors first (kubectl -n oneuptime logs ${name} -c oneuptime-app --previous):`;

    expect(result.report).toContain(
      [
        `  CRIT  ${name}: Container oneuptime-app is in CrashLoopBackOff`,
        "        Its last run ended 3 minutes ago with exit code 1.",
        header,
      ].join("\n"),
    );
    // The error line, then the last 20 lines less it, cut at 20: no blank
    // line, and no stack frame put first.
    expect(linesUnder(result.report, header)).toEqual(
      indented([
        PASSWORD_REFUSED,
        ...MODULES.slice(15),
        "Connecting to PostgreSQL at oneuptime-postgresql:5432",
        ...FRAMES,
        "Node.js v22.11.0",
      ]),
    );
  });

  test("an init container that keeps failing: its finding quotes its log, and says the pod never starts", () => {
    const cluster = healthyCluster();
    const worker = podOf(cluster, "oneuptime-worker-");

    worker.status.phase = "Pending";
    worker.status.initContainerStatuses = [
      status("wait-for-valkey", {
        state: waiting("CrashLoopBackOff", "back-off 1m20s"),
        lastState: terminated("Error", 2, ago(MINUTE)),
        restartCount: 3,
        ready: false,
      }),
    ];
    worker.status.containerStatuses = [
      status("oneuptime-worker", {
        state: waiting("PodInitializing"),
        ready: false,
      }),
    ];
    cluster.logs[`${worker.metadata.name}/wait-for-valkey:previous`] =
      "waiting for valkey at oneuptime-valkey:6379 ...\nError: getaddrinfo ENOTFOUND oneuptime-valkey\n";

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([
      expect.objectContaining({
        severity: "CRIT",
        component: worker.metadata.name,
        message:
          "Init container wait-for-valkey is in CrashLoopBackOff, so the pod never starts: its last run ended with exit code 2. Its log says: Error: getaddrinfo ENOTFOUND oneuptime-valkey",
      }),
    ]);
  });

  test("a container that restarted once in the last hour is a warning that says why; one that restarted hours ago is not (control)", () => {
    const cluster = healthyCluster();
    const app = podOf(cluster, "oneuptime-app-");
    const worker = podOf(cluster, "oneuptime-worker-");
    const heap =
      "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory";

    app.status.containerStatuses[0] = status("oneuptime-app", {
      lastState: terminated("Error", 134, ago(20 * MINUTE)),
      restartCount: 1,
    });
    cluster.logs[`${app.metadata.name}/oneuptime-app:previous`] =
      `Server started on port 3002\n<--- Last few GCs --->\n${heap}\n`;
    worker.status.containerStatuses[0] = status("oneuptime-worker", {
      lastState: terminated("Error", 1, ago(3 * HOUR)),
      restartCount: 1,
    });

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(result.findings).toEqual([
      {
        severity: "WARN",
        component: app.metadata.name,
        message: `Container oneuptime-app restarted once (last reason: Error); it last stopped 20 minutes ago with exit code 134. Its log says: ${heap}`,
        action: expect.stringContaining(
          `kubectl -n oneuptime logs ${app.metadata.name} -c oneuptime-app --previous`,
        ),
      },
    ]);
    expect(result.calls).not.toContain(
      `logs ${worker.metadata.name} -c oneuptime-worker --previous`,
    );
  });

  test("a container in CrashLoopBackOff that was OOM-killed gets the memory finding, not the crash loop's", () => {
    const cluster = healthyCluster();
    const clickhouse = podOf(cluster, "oneuptime-clickhouse-");

    clickhouse.status.containerStatuses[0] = status("clickhouse", {
      state: waiting("CrashLoopBackOff", "back-off 40s"),
      lastState: terminated("OOMKilled", 137, ago(2 * MINUTE)),
      restartCount: 3,
      ready: false,
    });

    const result = runDiagnose(cluster, []);
    const about = result.findings.filter((finding) => {
      return finding.component === clickhouse.metadata.name;
    });

    expect(about).toEqual([
      {
        severity: "CRIT",
        component: clickhouse.metadata.name,
        message:
          "OOMKilled — container memory limit too low (Container clickhouse, killed 2 minutes ago, restarted 3x)",
        action: expect.stringContaining("memory limit"),
      },
    ]);
  });

  test("when Kubernetes does not let it read logs, the finding quotes the message the container left", () => {
    const { cluster, app } = appCrashLooping();
    const name = app.metadata.name;

    cluster.refused = ["get pods/log"];
    app.status.containerStatuses[0].lastState.terminated.message =
      'FATAL: password authentication failed for user "postgres"\n';

    const result = runDiagnose(cluster, []);

    expect(result.findings).toContainEqual(
      expect.objectContaining({
        severity: "CRIT",
        component: name,
        message:
          'Container oneuptime-app is in CrashLoopBackOff: its last run ended with exit code 1. Its log says: FATAL: password authentication failed for user "postgres"',
      }),
    );
    expect(result.report).toContain(
      [
        "        The message it left:",
        '          FATAL: password authentication failed for user "postgres"',
        "        Its log was not read: Kubernetes does not let you read pod logs in oneuptime.",
      ].join("\n"),
    );
    expect(result.calls).not.toContain(" logs ");
  });
});

describe("diagnose.sh runs its checks in a healthy replica", () => {
  test("with one app replica crash-looping and one healthy, OneUptime's own checks run in the healthy one", () => {
    const cluster = healthyCluster();
    const healthy = podOf(cluster, "oneuptime-app-");
    const crashing = crashingApp("oneuptime-app-6d9c7b8f5-crash", 3 * MINUTE);

    // Listed first, as kubectl may: Running, as a crash-looping pod is.
    cluster.pods.unshift(crashing);
    cluster.logs[`${crashing.metadata.name}/oneuptime-app:previous`] = APP_LOG;
    cluster.failures.push({
      match: `^-n oneuptime exec ${crashing.metadata.name} `,
      stderr:
        'error: unable to upgrade connection: container not found ("oneuptime-app")',
    });

    const result = runDiagnose(cluster, []);

    expect(result.calls).toContain(
      `-n oneuptime exec ${healthy.metadata.name} -- node -e `,
    );
    expect(result.calls).not.toContain(`exec ${crashing.metadata.name} `);
    expect(result.report).toContain(
      `== OneUptime's own checks ==\npod: ${healthy.metadata.name}\n`,
    );
    // Only the crash loop: nothing skipped, the app's log read in the
    // healthy replica.
    expect(result.findings).toEqual([
      expect.objectContaining({
        severity: "CRIT",
        component: crashing.metadata.name,
        message: `Container oneuptime-app is in CrashLoopBackOff: its last run ended with exit code 1. Its log says: ${PASSWORD_REFUSED}`,
      }),
    ]);
    expect(result.calls).toContain(
      `-n oneuptime logs ${healthy.metadata.name} --tail=`,
    );
  });

  test("...and with no replica Ready, in a Running one, as before", () => {
    const { cluster, app } = appCrashLooping();
    const result = runDiagnose(cluster, []);

    expect(result.calls).toContain(
      `-n oneuptime exec ${app.metadata.name} -- node -e `,
    );
  });
});

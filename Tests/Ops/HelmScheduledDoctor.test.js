"use strict";

/**
 * The chart's scheduled doctor (#12820): a CronJob that runs diagnose.sh
 * --scheduled --json in the cluster and tells OneUptime Health what it found
 * (templates/doctor-cron-job.yaml, files/scheduled-doctor.script).
 *
 * These render the chart (helm on PATH; CI has it) and hold what it makes:
 * a CronJob on the schedule doctor.schedule.everyMinutes says, whose Role
 * reads and nothing more - no Secret, no exec, no pod log - and whose pod
 * runs the chart's script as it is. Then they run the script with bash, as
 * the pod does, against a stand-in app that serves a stand-in diagnose.sh, or
 * the repository's own, and takes the report only with the right cluster key,
 * and a fake cluster that lets it read what its Role does.
 * Tests/Ops/DiagnoseScheduled.test.js runs diagnose.sh --scheduled itself
 * under the Role rendered here.
 */

const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  DIAGNOSE,
  deployment,
  healthyCluster,
  migrateJob,
  pod,
  writeKubectl,
} = require("./Utils/FakeKubectl");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const SCRIPT_FILE = path.join(CHART, "files", "scheduled-doctor.script");
const TEMPLATE = "templates/doctor-cron-job.yaml";

// Some of these run the whole of diagnose.sh, which takes longer than jest's
// five seconds on a busy machine.
jest.setTimeout(60 * 1000);

const RELEASE = "ou";
const NAMESPACE = "oneuptime";
const CLUSTER_KEY = "a-cluster-key/with+signs=";
const HOST_CHECKS_PATH = "/api/admin/health/host-checks";

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The chart's scheduled doctor is not checked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

// A report as diagnose.sh --scheduled --json prints it: a worker that keeps crashing.
const REPORT = {
  schemaVersion: 1,
  tool: "diagnose-sh",
  version: null,
  checkedAt: "2026-12-06T08:00:00Z",
  target: {
    kind: "kubernetes",
    context: "unknown",
    namespace: NAMESPACE,
    release: RELEASE,
    folder: null,
    host: null,
  },
  findings: [
    {
      id: "container-crashing",
      level: "fix",
      source: "host",
      component: `${RELEASE}-worker-7d9f8b-xkq2p`,
      title: `Container ${RELEASE}-worker is in CrashLoopBackOff: its last run ended with exit code 1`,
      fix: "Read why it stopped: kubectl -n oneuptime logs ...",
      details: [],
    },
  ],
  skipped: [],
  summary: "1 critical, 0 warnings, 0 could not check, 0 info.",
  exitCode: 0,
};

let workDir;

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "scheduled-doctor-"));
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

// What `helm template` renders of the doctor's template with these values: its documents, or its error.
function render(values) {
  const file = path.join(workDir, "values.json");
  fs.writeFileSync(file, JSON.stringify(values || {}));

  const result = spawnSync(
    "helm",
    [
      "template",
      RELEASE,
      CHART,
      "--namespace",
      NAMESPACE,
      "--values",
      file,
      "--show-only",
      TEMPLATE,
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );

  return {
    status: result.status,
    stderr: result.stderr,
    documents:
      result.status === 0 ? yaml.loadAll(result.stdout).filter(Boolean) : [],
  };
}

function rendered(values) {
  const result = render(values);

  expect({ status: result.status, error: result.stderr }).toEqual({
    status: 0,
    error: "",
  });

  const ofKind = (kind) => {
    return result.documents.find((document) => {
      return document.kind === kind;
    });
  };

  return {
    documents: result.documents,
    account: ofKind("ServiceAccount"),
    role: ofKind("Role"),
    binding: ofKind("RoleBinding"),
    cronJob: ofKind("CronJob"),
  };
}

function podOf(cronJob) {
  return cronJob.spec.jobTemplate.spec.template;
}

function envOf(cronJob) {
  const values = {};

  for (const entry of podOf(cronJob).spec.containers[0].env) {
    values[entry.name] = entry.value === undefined ? entry : entry.value;
  }
  return values;
}

/*
 * A stand-in app: diagnose.sh at /install/diagnose - a script that keeps the
 * options it ran with and prints `report` (or exits as `diagnose` says) -
 * and the report's route, which answers `answer` to the right key. Each
 * request is kept, with its headers and body.
 */
function standInApp(options) {
  const given = options || {};
  const argsFile = path.join(workDir, `args-${Date.now()}-${Math.random()}`);
  const reportFile = `${argsFile}.json`;
  const requests = [];

  fs.writeFileSync(reportFile, JSON.stringify(given.report || REPORT));

  const diagnose =
    given.diagnose ||
    [
      "#!/usr/bin/env bash",
      `printf '%s\\n' "$@" > '${argsFile}'`,
      `cat '${reportFile}'`,
      "",
    ].join("\n");

  const server = http.createServer((request, response) => {
    let body = "";
    request.on("data", (chunk) => {
      body += chunk;
    });
    request.on("end", () => {
      requests.push({
        method: request.method,
        url: request.url,
        headers: request.headers,
        body: body,
      });

      if (request.method === "GET" && request.url === "/install/diagnose") {
        response.writeHead(given.diagnoseStatus || 200, {
          "content-type": "text/x-shellscript",
        });
        response.end(diagnose);
        return;
      }

      if (request.method === "POST" && request.url === HOST_CHECKS_PATH) {
        if (given.status) {
          response.writeHead(given.status, {
            "content-type": "application/json",
          });
          response.end(JSON.stringify({ message: "no" }));
          return;
        }
        if (request.headers.clusterkey !== encodeURIComponent(CLUSTER_KEY)) {
          response.writeHead(400, { "content-type": "application/json" });
          response.end(
            JSON.stringify({ message: "Invalid cluster key provided" }),
          );
          return;
        }
        response.writeHead(200, { "content-type": "application/json" });
        response.end(
          JSON.stringify({
            received: true,
            source: "cluster",
            receivedAt: new Date().toISOString(),
            findings: 1,
          }),
        );
        return;
      }

      response.writeHead(404);
      response.end("");
    });
  });

  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({
        url: `http://127.0.0.1:${server.address().port}`,
        requests: requests,
        args: () => {
          return fs.existsSync(argsFile)
            ? fs.readFileSync(argsFile, "utf8").split("\n").filter(Boolean)
            : null;
        },
        close: () => {
          return new Promise((done) => {
            server.closeAllConnections();
            server.close(done);
          });
        },
      });
    });
  });
}

// The rules of the doctor's Role, as the chart renders them once.
let roleRules = null;

function rulesOfItsRole() {
  roleRules = roleRules || rendered({}).role.rules;
  return roleRules;
}

/*
 * The cluster the pod asks whether a release is on its way: OneUptime rolled
 * out and no migration running, unless told otherwise. progressing is the
 * reason of the app's rollout, and migrating the phase of the migrate Job's
 * pod.
 */
function clusterOf(options) {
  const given = options || {};
  const app = deployment({
    name: `${RELEASE}-app`,
    namespace: NAMESPACE,
    progressing: given.progressing,
  });
  const name = `${RELEASE}-migrate-1`;
  const migrating = given.migrating
    ? pod({
        name: `${name}-x7k2p`,
        namespace: NAMESPACE,
        labels: { app: `${RELEASE}-migrate`, appname: "oneuptime" },
        phase: given.migrating,
        owner: { kind: "Job", name },
      })
    : null;

  return {
    inPod: true,
    namespace: NAMESPACE,
    release: RELEASE,
    deployments: [app],
    pods: [migrating].filter(Boolean),
    jobs: migrating
      ? [migrateJob(RELEASE, { name, namespace: NAMESPACE, state: "Running" })]
      : [],
  };
}

/*
 * Runs the pod's script as the pod does (`bash -e -c`), with its environment
 * and the app's address pointed at the stand-in. Its kubectl answers from
 * `cluster` what the doctor's own Role lets it read, and refuses the rest;
 * `asked` is what it was asked.
 */
function runPod(cronJob, env, cluster) {
  const container = podOf(cronJob).spec.containers[0];
  const folder = fs.mkdtempSync(path.join(workDir, "cluster-"));
  const bin = path.join(folder, "bin");

  expect(container.command).toEqual(["bash", "-e", "-c"]);
  fs.mkdirSync(bin);
  writeKubectl(folder, bin, {
    rules: rulesOfItsRole(),
    ...(cluster || clusterOf()),
  });

  const environment = {
    PATH: `${bin}:${process.env.PATH}`,
    ...envOf(cronJob),
    HOME: workDir,
    TMPDIR: workDir,
    ONEUPTIME_SECRET: CLUSTER_KEY,
    ...env,
  };

  return new Promise((resolve) => {
    const child = spawn("bash", ["--norc", "-e", "-c", container.args[0]], {
      env: environment,
    });
    let output = "";
    child.stdout.on("data", (chunk) => {
      output += chunk;
    });
    child.stderr.on("data", (chunk) => {
      output += chunk;
    });
    child.on("close", (code) => {
      const calls = path.join(folder, "calls.log");

      resolve({
        code,
        output,
        asked: fs.existsSync(calls)
          ? fs.readFileSync(calls, "utf8").split("\n").filter(Boolean)
          : [],
      });
    });
  });
}

describeWithHelm("the chart's scheduled doctor", () => {
  const stopAfter = [];

  afterEach(async () => {
    while (stopAfter.length > 0) {
      await stopAfter.pop().close();
    }
  });

  async function started(serverPromise) {
    const server = await serverPromise;
    stopAfter.push(server);
    return server;
  }

  // The address of an app that does not answer: one that has stopped.
  async function nobody() {
    const app = await standInApp();
    await app.close();
    return app.url;
  }

  test("is a CronJob every 15 minutes whose pod runs the chart's script as it is, asking the release's app", () => {
    const { cronJob, account, binding } = rendered({});
    const pod = podOf(cronJob);
    const env = envOf(cronJob);

    expect(cronJob.metadata.name).toBe(`${RELEASE}-doctor`);
    expect(cronJob.spec.schedule).toBe("*/15 * * * *");
    // One run at a time, and a run that fails waits for the next. Its Job goes a day later, whatever the runs after it did.
    expect(cronJob.spec.concurrencyPolicy).toBe("Forbid");
    expect(cronJob.spec.jobTemplate.spec.backoffLimit).toBe(0);
    expect(cronJob.spec.jobTemplate.spec.ttlSecondsAfterFinished).toBe(86400);
    expect(pod.spec.restartPolicy).toBe("Never");
    expect(pod.spec.serviceAccountName).toBe(account.metadata.name);
    expect(binding.subjects).toEqual([
      {
        kind: "ServiceAccount",
        name: account.metadata.name,
        namespace: NAMESPACE,
      },
    ]);
    expect(pod.spec.containers[0].args).toEqual([
      fs.readFileSync(SCRIPT_FILE, "utf8"),
    ]);
    // The Runner image: bash, curl and kubectl.
    expect(pod.spec.containers[0].image).toMatch(/\/runner:/);
    expect(env.ONEUPTIME_DOCTOR_APP_URL).toBe(
      `http://${RELEASE}-app.${NAMESPACE}.svc.cluster.local:3002`,
    );
    expect(env.ONEUPTIME_DOCTOR_NAMESPACE).toBe(NAMESPACE);
    expect(env.ONEUPTIME_DOCTOR_RELEASE).toBe(RELEASE);
    expect(env.ONEUPTIME_DOCTOR_EVERY_MINUTES).toBe("15");
    // The cluster key, as every OneUptime pod is given it.
    expect(env.ONEUPTIME_SECRET).toEqual({
      name: "ONEUPTIME_SECRET",
      valueFrom: {
        secretKeyRef: { name: `${RELEASE}-secrets`, key: "oneuptime-secret" },
      },
    });
  });

  test("its Role reads the namespace's pods, events, Jobs, Deployments, ReplicaSets, claims and autoscalers, and nothing else: no Secret, no exec, no log", () => {
    const { role, binding } = rendered({});

    expect(role.metadata.namespace).toBe(NAMESPACE);
    expect(binding.roleRef).toEqual({
      apiGroup: "rbac.authorization.k8s.io",
      kind: "Role",
      name: role.metadata.name,
    });

    const granted = [];

    for (const rule of role.rules) {
      expect(rule.verbs).toEqual(["get", "list"]);
      expect(rule.resourceNames).toBeUndefined();
      for (const group of rule.apiGroups) {
        for (const resource of rule.resources) {
          granted.push(group ? `${resource}.${group}` : resource);
        }
      }
    }

    expect(granted.sort()).toEqual([
      "deployments.apps",
      "events",
      "horizontalpodautoscalers.autoscaling",
      "jobs.batch",
      "persistentvolumeclaims",
      "pods",
      "replicasets.apps",
    ]);
    for (const resource of granted) {
      expect(resource).not.toMatch(/secret|\/exec|\/log|\*/);
    }
  });

  test.each([
    [5, "*/5 * * * *"],
    [10, "*/10 * * * *"],
    [30, "*/30 * * * *"],
    [60, "0 * * * *"],
  ])("every %i minutes is %s", (everyMinutes, schedule) => {
    const { cronJob } = rendered({ doctor: { schedule: { everyMinutes } } });

    expect(cronJob.spec.schedule).toBe(schedule);
    expect(envOf(cronJob).ONEUPTIME_DOCTOR_EVERY_MINUTES).toBe(
      String(everyMinutes),
    );
  });

  test("a schedule OneUptime Health does not know is refused", () => {
    const result = render({ doctor: { schedule: { everyMinutes: 7 } } });

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("everyMinutes");
  });

  test.each([
    ["turned off", { doctor: { schedule: { enabled: false } } }],
    ["without the app it reports to", { app: { enabled: false } }],
    ["with deployments off", { deployment: { disableDeployments: true } }],
  ])("renders nothing %s", (_label, values) => {
    expect(render(values).documents).toEqual([]);
  });

  test("follows the cluster domain and the app's port", () => {
    const { cronJob } = rendered({
      global: { clusterDomain: "k8s.example.internal" },
      app: { ports: { http: 4000 } },
    });

    expect(envOf(cronJob).ONEUPTIME_DOCTOR_APP_URL).toBe(
      `http://${RELEASE}-app.${NAMESPACE}.svc.k8s.example.internal:4000`,
    );
  });

  test("runs the app's diagnose.sh with --scheduled --json, and tells OneUptime Health what it found, with how often it runs and without where it ran", async () => {
    const { cronJob } = rendered({});
    const app = await started(standInApp());

    const { code, output } = await runPod(cronJob, {
      ONEUPTIME_DOCTOR_APP_URL: app.url,
    });

    expect({ code, output }).toEqual({ code: 0, output: expect.any(String) });
    expect(app.args()).toEqual([
      "--scheduled",
      "--json",
      "--exit-zero",
      "-n",
      NAMESPACE,
      "-r",
      RELEASE,
    ]);

    const posts = app.requests.filter((request) => {
      return request.method === "POST";
    });

    expect(posts).toHaveLength(1);
    expect(posts[0].url).toBe(HOST_CHECKS_PATH);
    expect(posts[0].headers.clusterkey).toBe(encodeURIComponent(CLUSTER_KEY));
    expect(posts[0].headers["content-type"]).toBe("application/json");
    expect(JSON.parse(posts[0].body)).toEqual({
      everyMinutes: 15,
      report: {
        ...REPORT,
        target: {
          kind: "kubernetes",
          context: null,
          namespace: null,
          release: null,
          folder: null,
          host: null,
        },
      },
    });
    // diagnose.sh's download presents no key.
    expect(app.requests[0].headers.clusterkey).toBeUndefined();
    expect(output).toContain(
      "✓ Checked: 1 critical, 0 warnings, 0 could not check, 0 info.",
    );
    expect(output).toContain(
      "✓ OneUptime Health was told what the cluster's doctor found, and lists it under Seen from the cluster.",
    );
    // What it downloaded is gone.
    expect(
      fs.readdirSync(workDir).filter((name) => {
        return name.startsWith("oneuptime-doctor-");
      }),
    ).toEqual([]);
  });

  test("an app that does not answer while no release is on its way: the cluster was not checked, and the Job fails", async () => {
    const { cronJob } = rendered({});

    const { code, output } = await runPod(cronJob, {
      ONEUPTIME_DOCTOR_APP_URL: await nobody(),
    });

    expect(code).toBe(1);
    expect(output).toMatch(
      /✗ Could not download diagnose\.sh from OneUptime at http:\/\/127\.0\.0\.1:\d+\/install\/diagnose \(/,
    );
    expect(output).toContain("so the cluster was not checked.");
    expect(output).toContain(
      `Fix: The app serves it: see whether an app pod runs, and why not: kubectl get pods -l app=${RELEASE}-app --namespace ${NAMESPACE}.`,
    );
  });

  /*
   * #22198: a run during an install or an upgrade left a failed Job behind,
   * which kubectl get jobs then showed although nothing was wrong.
   */
  describe("while OneUptime is being installed or upgraded", () => {
    test.each([
      [
        "the app's new pods are on their way",
        { progressing: "ReplicaSetUpdated" },
        `the rollout of deployment/${RELEASE}-app is not done`,
      ],
      [
        "Kubernetes has just made the app's new ReplicaSet",
        { progressing: "NewReplicaSetCreated" },
        `the rollout of deployment/${RELEASE}-app is not done`,
      ],
      [
        "the app's pods wait for migrations that take longer than its rollout may",
        { progressing: "ProgressDeadlineExceeded", migrating: "Running" },
        `its migrations run in pod/${RELEASE}-migrate-1-x7k2p`,
      ],
    ])(
      "an app that does not answer is no failure: %s",
      async (_label, state, onItsWay) => {
        const { cronJob } = rendered({});

        const { code, output, asked } = await runPod(
          cronJob,
          { ONEUPTIME_DOCTOR_APP_URL: await nobody() },
          clusterOf(state),
        );

        expect({ code, output }).toEqual({
          code: 0,
          output: expect.stringContaining(
            `      Nothing to fix: OneUptime is being installed or upgraded (${onItsWay}). The next run, in 15 minutes, checks again.\n`,
          ),
        });
        expect(output).toContain(
          "  … Could not download diagnose.sh from OneUptime at ",
        );
        expect(output).not.toContain("✗");
        expect(output).not.toContain("Fix:");
        // It asks about its own release, and for nothing its Role refuses.
        expect(asked[0]).toContain(
          `get deployment ${RELEASE}-app -n ${NAMESPACE}`,
        );
        expect(asked.length).toBe(state.migrating ? 2 : 1);
      },
    );

    test("the app's Deployment, before Kubernetes has said anything of its rollout", async () => {
      const { cronJob } = rendered({});
      const cluster = clusterOf();
      delete cluster.deployments[0].status.conditions;

      const { code } = await runPod(
        cronJob,
        { ONEUPTIME_DOCTOR_APP_URL: await nobody() },
        cluster,
      );

      expect(code).toBe(0);
    });

    test("an older app that still serves, whose diagnose.sh has no --scheduled, is no failure", async () => {
      const { cronJob } = rendered({});
      const app = await started(
        standInApp({
          diagnose:
            '#!/usr/bin/env bash\necho "Unknown argument: $1" >&2\nexit 2\n',
        }),
      );

      const { code, output } = await runPod(
        cronJob,
        { ONEUPTIME_DOCTOR_APP_URL: app.url },
        clusterOf({ progressing: "ReplicaSetUpdated" }),
      );

      expect(code).toBe(0);
      expect(output).toContain(
        "  … diagnose.sh printed no report (Unknown argument: --scheduled), so the cluster was not checked.",
      );
      expect(output).toContain("Nothing to fix: ");
    });

    // An older app that does not take reports, one with the key from before the upgrade, and one that stops as the report comes.
    test.each([404, 400, 401, 503])(
      "an app that answers the report with %i is no failure",
      async (status) => {
        const { cronJob } = rendered({});
        const app = await started(standInApp({ status }));

        const { code, output } = await runPod(
          cronJob,
          { ONEUPTIME_DOCTOR_APP_URL: app.url },
          clusterOf({ progressing: "ReplicaSetUpdated" }),
        );

        expect(code).toBe(0);
        expect(output).toContain(
          "✓ Checked: 1 critical, 0 warnings, 0 could not check, 0 info.",
        );
        expect(output).toContain("Nothing to fix: ");
        expect(output).not.toContain("✗");
      },
    );

    test("an app that answers is told what the doctor found, as at any other time", async () => {
      const { cronJob } = rendered({});
      const app = await started(standInApp());

      const { code, output, asked } = await runPod(
        cronJob,
        { ONEUPTIME_DOCTOR_APP_URL: app.url },
        clusterOf({ progressing: "ReplicaSetUpdated", migrating: "Running" }),
      );

      expect(code).toBe(0);
      expect(output).toContain(
        "✓ OneUptime Health was told what the cluster's doctor found",
      );
      // The script itself asks the cluster nothing then: diagnose.sh does.
      expect(asked).toEqual([]);
    });

    test("a cluster key OneUptime refuses from every caller still fails the Job: no rollout puts it right", async () => {
      const { cronJob } = rendered({});
      const app = await started(standInApp());

      const { code, output } = await runPod(
        cronJob,
        {
          ONEUPTIME_DOCTOR_APP_URL: app.url,
          ONEUPTIME_SECRET: "please-change-this-to-random-value",
        },
        clusterOf({ progressing: "ReplicaSetUpdated" }),
      );

      expect(code).toBe(1);
      expect(output).toContain("Fix: Set oneuptimeSecret in your values");
    });
  });

  /*
   * Both scripts as they are: the one of the CronJob and the diagnose.sh the
   * app serves. #22198: in a real cluster the doctor never checked anything,
   * its Job ended well all the same, and OneUptime Health said "Nothing to fix
   * or to look at".
   */
  describe("with OneUptime's own diagnose.sh, in the pod", () => {
    const itsOwn = (options) => {
      return standInApp({
        diagnose: fs.readFileSync(DIAGNOSE, "utf8"),
        ...options,
      });
    };

    const inItsPod = (state) => {
      return {
        ...healthyCluster({ namespace: NAMESPACE, release: RELEASE }),
        inPod: true,
        ...state,
      };
    };

    const reportsOf = (app) => {
      return app.requests
        .filter((request) => {
          return request.method === "POST";
        })
        .map((request) => {
          return JSON.parse(request.body).report;
        });
    };

    test("checks the cluster, with the pod's service account", async () => {
      const { cronJob } = rendered({});
      const app = await started(itsOwn());

      const { code, output } = await runPod(
        cronJob,
        { ONEUPTIME_DOCTOR_APP_URL: app.url },
        inItsPod(),
      );

      expect({ code, output }).toEqual({
        code: 0,
        output: expect.stringContaining(
          "  ✓ Checked: No issues detected by automated checks.\n",
        ),
      });
      expect(reportsOf(app)).toEqual([
        expect.objectContaining({ findings: [], skipped: [] }),
      ]);
    });

    const REFUSED = `Error from server (Forbidden): pods is forbidden: User "system:serviceaccount:${NAMESPACE}:${RELEASE}-doctor" cannot list resource "pods" in API group "" in the namespace "${NAMESPACE}"`;

    test.each([
      [
        "its Role gives nothing any more",
        { rules: [] },
        `Kubernetes does not let the doctor list pods in namespace ${NAMESPACE}, so nothing could be checked`,
      ],
      [
        "the cluster does not answer, whose words hold quotes",
        { unreachable: `Unable to connect: "10.96.0.1" said \\ "no"` },
        `The cluster cannot be reached (Unable to connect: "10.96.0.1" said \\ "no"), so nothing could be checked`,
      ],
      [
        "Kubernetes refuses the list of pods, and a release is on its way",
        {
          failures: [{ match: " get pods? ", stderr: REFUSED, exit: 1 }],
          deployments: [
            deployment({
              name: `${RELEASE}-app`,
              namespace: NAMESPACE,
              progressing: "ReplicaSetUpdated",
            }),
          ],
        },
        `OneUptime's pods in namespace ${NAMESPACE} could not be listed (${REFUSED}), so nothing was checked`,
      ],
    ])(
      "a run that can check nothing fails the Job, and OneUptime Health is told why: %s",
      async (_label, state, title) => {
        const { cronJob } = rendered({});
        const app = await started(itsOwn());

        const { code, output } = await runPod(
          cronJob,
          { ONEUPTIME_DOCTOR_APP_URL: app.url },
          inItsPod(state),
        );
        const fix = `The doctor's pod needs a way to the Kubernetes API server, which a NetworkPolicy or a service mesh may block, and the token of the ServiceAccount ${RELEASE}-doctor with its Role and RoleBinding, which helm upgrade puts back.`;

        expect({ code, output }).toEqual({
          code: 1,
          output: `Checking the cluster for OneUptime Health: release ${RELEASE}, namespace ${NAMESPACE}, every 15 minutes.\n  ✗ ${title}.\n      Fix: ${fix}\n  ✓ OneUptime Health was told that nothing was checked, and lists it under Seen from the cluster.\n`,
        });
        expect(reportsOf(app)).toEqual([
          expect.objectContaining({
            findings: [
              expect.objectContaining({
                id: "nothing-checked",
                level: "fix",
                title,
                fix,
              }),
            ],
            skipped: [],
          }),
        ]);
      },
    );

    test("a run that can check nothing fails the Job during an upgrade too, when the app does not take its report", async () => {
      const { cronJob } = rendered({});
      const app = await started(itsOwn({ status: 503 }));

      const { code, output } = await runPod(
        cronJob,
        { ONEUPTIME_DOCTOR_APP_URL: app.url },
        inItsPod({
          failures: [{ match: " get pods? ", stderr: REFUSED, exit: 1 }],
          deployments: [
            deployment({
              name: `${RELEASE}-app`,
              namespace: NAMESPACE,
              progressing: "ReplicaSetUpdated",
            }),
          ],
        }),
      );

      expect(code).toBe(1);
      expect(output).toContain("could not be listed");
      expect(output).toContain(
        "✗ OneUptime did not take the report (HTTP 503), so OneUptime Health was not told what the cluster's doctor found.",
      );
      expect(output).not.toContain("Nothing to fix");
    });
  });

  // A release that will not arrive by itself is a failure, as the app being away is.
  test.each([
    ["a rollout that is stuck", { progressing: "ProgressDeadlineExceeded" }],
    [
      "a rollout that is stuck, its migrate Job's image not pulled",
      { progressing: "ProgressDeadlineExceeded", migrating: "Pending" },
    ],
    [
      "a rollout that is stuck after its migrations failed",
      { progressing: "ProgressDeadlineExceeded", migrating: "Failed" },
    ],
    [
      "the migrations and the rollout done",
      { progressing: "NewReplicaSetAvailable", migrating: "Succeeded" },
    ],
  ])("an app that does not answer fails the Job: %s", async (_label, state) => {
    const { cronJob } = rendered({});

    const { code, output } = await runPod(
      cronJob,
      { ONEUPTIME_DOCTOR_APP_URL: await nobody() },
      clusterOf(state),
    );

    expect(code).toBe(1);
    expect(output).toContain("✗ Could not download diagnose.sh");
    expect(output).not.toContain("being installed or upgraded");
  });

  test("another release in the same namespace says nothing about this one", async () => {
    const { cronJob } = rendered({});
    const cluster = clusterOf();
    const other = "staging";

    cluster.deployments.push(
      deployment({
        name: `${other}-app`,
        namespace: NAMESPACE,
        progressing: "ReplicaSetUpdated",
      }),
    );
    cluster.pods.push(
      pod({
        name: `${other}-migrate-1-m4n8q`,
        namespace: NAMESPACE,
        labels: { app: `${other}-migrate`, appname: "oneuptime" },
      }),
    );

    const { code } = await runPod(
      cronJob,
      { ONEUPTIME_DOCTOR_APP_URL: await nobody() },
      cluster,
    );

    expect(code).toBe(1);
  });

  test.each([
    [
      "a cluster that does not answer",
      { unreachable: "dial tcp: i/o timeout" },
    ],
    ["a Role that lets it read nothing", { rules: [] }],
  ])(
    "%s says nothing of a release, so the Job fails",
    async (_label, cluster) => {
      const { cronJob } = rendered({});

      const { code, output } = await runPod(
        cronJob,
        { ONEUPTIME_DOCTOR_APP_URL: await nobody() },
        { ...clusterOf({ progressing: "ReplicaSetUpdated" }), ...cluster },
      );

      expect(code).toBe(1);
      expect(output).toContain("✗ Could not download diagnose.sh");
    },
  );

  test("a diagnose.sh that prints no report, such as an older app's without --scheduled: said with what it said, and nothing is posted", async () => {
    const { cronJob } = rendered({});
    const app = await started(
      standInApp({
        diagnose:
          '#!/usr/bin/env bash\necho "Unknown argument: $1" >&2\nexit 2\n',
      }),
    );

    const { code, output } = await runPod(cronJob, {
      ONEUPTIME_DOCTOR_APP_URL: app.url,
    });

    expect(code).toBe(1);
    expect(output).toContain(
      "✗ diagnose.sh printed no report (Unknown argument: --scheduled), so the cluster was not checked.",
    );
    expect(output).toContain("upgrade OneUptime with helm upgrade");
    expect(
      app.requests.filter((request) => {
        return request.method === "POST";
      }),
    ).toEqual([]);
  });

  test.each([
    [404, "This OneUptime does not take the doctor's reports yet"],
    [400, "it did not accept the cluster key this pod presents"],
    [500, "OneUptime did not take the report (HTTP 500)"],
  ])(
    "OneUptime answering %i: said, with its fix, and the Job fails",
    async (status, said) => {
      const { cronJob } = rendered({});
      const app = await started(standInApp({ status }));

      const { code, output } = await runPod(cronJob, {
        ONEUPTIME_DOCTOR_APP_URL: app.url,
      });

      expect(code).toBe(1);
      expect(output).toContain(said);
      expect(output).toContain("Fix: ");
    },
  );

  test("a key OneUptime refuses from every caller is never presented", async () => {
    const { cronJob } = rendered({});

    for (const key of ["", "secret", "please-change-this-to-random-value"]) {
      const app = await started(standInApp());

      const { code, output } = await runPod(cronJob, {
        ONEUPTIME_DOCTOR_APP_URL: app.url,
        ONEUPTIME_SECRET: key,
      });

      expect(code).toBe(1);
      expect(output).toContain(
        "the cluster key (oneuptimeSecret) is empty or a value OneUptime ships",
      );
      expect(
        app.requests.filter((request) => {
          return request.method === "POST";
        }),
      ).toEqual([]);
    }
  });

  /*
   * #13114: OneUptime's pods read the cluster key from the file
   * ONEUPTIME_SECRET_FILE names, which wins over ONEUPTIME_SECRET (#12881).
   * The chart hands the doctor that entry of the top-level extraEnv, with
   * the mount that holds the file, and the doctor reads the key there too.
   */
  test("with the cluster key in the file ONEUPTIME_SECRET_FILE names, it presents that key, and says when it cannot read the file", async () => {
    const { cronJob } = rendered({
      extraVolumes: [
        {
          name: "oneuptime-secrets",
          csi: {
            driver: "secrets-store.csi.k8s.io",
            readOnly: true,
            volumeAttributes: { secretProviderClass: "oneuptime-secrets" },
          },
        },
      ],
      extraVolumeMounts: [
        {
          name: "oneuptime-secrets",
          mountPath: "/mnt/secrets",
          readOnly: true,
        },
      ],
      extraEnv: [
        {
          name: "ONEUPTIME_SECRET_FILE",
          value: "/mnt/secrets/oneuptime-secret",
        },
      ],
    });
    const posts = (app) => {
      return app.requests.filter((request) => {
        return request.method === "POST";
      });
    };

    expect(envOf(cronJob).ONEUPTIME_SECRET_FILE).toBe(
      "/mnt/secrets/oneuptime-secret",
    );

    // The file, where the test can write it, with the line break a secret store's file ends with.
    const file = path.join(workDir, "oneuptime-secret");
    fs.writeFileSync(file, `${CLUSTER_KEY}\n`);

    const app = await started(standInApp());
    const read = await runPod(cronJob, {
      ONEUPTIME_DOCTOR_APP_URL: app.url,
      ONEUPTIME_SECRET: "the-chart-s-own-key",
      ONEUPTIME_SECRET_FILE: file,
    });

    expect({ code: read.code, output: read.output }).toEqual({
      code: 0,
      output: expect.stringContaining(
        "✓ OneUptime Health was told what the cluster's doctor found",
      ),
    });
    expect(
      posts(app).map((request) => {
        return request.headers.clusterkey;
      }),
    ).toEqual([encodeURIComponent(CLUSTER_KEY)]);

    // A file it cannot read: said, and ONEUPTIME_SECRET is not presented in its place, as the app would not read it.
    const missing = path.join(workDir, "no-such-key-file");
    const unread = await started(standInApp());
    const notRead = await runPod(cronJob, {
      ONEUPTIME_DOCTOR_APP_URL: unread.url,
      ONEUPTIME_SECRET: CLUSTER_KEY,
      ONEUPTIME_SECRET_FILE: missing,
    });

    expect(notRead.code).toBe(1);
    expect(notRead.output).toContain(
      `the cluster key's file, ${missing} (ONEUPTIME_SECRET_FILE), could not be read`,
    );
    expect(posts(unread)).toEqual([]);

    // A key in the file that the app refuses: every OneUptime pod is restarted, as each reads the file as it starts.
    fs.writeFileSync(file, "a-key-rotated-in-the-store\n");
    const refusing = await started(standInApp());
    const refused = await runPod(cronJob, {
      ONEUPTIME_DOCTOR_APP_URL: refusing.url,
      ONEUPTIME_SECRET: CLUSTER_KEY,
      ONEUPTIME_SECRET_FILE: file,
    });

    expect(refused.code).toBe(1);
    expect(refused.output).toContain(
      `it did not accept the cluster key this pod read from ${file} (ONEUPTIME_SECRET_FILE)`,
    );
    expect(refused.output).toContain(
      `kubectl rollout restart deployment --namespace ${NAMESPACE}`,
    );
  });
});

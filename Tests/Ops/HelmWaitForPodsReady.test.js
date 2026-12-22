"use strict";

/**
 * Guards `HelmChart/Tests/index.sh`'s `list_not_ready_workload_pods` and
 * `wait_for_pods_ready` against the CronJob-during-cold-boot race (#14398).
 *
 * When a scheduled CronJob (such as `oneuptime-doctor` on a `*\/15` schedule)
 * fires while a fresh install or reinstall is still booting, its pod can fail
 * (`0/1 Error`) and stay in Job history (`failedJobsHistoryLimit: 1`) even
 * after every Deployment, StatefulSet, `oneuptime-migrate` Job, and subsequent
 * CronJob tick is Ready/Completed. Waiting on all pods in the namespace
 * without excluding CronJob-owned pods falsely fails `test-helm-chart` after
 * 20 minutes.
 *
 * These tests extract the exact bash functions from `HelmChart/Tests/index.sh`
 * and run them against a fake `kubectl` binary so every workload/Job/CronJob
 * state transition is verified directly.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "../..");
const INDEX_SH = path.join(REPO_ROOT, "HelmChart/Tests/index.sh");

function functionsOf(scriptPath, names) {
  const lines = fs.readFileSync(scriptPath, "utf8").split("\n");

  return names
    .map((name) => {
      const start = lines.findIndex((line) => {
        return line.startsWith(`${name}() {`);
      });

      if (start === -1) {
        throw new Error(`${scriptPath} defines no ${name}()`);
      }

      const end = lines.findIndex((line, index) => {
        return index > start && line === "}";
      });

      if (end === -1) {
        throw new Error(`${scriptPath} has no closing brace for ${name}()`);
      }

      return lines.slice(start, end + 1).join("\n");
    })
    .join("\n\n");
}

function makeFakeKubectlScript(scenariosPath) {
  return `#!/usr/bin/env node
"use strict";
const fs = require("fs");
const stateFile = process.env.FAKE_KUBECTL_STATE;
const logFile = process.env.FAKE_KUBECTL_LOG;
const scenarios = JSON.parse(fs.readFileSync(${JSON.stringify(scenariosPath)}, "utf8"));
const args = process.argv.slice(2);

fs.appendFileSync(logFile, JSON.stringify(args) + "\\n");

function readState() {
  if (!fs.existsSync(stateFile)) {
    return { poll: 0 };
  }
  return JSON.parse(fs.readFileSync(stateFile, "utf8"));
}

function writeState(state) {
  fs.writeFileSync(stateFile, JSON.stringify(state));
}

function currentScenario(advance) {
  const state = readState();
  if (advance) {
    const idx = Math.min(state.poll, scenarios.length - 1);
    state.poll += 1;
    writeState(state);
    return scenarios[idx];
  }
  const idx = Math.min(Math.max(0, state.poll - 1), scenarios.length - 1);
  return scenarios[idx];
}

if (args[0] === "get" && args[1] === "pods" && args.includes("--no-headers")) {
  const s = currentScenario(true);
  if (s.failGetPods) {
    process.stderr.write("The connection to the server was refused\\n");
    process.exit(1);
  }
  const lines = (s.pods || []).map((p) => {
    return [p.name, p.ready, p.status, p.restarts ?? "0", p.age ?? "1m"].join("   ");
  });
  if (lines.length > 0) {
    process.stdout.write(lines.join("\\n") + "\\n");
  }
  process.exit(0);
}

if (args[0] === "get" && args[1] === "pods" && args[2] === "-o" && args[3] && args[3].startsWith("jsonpath=")) {
  const s = currentScenario(false);
  if (s.failPodOwners) {
    process.exit(1);
  }
  const lines = (s.pods || []).map((p) => {
    const owners = (p.owners || []).map((o) => o.kind + ":" + o.name + ",").join("");
    return p.name + "\\t" + owners;
  });
  if (lines.length > 0) {
    process.stdout.write(lines.join("\\n") + "\\n");
  }
  process.exit(0);
}

if (args[0] === "get" && args[1] === "jobs") {
  const s = currentScenario(false);
  if (s.failGetJobs) {
    process.exit(1);
  }
  const lines = (s.jobs || []).map((j) => {
    const owners = (j.owners || []).map((k) => k + ",").join("");
    const conds = (j.conditions || []).map((c) => c.type + "=" + c.status + ",").join("");
    return j.name + "\\t" + owners + "\\t" + conds;
  });
  if (lines.length > 0) {
    process.stdout.write(lines.join("\\n") + "\\n");
  }
  process.exit(0);
}

if (args[0] === "get" && args[1] === "pods" && args.includes("wide")) {
  const s = currentScenario(false);
  process.stdout.write("NAME   READY   STATUS\\n");
  for (const p of s.pods || []) {
    process.stdout.write(p.name + "   " + p.ready + "   " + p.status + "\\n");
  }
  process.exit(0);
}

if (args[0] === "get" && args[1] === "events") {
  process.stdout.write("LAST SEEN   TYPE   REASON   OBJECT   MESSAGE\\n");
  process.exit(0);
}

if (args[0] === "describe" && args[1] === "pod") {
  process.stdout.write("Described: " + args[2] + "\\n");
  process.exit(0);
}

if (args[0] === "logs") {
  process.stdout.write("Logs for: " + args[1] + "\\n");
  process.exit(0);
}

process.stderr.write("Unexpected fake kubectl call: " + args.join(" ") + "\\n");
process.exit(2);
`;
}

function runWaitForPods(scenarios, maxAttempts = 2) {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-helm-wait-"));

  try {
    const binDir = path.join(work, "bin");
    fs.mkdirSync(binDir);
    const scenariosPath = path.join(work, "scenarios.json");
    const stateFile = path.join(work, "state.json");
    const logFile = path.join(work, "kubectl.log");

    fs.writeFileSync(scenariosPath, JSON.stringify(scenarios, null, 2));
    fs.writeFileSync(logFile, "");

    const kubectlPath = path.join(binDir, "kubectl");
    fs.writeFileSync(kubectlPath, makeFakeKubectlScript(scenariosPath), {
      mode: 0o755,
    });

    const script = [
      "set -euo pipefail",
      functionsOf(INDEX_SH, [
        "list_not_ready_workload_pods",
        "wait_for_pods_ready",
      ]),
      `wait_for_pods_ready ${maxAttempts}`,
    ].join("\n");

    const result = spawnSync("bash", ["--norc", "-c", script], {
      encoding: "utf8",
      env: {
        PATH: `${binDir}:${process.env.PATH}`,
        WAIT_FOR_PODS_SLEEP_SECONDS: "0",
        FAKE_KUBECTL_STATE: stateFile,
        FAKE_KUBECTL_LOG: logFile,
      },
    });

    const calls = fs
      .readFileSync(logFile, "utf8")
      .split("\n")
      .filter(Boolean)
      .map((line) => {
        return JSON.parse(line);
      });

    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      calls,
    };
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
}

const HEALTHY_WORKLOAD_PODS = [
  {
    name: "oneuptime-app-866bb5dbfb-5d5ld",
    ready: "1/1",
    status: "Running",
    owners: [{ kind: "ReplicaSet", name: "oneuptime-app-866bb5dbfb" }],
  },
  {
    name: "oneuptime-clickhouse-shard0-0",
    ready: "1/1",
    status: "Running",
    owners: [{ kind: "StatefulSet", name: "oneuptime-clickhouse-shard0" }],
  },
  {
    name: "oneuptime-global-runner-589777789d-vt4cv",
    ready: "1/1",
    status: "Running",
    owners: [
      { kind: "ReplicaSet", name: "oneuptime-global-runner-589777789d" },
    ],
  },
  {
    name: "oneuptime-migrate-1-8v5t6",
    ready: "0/1",
    status: "Completed",
    owners: [{ kind: "Job", name: "oneuptime-migrate-1" }],
  },
  {
    name: "oneuptime-nginx-6865cdd5f6-gktsq",
    ready: "1/1",
    status: "Running",
    owners: [{ kind: "ReplicaSet", name: "oneuptime-nginx-6865cdd5f6" }],
  },
  {
    name: "oneuptime-postgresql-0",
    ready: "1/1",
    status: "Running",
    owners: [{ kind: "StatefulSet", name: "oneuptime-postgresql" }],
  },
  {
    name: "oneuptime-probe-one-5cfd84568d-tf8rf",
    ready: "2/2",
    status: "Running",
    owners: [{ kind: "ReplicaSet", name: "oneuptime-probe-one-5cfd84568d" }],
  },
  {
    name: "oneuptime-valkey-0",
    ready: "1/1",
    status: "Running",
    owners: [{ kind: "StatefulSet", name: "oneuptime-valkey" }],
  },
];

describe("HelmChart/Tests/index.sh wait_for_pods_ready", () => {
  test("ignores historical failed CronJob pods (oneuptime-doctor cold-boot race)", () => {
    const result = runWaitForPods(
      [
        {
          pods: [
            ...HEALTHY_WORKLOAD_PODS,
            {
              name: "oneuptime-doctor-29965050-p59g9",
              ready: "0/1",
              status: "Error",
              owners: [{ kind: "Job", name: "oneuptime-doctor-29965050" }],
            },
            {
              name: "oneuptime-doctor-29965065-qnw2m",
              ready: "0/1",
              status: "Completed",
              owners: [{ kind: "Job", name: "oneuptime-doctor-29965065" }],
            },
          ],
          jobs: [
            {
              name: "oneuptime-doctor-29965050",
              owners: ["CronJob"],
              conditions: [{ type: "Failed", status: "True" }],
            },
            {
              name: "oneuptime-doctor-29965065",
              owners: ["CronJob"],
              conditions: [{ type: "Complete", status: "True" }],
            },
            {
              name: "oneuptime-migrate-1",
              owners: [],
              conditions: [{ type: "Complete", status: "True" }],
            },
          ],
        },
      ],
      1,
    );

    expect(result.status).toBe(0);
    expect(result.stdout).toContain("All pods are ready.");
  });

  test("ignores an in-flight CronJob pod while workloads are ready", () => {
    const result = runWaitForPods(
      [
        {
          pods: [
            ...HEALTHY_WORKLOAD_PODS,
            {
              name: "oneuptime-doctor-29965080-abcde",
              ready: "0/1",
              status: "ContainerCreating",
              owners: [{ kind: "Job", name: "oneuptime-doctor-29965080" }],
            },
          ],
          jobs: [
            {
              name: "oneuptime-doctor-29965080",
              owners: ["CronJob"],
              conditions: [],
            },
            {
              name: "oneuptime-migrate-1",
              owners: [],
              conditions: [{ type: "Complete", status: "True" }],
            },
          ],
        },
      ],
      1,
    );

    expect(result.status).toBe(0);
    expect(result.stdout).toContain("All pods are ready.");
  });

  test("still fails when a standalone Job (oneuptime-migrate-1) fails", () => {
    const pods = HEALTHY_WORKLOAD_PODS.map((pod) => {
      if (pod.name === "oneuptime-migrate-1-8v5t6") {
        return { ...pod, status: "Error" };
      }
      return pod;
    });

    const result = runWaitForPods(
      [
        {
          pods,
          jobs: [
            {
              name: "oneuptime-migrate-1",
              owners: [],
              conditions: [
                { type: "Complete", status: "False" },
                { type: "Failed", status: "True" },
              ],
            },
          ],
        },
      ],
      1,
    );

    expect(result.status).toBe(1);
    expect(result.stdout).toContain("Pods are not ready after 1 attempts.");
    expect(result.stdout).toContain(
      "Describing pod: oneuptime-migrate-1-8v5t6",
    );
    expect(result.stdout).toContain(
      "Logs (last 200 lines) for pod: oneuptime-migrate-1-8v5t6",
    );
  });

  test("waits while a standalone Job (oneuptime-migrate-1) is still Running and passes once Complete", () => {
    const runningPods = HEALTHY_WORKLOAD_PODS.map((pod) => {
      if (pod.name === "oneuptime-migrate-1-8v5t6") {
        return { ...pod, ready: "1/1", status: "Running" };
      }
      return pod;
    });

    const result = runWaitForPods(
      [
        {
          pods: runningPods,
          jobs: [
            {
              name: "oneuptime-migrate-1",
              owners: [],
              conditions: [],
            },
          ],
        },
        {
          pods: HEALTHY_WORKLOAD_PODS,
          jobs: [
            {
              name: "oneuptime-migrate-1",
              owners: [],
              conditions: [{ type: "Complete", status: "True" }],
            },
          ],
        },
      ],
      2,
    );

    expect(result.status).toBe(0);
    expect(result.stdout).toContain("Attempt 1/2: Not all pods are ready yet.");
    expect(result.stdout).toContain("oneuptime-migrate-1-8v5t6");
    expect(result.stdout).toContain("All pods are ready.");
  });

  test("passes when a standalone Job failed an earlier attempt but succeeded on retry", () => {
    const result = runWaitForPods(
      [
        {
          pods: [
            ...HEALTHY_WORKLOAD_PODS,
            {
              name: "oneuptime-migrate-1-first",
              ready: "0/1",
              status: "Error",
              owners: [{ kind: "Job", name: "oneuptime-migrate-1" }],
            },
          ],
          jobs: [
            {
              name: "oneuptime-migrate-1",
              owners: [],
              conditions: [{ type: "Complete", status: "True" }],
            },
          ],
        },
      ],
      1,
    );

    expect(result.status).toBe(0);
    expect(result.stdout).toContain("All pods are ready.");
  });

  test("still fails and describes an unready Deployment pod without blaming CronJob pods", () => {
    const pods = HEALTHY_WORKLOAD_PODS.map((pod) => {
      if (pod.name === "oneuptime-probe-one-5cfd84568d-tf8rf") {
        return { ...pod, ready: "1/2", status: "Running" };
      }
      return pod;
    });

    const result = runWaitForPods(
      [
        {
          pods: [
            ...pods,
            {
              name: "oneuptime-doctor-29965050-p59g9",
              ready: "0/1",
              status: "Error",
              owners: [{ kind: "Job", name: "oneuptime-doctor-29965050" }],
            },
          ],
          jobs: [
            {
              name: "oneuptime-doctor-29965050",
              owners: ["CronJob"],
              conditions: [{ type: "Failed", status: "True" }],
            },
            {
              name: "oneuptime-migrate-1",
              owners: [],
              conditions: [{ type: "Complete", status: "True" }],
            },
          ],
        },
      ],
      1,
    );

    expect(result.status).toBe(1);
    expect(result.stdout).toContain(
      "Describing pod: oneuptime-probe-one-5cfd84568d-tf8rf",
    );
    expect(result.stdout).not.toContain(
      "Describing pod: oneuptime-doctor-29965050-p59g9",
    );
  });

  test("does not report ready when only CronJob pods exist so far", () => {
    const result = runWaitForPods(
      [
        {
          pods: [
            {
              name: "oneuptime-doctor-29965050-p59g9",
              ready: "0/1",
              status: "Error",
              owners: [{ kind: "Job", name: "oneuptime-doctor-29965050" }],
            },
          ],
          jobs: [
            {
              name: "oneuptime-doctor-29965050",
              owners: ["CronJob"],
              conditions: [{ type: "Failed", status: "True" }],
            },
          ],
        },
      ],
      1,
    );

    expect(result.status).toBe(1);
    expect(result.stdout).toContain("Attempt 1/1: No workload pods found yet.");
    expect(result.stdout).not.toContain("__NO_WORKLOAD_PODS__");
    expect(
      result.calls.some((args) => {
        return args[0] === "describe";
      }),
    ).toBe(false);
  });

  test("treats 0/0 Running and Terminating workload pods as not ready", () => {
    const result = runWaitForPods(
      [
        {
          pods: [
            {
              name: "oneuptime-app-zero",
              ready: "0/0",
              status: "Running",
              owners: [{ kind: "ReplicaSet", name: "oneuptime-app-zero" }],
            },
            {
              name: "oneuptime-nginx-old",
              ready: "1/1",
              status: "Terminating",
              owners: [{ kind: "ReplicaSet", name: "oneuptime-nginx-old" }],
            },
          ],
          jobs: [],
        },
      ],
      1,
    );

    expect(result.status).toBe(1);
    expect(result.stdout).toContain("Describing pod: oneuptime-app-zero");
    expect(result.stdout).toContain("Describing pod: oneuptime-nginx-old");
  });

  test("retries transient kubectl errors and succeeds once cluster answers", () => {
    const result = runWaitForPods(
      [
        { failGetPods: true },
        {
          pods: HEALTHY_WORKLOAD_PODS,
          jobs: [
            {
              name: "oneuptime-migrate-1",
              owners: [],
              conditions: [{ type: "Complete", status: "True" }],
            },
          ],
        },
      ],
      2,
    );

    expect(result.status).toBe(0);
    expect(result.stdout).toContain("kubectl not ready yet");
    expect(result.stdout).toContain("All pods are ready.");
  });
});

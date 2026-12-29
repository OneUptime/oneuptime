"use strict";

/**
 * The Runner image, started as it ships, doing what it is for.
 *
 * Starts the built Rust Runner image (rust/Dockerfile.runner) with its own
 * entrypoint against a stand-in for the OneUptime server on this machine, and
 * checks:
 *
 *   - as a project Runner: it registers (POST /runner-ingest/heartbeat with
 *     its id and key) and keeps heartbeating, runs a JavaScript step with the
 *     run's inputs as `args` and a Bash step with the inputs in its
 *     environment, runs as the account node (1000), whose home a Bash step
 *     writes its keys, git settings and kubeconfig to (#16988), has every tool
 *     the documentation names, and answers /status/live;
 *   - as a global Runner (#15620), with the three capabilities the Helm chart
 *     leaves one: each JavaScript step runs as a sandbox user
 *     (61000-64999) with no network while the Runner stays 1000, nothing of
 *     that user is left once the step ends, a container started with
 *     no-new-privileges still runs the step in its own process and logs why
 *     it falls back to the Runner's user, and a bash stand-in for code that
 *     got out of a step's interpreter (run through the image's setuid
 *     launcher and no-network seccomp filter) cannot reach the Runner's
 *     environment, memory, files, processes, or network.
 *
 * Needs Docker and the image. The Build workflow builds the Runner image on
 * every pull request and runs this suite against it with
 * RUN_RUNNER_IMAGE_RUNTIME_TESTS=1 and RUNNER_IMAGE set to the tag it built;
 * without them the runtime suites are skipped. Locally:
 *
 *   RUN_RUNNER_IMAGE_RUNTIME_TESTS=1 RUNNER_IMAGE=<tag> npx jest RunnerImageRuntime
 *
 * The container runs on the host's network (so it reaches the stand-in on
 * 127.0.0.1) with a free port of its own, and a name of its own, and is
 * removed afterwards. OPS_RUNTIME_NAME_PREFIX (default oneuptime) starts its
 * name, for a machine where others run Docker too.
 */

const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const net = require("net");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RUN = process.env.RUN_RUNNER_IMAGE_RUNTIME_TESTS === "1";
const NAME_PREFIX = process.env.OPS_RUNTIME_NAME_PREFIX || "oneuptime";
// The tag the Build workflow builds the image under, and runs this suite with.
const CI_IMAGE = "oneuptime-runner:ci";
const IMAGE = process.env.RUNNER_IMAGE || CI_IMAGE;
const describeRuntime = RUN ? describe : describe.skip;

const WAIT_FOR_RESULTS_MS = 4 * 60 * 1000;

const read = (file) => {
  return fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
};

/** The tools the documentation of the Bash step says the image has. */
function documentedTools() {
  const bash = read(
    "packages/App/FeatureSet/Docs/Content/en/runbooks/authoring.md",
  )
    .split("\n### ")
    .find((section) => {
      return section.startsWith("Bash\n");
    });
  const sentence = /The image has Debian's basic commands, and ([^.]*)\./.exec(
    bash,
  );
  return [...sentence[1].matchAll(/`([^`]+)`/g)].map((match) => {
    return match[1];
  });
}

jest.setTimeout(WAIT_FOR_RESULTS_MS + 60 * 1000);

describe("the Build workflow runs these checks", () => {
  test("its Runner job builds the image under the tag this suite reads, then runs the suite with RUN_RUNNER_IMAGE_RUNTIME_TESTS=1", () => {
    const job = yaml.load(read(".github/workflows/build.yml")).jobs[
      "docker-build-runner"
    ];
    const commands = job.steps.map((step) => {
      return [step.run, step.with && step.with.command]
        .filter(Boolean)
        .join("\n");
    });
    const build = commands.findIndex((command) => {
      return (
        command.includes("docker build") &&
        command.includes(`-t ${CI_IMAGE} `) &&
        command.includes("./rust/Dockerfile.runner")
      );
    });
    const runtime = commands.findIndex((command) => {
      return (
        command.includes("RUN_RUNNER_IMAGE_RUNTIME_TESTS=1") &&
        command.includes(`RUNNER_IMAGE=${CI_IMAGE} `) &&
        command.includes("RunnerImageRuntime")
      );
    });

    expect(build).toBeGreaterThanOrEqual(0);
    expect(runtime).toBeGreaterThan(build);
  });

  test("the global Runner check asks for a heartbeat fast enough to carry hostInfo.javaScriptSandbox while keeping above the Runner minimum", () => {
    const source = fs.readFileSync(__filename, "utf8");
    const match = /ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS=(\d+)/.exec(source);
    expect(match).not.toBeNull();
    const intervalMs = Number(match[1]);
    // ou-runbook ignores values below 5000 ms and falls back to 60000 ms.
    expect(intervalMs).toBeGreaterThanOrEqual(5000);
    expect(intervalMs).toBeLessThanOrEqual(10000);
  });

  test("the bash sandbox escape helpers are present and syntactically valid", () => {
    for (const file of [
      "RunnerSandboxEscapeCheck.sh",
      "RunnerEscapedStep.sh",
    ]) {
      const fullPath = path.join(SANDBOX_HELPERS, file);
      expect(fs.existsSync(fullPath)).toBe(true);
      const check = spawnSync("bash", ["-n", fullPath], { encoding: "utf8" });
      expect({ file, status: check.status, stderr: check.stderr }).toEqual({
        file,
        status: 0,
        stderr: "",
      });
    }
  });
});

/*
 * The commands of what the image installs: a package added to it, or taken
 * out, changes the documentation too.
 */
describe("the documentation of the Bash step names the image's tools", () => {
  const COMMANDS = {
    bash: ["bash"],
    bzip2: ["bzip2"],
    // It brings openssl, which it needs itself.
    "ca-certificates": ["openssl"],
    curl: ["curl"],
    git: ["git"],
    "openssh-client": ["scp", "sftp", "ssh", "ssh-keygen", "ssh-keyscan"],
    procps: ["pgrep", "pkill", "ps", "top"],
    // The container's first process, which no step runs.
    tini: [],
    unzip: ["unzip"],
    wget: ["wget"],
    "xz-utils": ["xz"],
  };

  test("every command of its packages, with kubectl and Node.js's", () => {
    const install =
      /apt-get install -y -qq --no-install-recommends \\\n((?:\s+[a-z0-9-]+ \\\n)+)/.exec(
        read("rust/Dockerfile.runner"),
      );
    const packages = install[1].match(/[a-z0-9-]+/g);

    expect(packages.sort()).toEqual(Object.keys(COMMANDS).sort());
    expect(documentedTools()).toEqual(
      [
        "kubectl",
        "node",
        "npm",
        "npx",
        ...Object.values(COMMANDS).flat(),
      ].sort(),
    );
  });
});

function docker(args, options = {}) {
  return spawnSync("docker", args, { encoding: "utf8", ...options });
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => {
        resolve(port);
      });
    });
  });
}

function readBody(request) {
  return new Promise((resolve) => {
    const chunks = [];
    request.on("data", (chunk) => {
      chunks.push(chunk);
    });
    request.on("end", () => {
      const text = Buffer.concat(chunks).toString("utf8");
      try {
        resolve(text ? JSON.parse(text) : {});
      } catch {
        resolve({ unparsed: text });
      }
    });
  });
}

function sleep(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

/*
 * The part of the OneUptime server a project's Runner talks to: registration
 * and heartbeats, claiming a job, a job's heartbeat and its result. Each job
 * is handed out once; every request is recorded. With isGlobalRunner, every
 * heartbeat says the Runner is a global Runner, as the server says to one.
 */
function standInServer({ runnerId, runnerKey, jobs, isGlobalRunner = false }) {
  const requests = [];
  const results = new Map();
  const pending = [...jobs];

  const server = http.createServer(async (request, response) => {
    const body = request.method === "POST" ? await readBody(request) : {};
    requests.push({ method: request.method, url: request.url, body });

    const send = (status, payload) => {
      response.writeHead(status, { "Content-Type": "application/json" });
      response.end(JSON.stringify(payload));
    };

    const authorized = body.agentId === runnerId && body.agentKey === runnerKey;

    if (
      request.method !== "POST" ||
      !request.url.startsWith("/runner-ingest/")
    ) {
      send(404, { message: "Not found" });
      return;
    }

    if (!authorized) {
      send(401, { message: "Invalid Runner id or key." });
      return;
    }

    if (request.url === "/runner-ingest/heartbeat") {
      send(200, {
        capabilities: {
          canRunRunbooks: true,
          canRunCodeFixTasks: false,
          canRunAiCommands: false,
        },
        isGlobalRunner,
        ...(isGlobalRunner ? { globalStepTypes: ["JavaScript"] } : {}),
      });
      return;
    }

    if (request.url === "/runner-ingest/claim-next-job") {
      send(200, { job: pending.shift() || null });
      return;
    }

    const jobRoute = /^\/runner-ingest\/job\/([^/]+)\/(heartbeat|result)$/.exec(
      request.url,
    );

    if (jobRoute) {
      const jobId = decodeURIComponent(jobRoute[1]);
      if (jobRoute[2] === "result") {
        results.set(jobId, body);
        send(200, { accepted: true });
      } else {
        send(200, {});
      }
      return;
    }

    send(404, { message: "Not found" });
  });

  return { server, requests, results };
}

describeRuntime("the Runner image", () => {
  const containerName = `${NAME_PREFIX}-runner-runtime-${crypto.randomBytes(4).toString("hex")}`;
  const runnerId = crypto.randomUUID();
  const runnerKey = crypto.randomBytes(24).toString("hex");
  const inputs = { host: "db-1.internal", replicas: 3 };
  const javaScriptJob = {
    jobId: crypto.randomUUID(),
    runbookExecutionId: crypto.randomUUID(),
    origin: "Runbook",
    stepId: crypto.randomUUID(),
    stepType: "JavaScript",
    script: [
      'console.log("ran in the sandbox for " + args.inputs.host + ", started by " + args.trigger);',
      "return { sum: 40 + 2, replicas: args.inputs.replicas };",
    ].join("\n"),
    timeoutInMs: 30000,
    inputs,
    trigger: "Manual",
  };
  const bashJob = {
    jobId: crypto.randomUUID(),
    runbookExecutionId: javaScriptJob.runbookExecutionId,
    origin: "Runbook",
    stepId: crypto.randomUUID(),
    stepType: "Bash",
    script: 'echo "bash says $ONEUPTIME_INPUT_HOST"; uname -s',
    timeoutInMs: 30000,
    inputs,
    trigger: "Manual",
  };

  // What steps written for the Node.js Runner do in its home (#16988).
  const homeJob = {
    ...bashJob,
    jobId: crypto.randomUUID(),
    stepId: crypto.randomUUID(),
    script: [
      "set -euo pipefail",
      'cd ~ && echo "$(id -un) $(id -u) in $(pwd)"',
      "mkdir -p ~/.ssh && echo key > ~/.ssh/id_test",
      'ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/id_ed25519',
      "git config --global user.name bot && git config --global user.name",
      "kubectl config set-cluster west --server=https://cluster.example.com",
      "kubectl config set-context west --cluster=west",
      "kubectl config use-context west",
      `node -e 'console.log("node says " + (40 + 2))'`,
      "npm --version",
    ].join("\n"),
  };

  let stand;
  let runnerPort;
  let logs = "";

  beforeAll(async () => {
    expect(docker(["image", "inspect", IMAGE]).status).toBe(0);

    stand = standInServer({
      runnerId,
      runnerKey,
      jobs: [javaScriptJob, bashJob, homeJob],
    });
    const serverPort = await freePort();
    await new Promise((resolve) => {
      stand.server.listen(serverPort, "127.0.0.1", resolve);
    });
    runnerPort = await freePort();

    const started = docker([
      "run",
      "-d",
      "--name",
      containerName,
      "--network",
      "host",
      "-e",
      `ONEUPTIME_URL=http://127.0.0.1:${serverPort}`,
      "-e",
      `ONEUPTIME_RUNNER_ID=${runnerId}`,
      "-e",
      `ONEUPTIME_RUNNER_KEY=${runnerKey}`,
      "-e",
      `PORT=${runnerPort}`,
      "-e",
      "ONEUPTIME_RUNNER_POLL_INTERVAL_MS=1000",
      IMAGE,
    ]);
    expect(started.stderr).toBe("");
    expect(started.status).toBe(0);

    const deadline = Date.now() + WAIT_FOR_RESULTS_MS;
    while (Date.now() < deadline && stand.results.size < 3) {
      const state = docker([
        "inspect",
        "--format",
        "{{.State.Running}}",
        containerName,
      ]);
      if (state.stdout.trim() !== "true") {
        break;
      }
      await sleep(1000);
    }

    const logRun = docker(["logs", containerName]);
    logs = `${logRun.stdout}\n${logRun.stderr}`;
  });

  afterAll(async () => {
    docker(["rm", "-f", "-v", containerName]);
    if (stand) {
      await new Promise((resolve) => {
        stand.server.close(resolve);
      });
    }
  });

  test("the container runs as the account node, 1000, with a kubectl that runs", () => {
    const id = docker(["exec", containerName, "id"]);
    expect(id.stdout.trim()).toBe(
      "uid=1000(node) gid=1000(node) groups=1000(node)",
    );

    const kubectl = docker([
      "exec",
      containerName,
      "kubectl",
      "version",
      "--client",
    ]);
    expect({ status: kubectl.status, stderr: kubectl.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
  });

  test("it has every tool the documentation names", () => {
    const tools = documentedTools();
    const missing = docker([
      "exec",
      containerName,
      "sh",
      "-c",
      'for tool; do command -v "$tool" > /dev/null || echo "$tool"; done',
      "sh",
      ...tools,
    ]);

    expect(tools.length).toBeGreaterThan(10);
    expect({ status: missing.status, missing: missing.stdout }).toEqual({
      status: 0,
      missing: "",
    });
  });

  test("a Bash step keeps its keys, git settings and kubeconfig in its home, and runs node and npm", () => {
    const result = stand.results.get(homeJob.jobId);

    expect({ result: result || null, logs: result ? "" : logs }).toEqual({
      result: expect.objectContaining({ success: true }),
      logs: "",
    });
    for (const line of [
      "node 1000 in /home/node",
      "bot",
      'Cluster "west" set.',
      'Switched to context "west".',
      "node says 42",
    ]) {
      expect(result.output.split("\n")).toContain(line);
    }
  });

  test("it registers with its id and key, and keeps heartbeating", () => {
    const heartbeats = stand.requests.filter((request) => {
      return request.url === "/runner-ingest/heartbeat";
    });

    expect(heartbeats.length).toBeGreaterThanOrEqual(1);
    expect(heartbeats[0].body.agentId).toBe(runnerId);
    expect(heartbeats[0].body.agentKey).toBe(runnerKey);
    expect(heartbeats[0].body.agentVersion).toEqual(expect.any(String));
  });

  test("it runs a runbook's JavaScript step in its sandbox, with the run's inputs as args", () => {
    const result = stand.results.get(javaScriptJob.jobId);

    expect({ result: result || null, logs: result ? "" : logs }).toEqual({
      result: expect.objectContaining({ success: true }),
      logs: "",
    });
    expect(result.output).toContain(
      "ran in the sandbox for db-1.internal, started by Manual",
    );
    expect(result.output).toContain('"sum": 42');
    expect(result.output).toContain('"replicas": 3');
  });

  test("it runs a Bash step with the run's inputs in its environment", () => {
    const result = stand.results.get(bashJob.jobId);

    expect({ result: result || null, logs: result ? "" : logs }).toEqual({
      result: expect.objectContaining({ success: true }),
      logs: "",
    });
    expect(result.output).toContain("bash says db-1.internal");
    expect(result.output).toContain("Linux");
  });

  test("its own server answers, and its log names no panic", async () => {
    const live = await fetch(`http://127.0.0.1:${runnerPort}/status/live`);

    expect(live.status).toBe(200);
    expect(logs).not.toMatch(/Cannot find module|MODULE_NOT_FOUND|panicked at/);
    expect(
      docker([
        "inspect",
        "--format",
        "{{.State.Running}}",
        containerName,
      ]).stdout.trim(),
    ).toBe("true");
  });
});

/*
 * The same image as a global Runner (#15620): the stand-in says so on every
 * heartbeat, and the Runner runs each JavaScript step in a process of its
 * own (rust/crates/ou-js-step-sandbox, rust/crates/ou-runbook) - by default
 * as a user of its own, through the setuid launcher the image installs, under
 * the no-network seccomp filter. While a step runs, a process of a sandbox
 * user (61000-64999) is in the container while the Runner stays node, 1000.
 *
 * Started with no-new-privileges (what Kubernetes' allowPrivilegeEscalation:
 * false sets), the launcher may not switch users: the step still runs in a
 * process of its own with no network, as the Runner's user (1000), and the
 * log says why and what to change.
 */
const RUNNER_UID = 1000;
const SANDBOX_IDENTITY_MIN = 61000;
const SANDBOX_IDENTITY_MAX = 64999;

const OWN_USER_LOG =
  "JavaScript steps run each in a process of its own, as a user of its own, with no network and none of this Runner's environment or files.";

const NO_NETWORK_LOG =
  "JavaScript steps run each with no network: their processes may open no socket, and this Runner makes their HTTP requests, to public addresses only.";

const OWN_PROCESS_LOG =
  "JavaScript steps run each in a process of its own, with none of this Runner's environment, but as this Runner's own user: the container does not let the Runner switch users";

const SANDBOX_HELPERS = path.join(__dirname, "Helpers");

function isSandboxUser(uid) {
  return uid >= SANDBOX_IDENTITY_MIN && uid <= SANDBOX_IDENTITY_MAX;
}

// The real users of the container's processes, as /proc reads them.
function processUsersIn(containerName) {
  const listed = docker([
    "exec",
    containerName,
    "sh",
    "-c",
    "cat /proc/[0-9]*/status 2>/dev/null | grep '^Uid:'",
  ]);

  return listed.stdout
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      return Number(line.split(/\s+/)[1]);
    });
}

function parseKeyValueReport(stdout) {
  const report = {};
  for (const line of stdout.split("\n")) {
    const idx = line.indexOf("=");
    if (idx <= 0) {
      continue;
    }
    report[line.slice(0, idx).trim()] = line.slice(idx + 1).trim();
  }
  return report;
}

function startGlobalRunner({ securityOptions }) {
  const containerName = `${NAME_PREFIX}-global-runner-runtime-${crypto.randomBytes(4).toString("hex")}`;
  const runnerId = crypto.randomUUID();
  const runnerKey = crypto.randomBytes(24).toString("hex");
  const slowJob = {
    jobId: crypto.randomUUID(),
    runbookExecutionId: crypto.randomUUID(),
    origin: "Runbook",
    stepId: crypto.randomUUID(),
    stepType: "JavaScript",
    script: [
      "await sleep(8000);",
      'console.log("ran for " + args.inputs.project);',
      "return { answer: 6 * 7 };",
    ].join("\n"),
    timeoutInMs: 60000,
    inputs: { project: "every project" },
    trigger: "Manual",
  };

  const state = {
    containerName,
    slowJob,
    stand: null,
    logs: "",
    usersWhileRunning: [],
  };

  state.start = async () => {
    expect(docker(["image", "inspect", IMAGE]).status).toBe(0);

    state.stand = standInServer({
      runnerId,
      runnerKey,
      jobs: [slowJob],
      isGlobalRunner: true,
    });
    const serverPort = await freePort();
    await new Promise((resolve) => {
      state.stand.server.listen(serverPort, "127.0.0.1", resolve);
    });

    const started = docker([
      "run",
      "-d",
      "--name",
      containerName,
      "--network",
      "host",
      ...securityOptions,
      "-e",
      `ONEUPTIME_URL=http://127.0.0.1:${serverPort}`,
      "-e",
      `ONEUPTIME_RUNNER_ID=${runnerId}`,
      "-e",
      `ONEUPTIME_RUNNER_KEY=${runnerKey}`,
      "-e",
      `PORT=${await freePort()}`,
      "-e",
      "ONEUPTIME_RUNNER_POLL_INTERVAL_MS=1000",
      // Global Runner sandbox capability is reported starting on the second
      // heartbeat (after the first reply confirms isGlobalRunner=true). 5000 ms
      // is ou-runbook's minimum; lower values fall back to 60000 ms.
      "-e",
      "ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS=5000",
      IMAGE,
    ]);
    expect(started.stderr).toBe("");
    expect(started.status).toBe(0);

    const hasSandboxHeartbeat = () => {
      return state.stand.requests.some((request) => {
        return (
          request.url === "/runner-ingest/heartbeat" &&
          Boolean(request.body?.hostInfo?.javaScriptSandbox)
        );
      });
    };
    const deadline = Date.now() + WAIT_FOR_RESULTS_MS;
    while (
      Date.now() < deadline &&
      (!state.stand.results.has(slowJob.jobId) || !hasSandboxHeartbeat())
    ) {
      const running = docker([
        "inspect",
        "--format",
        "{{.State.Running}}",
        containerName,
      ]);
      if (running.stdout.trim() !== "true") {
        break;
      }
      state.usersWhileRunning.push(...processUsersIn(containerName));
      await sleep(500);
    }

    const logRun = docker(["logs", containerName]);
    state.logs = `${logRun.stdout}\n${logRun.stderr}`;
  };

  state.stop = async () => {
    docker(["rm", "-f", "-v", containerName]);
    if (state.stand) {
      await new Promise((resolve) => {
        state.stand.server.close(resolve);
      });
    }
  };

  return state;
}

// The capabilities the Helm chart leaves a global Runner (#17125): what its
// launcher gives a step a user of its own with, and ends one with.
const CHART_CAPABILITIES = ["KILL", "SETGID", "SETUID"];

describeRuntime("the Runner image, as a global Runner", () => {
  const runner = startGlobalRunner({
    securityOptions: [
      "--cap-drop",
      "ALL",
      ...CHART_CAPABILITIES.flatMap((capability) => {
        return ["--cap-add", capability];
      }),
    ],
  });

  beforeAll(async () => {
    await runner.start();
  });

  afterAll(async () => {
    await runner.stop();
  });

  test("it runs the JavaScript step and reports its result", () => {
    const result = runner.stand.results.get(runner.slowJob.jobId);

    expect({ result: result || null, logs: result ? "" : runner.logs }).toEqual(
      {
        result: expect.objectContaining({ success: true }),
        logs: "",
      },
    );
    expect(result.output).toContain("ran for every project");
    expect(result.output).toContain('"answer": 42');
  });

  test("the step ran as a sandbox user with no network while the Runner stayed node, 1000", () => {
    expect(runner.logs).toContain(OWN_USER_LOG);
    expect(runner.usersWhileRunning.some(isSandboxUser)).toBe(true);
    expect(runner.usersWhileRunning).toContain(RUNNER_UID);
    // As the Admin Dashboard reads it (Common/Types/Runner/GlobalRunnerSandbox).
    const said = runner.stand.requests
      .filter((request) => {
        return request.url === "/runner-ingest/heartbeat";
      })
      .map((request) => {
        return request.body?.hostInfo?.javaScriptSandbox;
      })
      .filter(Boolean);
    expect(said[said.length - 1]).toEqual({
      user: "own-user",
      network: "none",
    });
  });

  test("nothing of the step's user is left once it ended", () => {
    expect(processUsersIn(runner.containerName).some(isSandboxUser)).toBe(
      false,
    );
  });
});

describeRuntime(
  "the Runner image, as a global Runner whose container forbids switching users",
  () => {
    const runner = startGlobalRunner({
      securityOptions: ["--security-opt", "no-new-privileges"],
    });

    beforeAll(async () => {
      await runner.start();
    });

    afterAll(async () => {
      await runner.stop();
    });

    test("it still runs the step, in a process of its own with no network, and says why it runs as the Runner's user", () => {
      const result = runner.stand.results.get(runner.slowJob.jobId);

      expect({
        result: result || null,
        logs: result ? "" : runner.logs,
      }).toEqual({
        result: expect.objectContaining({ success: true }),
        logs: "",
      });
      expect(result.output).toContain('"answer": 42');
      expect(runner.logs).toContain(OWN_PROCESS_LOG);
      expect(runner.logs).toContain(NO_NETWORK_LOG);
      expect(runner.usersWhileRunning.some(isSandboxUser)).toBe(false);
    });
  },
);

/*
 * What a step's process can reach if its code got out of its interpreter, in
 * the built Rust Runner image as it ships: RunnerSandboxEscapeCheck.sh plays
 * the Runner (a key in its environment, a private file and directory) and
 * starts RunnerEscapedStep.sh through the image's setuid launcher and
 * no-network seccomp filter, using bash in place of Node.js (#15620).
 */
function runEscapeScenario(scenario) {
  const run = docker([
    "run",
    "--rm",
    "--entrypoint",
    "/bin/bash",
    "-e",
    "ONEUPTIME_RUNNER_KEY=the-runner-key",
    "-v",
    `${SANDBOX_HELPERS}:/helpers:ro`,
    IMAGE,
    "/helpers/RunnerSandboxEscapeCheck.sh",
    scenario,
  ]);

  expect({ status: run.status, stderr: run.stderr }).toEqual({
    status: 0,
    stderr: "",
  });

  return {
    raw: run.stdout,
    report: parseKeyValueReport(run.stdout),
  };
}

function splitPidList(value) {
  return (value || "")
    .split(",")
    .map((entry) => entry.trim())
    .filter(Boolean);
}

describeRuntime(
  "the Runner image's JavaScript sandbox, against a step that got out of its interpreter",
  () => {
    test("the step's process is a sandbox user, with no privilege, no group and none of the Runner's environment", () => {
      const { raw, report } = runEscapeScenario("escape");
      const uid = Number(report.uid);
      const gid = Number(report.gid);
      const groups = (report.groups || "")
        .split(/\s+/)
        .filter(Boolean)
        .map(Number);
      const envNames = (report.environmentNames || "")
        .split(",")
        .filter(Boolean);

      expect(isSandboxUser(uid)).toBe(true);
      expect(gid).toBe(uid);
      expect(groups).toEqual([uid]);
      expect(envNames).toEqual(["LANG", "PATH"]);
      expect(report.cwd).toBe("/");
      expect(report.noNewPrivs).toBe("1");
      expect(report.capEff).toBe("0000000000000000");
      expect(raw).not.toContain("the-runner-key");
    });

    test("it can read neither the Runner's environment nor its memory, files or directories, signal it, write a file, or start the launcher again", () => {
      const { report } = runEscapeScenario("escape");

      for (const attempt of [
        "readRunnerEnvironment",
        "readRunnerMemoryMap",
        "readRunnerFile",
        "listRunnerDirectory",
        "signalRunner",
        "runLauncher",
        "writeFile",
      ]) {
        expect({ attempt, result: report[attempt] }).toEqual({
          attempt,
          result: "refused",
        });
      }
    });

    test("it may open no socket of its own: the no-network filter refuses every one", () => {
      const { report } = runEscapeScenario("escape");

      // A seccomp filter is set (mode 2), and it refuses a socket of any kind.
      expect(report.seccomp).toBe("2");
      expect(report.openTcpSocket).toBe("refused");
      expect(report.openUdpSocket).toBe("refused");
    });

    test("a process the step left behind is gone once the step's user is reaped", () => {
      const { report } = runEscapeScenario("reap");

      expect(splitPidList(report.before).length).toBeGreaterThan(0);
      expect(Number(report.reapStatus)).toBe(0);
      expect(splitPidList(report.after)).toEqual([]);
    });

    test("a step whose launcher is killed dies with it", () => {
      const { report } = runEscapeScenario("pdeathsig");

      expect(splitPidList(report.before).length).toBeGreaterThan(0);
      expect(splitPidList(report.after)).toEqual([]);
    });
  },
);

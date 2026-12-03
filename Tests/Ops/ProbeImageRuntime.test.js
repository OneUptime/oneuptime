"use strict";

/**
 * The probe image, run as it ships, doing what a probe does.
 *
 * The image is pruned to the packages the probe reaches
 * (Scripts/Docker/PruneUnreachablePackages.js, packages/Probe/Dockerfile.tpl),
 * and it never has the build toolchain its native pieces were built with: a
 * package the walk missed, or a library only the build stage had, would be
 * gone from the image and fail only when the code that needs it runs. So
 * this runs the built image as docker-compose.base.yml runs a probe (root,
 * every capability dropped but the ones it needs, Playwright's seccomp
 * profile, the Chromium sandbox required) and checks:
 *
 *   - started with its own command, against a stand-in for the OneUptime
 *     server on this machine, the probe says it is alive with its id and key,
 *     asks for work, stays up and answers /status/live, and nothing in its
 *     log says a module could not be found;
 *   - the running probe loaded only JavaScript: no TypeScript module, and
 *     neither ts-node nor TypeScript's compiler (asked over its inspector:
 *     Utils/LoadedModules.js);
 *   - the probe's own monitor code, run with node in the image: a synthetic
 *     check in Chromium and one in Firefox (a worker forked under a uid of
 *     its own, held to its memory with the process-memory helper), a
 *     custom-code check (isolated-vm, a native addon), the SQL Server
 *     trusted-connection driver (msnodesqlv8, which loads Microsoft's ODBC
 *     driver through unixODBC), the tools its monitors run (ping,
 *     traceroute, dig and tcpdump), and a packet capture as the dashboard
 *     starts one, with the container's NET_RAW and nothing more;
 *   - and none of the development packages the prune takes away resolves.
 *
 * Needs Docker and the image. The Build workflow builds the probe image on
 * every pull request and runs this suite against it with
 * RUN_PROBE_IMAGE_RUNTIME_TESTS=1 and PROBE_IMAGE set to the tag it built;
 * without them the suite is skipped. Locally:
 *
 *   RUN_PROBE_IMAGE_RUNTIME_TESTS=1 PROBE_IMAGE=<tag> npx jest ProbeImageRuntime
 *
 * The containers have names of their own and are removed afterwards; the one
 * started with the probe's command runs on the host's network (so it reaches
 * the stand-in on 127.0.0.1) with free ports of its own.
 * OPS_RUNTIME_NAME_PREFIX (default oneuptime) starts their names, for a
 * machine where others run Docker too.
 */

const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const net = require("net");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");

const LoadedModules = require("./Utils/LoadedModules");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RUN = process.env.RUN_PROBE_IMAGE_RUNTIME_TESTS === "1";
const NAME_PREFIX = process.env.OPS_RUNTIME_NAME_PREFIX || "oneuptime";
// The tag the Build workflow builds the image under, and runs this suite with.
const CI_IMAGE = "oneuptime-probe:ci";
const IMAGE = process.env.PROBE_IMAGE || CI_IMAGE;
const describeRuntime = RUN ? describe : describe.skip;

const WAIT_FOR_PROBE_MS = 3 * 60 * 1000;
const MONITORS_TIMEOUT_MS = 6 * 60 * 1000;

jest.setTimeout(MONITORS_TIMEOUT_MS + 60 * 1000);

const SECCOMP_PROFILE = path.join(
  REPO_ROOT,
  "packages",
  "Probe",
  "seccomp_profile.json",
);
// The capabilities docker-compose.base.yml leaves a probe (checked below).
const CAPABILITIES = [
  "CHOWN",
  "DAC_OVERRIDE",
  "KILL",
  "NET_RAW",
  "SETGID",
  "SETUID",
];

// How docker-compose.base.yml runs a probe, as `docker run` flags.
function composeRuntimeFlags() {
  return [
    "--cap-drop",
    "ALL",
    ...CAPABILITIES.flatMap((capability) => {
      return ["--cap-add", capability];
    }),
    "--security-opt",
    "no-new-privileges:true",
    "--security-opt",
    `seccomp=${SECCOMP_PROFILE}`,
    "--shm-size",
    "512m",
    "-e",
    "PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED=true",
  ];
}

describe("the Build workflow runs these checks, on the probe as Docker Compose runs it", () => {
  test("its probe job builds the image under the tag this suite reads, then runs the suite with RUN_PROBE_IMAGE_RUNTIME_TESTS=1", () => {
    const job = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "build.yml"),
        "utf8",
      ),
    ).jobs["docker-build-probe"];
    const commands = job.steps.map((step) => {
      return [step.run, step.with && step.with.command]
        .filter(Boolean)
        .join("\n");
    });
    const build = commands.findIndex((command) => {
      return (
        command.includes("docker build") &&
        command.includes(`-t ${CI_IMAGE} `) &&
        command.includes("./packages/Probe/Dockerfile")
      );
    });
    const runtime = commands.findIndex((command) => {
      return (
        command.includes("RUN_PROBE_IMAGE_RUNTIME_TESTS=1") &&
        command.includes(`PROBE_IMAGE=${CI_IMAGE} `) &&
        command.includes("ProbeImageRuntime")
      );
    });

    expect(build).toBeGreaterThanOrEqual(0);
    expect(runtime).toBeGreaterThan(build);
  });

  test("these flags are docker-compose.base.yml's for its probes", () => {
    const services = yaml.load(
      fs.readFileSync(path.join(REPO_ROOT, "docker-compose.base.yml"), "utf8"),
    ).services;

    for (const name of ["probe-1", "probe-2"]) {
      const probe = services[name];
      expect({ name, capDrop: probe.cap_drop }).toEqual({
        name,
        capDrop: ["ALL"],
      });
      expect({ name, capAdd: [...probe.cap_add].sort() }).toEqual({
        name,
        capAdd: CAPABILITIES,
      });
      expect({ name, securityOpt: probe.security_opt }).toEqual({
        name,
        securityOpt: [
          "no-new-privileges:true",
          "seccomp=./packages/Probe/seccomp_profile.json",
        ],
      });
      expect(
        probe.environment.PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED,
      ).toBe("true");
    }
    expect(fs.existsSync(SECCOMP_PROFILE)).toBe(true);
  });
});

function docker(args, options = {}) {
  return spawnSync("docker", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    ...options,
  });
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

const MISSING_MODULE =
  /Cannot find module|MODULE_NOT_FOUND|ERR_MODULE_NOT_FOUND/;

/*
 * The part of the OneUptime server a probe talks to, as far as this needs:
 * every request under /probe-ingest is recorded and answered with an empty
 * JSON object, which says the probe is alive and gives it no work.
 */
function standInServer() {
  const requests = [];

  const server = http.createServer(async (request, response) => {
    const body = request.method === "POST" ? await readBody(request) : {};
    requests.push({ method: request.method, url: request.url, body });

    response.writeHead(request.url.startsWith("/probe-ingest/") ? 200 : 404, {
      "Content-Type": "application/json",
    });
    response.end("{}");
  });

  return { server, requests };
}

describeRuntime("the probe image, started with its own command", () => {
  const containerName = `${NAME_PREFIX}-probe-runtime-${crypto.randomBytes(4).toString("hex")}`;
  const probeId = crypto.randomUUID();
  const probeKey = crypto.randomBytes(24).toString("hex");

  let stand;
  let probePort;
  let inspectorPort;
  let logs = "";
  let running = "";

  function alive() {
    return stand.requests.find((request) => {
      return request.url === "/probe-ingest/alive";
    });
  }

  function askedForWorkAfterAlive() {
    const aliveAt = stand.requests.indexOf(alive());
    return stand.requests.slice(aliveAt + 1).filter((request) => {
      return request.url.startsWith("/probe-ingest/");
    });
  }

  beforeAll(async () => {
    expect(docker(["image", "inspect", IMAGE]).status).toBe(0);

    stand = standInServer();
    const serverPort = await freePort();
    await new Promise((resolve) => {
      stand.server.listen(serverPort, "127.0.0.1", resolve);
    });
    probePort = await freePort();
    // Where SIGUSR1 opens its inspector, which the host's network shares.
    inspectorPort = await freePort();

    const started = docker([
      "run",
      "-d",
      "--name",
      containerName,
      "--network",
      "host",
      ...composeRuntimeFlags(),
      "-e",
      // The image's own NODE_OPTIONS, and the inspector's port.
      `NODE_OPTIONS=--use-openssl-ca --inspect-port=${inspectorPort}`,
      "-e",
      `ONEUPTIME_URL=http://127.0.0.1:${serverPort}`,
      "-e",
      `PROBE_ID=${probeId}`,
      "-e",
      `PROBE_KEY=${probeKey}`,
      "-e",
      `PORT=${probePort}`,
      IMAGE,
    ]);
    expect(started.stderr).toBe("");
    expect(started.status).toBe(0);

    const deadline = Date.now() + WAIT_FOR_PROBE_MS;
    while (Date.now() < deadline) {
      const state = docker([
        "inspect",
        "--format",
        "{{.State.Running}}",
        containerName,
      ]);
      if (state.stdout.trim() !== "true") {
        break;
      }
      if (alive() && askedForWorkAfterAlive().length > 0) {
        break;
      }
      await sleep(1000);
    }
    // A little longer, so a module one of its jobs loads late gets loaded.
    await sleep(10000);

    running = docker([
      "inspect",
      "--format",
      "{{.State.Running}}",
      containerName,
    ]).stdout.trim();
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

  test("it says it is alive with its id and key, and asks for work", () => {
    const request = alive();

    expect({ alive: Boolean(request), logs: request ? "" : logs }).toEqual({
      alive: true,
      logs: "",
    });
    expect(request.method).toBe("POST");
    expect(request.body.probeId).toBe(probeId);
    expect(request.body.probeKey).toBe(probeKey);
    expect(askedForWorkAfterAlive().length).toBeGreaterThan(0);
  });

  test("it stays up, and its own server answers /status/live", async () => {
    expect({ running, logs: running === "true" ? "" : logs }).toEqual({
      running: "true",
      logs: "",
    });
    const live = await fetch(`http://127.0.0.1:${probePort}/status/live`);
    expect(live.status).toBe(200);
  });

  test("nothing in its log says a module could not be found", () => {
    const missing = logs.split("\n").filter((line) => {
      return MISSING_MODULE.test(line);
    });
    expect(missing).toEqual([]);
    // The log is the probe's, so the check is not vacuous.
    expect(logs.length).toBeGreaterThan(0);
  });

  test("the running probe loaded only JavaScript: no TypeScript, ts-node or TypeScript's compiler", () => {
    const run = docker([
      "exec",
      "-e",
      `LOADED_MODULES_PORT=${inspectorPort}`,
      containerName,
      "node",
      "-e",
      LoadedModules.CHECK_SCRIPT,
    ]);
    const { report, problem } = LoadedModules.parseReport(
      `${run.stdout}${run.stderr}`,
    );

    expect({ problem }).toEqual({ problem: null });
    // Every module of its import graph, so the check is not vacuous.
    expect(report.modules).toBeGreaterThan(500);
    expect(report.typeScript).toEqual([]);
    expect(report.tooling).toEqual([]);
  });
});

/*
 * Run with node in the image, from the probe's folder, as its start command
 * runs it (the stack-trace support first, no Node.js snapshot, which
 * isolated-vm needs). It prints one line: RESULT <json>.
 */
const MONITORS_SCRIPT = String.raw`
"use strict";
const { execFile, execFileSync } = require("child_process");
const SyntheticMonitor = require("./Utils/Monitors/MonitorTypes/SyntheticMonitor").default;
const CustomCodeMonitor = require("./Utils/Monitors/MonitorTypes/CustomCodeMonitor").default;
const { loadMicrosoftSqlServerDriver } = require("./Utils/Monitors/MonitorTypes/SqlMonitor");
const { runPacketCapture } = require("./Utils/PacketCapture/PacketCaptureRunner");

const errorOf = (error) => {
  return error ? String(error.message || error).slice(0, 2000) : null;
};

const run = async () => {
  const report = {};

  const synthetic = await SyntheticMonitor.execute({
    script: [
      'await page.setContent("<h1>OneUptime</h1><p>The probe image runs a synthetic check.</p>");',
      'screenshots["page"] = await page.screenshot();',
      'return { data: await page.textContent("h1") };',
    ].join("\n"),
    browserTypes: ["Chromium", "Firefox"],
    screenSizeTypes: ["Desktop"],
    retryCountOnError: 0,
  });
  report.synthetic = (synthetic || []).map((response) => {
    return {
      browserType: response.browserType,
      result: response.result === undefined ? null : response.result,
      error: errorOf(response.scriptError),
      screenshots: Object.keys(response.screenshots || {}),
    };
  });

  const customCode = await CustomCodeMonitor.execute({
    script: 'console.log("ran in the sandbox"); return { data: 40 + 2 };',
  });
  report.customCode = {
    result: customCode && customCode.result !== undefined ? customCode.result : null,
    error: errorOf(customCode && customCode.scriptError),
  };

  try {
    const driver = loadMicrosoftSqlServerDriver(true);
    report.sqlServerDriver =
      typeof driver.ConnectionPool === "function" ? "loaded" : "no ConnectionPool";
  } catch (error) {
    report.sqlServerDriver = errorOf(error);
  }

  report.tools = {};
  for (const [name, args] of [
    ["ping", ["-c", "1", "-W", "5", "127.0.0.1"]],
    ["traceroute", ["-n", "-m", "1", "127.0.0.1"]],
    ["dig", ["-v"]],
    ["tcpdump", ["--version"]],
  ]) {
    try {
      execFileSync(name, args, { stdio: "pipe", timeout: 30000 });
      report.tools[name] = "ran";
    } catch (error) {
      report.tools[name] = errorOf(error);
    }
  }

  // A packet capture as the dashboard starts one: tcpdump on lo, held to
  // two ICMP packets, while ping sends to 127.0.0.1 until it has them
  // (tcpdump listens a moment after it is spawned).
  let captureOver = false;
  const capturing = runPacketCapture({
    job: {
      id: "image-runtime-check",
      interfaceName: "lo",
      bpfFilter: "icmp",
      maxDurationInSeconds: 30,
      maxPackets: 2,
      maxFileSizeInBytes: 1024 * 1024,
    },
    limits: { maxDurationInSeconds: 30, maxPackets: 2, maxFileSizeInMB: 1 },
  }).finally(() => {
    captureOver = true;
  });
  for (let attempt = 0; attempt < 50 && !captureOver; attempt++) {
    await new Promise((resolve) => {
      setTimeout(resolve, 500);
    });
    await new Promise((resolve) => {
      execFile("ping", ["-c", "1", "-W", "1", "127.0.0.1"], () => {
        resolve();
      });
    });
  }
  const capture = await capturing;
  report.packetCapture = {
    isFailure: capture.isFailure,
    failureMessage: capture.failureMessage || null,
    packetCount: capture.packetCount,
    endReason: capture.endReason || null,
    pcapBytes: capture.pcap ? capture.pcap.length : 0,
  };

  report.developmentPackages = {};
  for (const name of ["ts-node", "typescript", "jest", "ts-jest", "nodemon"]) {
    for (const from of ["/usr/src/app", "/usr/src/Common"]) {
      let found = null;
      try {
        found = require.resolve(name, { paths: [from] });
      } catch {
        // Not installed: what the prune is for.
      }
      report.developmentPackages[name + " from " + from] = found;
    }
  }

  return report;
};

run().then(
  (report) => {
    process.stdout.write("RESULT " + JSON.stringify(report) + "\n", () => {
      process.exit(0);
    });
  },
  (error) => {
    process.stdout.write("FAILED " + ((error && error.stack) || error) + "\n", () => {
      process.exit(1);
    });
  },
);
`;

describeRuntime("the probe image, running the probe's monitors", () => {
  const containerName = `${NAME_PREFIX}-probe-monitors-${crypto.randomBytes(4).toString("hex")}`;
  let run;
  let report = null;

  beforeAll(() => {
    expect(docker(["image", "inspect", IMAGE]).status).toBe(0);

    run = docker(
      [
        "run",
        "--rm",
        "--name",
        containerName,
        ...composeRuntimeFlags(),
        // Config.ts needs a server and a key to load; nothing is sent there.
        "-e",
        "ONEUPTIME_URL=http://127.0.0.1:9",
        "-e",
        `PROBE_ID=${crypto.randomUUID()}`,
        "-e",
        `PROBE_KEY=${crypto.randomBytes(24).toString("hex")}`,
        IMAGE,
        "node",
        "--no-node-snapshot",
        "--require",
        "Common/Server/Utils/TsNode/PrecompiledSourceMaps.js",
        "-e",
        MONITORS_SCRIPT,
      ],
      { timeout: MONITORS_TIMEOUT_MS },
    );
    const line = `${run.stdout}`.split("\n").find((candidate) => {
      return candidate.startsWith("RESULT ");
    });
    report = line ? JSON.parse(line.slice("RESULT ".length)) : null;
  });

  afterAll(() => {
    docker(["rm", "-f", "-v", containerName]);
  });

  test("the script ran to its report", () => {
    expect({
      reported: report !== null,
      output: report ? "" : `${run.stdout}\n${run.stderr}`.slice(-8000),
    }).toEqual({ reported: true, output: "" });
  });

  test("a synthetic check passes in Chromium and in Firefox", () => {
    expect(report.synthetic).toEqual([
      {
        browserType: "Chromium",
        result: "OneUptime",
        error: null,
        screenshots: ["page"],
      },
      {
        browserType: "Firefox",
        result: "OneUptime",
        error: null,
        screenshots: ["page"],
      },
    ]);
  });

  test("a custom-code check runs in its isolated-vm sandbox", () => {
    expect(report.customCode).toEqual({ result: 42, error: null });
  });

  test("the SQL Server trusted-connection driver loads", () => {
    expect(report.sqlServerDriver).toBe("loaded");
  });

  test("the tools the probe's monitors run are there and run", () => {
    expect(report.tools).toEqual({
      ping: "ran",
      traceroute: "ran",
      dig: "ran",
      tcpdump: "ran",
    });
  });

  test("a packet capture, as the dashboard starts one, captures with the container's NET_RAW", () => {
    expect(report.packetCapture).toEqual({
      isFailure: false,
      failureMessage: null,
      packetCount: 2,
      endReason: "PacketLimitReached",
      pcapBytes: expect.any(Number),
    });
    // The pcap file's 24-byte header, and the two packets after it.
    expect(report.packetCapture.pcapBytes).toBeGreaterThan(24);
  });

  test("none of the development packages the prune takes away is installed", () => {
    const installed = Object.entries(report.developmentPackages).filter(
      ([, found]) => {
        return found !== null;
      },
    );
    expect(installed).toEqual([]);
    expect(Object.keys(report.developmentPackages)).toHaveLength(10);
  });
});

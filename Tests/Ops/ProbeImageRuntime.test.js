"use strict";

/**
 * The probe image, run as it ships, doing what a probe does.
 *
 * The probe image (rust/Dockerfile.probe) ships the Rust probe binary and
 * browser/synthetic runtime without build toolchains. This runs the built
 * image as docker-compose.base.yml runs a probe (every capability dropped but
 * the ones it needs, Playwright's seccomp profile, the Chromium sandbox
 * required), and as the Helm chart does, and checks:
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
 *   - and none of the development packages the prune takes away resolves;
 *   - where Linux keeps pings and the ports below 1024 for root, the probe
 *     pings all the same and takes SNMP traps on UDP 162, and in a container
 *     without the capabilities for it says what it cannot do and why;
 *   - what the probe starts to ping, trace a route and capture packets works
 *     there too, and nothing in the image takes the rights of another user.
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
const dgram = require("dgram");
const fs = require("fs");
const http = require("http");
const net = require("net");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");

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
  "BrowserRunner",
  "seccomp_profile.json",
);
// The capabilities docker-compose.base.yml leaves a probe (checked below).
// The Rust probe runs as nonroot 65532:65532 and requires NET_RAW for
// ping/traceroute/packet-capture monitors, and NET_BIND_SERVICE for receivers
// on ports below 1024 (browsers run in browser-runner).
const CAPABILITIES = ["NET_BIND_SERVICE", "NET_RAW"];

// How docker-compose.base.yml runs a probe, as `docker run` flags.
function composeRuntimeFlags() {
  return [
    "--cap-drop",
    "ALL",
    ...CAPABILITIES.flatMap((capability) => {
      return ["--cap-add", capability];
    }),
    "--security-opt",
    `seccomp=${SECCOMP_PROFILE}`,
    "--shm-size",
    "512m",
    "-e",
    "PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED=true",
  ];
}

// The sysctls of the chart's probe pod, which open pings and the ports below
// 1024 to a user other than root.
function chartSysctls() {
  const template = fs.readFileSync(
    path.join(
      REPO_ROOT,
      "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_security-context.tpl",
    ),
    "utf8",
  );
  const [, list = ""] =
    /define "oneuptime\.securityContext\.probeSysctls" -}}([\s\S]*?){{- end -}}/.exec(
      template,
    ) || [];
  return [...list.matchAll(/- name: (\S+)\n\s+value: "([^"]+)"/g)].map(
    ([, name, value]) => {
      return `${name}=${value}`;
    },
  );
}

// How the Helm chart runs one, with what a person's values add to its
// capabilities, but for the seccomp profile, which is the container runtime's
// own.
function chartRuntimeFlags(...added) {
  const { allowPrivilegeEscalation, capabilities } = yaml.load(
    fs.readFileSync(
      path.join(REPO_ROOT, "HelmChart/Public/oneuptime/values.yaml"),
      "utf8",
    ),
  ).probeContainerSecurityContext;
  return [
    ...capabilities.drop.flatMap((capability) => {
      return ["--cap-drop", capability];
    }),
    ...[...capabilities.add, ...added].flatMap((capability) => {
      return ["--cap-add", capability];
    }),
    ...(allowPrivilegeEscalation === false
      ? ["--security-opt", "no-new-privileges:true"]
      : []),
    ...chartSysctls().flatMap((sysctl) => {
      return ["--sysctl", sysctl];
    }),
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
        command.includes("./rust/Dockerfile.probe")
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
        securityOpt: ["seccomp=./packages/BrowserRunner/seccomp_profile.json"],
      });
      expect(
        probe.environment.PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED,
      ).toBe("true");
    }
    expect(fs.existsSync(SECCOMP_PROFILE)).toBe(true);
  });

  test("the Helm chart's flags have its probe pod's sysctls, and no raw sockets (#16332)", () => {
    expect(chartSysctls()).toEqual([
      "net.ipv4.ping_group_range=0 2147483647",
      "net.ipv4.ip_unprivileged_port_start=0",
    ]);
    expect(chartRuntimeFlags()).not.toContain("NET_RAW");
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

    const started = docker([
      "run",
      "-d",
      "--name",
      containerName,
      "--network",
      "host",
      ...composeRuntimeFlags(),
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

  test("the bundled Rust healthcheck passes and the container runs as nonroot 65532", () => {
    const check = docker([
      "exec",
      containerName,
      "/usr/local/bin/oneuptime-healthcheck",
    ]);
    expect({
      status: check.status,
      output: `${check.stdout}${check.stderr}`,
    }).toEqual({ status: 0, output: expect.any(String) });

    const uid = docker(["exec", containerName, "id", "-u"]);
    expect(uid.stdout.trim()).toBe("65532");
  });
});

/*
 * Docker lets everyone ping from a container with a network of its own, and
 * open its ports below 1024. On the host's network, which Docker Compose and
 * the dashboard's command for a new probe use, the host's rules count, and so
 * does the container runtime's in Kubernetes: these are Linux's own, by which
 * both are root's, and the probe is not root.
 */
const KEPT_FOR_ROOT = [
  "--sysctl",
  "net.ipv4.ping_group_range=1 0",
  "--sysctl",
  "net.ipv4.ip_unprivileged_port_start=1024",
];

describeRuntime("the probe image, where pings and low ports are root's", () => {
  const [{ datagram, value }] = JSON.parse(
    fs.readFileSync(
      path.join(
        REPO_ROOT,
        "rust/crates/ou-probe/tests/fixtures/net_snmp_traps.json",
      ),
      "utf8",
    ),
  );
  let stand;
  let containerName;

  beforeEach(() => {
    stand = standInServer();
    containerName = `${NAME_PREFIX}-probe-ports-${crypto.randomBytes(4).toString("hex")}`;
  });

  afterEach(async () => {
    docker(["rm", "-f", "-v", containerName]);
    await new Promise((resolve) => {
      stand.server.close(resolve);
    });
  });

  // Runs the image, and says at which port of this machine its UDP 162 is.
  async function startProbe(flags) {
    await new Promise((resolve) => {
      stand.server.listen(0, "0.0.0.0", resolve);
    });
    const trapPort = await freePort();
    const started = docker([
      "run",
      "-d",
      "--name",
      containerName,
      ...KEPT_FOR_ROOT,
      ...flags,
      "-p",
      `127.0.0.1:${trapPort}:162/udp`,
      "--add-host",
      "host.docker.internal:host-gateway",
      "-e",
      `ONEUPTIME_URL=http://host.docker.internal:${stand.server.address().port}`,
      "-e",
      `PROBE_ID=${crypto.randomUUID()}`,
      "-e",
      `PROBE_KEY=${crypto.randomBytes(24).toString("hex")}`,
      IMAGE,
    ]);
    expect(started.stderr).toBe("");
    expect(started.status).toBe(0);
    return trapPort;
  }

  // The bodies the probe sent to a route, once one of them is as `is` says.
  async function sent(route, is, meanwhile) {
    const deadline = Date.now() + WAIT_FOR_PROBE_MS;
    while (Date.now() < deadline) {
      const body = stand.requests
        .filter((request) => {
          return request.url === `/probe-ingest${route}`;
        })
        .map((request) => {
          return request.body;
        })
        .find(is);
      if (body) {
        return body;
      }
      await meanwhile?.();
      await sleep(1000);
    }
    const { stdout, stderr } = docker(["logs", containerName]);
    throw new Error(`the probe sent no such ${route}: ${stdout}\n${stderr}`);
  }

  // What a heartbeat says of the probe's pings.
  async function saidOfPings() {
    const { diagnostics } = await sent("/alive", (body) => {
      return Boolean(body.diagnostics);
    });
    const { icmpCapable, icmpError } = diagnostics;
    return { icmpCapable, icmpError };
  }

  test.each([
    ["docker run without flags", []],
    ["Docker Compose", composeRuntimeFlags()],
    ["the Helm chart", chartRuntimeFlags()],
  ])(
    "as %s runs it, it pings and takes SNMP traps on UDP 162",
    async (_name, flags) => {
      const trapPort = await startProbe(flags);
      const socket = dgram.createSocket("udp4");

      try {
        const { snmpTraps } = await sent(
          "/probe/snmp-trap/batch",
          (body) => {
            return body.snmpTraps?.length > 0;
          },
          () => {
            socket.send(Buffer.from(datagram, "hex"), trapPort, "127.0.0.1");
          },
        );
        expect(snmpTraps[0].varbinds.at(-1).value).toBe(value);
      } finally {
        socket.close();
      }

      const { snmpTrapReceiver } = await sent(
        "/probe/snmp-trap/receiver",
        () => {
          return true;
        },
      );
      expect(snmpTrapReceiver.port).toBe(162);
      expect(snmpTrapReceiver.listenError).toBeUndefined();
      expect(await saidOfPings()).toEqual({
        icmpCapable: true,
        icmpError: null,
      });
    },
  );

  test("without any capability it does its other work, and says why it does not ping and which ports are closed", async () => {
    await startProbe([
      "--cap-drop",
      "ALL",
      "-e",
      "PROBE_SYSLOG_RECEIVER_PORT=514",
    ]);

    const { snmpTrapReceiver } = await sent(
      "/probe/snmp-trap/receiver",
      (body) => {
        return Boolean(body.snmpTrapReceiver);
      },
    );
    expect(snmpTrapReceiver.listenError).toBe("EACCES");
    expect(snmpTrapReceiver.closedPorts).toEqual(
      ["udp", "tcp"].map((protocol) => {
        return {
          receiver: "syslog",
          protocol,
          port: 514,
          listenError: "EACCES",
        };
      }),
    );
    await sent("/monitor/list", () => {
      return true;
    });
    expect(await saidOfPings()).toEqual({
      icmpCapable: false,
      icmpError: expect.stringContaining("CAP_NET_RAW"),
    });
    const { stdout, stderr } = docker(["logs", containerName]);
    expect(`${stdout}${stderr}`).toContain(
      "SNMP trap receiver could not bind UDP port 162 (EACCES).",
    );
  });
});

/*
 * A shell in the place of the probe, started as the image starts the probe,
 * starts what the probe starts. Started by Docker itself, or by `docker exec`,
 * a tool has rights that it does not get from the probe.
 */
describeRuntime("the probe image, what the probe starts", () => {
  const TOOLS = {
    ping: "ping -n -c 1 -W 5 127.0.0.1",
    // As a network scan and the polls of network devices start it.
    fping:
      "echo 127.0.0.1 | fping -a -q -r 1 -B 1 -t 1000 -i 1 -f - && fping -4 -C 2 -p 1000 -t 1000 -i 1 127.0.0.1",
    traceroute: "traceroute -I -n -m 1 127.0.0.1",
    // With something to capture.
    tcpdump:
      "ping -n -c 5 127.0.0.1 >/dev/null & timeout 10 tcpdump -n -i lo -c 1 icmp",
  };
  const ALL = Object.keys(TOOLS);
  // Only a packet capture needs them (#16332).
  const WITHOUT_RAW_SOCKETS = ["ping", "fping", "traceroute"];

  // The exit codes of the tools, run one after another.
  function exitCodes(flags, tools) {
    const inspected = docker([
      "image",
      "inspect",
      "--format",
      "{{json .Config.Entrypoint}}",
      IMAGE,
    ]);
    expect(inspected.stderr).toBe("");
    const [first, ...others] = [
      ...JSON.parse(inspected.stdout).slice(0, -1),
      "/bin/sh",
    ];
    const run = docker(
      [
        "run",
        "--rm",
        ...KEPT_FOR_ROOT,
        ...flags,
        "--entrypoint",
        first,
        IMAGE,
        ...others,
        "-c",
        tools
          .map((tool) => {
            return `(${TOOLS[tool]}) >&2; echo "${tool} $?"`;
          })
          .join("\n"),
      ],
      { timeout: 60000 },
    );
    const codes = run.stdout.trim().split("\n");
    const failed = codes.some((code) => {
      return !code.endsWith(" 0");
    });
    return { codes, said: failed ? run.stderr : "" };
  }

  test.each([
    ["docker run without flags", [], ALL],
    ["Docker Compose", composeRuntimeFlags(), ALL],
    ["the Helm chart", chartRuntimeFlags(), WITHOUT_RAW_SOCKETS],
    [
      "the Helm chart, where the values add NET_RAW,",
      chartRuntimeFlags("NET_RAW"),
      ALL,
    ],
    // Docker 26 and later: older ones give a probe with these flags no rights.
    [
      "a Docker Compose file of an earlier release",
      [
        "--cap-drop",
        "ALL",
        "--cap-add",
        "NET_RAW",
        "--security-opt",
        "no-new-privileges:true",
      ],
      ALL,
    ],
    // platform.preset: no capability, and both settings open in the pod.
    [
      "the Helm chart with a preset",
      [
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges:true",
        "--sysctl",
        "net.ipv4.ping_group_range=0 2147483647",
      ],
      WITHOUT_RAW_SOCKETS,
    ],
  ])("as %s runs it, they work", (_name, flags, tools) => {
    expect(exitCodes(flags, tools)).toEqual({
      codes: tools.map((tool) => {
        return `${tool} 0`;
      }),
      said: "",
    });
  });

  test("nothing in the image takes the rights of another user or group", () => {
    const found = docker([
      "run",
      "--rm",
      "--user",
      "0",
      "--entrypoint",
      "find",
      IMAGE,
      ..."/ -xdev -type f -perm /6000".split(" "),
    ]);
    expect({ status: found.status, files: found.stdout }).toEqual({
      status: 0,
      files: "",
    });
  });
});

describeRuntime("the probe image, running its native monitor tools", () => {
  test.each([
    ["ping", ["/usr/bin/ping", "-c", "1", "-W", "5", "127.0.0.1"]],
    ["traceroute", ["/usr/bin/traceroute", "-n", "-m", "1", "127.0.0.1"]],
    ["dig", ["/usr/bin/dig", "-v"]],
    // Packet captures started from the dashboard run it (the probe's packet_capture module).
    ["tcpdump", ["/usr/bin/tcpdump", "--version"]],
    ["oneuptime", ["/usr/local/bin/oneuptime", "--help"]],
  ])(
    "%s is installed and runs under the probe's capabilities",
    (_name, cmd) => {
      const [entrypoint, ...args] = cmd;
      const run = docker(
        [
          "run",
          "--rm",
          ...composeRuntimeFlags(),
          "--entrypoint",
          entrypoint,
          IMAGE,
          ...args,
        ],
        { timeout: 30000 },
      );
      expect({
        status: run.status,
        output: run.status === 0 ? "" : `${run.stdout}\n${run.stderr}`,
      }).toEqual({ status: 0, output: "" });
    },
  );

  test("the Rust probe image carries no Node.js or Chromium runtime", () => {
    const check = docker([
      "run",
      "--rm",
      "--entrypoint",
      "/bin/sh",
      IMAGE,
      "-c",
      "command -v node || command -v chromium || true",
    ]);
    expect(check.status).toBe(0);
    expect(check.stdout.trim()).toBe("");
  });
});

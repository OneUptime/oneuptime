"use strict";

/**
 * The probe image, run as it ships, doing what a probe does.
 *
 * rust/Dockerfile.probe puts the probe onto distroless with the programs that
 * it starts, each with its libraries, and nothing else: no shell and no package
 * manager (#22068). This runs the built image as docker-compose.base.yml runs a
 * probe (every capability dropped but the ones it needs) and as the Helm chart
 * does, against a stand-in for the OneUptime server on this machine, and checks:
 *
 *   - started with its own command, the probe says it is alive with its id and
 *     key, asks for work, stays up and answers /status/live;
 *   - where Linux keeps pings and the ports below 1024 for root, the probe
 *     pings all the same and takes SNMP traps on UDP 162, and in a container
 *     without the capabilities for it says what it cannot do and why;
 *   - what the probe starts to ping, scan a network, trace a route and capture
 *     packets works there too, started as the probe starts it;
 *   - given a check, a scan and a capture of every kind that starts a program,
 *     the probe does them;
 *   - it asks Kerberos for a SQL Server's sign-in, whose library it loads
 *     itself, and says of a ticket that has run out and of a missing one which
 *     of the two it is;
 *   - it trusts a certificate authority put into the image's folder of them;
 *   - the image has those programs and no others, says which packages they come
 *     from, and none of them takes the rights of another user.
 *
 * Needs Docker and the image. The Build workflow builds the probe image on
 * every pull request and runs this suite against it with
 * RUN_PROBE_IMAGE_RUNTIME_TESTS=1 and PROBE_IMAGE set to the tag it built;
 * without them the suite is skipped. Locally:
 *
 *   RUN_PROBE_IMAGE_RUNTIME_TESTS=1 PROBE_IMAGE=<tag> npx jest ProbeImageRuntime
 *
 * The containers have names of their own and are removed afterwards; the one
 * started with the probe's command runs on the host's network, as with Docker
 * Compose, with a free port of its own.
 * OPS_RUNTIME_NAME_PREFIX (default oneuptime) starts their names, for a
 * machine where others run Docker too.
 */

const crypto = require("crypto");
const dgram = require("dgram");
const fs = require("fs");
const http = require("http");
const https = require("https");
const net = require("net");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const yaml = require("js-yaml");
const { spawn, spawnSync } = require("child_process");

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

// The same, beside others.
function dockerBeside(args, { input = "", ...options } = {}) {
  return new Promise((resolve) => {
    const run = spawn("docker", args, options);
    let stdout = "";
    let stderr = "";
    run.stdout.setEncoding("utf8").on("data", (text) => {
      stdout += text;
    });
    run.stderr.setEncoding("utf8").on("data", (text) => {
      stderr += text;
    });
    run.on("close", (status, signal) => {
      resolve({ status: status ?? signal, stdout, stderr });
    });
    run.stdin.end(input);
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
      const sent = Buffer.concat(chunks);
      const text = (
        request.headers["content-encoding"] === "gzip"
          ? zlib.gunzipSync(sent)
          : sent
      ).toString("utf8");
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
 * The part of the OneUptime server a probe talks to, as far as this needs:
 * every request under /probe-ingest is recorded and answered with an empty
 * JSON object, which says the probe is alive and gives it no work. `work` has
 * what a route gives out instead, once. With `certificate`, it speaks HTTPS.
 */
function standInServer({ work = {}, certificate } = {}) {
  const requests = [];
  const left = new Map(Object.entries(work));

  const answer = async (request, response) => {
    const body = request.method === "POST" ? await readBody(request) : {};
    requests.push({ method: request.method, url: request.url, body });

    const route = request.url.replace("/probe-ingest", "");
    const given = left.get(route) || {};
    left.delete(route);
    response.writeHead(request.url.startsWith("/probe-ingest/") ? 200 : 404, {
      "Content-Type": "application/json",
    });
    response.end(JSON.stringify(given));
  };
  const server = certificate
    ? https.createServer(certificate, answer)
    : http.createServer(answer);

  return { server, requests, scheme: certificate ? "https" : "http" };
}

// Runs the image as `name` against the stand-in: the id and the key it got.
async function startProbe(name, stand, flags) {
  if (!stand.server.listening) {
    await new Promise((resolve) => {
      stand.server.listen(0, "0.0.0.0", resolve);
    });
  }
  const probeId = crypto.randomUUID();
  const probeKey = crypto.randomBytes(24).toString("hex");
  const { port } = stand.server.address();
  const started = docker([
    "run",
    "-d",
    "--name",
    name,
    ...flags,
    "--add-host",
    "host.docker.internal:host-gateway",
    "-e",
    `ONEUPTIME_URL=${stand.scheme}://host.docker.internal:${port}`,
    "-e",
    `PROBE_ID=${probeId}`,
    "-e",
    `PROBE_KEY=${probeKey}`,
    IMAGE,
  ]);
  expect(started.stderr).toBe("");
  expect(started.status).toBe(0);
  return { probeId, probeKey };
}

function logsOf(name) {
  const { stdout, stderr } = docker(["logs", name]);
  return `${stdout}\n${stderr}`;
}

function isRunning(name) {
  const state = docker(["inspect", "--format", "{{.State.Running}}", name]);
  return state.stdout.trim() === "true";
}

// What the probe `name` sent to a route, once it is as `is` says.
async function sent(name, stand, route, is, meanwhile) {
  const deadline = Date.now() + WAIT_FOR_PROBE_MS;
  while (Date.now() < deadline && isRunning(name)) {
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
  throw new Error(`the probe sent no such ${route}: ${logsOf(name)}`);
}

function containerName(topic) {
  return `${NAME_PREFIX}-probe-${topic}-${crypto.randomBytes(4).toString("hex")}`;
}

// A monitor of one step, as the server hands it to a probe.
function monitorOf(id, monitorType, step) {
  return {
    _id: id,
    projectId: "project",
    monitorType,
    monitorSteps: {
      monitorStepsInstanceArray: [{ id: "step", retryCount: 0, ...step }],
    },
  };
}

// What the probe `name` found with the monitor `id`, once it has sent it.
async function resultOf(name, stand, id) {
  const of = ({ probeMonitorResponses: results }) => {
    return results.find((result) => {
      return result.monitorId.value === id;
    });
  };
  return of(await sent(name, stand, "/probe/response/ingest-batch", of));
}

describeRuntime("the probe image, started with its own command", () => {
  const name = containerName("runtime");
  const stand = standInServer();
  let probe;
  let probePort;

  beforeAll(async () => {
    expect(docker(["image", "inspect", IMAGE]).status).toBe(0);
    probePort = await freePort();
    probe = await startProbe(name, stand, [
      "--network",
      "host",
      ...composeRuntimeFlags(),
      "-e",
      `PORT=${probePort}`,
    ]);
  });

  afterAll(async () => {
    docker(["rm", "-f", "-v", name]);
    await new Promise((resolve) => {
      stand.server.close(resolve);
    });
  });

  test("it says it is alive with its id and key, and asks for work from then on", async () => {
    expect(await sent(name, stand, "/alive", Boolean)).toMatchObject(probe);

    stand.requests.length = 0;
    await sent(name, stand, "/monitor/list", Boolean);
  });

  test("it stays up without an error, and its own server answers /status/live", async () => {
    const live = await fetch(`http://127.0.0.1:${probePort}/status/live`);

    expect(live.status).toBe(200);
    expect(isRunning(name)).toBe(true);
    const lines = logsOf(name).split("\n");
    expect(lines.join()).toContain("Settings of this probe");
    expect(
      lines.filter((line) => {
        return / ERROR /.test(line);
      }),
    ).toEqual([]);
  });

  test("the bundled Rust healthcheck passes and the container runs as nonroot 65532", () => {
    const check = docker([
      "exec",
      name,
      "/usr/local/bin/oneuptime-healthcheck",
    ]);
    expect({
      status: check.status,
      output: `${check.stdout}${check.stderr}`,
    }).toEqual({ status: 0, output: expect.any(String) });

    const [, ...processes] = docker(["top", name, "-eo", "pid,uid"])
      .stdout.trim()
      .split("\n");
    const users = processes.map((line) => {
      return line.trim().split(/\s+/)[1];
    });
    expect([...new Set(users)]).toEqual(["65532"]);
  });

  // What the docs have people run in a probe's container, which has no shell.
  test("docker exec tells its clock, finds the addresses of a name, and asks an address from it", () => {
    const run = (...command) => {
      const { status, stdout, stderr } = docker(["exec", name, ...command]);
      return { status, said: `${stdout}${stderr}`.trim() };
    };

    const clock = run("oneuptime", "in-container", "date");
    expect(clock.status).toBe(0);
    expect(Math.abs(Date.parse(clock.said) - Date.now())).toBeLessThan(60000);
    const found = run("oneuptime", "lookup", "localhost");
    expect(found.status).toBe(0);
    expect(["127.0.0.1", "::1"]).toEqual(
      expect.arrayContaining(found.said.split("\n")),
    );
    const live = `http://127.0.0.1:${probePort}/status/live`;
    expect(run("oneuptime", "in-container", "fetch", live)).toEqual({
      status: 0,
      said: "200",
    });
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
  let name;

  beforeEach(() => {
    stand = standInServer();
    name = containerName("ports");
  });

  afterEach(async () => {
    docker(["rm", "-f", "-v", name]);
    await new Promise((resolve) => {
      stand.server.close(resolve);
    });
  });

  // What a heartbeat says of the probe's pings.
  async function saidOfPings() {
    const { diagnostics } = await sent(name, stand, "/alive", (body) => {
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
      // The port of this machine at which its UDP 162 is.
      const trapPort = await freePort();
      await startProbe(name, stand, [
        ...KEPT_FOR_ROOT,
        ...flags,
        "-p",
        `127.0.0.1:${trapPort}:162/udp`,
      ]);
      const socket = dgram.createSocket("udp4");

      try {
        const { snmpTraps } = await sent(
          name,
          stand,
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
        name,
        stand,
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
      // As the docs have people try the probe's network.
      const ping = docker(["exec", name, "ping", "-n", "-c", "1", "127.0.0.1"]);
      expect({ status: ping.status, said: ping.stderr }).toEqual({
        status: 0,
        said: "",
      });
    },
  );

  test("without any capability it does its other work, and says why it does not ping and which ports are closed", async () => {
    await startProbe(name, stand, [
      ...KEPT_FOR_ROOT,
      "--cap-drop",
      "ALL",
      "-e",
      "PROBE_SYSLOG_RECEIVER_PORT=514",
    ]);

    const { snmpTrapReceiver } = await sent(
      name,
      stand,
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
    await sent(name, stand, "/monitor/list", () => {
      return true;
    });
    expect(await saidOfPings()).toEqual({
      icmpCapable: false,
      icmpError: expect.stringContaining("CAP_NET_RAW"),
    });
    expect(logsOf(name)).toContain(
      "SNMP trap receiver could not bind UDP port 162 (EACCES).",
    );
  });
});

/*
 * What the probe starts, each in the place of the probe: in a container of its
 * own, started as the image starts the probe. Started by Docker itself, or by
 * `docker exec`, it has rights that it does not get from the probe.
 */
describeRuntime("the probe image, what the probe starts", () => {
  const TOOLS = {
    ping: { command: "ping -n -c 1 -W 5 127.0.0.1" },
    // Of an IPv6 address, as the checks of an OpenStack cloud start it.
    ping6: { command: "ping6 -n -c 1 -W 5 ::1" },
    "fping, for a network scan": {
      command: "fping -a -q -r 1 -B 1 -t 1000 -i 1 -f -",
      input: "127.0.0.1\n",
    },
    "fping, for the polls of network devices": {
      command: "fping -4 -C 2 -p 1000 -t 1000 -i 1 127.0.0.1",
    },
    traceroute: { command: "traceroute -I -n -m 1 127.0.0.1" },
    tcpdump: { command: "tcpdump -n -i lo -c 1 icmp", needsRawSockets: true },
  };
  const IPV6 = ["--sysctl", "net.ipv6.conf.lo.disable_ipv6=0"];
  const ALL = Object.keys(TOOLS);
  // Only a packet capture needs them (#16332).
  const WITHOUT_RAW_SOCKETS = ALL.filter((tool) => {
    return !TOOLS[tool].needsRawSockets;
  });
  // platform.preset: no capability, and both settings open in the pod.
  const NO_CAPABILITY = [
    "--cap-drop",
    "ALL",
    "--sysctl",
    "net.ipv4.ping_group_range=0 2147483647",
  ];
  const NO_NEW_PRIVILEGES = ["--security-opt", "no-new-privileges:true"];
  const AS_ROOT = ["--user", "0"];

  // What starts the probe, which the image's own command begins with.
  function starter() {
    const inspected = docker([
      "image",
      "inspect",
      "--format",
      "{{json .Config.Entrypoint}}",
      IMAGE,
    ]);
    expect(inspected.stderr).toBe("");
    const [program, ...others] = JSON.parse(inspected.stdout);
    expect(others).toEqual(["/usr/local/bin/oneuptime"]);
    return program;
  }

  // How a tool ended, and what it said if it failed.
  async function ran(tool, flags) {
    const { command, input, needsRawSockets } = TOOLS[tool];
    const name = containerName("tool");
    const run = dockerBeside(
      [
        "run",
        "--rm",
        "-i",
        "--name",
        name,
        ...KEPT_FOR_ROOT,
        ...IPV6,
        ...flags,
        "--entrypoint",
        starter(),
        IMAGE,
        ...command.split(" "),
      ],
      { input, timeout: 2 * 60 * 1000 },
    );
    let ended = false;
    run.then(() => {
      ended = true;
    });
    // Something to capture.
    while (needsRawSockets && !ended) {
      await dockerBeside(
        `exec --user 0 ${name} ping -n -c 1 127.0.0.1`.split(" "),
      );
      await sleep(500);
    }
    const { status, stdout, stderr } = await run;
    return { tool, status, said: status === 0 ? "" : `${stdout}${stderr}` };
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
      ["--cap-drop", "ALL", "--cap-add", "NET_RAW", ...NO_NEW_PRIVILEGES],
      ALL,
    ],
    [
      "the Helm chart with a preset",
      [...NO_CAPABILITY, ...NO_NEW_PRIVILEGES],
      WITHOUT_RAW_SOCKETS,
    ],
    // Linux does not start a program at all whose file has a right in effect
    // (cap_net_raw=ep, up to 18.7) that the container may not have.
    ["a container without any capability", NO_CAPABILITY, WITHOUT_RAW_SOCKETS],
    [
      "root in a container without any capability",
      [...NO_CAPABILITY, ...AS_ROOT],
      WITHOUT_RAW_SOCKETS,
    ],
    [
      "root in one that can get no more of them",
      [...NO_CAPABILITY, ...NO_NEW_PRIVILEGES, ...AS_ROOT],
      WITHOUT_RAW_SOCKETS,
    ],
  ])("as %s runs it, they work", async (_name, flags, tools) => {
    const all = tools.map((tool) => {
      return ran(tool, flags);
    });
    expect(await Promise.all(all)).toEqual(
      tools.map((tool) => {
        return { tool, status: 0, said: "" };
      }),
    );
  });
});

describeRuntime("the probe image, at work", () => {
  const name = containerName("work");
  const here = { _type: "IP", value: "127.0.0.1" };
  let stand;

  beforeAll(async () => {
    stand = standInServer({
      work: {
        "/monitor/list": [
          monitorOf("ping", "Ping", { monitorDestination: here }),
          monitorOf("closed-port", "Port", {
            monitorDestination: here,
            monitorDestinationPort: { _type: "Port", value: 9 },
          }),
        ],
        "/probe/discovery-scan/list": [{ _id: "scan", ipRange: "127.0.0.1" }],
        "/probe/packet-capture/list": {
          packetCaptures: [
            {
              id: "capture",
              interfaceName: "lo",
              bpfFilter: "icmp",
              maxDurationInSeconds: 120,
              maxPackets: 1,
              maxFileSizeInBytes: 1024 * 1024,
            },
          ],
        },
      },
    });
    await startProbe(name, stand, [
      ...composeRuntimeFlags(),
      "-e",
      "PROBE_PACKET_CAPTURE_ENABLED=true",
      // Its failed checks are reported on a machine without the internet too.
      "-e",
      "PROBE_INTERNET_ACCESS_CHECK_ENABLED=false",
    ]);
  });

  afterAll(async () => {
    docker(["rm", "-f", "-v", name]);
    await new Promise((resolve) => {
      stand.server.close(resolve);
    });
  });

  test("a Ping monitor pings", async () => {
    const { isOnline, pingResponse, pingFallback } = await resultOf(
      name,
      stand,
      "ping",
    );

    expect(isOnline).toBe(true);
    expect(pingResponse.packetsReceived).toBe(pingResponse.packetsSent);
    // It would say so if it had tried a connection instead.
    expect(pingFallback).toBeUndefined();
  });

  test("a Port monitor that fails has the route to its host", async () => {
    const { isOnline, networkPathTrace } = await resultOf(
      name,
      stand,
      "closed-port",
    );

    expect(isOnline).toBe(false);
    expect(networkPathTrace.traceRoute).toMatchObject({
      isComplete: true,
      hops: [{ address: "127.0.0.1" }],
    });
  });

  test("a packet capture has a packet", async () => {
    const { status, pcapBase64 } = await sent(
      name,
      stand,
      "/probe/packet-capture/response/ingest",
      Boolean,
      () => {
        docker(["exec", name, "ping", "-n", "-c", "1", "127.0.0.1"]);
      },
    );

    expect(status).toBe("Completed");
    // A capture's header has 24 bytes.
    expect(Buffer.from(pcapBase64, "base64").length).toBeGreaterThan(24);
  });

  test("a network scan finds a host that answers, with fping", async () => {
    const { discoveredDevices } = await sent(
      name,
      stand,
      "/probe/discovery-scan/result",
      ({ isPartial }) => {
        return !isPartial;
      },
    );

    expect(discoveredDevices).toMatchObject([{ ipAddress: "127.0.0.1" }]);
    // It would say so if it had pinged one address after another instead.
    expect(logsOf(name)).not.toContain("fping");
  });
});

/*
 * A SQL Server, as far as its sign-in: it answers the packet in which a client
 * says what it speaks, without TLS, and says no more.
 */
function sqlServer() {
  // The version, 6 bytes from 11 on; how it encrypts, 1 byte at 17; the end.
  const options = [0, 0, 11, 0, 6, 1, 0, 17, 0, 1, 0xff, 16, 0, 0, 0, 0, 0, 2];
  const header = [4, 1, 0, 8 + options.length, 0, 0, 1, 0];
  return net.createServer((socket) => {
    socket.on("error", () => {});
    socket.once("data", () => {
      socket.write(Buffer.from([...header, ...options]));
    });
  });
}

const REALM = "PROBE.TEST";

/*
 * The ticket-granting ticket of an account of that domain, in a file as
 * version 4 of MIT Kerberos writes it. It is made up, but for when it ends.
 */
function ticketThatEnds(milliseconds) {
  const number = (value, bytes) => {
    const written = Buffer.alloc(bytes);
    written.writeUIntBE(value, 0, bytes);
    return written;
  };
  const text = (value) => {
    return Buffer.concat([number(value.length, 4), Buffer.from(value)]);
  };
  const principal = (type, ...names) => {
    return Buffer.concat([
      number(type, 4),
      number(names.length, 4),
      ...[REALM, ...names].map(text),
    ]);
  };
  const account = principal(1, "oneuptime-probe");
  const ends = Math.floor(milliseconds / 1000);
  const issued = ends - 10 * 60 * 60;
  return Buffer.concat([
    number(0x0504, 2),
    number(0, 2),
    account,
    // The ticket: whose it is, for what, its key, and from when to when.
    account,
    principal(2, "krbtgt", REALM),
    number(18, 2),
    text("k".repeat(32)),
    ...[issued, issued, ends, 0].map((time) => {
      return number(time, 4);
    }),
    // No flag, address or other data.
    number(0, 1),
    ...[0, 0, 0].map((none) => {
      return number(none, 4);
    }),
    text("ticket"),
    text(""),
  ]);
}

/*
 * The image has no klist to look at a ticket with, so the monitor's cause has
 * to say what is wrong with it. Kerberos' library reads when a ticket ends
 * before it asks a domain controller, so this needs none.
 */
describeRuntime(
  "the probe image, at a SQL Server with Windows Integrated Authentication",
  () => {
    const HOUR_MS = 60 * 60 * 1000;
    const MISSING = "No Kerberos credentials available";
    const RUN_OUT = "Ticket expired";
    const database = sqlServer();
    const names = [];
    let folder;

    beforeAll(async () => {
      folder = fs.mkdtempSync(path.join(os.tmpdir(), "probe-kerberos-"));
      fs.chmodSync(folder, 0o755);
      const files = {
        "krb5.conf": `[libdefaults]\n  default_realm = ${REALM}\n  dns_lookup_kdc = false\n`,
        "run-out": ticketThatEnds(Date.now() - HOUR_MS),
        good: ticketThatEnds(Date.now() + 24 * HOUR_MS),
      };
      for (const [file, content] of Object.entries(files)) {
        fs.writeFileSync(path.join(folder, file), content);
        fs.chmodSync(path.join(folder, file), 0o644);
      }
      await new Promise((resolve) => {
        database.listen(0, "0.0.0.0", resolve);
      });
    });

    afterAll(async () => {
      docker(["rm", "-f", "-v", ...names]);
      await new Promise((resolve) => {
        database.close(resolve);
      });
      fs.rmSync(folder, { recursive: true, force: true });
    });

    // Why the monitor failed, on a probe whose ticket is this file.
    async function causeWith(ticket) {
      const name = containerName(`ticket-${ticket}`);
      names.push(name);
      const stand = standInServer({
        work: {
          "/monitor/list": [
            monitorOf("sql-server", "SQL Query", {
              sqlMonitor: {
                databaseType: "Microsoft SQL Server",
                host: "host.docker.internal",
                port: database.address().port,
                databaseName: "app",
                useWindowsIntegratedAuthentication: true,
                query: "SELECT 1 AS one",
              },
            }),
          ],
        },
      });
      try {
        // As the docs of the SQL monitor say.
        await startProbe(name, stand, [
          ...composeRuntimeFlags(),
          "-v",
          `${path.join(folder, "krb5.conf")}:/etc/krb5.conf:ro`,
          "-v",
          `${folder}:/tickets:ro`,
          "-e",
          `KRB5CCNAME=/tickets/${ticket}`,
          "-e",
          "PROBE_INTERNET_ACCESS_CHECK_ENABLED=false",
        ]);
        const result = await resultOf(name, stand, "sql-server");
        expect(result.isOnline).toBe(false);
        return result.failureCause;
      } finally {
        docker(["stop", "--time", "1", name]);
        stand.server.closeAllConnections();
        await new Promise((resolve) => {
          stand.server.close(resolve);
        });
      }
    }

    test("a missing ticket: the cause says that there is none, and where it looked", async () => {
      const cause = await causeWith("missing");

      expect(cause).toContain(`${MISSING} (default cache: /tickets/missing)`);
      expect(cause).toContain("The probe asked Kerberos for MSSQLSvc/");
      expect(cause).not.toContain(RUN_OUT);
    });

    test("a ticket that has run out: the cause says so", async () => {
      const cause = await causeWith("run-out");

      expect(cause).toContain(`on the probe: ${RUN_OUT}. The probe asked`);
      expect(cause).not.toContain(MISSING);
    });

    // The two causes are not said of any ticket that comes to nothing.
    test("a ticket that has not run out: neither, whatever else is wrong with it", async () => {
      const cause = await causeWith("good");

      expect(cause).toContain("The probe asked Kerberos for MSSQLSvc/");
      expect(cause).not.toContain(MISSING);
      expect(cause).not.toContain(RUN_OUT);
    });
  },
);

/*
 * On Debian the probe trusted each certificate in /etc/ssl/certs, where people
 * mount one of their own. Distroless names a file of that folder alone, which
 * SSL_CERT_DIR makes up for.
 */
describeRuntime("the probe image, given a certificate authority", () => {
  const trusting = containerName("trusting");
  const other = containerName("other");
  let folder;
  let stand;

  beforeAll(() => {
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "probe-image-runtime-"));
    const [key, certificate] = ["server.key", "server.pem"].map((file) => {
      return path.join(folder, file);
    });
    const made = spawnSync(
      "openssl",
      [
        ..."req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1".split(
          " ",
        ),
        ..."-nodes -days 2 -subj /CN=OneUptime".split(" "),
        ..."-addext subjectAltName=DNS:host.docker.internal".split(" "),
        "-keyout",
        key,
        "-out",
        certificate,
      ],
      { encoding: "utf8" },
    );
    expect({ status: made.status, said: made.stderr }).toMatchObject({
      status: 0,
    });
    fs.chmodSync(certificate, 0o644);
    stand = standInServer({
      certificate: {
        key: fs.readFileSync(key),
        cert: fs.readFileSync(certificate),
      },
    });
  });

  afterAll(async () => {
    docker(["rm", "-f", "-v", trusting, other]);
    await new Promise((resolve) => {
      stand.server.close(resolve);
    });
    fs.rmSync(folder, { recursive: true, force: true });
  });

  test("it trusts one mounted into /etc/ssl/certs, and refuses a server without it", async () => {
    await startProbe(other, stand, []);
    const { probeId } = await startProbe(trusting, stand, [
      "-v",
      `${path.join(folder, "server.pem")}:/etc/ssl/certs/company.pem:ro`,
    ]);

    await sent(trusting, stand, "/alive", (body) => {
      return body.probeId === probeId;
    });
    expect(
      stand.requests.filter((request) => {
        return request.body.probeId !== probeId;
      }),
    ).toEqual([]);
    expect(logsOf(other)).toContain("certificate");
  });
});

describeRuntime("the probe image, what is in it", () => {
  const name = containerName("files");
  // Each file, as `tar -tv` lists it: its mode, its path and what it links to.
  let files;

  beforeAll(() => {
    expect(docker(["create", "--name", name, IMAGE]).stderr).toBe("");
    const listed = spawnSync(
      "sh",
      ["-c", `docker export ${name} | tar -tvf - --numeric-owner`],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );
    expect(listed.stderr).toBe("");
    files = listed.stdout
      .trim()
      .split("\n")
      .map((line) => {
        const [, mode, file] = /^(\S+)(?:\s+\S+){4}\s+(.+)$/.exec(line);
        return { mode, file: `/${file}` };
      });
  });

  afterAll(() => {
    docker(["rm", "-f", "-v", name]);
  });

  test("the programs that the probe starts, and no shell, package manager or other program", () => {
    const programs = files
      .map(({ file }) => {
        return file;
      })
      .filter((file) => {
        return /\/s?bin\/./.test(file);
      });

    expect(programs.sort()).toEqual([
      "/usr/bin/fping",
      "/usr/bin/ping",
      "/usr/bin/ping4 -> ping",
      "/usr/bin/ping6 -> ping",
      "/usr/bin/tcpdump",
      "/usr/bin/traceroute",
      "/usr/local/bin/oneuptime",
      "/usr/local/bin/oneuptime-healthcheck",
      "/usr/local/bin/oneuptime-network-rights",
    ]);
  });

  /*
   * A vulnerability scanner reads them. It takes a file that none of them has
   * for a build of somebody else's, and lists faults of it that Debian fixed.
   */
  test("a record of Debian's package for each of its programs and libraries", () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "probe-packages-"));
    const recorded = {};
    try {
      const copied = docker([
        "cp",
        `${name}:/var/lib/dpkg/status.d/.`,
        `${folder}/`,
      ]);
      expect({ status: copied.status, said: copied.stderr }).toMatchObject({
        status: 0,
      });
      for (const list of fs.readdirSync(folder)) {
        const named = /^(.+)\.md5sums$/.exec(list)?.[1];
        if (!named) {
          continue;
        }
        const record = fs.readFileSync(path.join(folder, named), "utf8");
        expect(record.split("\n")).toContain(`Package: ${named}`);
        expect(record).toMatch(/^Version: \S+$/m);
        for (const line of fs
          .readFileSync(path.join(folder, list), "utf8")
          .trim()
          .split("\n")) {
          recorded[`/${line.split(/\s+/)[1]}`] = named;
        }
      }
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }

    const theirs = files.flatMap(({ mode, file }) => {
      const itIs =
        mode.startsWith("-") &&
        file !== "/usr/bin/fping" &&
        /^\/usr\/bin\/|\.so(\.\d+)*$/.test(file);
      return itIs ? [file] : [];
    });
    expect(
      theirs.filter((file) => {
        return !recorded[file];
      }),
    ).toEqual([]);
    expect(
      theirs.map((file) => {
        return recorded[file];
      }),
    ).toEqual(
      expect.arrayContaining([
        "iputils-ping",
        "libc6",
        "libcap2",
        "libgssapi-krb5-2",
        "libkrb5-3",
        "libssl3t64",
        "tcpdump",
        "traceroute",
      ]),
    );
  });

  test("nothing takes the rights of another user or group", () => {
    expect(files.length).toBeGreaterThan(100);
    expect(
      files.filter(({ mode }) => {
        return /^-(..[sS]|.{5}[sS])/.test(mode);
      }),
    ).toEqual([]);
  });
});

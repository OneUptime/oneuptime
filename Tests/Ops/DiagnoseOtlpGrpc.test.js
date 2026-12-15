"use strict";

/**
 * HelmChart/Public/diagnose.sh checks that the gateway Service's OTLP over
 * gRPC port (<release>-nginx, nginx.ports.otlpGrpc, default 4317) answers
 * with a grpc-status (#13104), carrying a generated copy of
 * Scripts/Install/OtlpGrpcCheck.js (written by DiagnoseServerScript.js):
 *
 *   - from inside the app pod, against <release>-nginx:<otlp-grpc port>,
 *     opening with PROXY UNKNOWN when NGINX_PROXY_PROTOCOL=true on the
 *     gateway Deployment;
 *   - from this computer, when the Service has an external address and node
 *     is installed, sending plain h2c as an external exporter does;
 *   - reporting nothing when the port is closed on purpose
 *     (nginx.ports.otlpGrpc: null) or the gateway Service is absent
 *     (nginx.enabled: false).
 */

const fs = require("fs");
const http = require("http");
const http2 = require("http2");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const {
  TRACE_EXPORT_PATH,
  kubernetesOtlpGrpcFindings,
  kubernetesOtlpGrpcFromHereFindings,
} = require("../../Scripts/Install/OtlpGrpcCheck");
const {
  DIAGNOSE,
  healthyCluster,
  runDiagnose,
} = require("./Utils/FakeKubectl");
const { reportProblemsOf } = require("./Utils/DoctorReportSchema");

const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");

// The node script diagnose.sh runs for the OTLP over gRPC check.
const otlpGrpcCheckScript = () => {
  const match = /^OTLP_GRPC_CHECK_SCRIPT='([^']*)'$/m.exec(SOURCE);

  if (!match) {
    throw new Error("OTLP_GRPC_CHECK_SCRIPT not found in diagnose.sh");
  }

  return match[1];
};

const listen = (server) => {
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({ address: "127.0.0.1", port: server.address().port });
    });
  });
};

const close = (server) => {
  return new Promise((resolve) => {
    server.close(() => {
      resolve();
    });
  });
};

// A real h2c gRPC server answering with `grpcStatus` in trailers (or headers-only).
const createGrpcServer = (grpcStatus, options) => {
  const asked = [];
  const server = http2.createServer();

  server.on("stream", (stream, headers) => {
    asked.push({
      method: headers[":method"],
      path: headers[":path"],
      contentType: headers["content-type"],
      te: headers.te,
      token: headers["x-oneuptime-token"],
    });
    stream.on("data", () => {});
    stream.on("end", () => {
      if (options && options.headersOnly) {
        stream.respond(
          {
            ":status": 200,
            "content-type": "application/grpc",
            "grpc-status": String(grpcStatus),
          },
          { endStream: true },
        );
        return;
      }

      stream.respond(
        { ":status": 200, "content-type": "application/grpc" },
        { waitForTrailers: true },
      );
      stream.on("wantTrailers", () => {
        stream.sendTrailers({ "grpc-status": String(grpcStatus) });
      });
      stream.end();
    });
  });

  return { server: server, asked: asked };
};

// A TCP server that strips a PROXY protocol line before handing the socket to an HTTP/2 gRPC server.
const createProxyProtocolGrpcServer = (grpcStatus) => {
  const proxyHeaders = [];
  const grpc = createGrpcServer(grpcStatus);
  const server = net.createServer((socket) => {
    let buffered = Buffer.alloc(0);
    const onData = (chunk) => {
      buffered = Buffer.concat([buffered, chunk]);

      const end = buffered.indexOf("\r\n");

      if (end === -1) {
        return;
      }

      socket.removeListener("data", onData);
      socket.pause();
      proxyHeaders.push(buffered.subarray(0, end + 2).toString());
      socket.unshift(buffered.subarray(end + 2));
      grpc.server.emit("connection", socket);
    };

    socket.on("data", onData);
  });

  return {
    server: server,
    grpc: grpc,
    proxyHeaders: proxyHeaders,
    close: async () => {
      grpc.server.close();
      await close(server);
    },
  };
};

// Runs OTLP_GRPC_CHECK_SCRIPT with node -e and returns its stdout lines.
const runPodScript = (args) => {
  return new Promise((resolve, reject) => {
    const child = spawn(
      process.execPath,
      ["-e", otlpGrpcCheckScript()].concat(args),
      {
        env: { PATH: process.env.PATH },
      },
    );
    let stdout = "";
    let stderr = "";

    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.on("error", reject);
    child.on("close", (status) => {
      resolve({
        status: status,
        stderr: stderr,
        lines: stdout.split("\n").filter(Boolean),
      });
    });
  });
};

describe("OTLP_GRPC_CHECK_SCRIPT run with node -e against real servers (#13104)", () => {
  test("holds no single quote and is valid JavaScript", () => {
    const script = otlpGrpcCheckScript();

    expect(script).not.toContain("'");
    expect(() => {
      return new Function(script);
    }).not.toThrow();
  });

  test("in cluster mode, sends an empty h2c TraceService/Export call and matches OtlpGrpcCheck.js", async () => {
    const grpc = createGrpcServer("16");
    const target = await listen(grpc.server);

    try {
      const result = await runPodScript([
        "cluster",
        target.address,
        String(target.port),
        "oneuptime",
        "oneuptime",
        "kubectl",
        "false",
        "false",
      ]);

      expect(result.status).toBe(0);
      expect(result.stderr).toBe("");
      expect(grpc.asked).toEqual([
        {
          method: "POST",
          path: TRACE_EXPORT_PATH,
          contentType: "application/grpc",
          te: "trailers",
          token: undefined,
        },
      ]);

      const [expected] = kubernetesOtlpGrpcFindings(
        {
          service: "oneuptime-nginx",
          address: target.address,
          port: target.port,
          release: "oneuptime",
          namespace: "oneuptime",
          kubectl: "kubectl",
          proxyProtocol: false,
          http2Off: false,
        },
        { httpStatus: 200, grpcStatus: "16" },
      );

      expect(result.lines).toEqual([
        `ok|${expected.id}|nginx|${expected.message}|`,
      ]);
    } finally {
      await close(grpc.server);
    }
  });

  test("in cluster mode with PROXY protocol on, opens with PROXY UNKNOWN and gets grpc-status", async () => {
    const proxy = createProxyProtocolGrpcServer("16");
    const target = await listen(proxy.server);

    try {
      const result = await runPodScript([
        "cluster",
        target.address,
        String(target.port),
        "oneuptime",
        "oneuptime",
        "kubectl",
        "true",
        "false",
      ]);

      expect(result.status).toBe(0);
      expect(proxy.proxyHeaders).toEqual(["PROXY UNKNOWN\r\n"]);
      expect(result.lines).toEqual([
        expect.stringMatching(
          /^ok\|otlp-grpc-answers\|nginx\|.*grpc-status 16 UNAUTHENTICATED\.\|$/,
        ),
      ]);
    } finally {
      await proxy.close();
    }
  });

  test("in from-here mode, never sends PROXY UNKNOWN even when nginx.proxyProtocol.enabled is on", async () => {
    const received = [];
    const server = net.createServer((socket) => {
      socket.once("data", (chunk) => {
        received.push(chunk.toString("latin1"));
        socket.destroy();
      });
    });
    const target = await listen(server);

    try {
      const result = await runPodScript([
        "from-here",
        target.address,
        String(target.port),
        "oneuptime",
        "oneuptime",
        "kubectl",
        "true",
        "false",
      ]);

      expect(result.status).toBe(0);
      expect(received).toHaveLength(1);
      expect(received[0].startsWith("PRI * HTTP/2.0\r\n")).toBe(true);
      expect(result.lines).toEqual([
        expect.stringMatching(
          /^warn\|otlp-grpc-unreachable-from-here\|nginx\|From this computer, nothing answers OTLP over gRPC.*With nginx\.proxyProtocol\.enabled/,
        ),
      ]);
    } finally {
      await close(server);
    }
  });

  test("reports HTTP 502 as otlp-grpc-ingest-down and HTTP 404 as otlp-grpc-port-taken", async () => {
    const server502 = http2.createServer();
    server502.on("stream", (stream) => {
      stream.respond({ ":status": 502 }, { endStream: true });
    });

    const server404 = http2.createServer();
    server404.on("stream", (stream) => {
      stream.respond({ ":status": 404 }, { endStream: true });
    });

    const t502 = await listen(server502);
    const t404 = await listen(server404);

    try {
      const r502 = await runPodScript([
        "cluster",
        t502.address,
        String(t502.port),
        "oneuptime",
        "oneuptime",
        "kubectl",
        "false",
        "false",
      ]);
      const r404 = await runPodScript([
        "cluster",
        t404.address,
        String(t404.port),
        "oneuptime",
        "oneuptime",
        "kubectl",
        "false",
        "false",
      ]);

      expect(r502.lines[0]).toMatch(/^warn\|otlp-grpc-ingest-down\|nginx\|/);
      expect(r404.lines[0]).toMatch(/^warn\|otlp-grpc-port-taken\|nginx\|/);
    } finally {
      await close(server502);
      await close(server404);
    }
  });

  test("reports otlp-grpc-http2-off when NGINX_HTTP2 is off and HTTP/1.1 answers instead", async () => {
    const server = http.createServer((_req, res) => {
      res.writeHead(400);
      res.end();
    });
    const target = await listen(server);

    try {
      const result = await runPodScript([
        "cluster",
        target.address,
        String(target.port),
        "oneuptime",
        "oneuptime",
        "kubectl",
        "false",
        "true",
      ]);

      expect(result.lines).toEqual([
        expect.stringMatching(/^warn\|otlp-grpc-http2-off\|nginx\|/),
      ]);
    } finally {
      await close(server);
    }
  });

  test("in from-here mode, matches kubernetesOtlpGrpcFromHereFindings on a closed port", async () => {
    const server = net.createServer();
    const target = await listen(server);

    await close(server);

    const result = await runPodScript([
      "from-here",
      target.address,
      String(target.port),
      "ou",
      "prod",
      "kubectl --context prod",
      "false",
      "false",
    ]);
    const [expected] = kubernetesOtlpGrpcFromHereFindings(
      {
        service: "ou-nginx",
        address: target.address,
        port: target.port,
        release: "ou",
        namespace: "prod",
        kubectl: "kubectl --context prod",
        proxyProtocol: false,
      },
      { error: "ECONNREFUSED" },
    );

    expect(result.lines).toEqual([
      `warn|${expected.id}|nginx|${expected.message}|${expected.fix}`,
    ]);
  });
});

/*
 * Sources diagnose.sh's functions (DIAGNOSE_SOURCE_ONLY=1) with fake kc /
 * kc_exec / first_ready_pod, to test every branch of check_otlp_grpc in bash.
 */
const hasBash = spawnSync("bash", ["--version"]).status === 0;
const describeWithBash = hasBash ? describe : describe.skip;

const SHELL_TOOLS = [
  "bash",
  "awk",
  "cat",
  "cut",
  "date",
  "grep",
  "head",
  "sed",
  "sleep",
  "tail",
  "tee",
];

const which = (tool) => {
  return spawnSync("bash", ["--norc", "-c", `command -v ${tool}`], {
    encoding: "utf8",
  }).stdout.trim();
};

const runCheckShell = (options) => {
  const given = options || {};
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-otlp-"));
  const bin = path.join(directory, "bin");

  fs.mkdirSync(bin);

  for (const tool of SHELL_TOOLS) {
    fs.symlinkSync(which(tool), path.join(bin, tool));
  }

  if (given.withNode) {
    fs.symlinkSync(process.execPath, path.join(bin, "node"));
  }

  const write = (name, text) => {
    fs.writeFileSync(path.join(directory, name), text || "");
  };

  try {
    if (given.serviceError) {
      write("service.err", given.serviceError);
    } else {
      write(
        "service.txt",
        `${given.otlpPort || ""}|${given.externalAddresses || ""}`,
      );
    }

    if (given.deploymentEnv !== undefined) {
      write("deploy.txt", given.deploymentEnv);
    }

    if (given.execOutput !== undefined) {
      write("exec.out", given.execOutput);
    }

    if (given.execError !== undefined) {
      write("exec.err", given.execError);
    }

    const d = directory;
    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      `NAMESPACE=${given.namespace || "oneuptime"}`,
      `RELEASE=${given.release || "oneuptime"}`,
      `KUBE_CONTEXT=${given.context || ""}`,
      `ACCESS_EXEC=${given.accessExec || "yes"}`,
      `APP_EXEC_ERROR=${JSON.stringify(given.appExecError || "")}`,
      `KUBE_ERR_FILE="${d}/kube.err"`,
      `: > "$KUBE_ERR_FILE"`,
      `first_ready_pod() { printf '%s' ${JSON.stringify(given.appPod === undefined ? "oneuptime-app-abc" : given.appPod)}; }`,
      "kc() {",
      `  echo "$@" >> "${d}/kc-args.txt"`,
      '  case "$1 $2" in',
      '    "get service")',
      `      if [ -f "${d}/service.err" ]; then cat "${d}/service.err" >&2; return 1; fi`,
      `      cat "${d}/service.txt"; return 0 ;;`,
      '    "get deployment")',
      `      if [ -f "${d}/deploy.txt" ]; then cat "${d}/deploy.txt"; return 0; fi`,
      "      return 1 ;;",
      "    *) return 1 ;;",
      "  esac",
      "}",
      "kc_exec() {",
      `  printf '%s\\n' "$1|$5|$6|$7|$8|$9|\${10}|\${11}|\${12}" >> "${d}/exec-args.txt"`,
      `  if [ -f "${d}/exec.err" ]; then cat "${d}/exec.err" > "$KUBE_ERR_FILE"; return ${given.execStatus === undefined ? 1 : given.execStatus}; fi`,
      `  if [ -f "${d}/exec.out" ]; then cat "${d}/exec.out"; fi`,
      `  return ${given.execStatus === undefined ? 0 : given.execStatus}`,
      "}",
      "check_otlp_grpc",
      'for i in "${!FINDINGS[@]}"; do echo "FINDING ${FINDING_IDS[$i]}|${FINDINGS[$i]}"; done',
    ].join("\n");

    return new Promise((resolve, reject) => {
      const child = spawn(path.join(bin, "bash"), ["--norc", "-c", script], {
        cwd: directory,
        env: { PATH: bin, HOME: directory, LC_ALL: "C" },
      });
      let stdout = "";
      let stderr = "";

      child.stdout.on("data", (chunk) => {
        stdout += chunk;
      });
      child.stderr.on("data", (chunk) => {
        stderr += chunk;
      });
      child.on("error", (error) => {
        fs.rmSync(directory, { recursive: true, force: true });
        reject(error);
      });
      child.on("close", (status) => {
        const readIf = (name) => {
          const file = path.join(directory, name);

          return fs.existsSync(file)
            ? fs.readFileSync(file, "utf8").trim()
            : "";
        };
        const out = {
          status: status,
          stdout: stdout,
          stderr: stderr,
          kcArgs: readIf("kc-args.txt"),
          execArgs: readIf("exec-args.txt"),
          findings: stdout
            .split("\n")
            .filter((line) => {
              return line.startsWith("FINDING ");
            })
            .map((line) => {
              return line.slice("FINDING ".length);
            }),
        };

        fs.rmSync(directory, { recursive: true, force: true });
        resolve(out);
      });
    });
  } catch (error) {
    fs.rmSync(directory, { recursive: true, force: true });
    throw error;
  }
};

describeWithBash("diagnose.sh: check_otlp_grpc (#13104)", () => {
  test("reports nothing and runs no exec when the Service is NotFound (nginx.enabled: false)", async () => {
    const result = await runCheckShell({
      serviceError:
        'Error from server (NotFound): services "oneuptime-nginx" not found',
    });

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      "No Service oneuptime-nginx: the chart's gateway is off (nginx.enabled)",
    );
    expect(result.execArgs).toBe("");
    expect(result.findings).toEqual([]);
  });

  test("reports nothing and runs no exec when the otlp-grpc port is closed on purpose (nginx.ports.otlpGrpc: null)", async () => {
    const result = await runCheckShell({
      otlpPort: "",
      externalAddresses: "203.0.113.7",
    });

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      "The Service oneuptime-nginx has no otlp-grpc port (nginx.ports.otlpGrpc is closed), so nothing to check.",
    );
    expect(result.execArgs).toBe("");
    expect(result.findings).toEqual([]);
  });

  test("reports SKIP otlp-grpc-unchecked when the Service cannot be read (Forbidden)", async () => {
    const result = await runCheckShell({
      serviceError:
        'Error from server (Forbidden): services "oneuptime-nginx" is forbidden',
    });

    expect(result.status).toBe(0);
    expect(result.execArgs).toBe("");
    expect(result.findings).toEqual([
      expect.stringMatching(
        /^otlp-grpc-unchecked\|SKIP\|nginx\|Could not read the Service oneuptime-nginx, so its OTLP over gRPC port was not checked/,
      ),
    ]);
  });

  test("passes custom port, PROXY protocol and HTTP/2 flags (last env entry winning) to the in-pod node script", async () => {
    const result = await runCheckShell({
      release: "ou",
      namespace: "prod",
      context: "staging",
      otlpPort: "14317",
      deploymentEnv: [
        "NGINX_PROXY_PROTOCOL=false",
        "NGINX_PROXY_PROTOCOL=true",
        "NGINX_HTTP2=on",
        "NGINX_HTTP2=OFF",
      ].join("\n"),
      execOutput:
        "warn|otlp-grpc-http2-off|nginx|HTTP/2 is off.|Remove nginx.http2: false.\n",
    });

    expect(result.status).toBe(0);
    expect(result.execArgs).toBe(
      "oneuptime-app-abc|cluster|ou-nginx|14317|ou|prod|kubectl --context staging|true|true",
    );
    expect(result.findings).toEqual([
      "otlp-grpc-http2-off|WARN|nginx|HTTP/2 is off.|Remove nginx.http2: false.",
    ]);
  });

  test("records no finding when the in-pod probe answers ok", async () => {
    const result = await runCheckShell({
      otlpPort: "4317",
      execOutput:
        "ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.|\n",
    });

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      "OK    OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317",
    );
    expect(result.findings).toEqual([]);
  });

  test("when the Service has an external address and node is absent, prints an info line and adds no finding", async () => {
    const result = await runCheckShell({
      otlpPort: "4317",
      externalAddresses: "203.0.113.7 ",
      withNode: false,
      execOutput:
        "ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317.|\n",
    });

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      "node is not installed on this computer, so OTLP over gRPC at 203.0.113.7:4317 was not checked from here.",
    );
    expect(result.findings).toEqual([]);
  });

  test("when the Service has an external address and node is installed, checks it from this computer (passing and failing)", async () => {
    const grpc = createGrpcServer("16");
    const live = await listen(grpc.server);

    try {
      const okRun = await runCheckShell({
        otlpPort: String(live.port),
        externalAddresses: live.address,
        withNode: true,
        execOutput:
          "ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx.|\n",
      });

      expect(okRun.status).toBe(0);
      expect(okRun.stdout).toContain(
        `OK    From this computer, OTLP over gRPC without TLS answers at ${live.address}:${live.port} (oneuptime-nginx): grpc-status 16 UNAUTHENTICATED.`,
      );
      expect(okRun.findings).toEqual([]);
    } finally {
      await close(grpc.server);
    }

    // Closed port: warns with otlp-grpc-unreachable-from-here.
    const closedServer = net.createServer();
    const closed = await listen(closedServer);

    await close(closedServer);

    const failRun = await runCheckShell({
      otlpPort: String(closed.port),
      externalAddresses: closed.address,
      withNode: true,
      deploymentEnv: "NGINX_PROXY_PROTOCOL=true\n",
      execOutput:
        "ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx.|\n",
    });

    expect(failRun.status).toBe(0);
    expect(failRun.findings).toHaveLength(1);
    expect(failRun.findings[0]).toContain(
      `otlp-grpc-unreachable-from-here|WARN|nginx|From this computer, nothing answers OTLP over gRPC at ${closed.address}:${closed.port}`,
    );
    expect(failRun.findings[0]).toContain("With nginx.proxyProtocol.enabled");
  });

  test("does not run a redundant external check when in-cluster already reported otlp-grpc-http2-off", async () => {
    const closedServer = net.createServer();
    const closed = await listen(closedServer);

    await close(closedServer);

    const result = await runCheckShell({
      otlpPort: String(closed.port),
      externalAddresses: closed.address,
      withNode: true,
      deploymentEnv: "NGINX_HTTP2=off\n",
      execOutput:
        "warn|otlp-grpc-http2-off|nginx|HTTP/2 is off.|Remove nginx.http2: false.\n",
    });

    expect(result.findings).toEqual([
      "otlp-grpc-http2-off|WARN|nginx|HTTP/2 is off.|Remove nginx.http2: false.",
    ]);
  });

  test("when ACCESS_EXEC=no or no app pod runs, skips in-cluster exec without duplicating findings and still checks external address", async () => {
    const grpc = createGrpcServer("16");
    const live = await listen(grpc.server);

    try {
      const noExec = await runCheckShell({
        otlpPort: String(live.port),
        externalAddresses: live.address,
        accessExec: "no",
        withNode: true,
      });

      expect(noExec.execArgs).toBe("");
      expect(noExec.stdout).toContain(
        "SKIP  Not checked: Kubernetes does not let you exec into pods in oneuptime.",
      );
      expect(noExec.stdout).toContain(
        `OK    From this computer, OTLP over gRPC without TLS answers at ${live.address}:${live.port}`,
      );
      expect(noExec.findings).toEqual([]);

      const noPod = await runCheckShell({
        otlpPort: String(live.port),
        externalAddresses: live.address,
        appPod: "",
        withNode: true,
      });

      expect(noPod.execArgs).toBe("");
      expect(noPod.stdout).toContain("No running app pod");
      expect(noPod.stdout).toContain(
        `OK    From this computer, OTLP over gRPC without TLS answers at ${live.address}:${live.port}`,
      );
      expect(noPod.findings).toEqual([]);
    } finally {
      await close(grpc.server);
    }
  });

  test("records SKIP otlp-grpc-unchecked when exec fails for a non-RBAC reason", async () => {
    const result = await runCheckShell({
      otlpPort: "4317",
      execError: "Error from server: error dialing backend: i/o timeout\n",
      execStatus: 1,
    });

    expect(result.findings).toEqual([
      expect.stringMatching(
        /^otlp-grpc-unchecked\|SKIP\|nginx\|Could not run oneuptime in the app pod oneuptime-app-abc/,
      ),
    ]);
  });

  test("runs after check_ingress in diagnose.sh's main flow, and not under --scheduled", () => {
    const main = SOURCE.slice(SOURCE.lastIndexOf("\ndiscover\n"));
    const scheduled = SOURCE.slice(
      SOURCE.indexOf("run_scheduled_checks()"),
      SOURCE.indexOf("# Main"),
    );

    expect(main).toContain("\ncheck_ingress\ncheck_otlp_grpc\nprint_summary\n");
    expect(scheduled).not.toContain("check_otlp_grpc");
  });
});

describe("diagnose.sh end-to-end with FakeKubectl (#13104)", () => {
  const clusterWithOtlpGrpc = (options) => {
    const given = options || {};
    const cluster = healthyCluster();

    cluster.services = [
      {
        apiVersion: "v1",
        kind: "Service",
        metadata: { name: "oneuptime-nginx", namespace: "oneuptime" },
        spec: {
          type: given.serviceType || "ClusterIP",
          ports: given.closePort
            ? [{ name: "oneuptime-http", port: 80 }]
            : [
                { name: "oneuptime-http", port: 80 },
                { name: "otlp-grpc", port: given.port || 4317 },
              ],
        },
        status: given.externalIp
          ? { loadBalancer: { ingress: [{ ip: given.externalIp }] } }
          : {},
      },
    ];
    cluster.deployments = [
      {
        apiVersion: "apps/v1",
        kind: "Deployment",
        metadata: { name: "oneuptime-nginx", namespace: "oneuptime" },
        spec: {
          template: {
            spec: {
              containers: [
                {
                  name: "oneuptime-nginx",
                  env: given.nginxEnv || [{ name: "NGINX_HTTP2", value: "on" }],
                },
              ],
            },
          },
        },
      },
    ];
    if (given.otlpExecStdout !== undefined) {
      cluster.exec.push({
        pod: "^oneuptime-app-",
        command: "otlpGrpcModule",
        stdout: given.otlpExecStdout,
      });
    }

    return cluster;
  };

  test("healthy OTLP over gRPC port produces OK line and no findings (--json valid, --quiet empty)", () => {
    const cluster = clusterWithOtlpGrpc({
      otlpExecStdout:
        "ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.|\n",
    });
    const jsonRun = runDiagnose(cluster, ["--json"]);
    const report = JSON.parse(jsonRun.stdout);

    expect(jsonRun.status).toBe(0);
    expect(jsonRun.unanswered).toBe("");
    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.findings).toEqual([]);
    expect(jsonRun.report).toContain("== OTLP over gRPC ==");
    expect(jsonRun.report).toContain("grpc-status 16 UNAUTHENTICATED");

    const quietRun = runDiagnose(cluster, ["--quiet"]);

    expect(quietRun.status).toBe(0);
    expect(quietRun.stdout).toBe("");
  });

  test("closed otlp-grpc port reports nothing and skips exec", () => {
    const cluster = clusterWithOtlpGrpc({ closePort: true });
    const result = runDiagnose(cluster, ["--json"]);
    const report = JSON.parse(result.stdout);

    expect(result.status).toBe(0);
    expect(result.unanswered).toBe("");
    expect(report.findings).toEqual([]);
    expect(result.report).toContain("nginx.ports.otlpGrpc is closed");
  });

  const busybox = which("busybox");

  (busybox ? test : test.skip)(
    "runs cleanly under BusyBox userland with a failing OTLP over gRPC port",
    () => {
      const cluster = clusterWithOtlpGrpc({
        nginxEnv: [{ name: "NGINX_PROXY_PROTOCOL", value: "true" }],
        otlpExecStdout:
          "warn|otlp-grpc-unreachable|nginx|Nothing answers OTLP over gRPC at oneuptime-nginx:4317, which the Service oneuptime-nginx publishes as nginx.ports.otlpGrpc (ECONNREFUSED): exporters that send OTLP over gRPC get nothing through.|Check that the gateway pods are running.\n",
      });
      const host = runDiagnose(cluster, ["--json"]);
      const bb = runDiagnose(cluster, ["--json"], { userland: "busybox" });

      expect(bb.status).toBe(0);
      expect(bb.unanswered).toBe("");
      expect(JSON.parse(bb.stdout).findings).toEqual(
        JSON.parse(host.stdout).findings,
      );
      expect(JSON.parse(bb.stdout).findings[0].id).toBe(
        "otlp-grpc-unreachable",
      );
    },
  );
});

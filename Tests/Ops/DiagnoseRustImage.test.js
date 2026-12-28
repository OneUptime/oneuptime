"use strict";

/**
 * HelmChart/Public/diagnose.sh against the distroless Rust app image (#14270):
 *
 *   - The Rust app image ships `/usr/local/bin/oneuptime` and neither `node`
 *     nor `printenv`.
 *   - In-pod checks (`check_server_findings`, `check_external_address`,
 *     `ADDRESS_CHECK`, `check_otlp_grpc`, `bundle_from_app`) run
 *     `oneuptime in-container <subcommand>` first and fall back to `node -e`
 *     only when `oneuptime` is missing from the container (older Node.js images).
 *   - The Rust server keeps its background jobs in PostgreSQL, so Valkey is
 *     asked for the queues of BullMQ, and a queue Valkey of their own is looked
 *     for, only beside a Node.js image. The pod env vars this takes
 *     (`VALKEY_QUEUE_*`, `APP_ROLE`, `RECEIVES_INGRESS_TRAFFIC`,
 *     `DISABLE_QUEUE_WORKERS`, `WORKER_QUEUES`) are read from the Pod spec via
 *     `kubectl get pod -o jsonpath`, not from the container.
 */

const { spawnSync } = require("child_process");
const { healthyCluster, podOf, runDiagnose } = require("./Utils/FakeKubectl");
const { reportProblemsOf } = require("./Utils/DoctorReportSchema");

const MISSING_BINARY = (binary) => {
  return `OCI runtime exec failed: exec failed: unable to start container process: exec: "${binary}": executable file not found in $PATH: unknown\ncommand terminated with exit code 126\n`;
};

const which = (tool) => {
  return spawnSync("bash", ["--norc", "-c", `command -v ${tool}`], {
    encoding: "utf8",
  }).stdout.trim();
};

const callsOf = (result) => {
  return result.calls.split("\n").filter(Boolean);
};

const QUEUE_VALKEY = [
  { name: "VALKEY_QUEUE_HOST", value: "queue-valkey.internal" },
  { name: "VALKEY_QUEUE_PORT", value: "6380" },
];

// A cluster whose app and worker pods run an older Node.js image.
const nodeCluster = (appEnv) => {
  const cluster = healthyCluster();
  podOf(cluster, "oneuptime-app-").spec.containers[0].env = appEnv;
  return cluster;
};

// BullMQ's queues in Valkey, with 1500 jobs waiting in each.
const withBullQueues = (cluster, queues) => {
  cluster.exec.unshift(
    {
      pod: "^oneuptime-valkey-",
      command: "--scan --pattern bull:\\*:wait",
      stdout: queues
        .map((queue) => {
          return `bull:${queue}:wait\n`;
        })
        .join(""),
    },
    ...queues.map((queue) => {
      return {
        pod: "^oneuptime-valkey-",
        command: `LLEN bull:${queue}:wait`,
        stdout: "1500\n",
      };
    }),
  );
  return cluster;
};

// A cluster whose app and worker pods run the distroless Rust image:
// `oneuptime` is present, and neither `node` nor `printenv` exists.
const distrolessRustCluster = (options) => {
  const given = options || {};
  const cluster = healthyCluster();
  const app = podOf(cluster, "oneuptime-app-");

  if (given.appEnv) {
    app.spec.containers[0].env = given.appEnv;
  }

  // Add the nginx Service and Deployment with the OTLP over gRPC port open so
  // check_otlp_grpc exercises its in-pod check too.
  cluster.services = [
    {
      apiVersion: "v1",
      kind: "Service",
      metadata: { name: "oneuptime-nginx", namespace: "oneuptime" },
      spec: {
        type: "ClusterIP",
        ports: [
          { name: "oneuptime-http", port: 80 },
          { name: "otlp-grpc", port: 4317 },
        ],
      },
      status: {},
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
                env: [{ name: "NGINX_HTTP2", value: "on" }],
              },
            ],
          },
        },
      },
    },
  ];

  // Strip the legacy Node.js rules for the app/worker pods and replace with
  // distroless Rust rules: `oneuptime in-container ...` answers, while `node`
  // and `printenv` fail with exit 126 (executable file not found).
  cluster.exec = cluster.exec.filter((rule) => {
    return (
      rule.command !== "^oneuptime " &&
      rule.command !== "admin/health/doctor" &&
      rule.command !== "custom-domain-readiness" &&
      rule.command !== "^printenv "
    );
  });

  cluster.exec.unshift(
    {
      pod: "^oneuptime-app-",
      command: "^oneuptime in-container server-findings ",
      stdout:
        given.serverFindingsStdout === undefined
          ? "VERSION|18.7.0\nPROOF|proof-token-123\nok|PostgreSQL|PostgreSQL is ready.|\n"
          : given.serverFindingsStdout,
    },
    {
      pod: "^oneuptime-app-",
      command: "^oneuptime in-container external-address ",
      stdout:
        "HOST|oneuptime.example.com|https\nok|Address|oneuptime.example.com resolves to 203.0.113.10 inside the cluster.|\nok|HTTPS|The certificate for oneuptime.example.com is valid.|\nok|Address|From inside the cluster, https://oneuptime.example.com reaches this OneUptime.|address-reaches\n",
    },
    {
      pod: "^oneuptime-app-",
      command: "^oneuptime in-container address-check$",
      stdout: "OK|WebSocket upgrade works through the proxy.\n",
    },
    {
      pod: "^oneuptime-app-",
      command: "^oneuptime in-container otlp-grpc ",
      stdout:
        "ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.|\n",
    },
    {
      pod: "^oneuptime-app-",
      command: "^oneuptime in-container diagnose-bundle$",
      stdout:
        'BUNDLE\n{"app":"ok"}\nDOCTOR\n{"version":"18.7.0","findings":[]}\n',
    },
    {
      pod: "^oneuptime-(app|worker)-",
      command: "^node ",
      stderr: MISSING_BINARY("node"),
      exit: 126,
    },
    {
      pod: "^oneuptime-(app|worker)-",
      command: "^printenv ",
      stderr: MISSING_BINARY("printenv"),
      exit: 126,
    },
  );

  return cluster;
};

describe("diagnose.sh on the distroless Rust app image (#14270)", () => {
  test("runs server-findings, external-address, address-check, and otlp-grpc via oneuptime in-container without calling node or printenv", () => {
    const cluster = distrolessRustCluster();
    const result = runDiagnose(cluster, ["--json"]);
    const report = JSON.parse(result.stdout);
    const calls = callsOf(result);

    expect(result.status).toBe(0);
    expect(result.unanswered).toBe("");
    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.findings).toEqual([]);
    expect(result.report).toContain("info  OneUptime 18.7.0");
    expect(result.report).toContain("grpc-status 16 UNAUTHENTICATED");
    expect(result.report).not.toContain("Could not run");

    expect(
      calls.some((call) => {
        return / exec oneuptime-app-\S+ -- oneuptime in-container server-findings /.test(
          call,
        );
      }),
    ).toBe(true);
    expect(
      calls.some((call) => {
        return / exec oneuptime-app-\S+ -- oneuptime in-container external-address proof-token-123$/.test(
          call,
        );
      }),
    ).toBe(true);
    expect(
      calls.some((call) => {
        return / exec oneuptime-app-\S+ -- oneuptime in-container address-check$/.test(
          call,
        );
      }),
    ).toBe(true);
    expect(
      calls.some((call) => {
        return / exec oneuptime-app-\S+ -- oneuptime in-container otlp-grpc cluster oneuptime-nginx 4317 /.test(
          call,
        );
      }),
    ).toBe(true);
    expect(
      calls.some((call) => {
        return / exec oneuptime-(app|worker)-\S+ -- (node|printenv) /.test(
          call,
        );
      }),
    ).toBe(false);
  });

  test("collects bundle.json and doctor.json with oneuptime in-container diagnose-bundle under --bundle", () => {
    const cluster = distrolessRustCluster();
    const result = runDiagnose(cluster, ["--bundle"]);
    const calls = callsOf(result);

    expect(result.status).toBe(0);
    expect(result.unanswered).toBe("");
    expect(result.archives).toHaveLength(1);
    const entryPaths = result.archives[0].entries.map((entry) => {
      return entry.path;
    });

    expect(
      entryPaths.some((entryPath) => {
        return entryPath.endsWith("/bundle.json");
      }),
    ).toBe(true);
    expect(
      entryPaths.some((entryPath) => {
        return entryPath.endsWith("/doctor.json");
      }),
    ).toBe(true);
    expect(
      calls.some((call) => {
        return / exec oneuptime-app-\S+ -- oneuptime in-container diagnose-bundle$/.test(
          call,
        );
      }),
    ).toBe(true);
    expect(
      calls.some((call) => {
        return / exec oneuptime-app-\S+ -- node /.test(call);
      }),
    ).toBe(false);
  });

  test.each([
    ["when the app pod can be asked", false],
    ["when exec into pods is refused", true],
  ])(
    "says nothing of a queue Valkey or of BullMQ's queues, whose jobs are in PostgreSQL, %s",
    (_when, refused) => {
      const cluster = withBullQueues(
        distrolessRustCluster({
          appEnv: QUEUE_VALKEY,
          // Unanswered, so check_valkey looks for itself.
          serverFindingsStdout:
            "SKIP|Could not ask OneUptime how it is: test skip.|Fix.\n",
        }),
        ["Worker"],
      );

      if (refused) {
        cluster.refused.push("create pods/exec");
      }

      const result = runDiagnose(cluster, ["--json"]);

      expect(result.report).not.toContain("Queue Valkey");
      expect(result.report).not.toContain("bull:");
      expect(
        callsOf(result).filter((call) => {
          return call.includes("bull:");
        }),
      ).toEqual([]);
      expect(
        JSON.parse(result.stdout).findings.filter((finding) => {
          return finding.id === "queue-backlog";
        }),
      ).toEqual([]);
    },
  );

  test("reads VALKEY_QUEUE_HOST and VALKEY_QUEUE_PORT of a Node.js image from the Pod spec via jsonpath without calling printenv", () => {
    const result = runDiagnose(nodeCluster(QUEUE_VALKEY), ["--json"]);
    const calls = callsOf(result);

    expect(result.status).toBe(0);
    expect(result.unanswered).toBe("");
    expect(result.report).toContain(
      "Split Queue Valkey configured (VALKEY_QUEUE_HOST=queue-valkey.internal:6380)",
    );
    expect(
      calls.some((call) => {
        return / get pod oneuptime-app-\S+ -o jsonpath=/.test(call);
      }),
    ).toBe(true);
    expect(
      calls.some((call) => {
        return / printenv /.test(call);
      }),
    ).toBe(false);
  });

  test("reads DISABLE_QUEUE_WORKERS and WORKER_QUEUES of a Node.js image from the Pod spec to attribute queue backlogs to worker and criticalWorker tiers", () => {
    const cluster = withBullQueues(
      nodeCluster([
        { name: "DISABLE_QUEUE_WORKERS", value: "true" },
        { name: "WORKER_QUEUES", value: "-critical" },
      ]),
      ["WorkerCritical", "Telemetry"],
    );

    // Server findings unanswered so check_valkey reports queue depths itself.
    cluster.exec.find((rule) => {
      return rule.command === "admin/health/doctor";
    }).stdout = "SKIP|Could not ask OneUptime how it is: test skip.|Fix.\n";

    const result = runDiagnose(cluster, ["--json"]);
    const report = JSON.parse(result.stdout);
    const queueFindings = report.findings.filter((finding) => {
      return finding.id === "queue-backlog";
    });
    const criticalFinding = queueFindings.find((finding) => {
      return finding.title.includes("WorkerCritical");
    });
    const workerFinding = queueFindings.find((finding) => {
      return finding.title.includes("Telemetry");
    });

    expect(result.unanswered).toBe("");
    expect(criticalFinding).toBeDefined();
    expect(criticalFinding.fix).toContain("criticalWorker.replicaCount");
    expect(workerFinding).toBeDefined();
    expect(workerFinding.fix).toContain("worker.replicaCount");
    expect(workerFinding.fix).not.toContain("app.replicaCount");
    expect(
      callsOf(result).some((call) => {
        return / printenv /.test(call);
      }),
    ).toBe(false);
  });

  test("falls back once to node -e on an older Node.js app image and skips oneuptime on later checks", () => {
    const cluster = healthyCluster();
    const result = runDiagnose(cluster, ["--json"]);
    const calls = callsOf(result);
    const oneuptimeCalls = calls.filter((call) => {
      return / exec oneuptime-app-\S+ -- oneuptime /.test(call);
    });

    expect(result.status).toBe(0);
    expect(result.unanswered).toBe("");
    // Tried once in check_server_findings, remembered APP_POD_RUNTIME=node.
    expect(oneuptimeCalls).toHaveLength(1);
    expect(oneuptimeCalls[0]).toContain(
      "oneuptime in-container server-findings",
    );
    expect(
      calls.some((call) => {
        return / exec oneuptime-app-\S+ -- node -e /.test(call);
      }),
    ).toBe(true);
  });

  const busybox = which("busybox");

  (busybox ? test : test.skip)(
    "runs cleanly under BusyBox userland against a distroless Rust app pod",
    () => {
      const cluster = distrolessRustCluster();
      const host = runDiagnose(cluster, ["--json"]);
      const bb = runDiagnose(cluster, ["--json"], { userland: "busybox" });

      expect(bb.status).toBe(0);
      expect(bb.unanswered).toBe("");
      expect(JSON.parse(bb.stdout).findings).toEqual(
        JSON.parse(host.stdout).findings,
      );
    },
  );

  (busybox ? test : test.skip)(
    "reads the Pod spec of a Node.js image under BusyBox userland",
    () => {
      const bb = runDiagnose(nodeCluster(QUEUE_VALKEY), ["--json"], {
        userland: "busybox",
      });

      expect(bb.report).toContain(
        "Split Queue Valkey configured (VALKEY_QUEUE_HOST=queue-valkey.internal:6380)",
      );
    },
  );
});

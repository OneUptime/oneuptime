"use strict";

/**
 * A stock Helm install (no `scale:` profile, nothing set in a service's
 * resources) ran every pod but Valkey's BestEffort (#12133): scheduled with
 * nothing reserved, evicted first when its node ran short of memory, never a
 * reason for the cluster autoscaler to add a node, unmeasurable by a CPU
 * autoscaler, and each Node.js heap sized to 8096 MB whatever the node had.
 *
 * The chart now gives each such service the requests, and each Node.js
 * service the memory limit, of oneuptime.stockResources. These tests render
 * the whole chart and hold every container to it: requests on every
 * container, a memory limit on every Node.js container its heap fits under,
 * no BestEffort pod, no CPU limit and no memory limit for the databases, and
 * requests a KinD node of a 4-CPU CI runner has room for. A scale profile, or
 * anything set in a service's resources, replaces them whole.
 * HelmChart/Public/oneuptime/tests/stock-resources_test.yaml holds each
 * service's values, and HelmChart/Tests/index.sh reads the QoS class the
 * cluster gives each pod.
 *
 * ClamAV and the test server, which a stock install can turn on, were left
 * BestEffort (#12530); they now get theirs too, and keep them under a scale
 * profile, which sizes neither.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { REPO_ROOT } = require("./Utils/ComposePorts");

const MIB = 1024 * 1024;
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const CONFIGURATION_DOC = path.join(CHART, "docs", "configuration.md");
const WORKLOADS = new Set([
  "Deployment",
  "StatefulSet",
  "DaemonSet",
  "Job",
  "CronJob",
]);

/*
 * The OneUptime images that run Node.js, by repository name; each sizes its
 * heap to its memory limit with the rule of its package.json start script.
 * Their init containers run a shell loop, not Node.js. Home runs the Rust
 * `oneuptime-home` binary, and the ingress (nginx) its Rust certificate
 * sidecar, `oneuptime-ingress`: neither is a Node.js image.
 */
const NODE_IMAGES = new Set(["app", "probe", "runner", "test-server"]);
// Node.js server packages whose start script still holds the cgroup heap rule
// (App, Home, Probe, Runner, and Nginx sidecar are all native Rust binaries now).
const NODE_PACKAGES = ["TestServer"];

// What a stock install can turn on without a profile.
const OPT_INS = {
  worker: { enabled: true },
  criticalWorker: { enabled: true },
  telemetryWriter: { enabled: true },
  ingest: { enabled: true },
  pgbouncer: { enabled: true },
  clamav: { enabled: true },
  testServer: { enabled: true },
};

// What ClamAV and the test server get, with or without a profile (#12530).
const UNPROFILED = {
  "oneuptime-clamav": {
    requests: { cpu: "100m", memory: "1536Mi" },
    limits: { memory: "4Gi" },
  },
  "oneuptime-test-server": {
    requests: { cpu: "50m", memory: "128Mi" },
    limits: { memory: "1Gi" },
  },
};

const PROFILES = ["small", "medium", "large", "petabyte"];

// --- Kubernetes quantities ---------------------------------------------------

const BINARY = { Ki: 1024, Mi: MIB, Gi: 1024 * MIB, Ti: 1024 * 1024 * MIB };
const DECIMAL = { k: 1e3, M: 1e6, G: 1e9, T: 1e12 };

function cpuOf(quantity) {
  if (quantity === undefined || quantity === null) {
    return 0;
  }

  const text = String(quantity);

  return text.endsWith("m") ? Number(text.slice(0, -1)) / 1000 : Number(text);
}

function bytesOf(quantity) {
  if (quantity === undefined || quantity === null) {
    return 0;
  }

  const match = /^(\d+(?:\.\d+)?)(Ki|Mi|Gi|Ti|k|M|G|T)?$/.exec(
    String(quantity),
  );

  if (!match) {
    throw new Error(`Not a memory quantity: ${quantity}`);
  }

  const unit = match[2];

  return Number(match[1]) * (unit ? BINARY[unit] || DECIMAL[unit] : 1);
}

// --- Rendering ---------------------------------------------------------------

const HELM = spawnSync("helm", ["version", "--short"], { encoding: "utf8" });
const HELM_MISSING = Boolean(HELM.error) || HELM.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The chart's stock resources were not rendered: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

const rendered = new Map();

/*
 * The workloads of the chart rendered with these values: kind, name,
 * replicas and pod spec of each.
 */
function render(values = {}) {
  const key = JSON.stringify(values);

  if (rendered.has(key)) {
    return rendered.get(key);
  }

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "stock-resources-"));
  const file = path.join(dir, "values.json");

  try {
    fs.writeFileSync(file, JSON.stringify(values));

    const result = spawnSync(
      "helm",
      [
        "template",
        "oneuptime",
        CHART,
        "--namespace",
        "oneuptime",
        "--values",
        file,
      ],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    expect({
      status: result.status,
      error: result.status === 0 ? "" : result.stderr,
    }).toEqual({ status: 0, error: "" });

    const workloads = yaml
      .loadAll(result.stdout)
      .filter((document) => {
        return document && WORKLOADS.has(document.kind);
      })
      .map((document) => {
        const template =
          document.kind === "CronJob"
            ? document.spec.jobTemplate.spec.template
            : document.spec.template;

        return {
          kind: document.kind,
          name: document.metadata.name,
          replicas:
            document.kind === "Deployment" || document.kind === "StatefulSet"
              ? document.spec.replicas ?? 1
              : 1,
          pod: template.spec,
        };
      });

    rendered.set(key, workloads);

    return workloads;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function containersOf(workload) {
  return [
    ...(workload.pod.initContainers || []).map((container) => {
      return { ...container, init: true };
    }),
    ...(workload.pod.containers || []).map((container) => {
      return { ...container, init: false };
    }),
  ];
}

function where(workload, container) {
  return `${workload.kind}/${workload.name} ${container.init ? "init " : ""}${container.name}`;
}

function isNode(container) {
  if (container.init) {
    return false;
  }

  const repository = String(container.image).split("/").pop().split(":")[0];

  return NODE_IMAGES.has(repository);
}

function find(workloads, name) {
  const workload = workloads.find((candidate) => {
    return candidate.name === name;
  });

  expect({ name, rendered: Boolean(workload) }).toEqual({
    name,
    rendered: true,
  });

  return workload;
}

// --- What Kubernetes makes of a pod's resources ------------------------------

// A container's request for a resource: what it requests, or its limit.
function requestOf(container, resource) {
  const resources = container.resources || {};
  const requested = (resources.requests || {})[resource];
  const limited = (resources.limits || {})[resource];
  const quantity = requested ?? limited;

  return resource === "cpu" ? cpuOf(quantity) : bytesOf(quantity);
}

/*
 * The QoS class the kubelet gives the pod
 * (https://kubernetes.io/docs/concepts/workloads/pods/pod-qos/), from CPU and
 * memory, init containers included.
 */
function qosOf(workload) {
  let any = false;
  let guaranteed = true;

  for (const container of containersOf(workload)) {
    const requests = (container.resources || {}).requests || {};
    const limits = (container.resources || {}).limits || {};

    for (const resource of ["cpu", "memory"]) {
      const parse = resource === "cpu" ? cpuOf : bytesOf;

      if (requests[resource] !== undefined || limits[resource] !== undefined) {
        any = true;
      }

      if (
        limits[resource] === undefined ||
        (requests[resource] !== undefined &&
          parse(requests[resource]) !== parse(limits[resource]))
      ) {
        guaranteed = false;
      }
    }
  }

  if (!any) {
    return "BestEffort";
  }

  return guaranteed ? "Guaranteed" : "Burstable";
}

/*
 * What the scheduler reserves for one pod: its containers' requests together,
 * or its largest init container's, whichever is more.
 */
function podRequest(workload, resource) {
  const containers = containersOf(workload);
  const running = containers
    .filter((container) => {
      return !container.init;
    })
    .reduce((total, container) => {
      return total + requestOf(container, resource);
    }, 0);
  const initializing = Math.max(
    0,
    ...containers
      .filter((container) => {
        return container.init;
      })
      .map((container) => {
        return requestOf(container, resource);
      }),
  );

  return Math.max(running, initializing);
}

// --- The images' heap rule ---------------------------------------------------

function envOf(container) {
  return Object.fromEntries(
    (container.env || []).map((entry) => {
      return [entry.name, entry.value];
    }),
  );
}

/*
 * The heap in MB a Node.js image gives itself under this memory limit, as
 * its start script computes it: three quarters of the limit in MiB, at least
 * 256, at most NODE_MAX_HEAP_MB (at least 256) or else 8096.
 */
function heapOf(limitBytes, env) {
  let heap = Math.floor((Math.floor(limitBytes / MIB) * 3) / 4);

  heap = Math.max(heap, 256);

  const ceiling = /^\d{1,7}$/.test(String(env.NODE_MAX_HEAP_MB ?? ""))
    ? Math.max(Number(env.NODE_MAX_HEAP_MB), 256)
    : 8096;

  return Math.min(heap, ceiling);
}

describe("the heap rule these tests apply", () => {
  test.each(NODE_PACKAGES)("is the start script's of %s", (name) => {
    const start = JSON.parse(
      fs.readFileSync(
        path.join(REPO_ROOT, "packages", name, "package.json"),
        "utf8",
      ),
    ).scripts.start;

    expect(start).toMatch(/^heap=8096; /);
    expect(start).toContain("heap=$((limit / 1048576 * 3 / 4))");
    expect(start).toContain("[ $heap -ge 256 ] || heap=256");
    expect(start).toContain("[ $heap -le 8096 ] || heap=8096");
    expect(start).toContain(
      "max_heap=$NODE_MAX_HEAP_MB; [ $max_heap -ge 256 ] || max_heap=256; [ $heap -le $max_heap ] || heap=$max_heap",
    );
  });

  test("gives three quarters of a limit, 256 to 8096 MB, or up to NODE_MAX_HEAP_MB", () => {
    expect(heapOf(4 * 1024 * MIB, {})).toBe(3072);
    expect(heapOf(256 * MIB, {})).toBe(256);
    expect(heapOf(64 * 1024 * MIB, {})).toBe(8096);
    expect(heapOf(64 * 1024 * MIB, { NODE_MAX_HEAP_MB: "49152" })).toBe(49152);
  });

  test("reads quantities as Kubernetes does", () => {
    expect(cpuOf("500m")).toBe(0.5);
    expect(cpuOf(2)).toBe(2);
    expect(bytesOf("1536Mi")).toBe(1536 * MIB);
    expect(bytesOf("4Gi")).toBe(4096 * MIB);
    expect(bytesOf("1G")).toBe(1e9);
  });
});

describe("the QoS class these tests compute", () => {
  function pod(...resources) {
    return {
      kind: "Deployment",
      name: "example",
      pod: {
        containers: resources.map((each, index) => {
          return { name: `c${index}`, resources: each };
        }),
      },
    };
  }

  test("is BestEffort with nothing requested or limited", () => {
    expect(qosOf(pod({}, undefined))).toBe("BestEffort");
  });

  test("is Guaranteed when every container's limits are its requests", () => {
    expect(
      qosOf(
        pod(
          { limits: { cpu: "1", memory: "1Gi" } },
          {
            requests: { cpu: "1000m", memory: "1024Mi" },
            limits: { cpu: 1, memory: "1Gi" },
          },
        ),
      ),
    ).toBe("Guaranteed");
  });

  test("is Burstable otherwise", () => {
    expect(qosOf(pod({ requests: { cpu: "100m" } }))).toBe("Burstable");
    expect(
      qosOf(pod({ requests: { memory: "1Gi" }, limits: { memory: "2Gi" } })),
    ).toBe("Burstable");
  });
});

describeWithHelm("a stock install (#12133)", () => {
  const cases = [
    ["as installed", {}],
    [
      "with the worker, the telemetry writer, ingest, PgBouncer, ClamAV and the test server on",
      OPT_INS,
    ],
  ];

  test.each(cases)(
    "requests CPU and memory in every container of every workload, %s",
    (_label, values) => {
      const missing = [];

      for (const workload of render(values)) {
        for (const container of containersOf(workload)) {
          const requests = (container.resources || {}).requests || {};

          if (requests.cpu === undefined || requests.memory === undefined) {
            missing.push(where(workload, container));
          }
        }
      }

      expect(missing).toEqual([]);
    },
  );

  test.each(cases)("runs no pod BestEffort, %s", (_label, values) => {
    const classes = render(values).map((workload) => {
      return `${workload.kind}/${workload.name}: ${qosOf(workload)}`;
    });

    expect(
      classes.filter((line) => {
        return !line.endsWith(": Burstable");
      }),
    ).toEqual([]);
  });

  test.each(cases)(
    "gives every Node.js container a memory limit its heap fits under, %s",
    (_label, values) => {
      const nodeContainers = [];

      for (const workload of render(values)) {
        for (const container of containersOf(workload).filter(isNode)) {
          const limit = ((container.resources || {}).limits || {}).memory;
          const limitBytes = bytesOf(limit);
          const heap = limit ? heapOf(limitBytes, envOf(container)) : null;

          nodeContainers.push({
            container: where(workload, container),
            limited: Boolean(limit),
            heapUnderLimit: heap !== null && heap * MIB < limitBytes,
            heapIsThreeQuarters:
              heap !== null &&
              heap === Math.floor((Math.floor(limitBytes / MIB) * 3) / 4),
            nodeOptions: envOf(container).NODE_OPTIONS ?? null,
          });
        }
      }

      // Every Node.js service the chart runs by default, at least.
      expect(nodeContainers.length).toBeGreaterThanOrEqual(5);
      expect(nodeContainers).toEqual(
        nodeContainers.map((entry) => {
          return {
            container: entry.container,
            limited: true,
            heapUnderLimit: true,
            heapIsThreeQuarters: true,
            nodeOptions: null,
          };
        }),
      );
    },
  );

  test.each(cases)(
    "gives no running container a CPU limit, %s",
    (_label, values) => {
      const limited = [];

      for (const workload of render(values)) {
        for (const container of containersOf(workload)) {
          if (
            !container.init &&
            ((container.resources || {}).limits || {}).cpu !== undefined
          ) {
            limited.push(where(workload, container));
          }
        }
      }

      expect(limited).toEqual([]);
    },
  );

  test("gives PostgreSQL and ClickHouse requests and no limit", () => {
    const workloads = render();

    for (const name of [
      "oneuptime-postgresql",
      "oneuptime-clickhouse-shard0",
    ]) {
      const container = find(workloads, name).pod.containers[0];

      expect({ name, resources: container.resources }).toEqual({
        name,
        resources: {
          requests: expect.objectContaining({
            cpu: expect.anything(),
            memory: expect.anything(),
          }),
        },
      });
    }
  });

  /*
   * A KinD node on a GitHub-hosted runner has 4 CPUs, and its control plane,
   * CNI and DNS request about 1 CPU, an ingress controller and a Gateway
   * another third: HelmChart/Tests/index.sh installs the chart there, at the
   * size it chooses for such a node, and waits for every pod to be ready.
   */
  test.each([
    ["of its own accord", {}],
    ["at size small", { scale: "small" }],
  ])(
    "requests about 2 CPUs and 4 to 5 GiB in all %s, which a KinD node on a 4-CPU runner has room for",
    (_, values) => {
      const workloads = render(values);
      const cpu = workloads.reduce((total, workload) => {
        return total + podRequest(workload, "cpu") * workload.replicas;
      }, 0);
      const memory = workloads.reduce((total, workload) => {
        return total + podRequest(workload, "memory") * workload.replicas;
      }, 0);

      expect(cpu).toBeGreaterThanOrEqual(1.75);
      expect(cpu).toBeLessThanOrEqual(2.5);
      expect(memory / (1024 * MIB)).toBeGreaterThanOrEqual(3.5);
      expect(memory / (1024 * MIB)).toBeLessThanOrEqual(5);
    },
  );

  test("replaces the stock resources whole with what is set, a request alone included", () => {
    const app = find(
      render({ app: { resources: { requests: { cpu: "2" } } } }),
      "oneuptime-app",
    );

    expect(app.pod.containers[0].resources).toEqual({ requests: { cpu: "2" } });
  });

  test("renders no resources for a service set to `requests: {}`, as before", () => {
    const nginx = find(
      render({ nginx: { resources: { requests: {} } } }),
      "oneuptime-nginx",
    );

    expect(nginx.pod.containers[0].resources).toEqual({ requests: {} });
  });

  test("gives ClamAV a memory limit twice what its signatures took while it reloaded them, and the test server a small request", () => {
    const workloads = render(OPT_INS);

    for (const [name, resources] of Object.entries(UNPROFILED)) {
      expect({
        name,
        resources: find(workloads, name).pod.containers[0].resources,
      }).toEqual({ name, resources });
    }

    // clamd held 952 MiB of signatures, and 1903 MiB while it reloaded them.
    expect(bytesOf(UNPROFILED["oneuptime-clamav"].limits.memory)).toBe(
      4096 * MIB,
    );
    expect(
      bytesOf(UNPROFILED["oneuptime-clamav"].limits.memory),
    ).toBeGreaterThanOrEqual(2 * 1903 * MIB);
    expect(
      bytesOf(UNPROFILED["oneuptime-clamav"].requests.memory),
    ).toBeGreaterThan(952 * MIB);
  });
});

describeWithHelm("each scale profile", () => {
  test.each(PROFILES)(
    "%s keeps its own resources, CPU limits and all, and runs no pod BestEffort",
    (scale) => {
      const workloads = render({ scale });
      const nodeContainers = [];

      for (const workload of workloads) {
        expect({
          workload: `${workload.kind}/${workload.name}`,
          qos: qosOf(workload) === "BestEffort" ? "BestEffort" : "not",
        }).toEqual({
          workload: `${workload.kind}/${workload.name}`,
          qos: "not",
        });

        for (const container of containersOf(workload).filter(isNode)) {
          const limits = (container.resources || {}).limits || {};

          nodeContainers.push({
            container: where(workload, container),
            // The stock resources set no CPU limit; every profile does.
            cpuLimit: limits.cpu !== undefined,
            memoryLimit: limits.memory !== undefined,
          });
        }
      }

      expect(nodeContainers).toEqual(
        nodeContainers.map((entry) => {
          return {
            container: entry.container,
            cpuLimit: true,
            memoryLimit: true,
          };
        }),
      );
    },
  );

  test.each(PROFILES)(
    "%s, which sizes neither, leaves ClamAV and the test server theirs, so neither runs BestEffort",
    (scale) => {
      const workloads = render({
        scale,
        clamav: { enabled: true },
        testServer: { enabled: true },
      });

      for (const [name, resources] of Object.entries(UNPROFILED)) {
        const workload = find(workloads, name);

        expect({
          name,
          qos: qosOf(workload),
          resources: workload.pod.containers[0].resources,
        }).toEqual({ name, qos: "Burstable", resources });
      }
    },
  );
});

/*
 * The table in docs/configuration.md, "Resources", against the render: what
 * a service whose resources are empty gets.
 */
describeWithHelm(
  "the Resources table of the chart's configuration reference",
  () => {
    const WORKLOAD_OF = {
      "app.resources": "oneuptime-app",
      "nginx.resources": "oneuptime-nginx",
      "probes.<key>.resources": "oneuptime-probe-one",
      "probes.<key>.browserRunner.resources": "oneuptime-probe-one",
      "globalRunner.resources": "oneuptime-global-runner",
      "migrate.resources": "oneuptime-migrate",
      "worker.resources": "oneuptime-worker",
      "criticalWorker.resources": "oneuptime-critical-worker",
      "telemetryWriter.resources": "oneuptime-telemetry-writer",
      "ingest.resources": "oneuptime-ingest",
      "pgbouncer.resources": "oneuptime-pgbouncer",
      "clamav.resources": "oneuptime-clamav",
      "testServer.resources": "oneuptime-test-server",
      "postgresql.primary.resources": "oneuptime-postgresql",
      "clickhouse.resources": "oneuptime-clickhouse-shard0",
      "valkey.master.resources": "oneuptime-valkey",
    };

    function tableRows() {
      const doc = fs.readFileSync(CONFIGURATION_DOC, "utf8");
      const section = doc.slice(
        doc.indexOf("\n## Resources\n"),
        doc.indexOf("\n## ", doc.indexOf("\n## Resources\n") + 1),
      );

      return section
        .split("\n")
        .filter((line) => {
          return /^\| [^-]/.test(line) && !line.startsWith("| Service |");
        })
        .map((line) => {
          const cells = line
            .split("|")
            .slice(1, -1)
            .map((cell) => {
              return cell.trim();
            });

          return {
            key: cells[1].replace(/`/g, ""),
            requests: cells[2],
            limit: cells[3],
          };
        });
    }

    test("lists every service the chart gives stock resources", () => {
      expect(
        tableRows()
          .map((row) => {
            return row.key;
          })
          .sort(),
      ).toEqual(Object.keys(WORKLOAD_OF).sort());
    });

    test.each(Object.keys(WORKLOAD_OF))("states what %s renders", (key) => {
      const row = tableRows().find((candidate) => {
        return candidate.key === key;
      });
      const name = WORKLOAD_OF[key];
      const workload = render(OPT_INS).find((candidate) => {
        // The migrate Job's name carries a revision: oneuptime-migrate-1.
        return candidate.name === name || candidate.name.startsWith(`${name}-`);
      });

      expect({ key, rendered: Boolean(workload) }).toEqual({
        key,
        rendered: true,
      });

      // The browser runner is the second container of its probe's pods.
      const container =
        workload.pod.containers[key.includes(".browserRunner.") ? 1 : 0];
      const resources = container.resources || {};
      const requests = resources.requests || {};
      const limit = (resources.limits || {}).memory;

      expect({
        key,
        requests: row.requests,
        limit: row.limit,
      }).toEqual({
        key,
        requests: `${requests.cpu}, ${requests.memory}`,
        limit: limit === undefined ? "none" : limit,
      });
    });
  },
);

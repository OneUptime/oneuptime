"use strict";

/**
 * HelmChart/Public/diagnose.sh reads what explains "OneUptime is down" on
 * Kubernetes (#12812), in every pod of the namespace (ClickHouse's and
 * CloudNativePG's carry no appname label), container by container, init
 * containers too:
 *
 * - a container that cannot start (CrashLoopBackOff, an image it cannot
 *   pull, a Secret it cannot find), init containers included, is critical;
 * - a pod Running but not Ready for over five minutes is critical, with its
 *   readiness probe's last failure;
 * - a container OOM-killed in the last day is critical, whatever its restart
 *   count, and sidecars' restarts count;
 * - evicted pods, volumes that would not mount in the last hour, and the
 *   scheduler's reason for a pod it found no node for, are findings;
 * - a node that runs OneUptime's pods is critical when NotReady, a warning
 *   under memory, disk or process ID pressure;
 * - a PersistentVolumeClaim in Pending is critical, with why; and a
 *   database whose pod df cannot run in (it crashed on a full volume) has
 *   its volume read from its node's kubelet.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js).
 */

const { spawnSync } = require("child_process");

const {
  DAY,
  DIAGNOSE,
  HOUR,
  MINUTE,
  ago,
  event,
  healthyCluster,
  node,
  pod,
  podOf,
  pvc,
  runDiagnose,
  status,
  terminated,
  waiting,
} = require("./Utils/FakeKubectl");

const GIB = 1073741824;

const severities = (result) => {
  return result.findings.map((finding) => {
    return `${finding.severity} ${finding.component}`;
  });
};

// The app pod, Running and not Ready since `seconds` ago.
const appNotReadyFor = (cluster, seconds) => {
  const app = podOf(cluster, "oneuptime-app-");

  app.status.containerStatuses[0].ready = false;
  Object.assign(
    app.status.conditions.find((condition) => {
      return condition.type === "Ready";
    }),
    { status: "False", lastTransitionTime: ago(seconds) },
  );
  return app;
};

// The worker pod, held by an init container in CrashLoopBackOff.
const workerHeldByInit = (cluster) => {
  const worker = podOf(cluster, "oneuptime-worker-");

  worker.status.phase = "Pending";
  worker.status.initContainerStatuses = [
    status("wait-for-valkey", {
      state: waiting(
        "CrashLoopBackOff",
        "back-off 5m0s restarting failed container=wait-for-valkey",
      ),
      lastState: terminated("Error", 1, ago(4 * MINUTE)),
      restartCount: 6,
      ready: false,
    }),
  ];
  worker.status.containerStatuses = [
    status("oneuptime-worker", {
      state: waiting("PodInitializing"),
      ready: false,
    }),
  ];
  return worker;
};

describe("diagnose.sh's pod checks", () => {
  test("an init container in CrashLoopBackOff is critical: the pod never starts", () => {
    const cluster = healthyCluster();
    const worker = workerHeldByInit(cluster);
    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: worker.metadata.name,
        message:
          "Init container wait-for-valkey is in CrashLoopBackOff, so the pod never starts: its last run ended with exit code 1",
        action: expect.stringContaining(
          `kubectl -n oneuptime logs ${worker.metadata.name} -c wait-for-valkey --previous`,
        ),
      },
    ]);
  });

  test.each([
    [
      "ErrImagePull",
      'rpc error: code = NotFound desc = failed to pull and unpack image "docker.io/oneuptime/probe:99.0.0": not found',
      "cannot pull its image",
    ],
    [
      "ImagePullBackOff",
      'Back-off pulling image "registry.example.com/oneuptime/probe:18.4.0"',
      "cannot pull its image",
    ],
    [
      "InvalidImageName",
      'Failed to apply default image tag "oneuptime/probe:": couldn\'t parse image name',
      "cannot pull its image",
    ],
    [
      "CreateContainerConfigError",
      'secret "oneuptime-smtp" not found',
      "could not be created",
    ],
  ])(
    "a container in %s is critical, with what Kubernetes said",
    (reason, message, says) => {
      const cluster = healthyCluster();
      const probe = podOf(cluster, "oneuptime-probe-1-");

      probe.status.containerStatuses[0] = status("oneuptime-probe", {
        state: waiting(reason, message),
        ready: false,
      });

      const result = runDiagnose(cluster, []);

      expect(result.status).toBe(1);
      expect(result.findings).toEqual([
        {
          severity: "CRIT",
          component: probe.metadata.name,
          message: `Container oneuptime-probe ${says} (${reason}): ${message}`,
          action: expect.stringContaining(
            `kubectl -n oneuptime describe pod ${probe.metadata.name}`,
          ),
        },
      ]);
    },
  );

  test("a pod Running but not Ready for over five minutes is critical, with its readiness probe's last failure", () => {
    const cluster = healthyCluster();
    const app = appNotReadyFor(cluster, 12 * MINUTE);
    const about = (reason, message, last) => {
      return event({ name: app.metadata.name, reason, message, last });
    };

    cluster.events.push(
      about("Unhealthy", "Readiness probe failed: an older failure", 9 * 60),
      about(
        "Unhealthy",
        "Readiness probe failed: HTTP probe failed with statuscode: 503",
        40,
      ),
      // Its liveness probe's failure is not why it is not ready.
      about("Unhealthy", "Liveness probe failed: the latest event", 5),
    );

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: app.metadata.name,
        message:
          "Running but not Ready for 12 minutes: Readiness probe failed: HTTP probe failed with statuscode: 503",
        action: expect.stringContaining(
          `kubectl -n oneuptime logs ${app.metadata.name}`,
        ),
      },
    ]);
  });

  test("...not before five minutes are up (control)", () => {
    const cluster = healthyCluster();

    appNotReadyFor(cluster, 2 * MINUTE);

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([]);
    expect(result.status).toBe(0);
  });

  test("...and says where the probe's failure is when Kubernetes does not let it read events", () => {
    const cluster = healthyCluster();

    appNotReadyFor(cluster, HOUR);
    cluster.refused.push("list events");

    const result = runDiagnose(cluster, []);

    expect(severities(result)).toEqual([
      "CRIT oneuptime-app-6d9c7b8f5-3x9q",
      "SKIP access",
    ]);
    expect(result.findings[0].message).toBe(
      "Running but not Ready for 60 minutes: its readiness probe's failures are in its events, which Kubernetes does not let you list",
    );
  });

  test("a container OOM-killed once in the last day is critical whatever its restart count, ClickHouse's too", () => {
    const cluster = healthyCluster();
    const clickhouse = podOf(cluster, "oneuptime-clickhouse-");

    // ClickHouse's pods carry no appname label.
    expect(clickhouse.metadata.labels.appname).toBeUndefined();
    Object.assign(clickhouse.status.containerStatuses[0], {
      restartCount: 1,
      lastState: terminated("OOMKilled", 137, ago(3 * HOUR)),
    });

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: "oneuptime-clickhouse-0",
        message:
          "OOMKilled — container memory limit too low (Container clickhouse, killed 3 hours ago, restarted 1x)",
        action: expect.stringContaining(
          "Raise the container's memory limit in values.yaml",
        ),
      },
    ]);
  });

  test("...not one OOM-killed two days ago that restarted once (control)", () => {
    const cluster = healthyCluster();

    Object.assign(
      podOf(cluster, "oneuptime-clickhouse-").status.containerStatuses[0],
      {
        restartCount: 1,
        lastState: terminated("OOMKilled", 137, ago(2 * DAY)),
      },
    );

    expect(runDiagnose(cluster, []).findings).toEqual([]);
  });

  test("a sidecar's restarts count, as the first container's do", () => {
    const cluster = healthyCluster();
    const nginx = podOf(cluster, "oneuptime-nginx-");

    nginx.status.containerStatuses.push(
      status("log-shipper", {
        restartCount: 7,
        lastState: terminated("Error", 2, ago(DAY + HOUR)),
      }),
    );

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([
      {
        severity: "WARN",
        component: nginx.metadata.name,
        message: "Container log-shipper restarted 7 times (last reason: Error)",
        action: expect.stringContaining(
          `kubectl -n oneuptime logs ${nginx.metadata.name} -c log-shipper --previous`,
        ),
      },
    ]);
  });

  test("evicted pods are a warning, saying why they were evicted", () => {
    const cluster = healthyCluster();

    cluster.pods.push(
      pod({
        name: "oneuptime-ingest-6d9c7b8f5-9x9q",
        labels: { app: "oneuptime-ingest", appname: "oneuptime" },
        phase: "Failed",
        reason: "Evicted",
        message:
          "The node was low on resource: memory. Threshold quantity: 100Mi, available: 52Mi.",
      }),
    );

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([
      {
        severity: "WARN",
        component: "pods",
        message:
          "1 pod was evicted from its node: oneuptime-ingest-6d9c7b8f5-9x9q (The node was low on resource: memory. Threshold quantity: 100Mi, available: 52Mi.)",
        action: expect.stringContaining(
          "kubectl -n oneuptime delete pod --field-selector=status.phase=Failed",
        ),
      },
    ]);
  });

  test("a volume that would not mount in the last hour is critical while its pod waits for it, and an old failure is not", () => {
    const cluster = healthyCluster();
    const waitingPod = pod({
      name: "oneuptime-telemetry-writer-0",
      labels: { app: "oneuptime-telemetry-writer", appname: "oneuptime" },
      phase: "Pending",
      containers: [
        status("telemetry-writer", {
          state: waiting("ContainerCreating"),
          ready: false,
        }),
      ],
    });
    const app = podOf(cluster, "oneuptime-app-");

    cluster.pods.push(waitingPod);
    cluster.events.push(
      event({
        name: waitingPod.metadata.name,
        reason: "FailedMount",
        message:
          "Unable to attach or mount volumes: unmounted volumes=[data], unattached volumes=[]: timed out waiting for the condition",
        last: 5 * MINUTE,
      }),
      event({
        name: app.metadata.name,
        reason: "FailedMount",
        message: 'MountVolume.SetUp failed for volume "config"',
        last: 2 * HOUR,
      }),
    );

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: "oneuptime-telemetry-writer-0",
        message:
          "FailedMount 5 minutes ago: Unable to attach or mount volumes: unmounted volumes=[data], unattached volumes=[]: timed out waiting for the condition",
        action: expect.stringContaining(
          "kubectl -n oneuptime describe pod oneuptime-telemetry-writer-0",
        ),
      },
    ]);
  });

  test("a pod no node was found for quotes the scheduler, and one held by its init containers is not taken for it", () => {
    const cluster = healthyCluster();
    const unscheduled = pod({
      name: "oneuptime-worker-6d9c7b8f5-8x9q",
      labels: { app: "oneuptime-worker", appname: "oneuptime" },
      phase: "Pending",
      node: null,
      conditions: [
        {
          type: "PodScheduled",
          status: "False",
          reason: "Unschedulable",
          lastTransitionTime: ago(HOUR),
        },
      ],
    });
    const held = workerHeldByInit(cluster);

    cluster.pods.push(unscheduled);
    cluster.events.push(
      event({
        name: unscheduled.metadata.name,
        reason: "FailedScheduling",
        message:
          "0/3 nodes are available: 3 Insufficient memory. preemption: 0/3 nodes are available: 3 No preemption victims found for incoming pod.",
        asNewEvent: true,
      }),
    );

    const result = runDiagnose(cluster, []);

    expect(severities(result)).toEqual([
      "CRIT scheduler",
      `CRIT ${held.metadata.name}`,
    ]);
    expect(result.findings[0].message).toBe(
      "Pods are Pending and not scheduled: oneuptime-worker-6d9c7b8f5-8x9q (the scheduler says: 0/3 nodes are available: 3 Insufficient memory. preemption: 0/3 nodes are available: 3 No preemption victims found for incoming pod.)",
    );
  });
});

describe("diagnose.sh's node checks", () => {
  test("a node with DiskPressure that runs OneUptime's pods is a warning", () => {
    const cluster = healthyCluster();

    cluster.nodes = [node("node-1", { DiskPressure: "True" })];

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([
      {
        severity: "WARN",
        component: "node/node-1",
        message:
          "Node node-1, which runs OneUptime's pods, has DiskPressure: it evicts pods and removes images to free its disk",
        action: expect.stringContaining("kubectl describe node node-1"),
      },
    ]);
    expect(result.status).toBe(0);
  });

  test("...not one that runs none of them (control)", () => {
    const cluster = healthyCluster();

    cluster.nodes = [
      node("node-1"),
      node("node-2", { DiskPressure: "True", MemoryPressure: "True" }),
    ];

    expect(runDiagnose(cluster, []).findings).toEqual([]);
  });

  test("a NotReady node that runs them is critical, and memory pressure a warning", () => {
    const cluster = healthyCluster();

    cluster.nodes = [
      node("node-1", { Ready: "Unknown", MemoryPressure: "True" }),
    ];

    const result = runDiagnose(cluster, []);

    expect(severities(result)).toEqual([
      "CRIT node/node-1",
      "WARN node/node-1",
    ]);
    expect(result.findings[0].message).toBe(
      "Node node-1, which runs OneUptime's pods, is NotReady (Ready=Unknown)",
    );
  });

  test("nodes Kubernetes does not let it read are said, and not counted as a check that could not run", () => {
    const cluster = healthyCluster();

    cluster.refused.push("list nodes");

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([]);
    expect(result.status).toBe(0);
    expect(result.report).toContain(
      'info  The nodes\' conditions were not read: Error from server (Forbidden): nodes is forbidden: User "jane@example.com" cannot list resource "nodes" in API group "" at the cluster scope',
    );
  });
});

describe("diagnose.sh's volume checks", () => {
  test("a PersistentVolumeClaim in Pending is critical, with why", () => {
    const cluster = healthyCluster();

    cluster.pvcs.push(pvc("data-oneuptime-clickhouse-1", "Pending"));
    cluster.events.push(
      event({
        kind: "PersistentVolumeClaim",
        name: "data-oneuptime-clickhouse-1",
        reason: "ProvisioningFailed",
        message: 'storageclass.storage.k8s.io "fast" not found',
        asNewEvent: true,
      }),
    );

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: "storage",
        message:
          'PersistentVolumeClaim data-oneuptime-clickhouse-1 is Pending: storageclass.storage.k8s.io "fast" not found',
        action: expect.stringContaining("global.storageClass"),
      },
    ]);
  });

  // PostgreSQL crashed on a full volume: df cannot run in its pod.
  const fullPostgres = () => {
    const cluster = healthyCluster();
    const postgres = podOf(cluster, "oneuptime-postgresql-");

    postgres.status.containerStatuses[0] = status("postgresql", {
      state: waiting("CrashLoopBackOff", "back-off 5m0s restarting failed"),
      lastState: terminated("Error", 1, ago(MINUTE)),
      restartCount: 9,
      ready: false,
    });
    cluster.failures.push({
      match: "^-n oneuptime exec (-i )?oneuptime-postgresql-0 ",
      stderr:
        'error: unable to upgrade connection: container not found ("postgresql")',
    });
    cluster.kubeletStats = {
      "node-1": {
        node: { nodeName: "node-1" },
        pods: [
          {
            podRef: { name: "oneuptime-postgresql-0", namespace: "oneuptime" },
            volume: [
              { name: "kube-api-access", capacityBytes: 1000, usedBytes: 990 },
              {
                name: "data",
                capacityBytes: 25 * GIB,
                usedBytes: 25 * GIB - 1024,
                availableBytes: 1024,
                pvcRef: {
                  name: "data-oneuptime-postgresql-0",
                  namespace: "oneuptime",
                },
              },
            ],
          },
        ],
      },
    };
    return cluster;
  };

  test("a database whose pod df cannot run in has its volume read from its node's kubelet", () => {
    const result = runDiagnose(fullPostgres(), [], { tools: ["jq"] });

    expect(severities(result)).toEqual([
      "CRIT oneuptime-postgresql-0",
      "CRIT postgresql",
    ]);
    expect(result.findings[1].message).toBe(
      "postgresql data volume at 99% full",
    );
    expect(result.report).toContain(
      "postgresql (/var/lib/postgresql/data): data-oneuptime-postgresql-0 25G 24.9G 0G 99% (from the kubelet of node-1: df could not run in oneuptime-postgresql-0)",
    );
  });

  test.each([
    [
      "without jq",
      {},
      () => {},
      "and reading it from the kubelet of node-1 needs jq.",
    ],
    [
      "without leave to ask the kubelet",
      { tools: ["jq"] },
      (cluster) => {
        delete cluster.kubeletStats;
      },
      'and the kubelet of node-1 could not be asked: Error from server (Forbidden): nodes "node-1" is forbidden',
    ],
  ])("...and %s, says it could not tell", (what, options, change, says) => {
    const cluster = fullPostgres();

    change(cluster);

    const result = runDiagnose(cluster, [], options);

    expect(severities(result)).toEqual(["CRIT oneuptime-postgresql-0"]);
    expect(result.report).toContain(
      `SKIP  How full the postgresql volume is was not checked: df could not run in its pod oneuptime-postgresql-0, ${says}`,
    );
  });
});

describe("diagnose.sh's times", () => {
  test("reads the API server's times as JavaScript does, in bash arithmetic alone", () => {
    const times = [
      "1970-01-01T00:00:00Z",
      "1999-12-31T23:59:59Z",
      "2000-02-29T12:00:00Z",
      "2024-02-29T08:09:07Z",
      "2026-12-04T10:00:00Z",
      "2026-12-04T10:00:00.123456Z",
      "2100-03-01T09:08:07Z",
    ];
    const run = spawnSync(
      "bash",
      [
        "--norc",
        "-c",
        'DIAGNOSE_SOURCE_ONLY=1 source "$0" --no-color --output /dev/null; for t in "$@" null ""; do echo "[$(iso_epoch "$t")]"; done',
        DIAGNOSE,
        ...times,
      ],
      { encoding: "utf8" },
    );

    // The script's exit trap says where its report went: only the times.
    expect(
      run.stdout.split("\n").filter((line) => {
        return line.startsWith("[");
      }),
    ).toEqual([
      ...times.map((time) => {
        return `[${Math.floor(Date.parse(time) / 1000)}]`;
      }),
      "[]",
      "[]",
    ]);
  });
});

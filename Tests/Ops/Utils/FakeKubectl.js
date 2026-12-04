"use strict";

/**
 * Runs HelmChart/Public/diagnose.sh whole against a fake cluster: a kubectl
 * (Tests/Ops/Utils/FakeKubectlBin.js) that answers from Kubernetes objects
 * as kubectl does, and a curl that answers for the address check. Nothing
 * reaches a cluster or the network.
 *
 * The script runs with a PATH of its own, holding the fakes and the tools
 * it uses and nothing else, so a tool it forgets to check for is missed
 * here as on a computer without it. It runs under this machine's bash, or
 * under BusyBox's tools (the userland of the bash:3.2 and bash:4.2 images),
 * or in one of those images with Docker, where a kubectl written in bash
 * alone replays the answers the node one recorded for the same calls.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const { entriesOfTarGz } = require("./TarArchive");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const DIAGNOSE = path.join(REPO_ROOT, "HelmChart", "Public", "diagnose.sh");
const BIN = path.join(__dirname, "FakeKubectlBin.js");

// The tools diagnose.sh runs, and the fakes' shims.
const TOOLS = [
  "bash",
  "awk",
  "base64",
  "cat",
  "cut",
  "date",
  "grep",
  "gzip",
  "head",
  "md5sum",
  "mkdir",
  "mktemp",
  "rm",
  "sed",
  "sleep",
  "sort",
  "tail",
  "tar",
  "tee",
  "tr",
  "uniq",
  "wc",
];

// An RFC 3339 time `seconds` ago, as the API server writes one. Ago from
// when it is asked, as a test makes its cluster just before it runs the
// script: from when this file loaded, a long run of tests would make a
// pod's "5 minutes ago" 6 by the time the script reads it.
const ago = (seconds) => {
  return new Date(Date.now() - seconds * 1000)
    .toISOString()
    .replace(/\.\d{3}Z$/, "Z");
};

const MINUTE = 60;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

const running = (startedAt) => {
  return { running: { startedAt: startedAt || ago(2 * HOUR) } };
};

const waiting = (reason, message) => {
  return {
    waiting: message
      ? { reason: reason, message: message }
      : { reason: reason },
  };
};

const terminated = (reason, exitCode, finishedAt) => {
  return {
    terminated: {
      reason: reason,
      exitCode: exitCode,
      startedAt: ago(3 * HOUR),
      finishedAt: finishedAt || ago(2 * HOUR),
    },
  };
};

// A container's status: running and ready unless told otherwise.
const status = (name, data) => {
  const given = data || {};
  const state = given.state || running();

  return {
    name: name,
    image: given.image || "oneuptime/app:18.4.0",
    imageID: "",
    ready: given.ready === undefined ? Boolean(state.running) : given.ready,
    started: Boolean(state.running),
    restartCount: given.restartCount || 0,
    state: state,
    lastState: given.lastState || {},
  };
};

/*
 * A pod as the API server answers for it: Running and Ready unless told
 * otherwise. data: { name, labels, namespace, phase, ready, node, created,
 * containers: [status], initContainers: [status], conditions, reason,
 * message, deletionTimestamp, limits }.
 */
const pod = (data) => {
  const phase = data.phase || "Running";
  const containers = data.containers || [status(data.labels.app || data.name)];
  const ready =
    data.ready === undefined
      ? phase === "Running" &&
        containers.every((container) => {
          return container.ready;
        })
      : data.ready;
  const created = data.created || ago(2 * HOUR);
  const conditions = data.conditions || [
    { type: "PodScheduled", status: "True", lastTransitionTime: created },
    {
      type: "Initialized",
      status: "True",
      lastTransitionTime: created,
    },
    {
      type: "ContainersReady",
      status: ready ? "True" : "False",
      lastTransitionTime: data.readySince || created,
    },
    Object.assign(
      {
        type: "Ready",
        status: ready ? "True" : "False",
        lastTransitionTime: data.readySince || created,
      },
      ready
        ? {}
        : {
            reason: "ContainersNotReady",
            message: `containers with unready status: [${containers
              .filter((container) => {
                return !container.ready;
              })
              .map((container) => {
                return container.name;
              })
              .join(" ")}]`,
          },
    ),
  ];
  const metadata = {
    name: data.name,
    namespace: data.namespace || "oneuptime",
    labels: data.labels,
    creationTimestamp: created,
  };

  if (data.deletionTimestamp) {
    metadata.deletionTimestamp = data.deletionTimestamp;
  }

  const result = {
    apiVersion: "v1",
    kind: "Pod",
    metadata: metadata,
    spec: {
      nodeName: data.node === undefined ? "node-1" : data.node,
      containers: containers.map((container) => {
        return {
          name: container.name,
          image: container.image,
          resources: { limits: data.limits || { cpu: "1", memory: "2Gi" } },
        };
      }),
      initContainers: (data.initContainers || []).map((container) => {
        return { name: container.name, image: container.image };
      }),
    },
    status: {
      phase: phase,
      conditions: conditions,
      startTime: created,
    },
  };

  if (!data.node && data.node !== undefined) {
    delete result.spec.nodeName;
  }

  if (data.initContainers) {
    result.status.initContainerStatuses = data.initContainers;
  }

  if (phase !== "Pending" || data.containers) {
    result.status.containerStatuses = containers;
  }

  if (data.reason) {
    result.status.reason = data.reason;
  }

  if (data.message) {
    result.status.message = data.message;
  }

  return result;
};

const node = (name, conditions) => {
  const given = conditions || {};
  const condition = (type, healthy, reason, message) => {
    const value = given[type] === undefined ? healthy : given[type];

    return {
      type: type,
      status: value,
      reason: reason,
      message: given[`${type}Message`] || message,
      lastTransitionTime: ago(DAY),
      lastHeartbeatTime: ago(MINUTE),
    };
  };

  return {
    apiVersion: "v1",
    kind: "Node",
    metadata: { name: name, creationTimestamp: ago(30 * DAY) },
    spec: given.unschedulable ? { unschedulable: true } : {},
    status: {
      conditions: [
        condition(
          "MemoryPressure",
          "False",
          "KubeletHasSufficientMemory",
          "kubelet has sufficient memory available",
        ),
        condition(
          "DiskPressure",
          "False",
          "KubeletHasNoDiskPressure",
          "kubelet has no disk pressure",
        ),
        condition(
          "PIDPressure",
          "False",
          "KubeletHasSufficientPID",
          "kubelet has sufficient PID available",
        ),
        condition(
          "Ready",
          "True",
          "KubeletReady",
          "kubelet is posting ready status",
        ),
      ],
    },
  };
};

const pvc = (name, phase, data) => {
  const given = data || {};

  return {
    apiVersion: "v1",
    kind: "PersistentVolumeClaim",
    metadata: {
      name: name,
      namespace: given.namespace || "oneuptime",
      labels: given.labels || { appname: "oneuptime" },
      creationTimestamp: given.created || ago(30 * DAY),
    },
    spec: {
      storageClassName: given.storageClass || "standard",
      volumeName: phase === "Bound" ? `pvc-${name}` : undefined,
      resources: { requests: { storage: "25Gi" } },
    },
    status: Object.assign(
      { phase: phase },
      phase === "Bound" ? { capacity: { storage: "25Gi" } } : {},
    ),
  };
};

/*
 * An event as kubelet or the scheduler records one. data: { kind, name,
 * reason, message, type, last (seconds ago), count, asNewEvent (the
 * events.k8s.io shape the scheduler writes: lastTimestamp null and an
 * eventTime) }.
 */
const event = (data) => {
  const last = ago(data.last === undefined ? 2 * MINUTE : data.last);

  return {
    apiVersion: "v1",
    kind: "Event",
    metadata: {
      name: `${data.name}.${data.reason.toLowerCase()}`,
      namespace: data.namespace || "oneuptime",
      creationTimestamp: last,
    },
    involvedObject: {
      kind: data.kind || "Pod",
      name: data.name,
      namespace: data.namespace || "oneuptime",
    },
    reason: data.reason,
    message: data.message,
    type: data.type || "Warning",
    count: data.asNewEvent ? undefined : data.count || 1,
    firstTimestamp: data.asNewEvent ? null : last,
    lastTimestamp: data.asNewEvent ? null : last,
    eventTime: data.asNewEvent ? `${last.slice(0, -1)}.123456Z` : null,
  };
};

const component = (release, name, data) => {
  const given = data || {};

  return pod(
    Object.assign(
      {
        name: `${release}-${name}-6d9c7b8f5-${name.length}x${release.length}q`,
        labels: { app: `${release}-${name}`, appname: "oneuptime" },
      },
      given,
    ),
  );
};

/*
 * The answers of a healthy OneUptime, release `release` in `namespace`: its
 * app, worker, probe, ingress, PostgreSQL, Valkey and ClickHouse pods
 * Running and Ready on a Ready node, their volumes Bound, OneUptime's own
 * checks and the address check passing, the databases' queries quiet, and
 * logs with no errors.
 */
const healthyCluster = (options) => {
  const given = options || {};
  const release = given.release || "oneuptime";
  const namespace = given.namespace || "oneuptime";
  const at = { namespace: namespace };
  const app = component(
    release,
    "app",
    Object.assign({}, at, {
      containers: [status(`${release}-app`)],
      initContainers: [
        status("wait-for-postgres", {
          state: terminated("Completed", 0, ago(2 * HOUR)),
          ready: true,
        }),
      ],
    }),
  );
  const pods = [
    app,
    component(release, "worker", at),
    component(release, "probe-1", at),
    component(release, "nginx", at),
    pod({
      name: `${release}-postgresql-0`,
      namespace: namespace,
      labels: { app: `${release}-postgresql`, appname: "oneuptime" },
    }),
    pod({
      name: `${release}-valkey-0`,
      namespace: namespace,
      labels: { app: `${release}-valkey`, appname: "oneuptime" },
    }),
    pod({
      name: `${release}-clickhouse-0`,
      namespace: namespace,
      labels: {
        "app.kubernetes.io/name": "clickhouse",
        "app.kubernetes.io/instance": release,
      },
      containers: [status("clickhouse")],
    }),
  ];
  const df = (pathName, percent) => {
    return `Filesystem      Size  Used Avail Use% Mounted on\n/dev/sdb         25G  ${Math.round(percent / 4)}G   20G  ${percent}% ${pathName}\n`;
  };

  return {
    namespace: namespace,
    release: release,
    context: "fake-context",
    pods: pods,
    nodes: [node("node-1")],
    pvcs: [
      pvc(`data-${release}-postgresql-0`, "Bound", { namespace: namespace }),
      pvc(`data-${release}-valkey-0`, "Bound", { namespace: namespace }),
      pvc(`data-${release}-clickhouse-0`, "Bound", { namespace: namespace }),
    ],
    events: [],
    hpas: [],
    secrets: {
      [`${namespace}/${release}-postgresql`]: {
        "postgres-password": "pg-password",
      },
      [`${namespace}/${release}-clickhouse`]: {
        "admin-password": "ch-password",
      },
      [`${namespace}/${release}-valkey`]: { "valkey-password": "vk-password" },
    },
    refused: [],
    top: {
      pods: pods
        .filter((entry) => {
          return entry.metadata.labels.appname === "oneuptime";
        })
        .map((entry) => {
          return `${entry.metadata.name}   50m   300Mi\n`;
        })
        .join(""),
      nodes: "node-1   400m   10%   4000Mi   25%\n",
    },
    logs: Object.fromEntries(
      pods.map((entry) => {
        return [
          entry.metadata.name,
          entry.metadata.name.includes("nginx")
            ? '10.0.0.1 - - [04/Dec/2026:10:00:00 +0000] "GET / HTTP/1.1" 200 512 "-" "curl"\n'
            : "Server started on port 3002\nConnected to PostgreSQL\n",
        ];
      }),
    ),
    exec: [
      // OneUptime's own checks, and the address check, in the app pod.
      {
        pod: `^${release}-app-`,
        command: "admin/health/doctor",
        stdout: "VERSION|18.4.0\n",
      },
      {
        pod: `^${release}-app-`,
        command: "custom-domain-readiness",
        stdout:
          "HOST|oneuptime.example.com|https\nok|Address|oneuptime.example.com resolves to 203.0.113.10 inside the cluster.|\nok|HTTPS|The certificate for oneuptime.example.com is valid.|\nok|Address|From inside the cluster, https://oneuptime.example.com reaches this OneUptime.|\n",
      },
      { pod: `^${release}-(app|worker)-`, command: "^printenv ", exit: 1 },
      // PostgreSQL.
      {
        pod: `^${release}-postgresql-0$`,
        command: "pg_stat_activity;",
        stdout: "12\n",
      },
      {
        pod: `^${release}-postgresql-0$`,
        command: "SHOW max_connections",
        stdout: "100\n",
      },
      {
        pod: `^${release}-postgresql-0$`,
        command: "query_start IS NOT NULL",
        stdout: "",
      },
      { pod: `^${release}-postgresql-0$`, command: "n_dead_tup", stdout: "" },
      {
        pod: `^${release}-postgresql-0$`,
        command: "pg_database_size",
        stdout: "42 MB\n",
      },
      {
        pod: `^${release}-postgresql-0$`,
        command: "blks_hit",
        stdout: "99.80\n",
      },
      {
        pod: `^${release}-postgresql-0$`,
        command: "^df -h /var/lib/postgresql/data$",
        stdout: df("/var/lib/postgresql/data", 30),
      },
      // ClickHouse.
      {
        pod: `^${release}-clickhouse-0$`,
        command: "system.processes",
        stdout: "",
      },
      {
        pod: `^${release}-clickhouse-0$`,
        command: "^df -h /var/lib/clickhouse$",
        stdout: df("/var/lib/clickhouse", 20),
      },
      { pod: `^${release}-clickhouse-0$`, command: "system.parts", stdout: "" },
      {
        pod: `^${release}-clickhouse-0$`,
        command: "system.query_log",
        stdout: "",
      },
      {
        pod: `^${release}-clickhouse-0$`,
        command: "system.merges",
        stdout: "0\n",
      },
      // Valkey.
      {
        pod: `^${release}-valkey-0$`,
        command: "^valkey-cli --version$",
        stdout: "valkey-cli 8.0.1\n",
      },
      {
        pod: `^${release}-valkey-0$`,
        command: "INFO memory$",
        stdout:
          "used_memory:1048576\r\nused_memory_human:1.00M\r\nmaxmemory:104857600\r\n",
      },
      {
        pod: `^${release}-valkey-0$`,
        command: "INFO stats$",
        stdout: "evicted_keys:0\r\n",
      },
      { pod: `^${release}-valkey-0$`, command: "--scan --pattern", stdout: "" },
      {
        pod: `^${release}-valkey-0$`,
        command: "^df -h /data$",
        stdout: df("/data", 10),
      },
    ],
    failures: [],
  };
};

// The pod of a cluster whose name starts with `prefix`.
const podOf = (cluster, prefix) => {
  return cluster.pods.find((entry) => {
    return entry.metadata.name.startsWith(prefix);
  });
};

const writeExecutable = (file, lines) => {
  fs.writeFileSync(file, `${lines.join("\n")}\n`, { mode: 0o755 });
};

const which = (tool) => {
  return spawnSync("bash", ["--norc", "-c", `command -v ${tool}`], {
    encoding: "utf8",
  }).stdout.trim();
};

// A curl that answers for the address check, logging what it was asked.
const fakeCurl = (folder) => {
  return [
    "#!/usr/bin/env bash",
    `printf '%s\\n' "$*" >> '${folder}/curl.log'`,
    "printf 'HTTP_CODE=200'",
    "exit 0",
  ];
};

/*
 * A helm that answers what diagnose.sh --bundle asks it (#12797): the
 * release's values, from <folder>/helm-values.yaml, or the error in
 * <folder>/helm-error.txt; its version; the release in its list. It logs
 * what it was asked.
 */
const fakeHelm = (folder) => {
  return [
    "#!/usr/bin/env bash",
    `d='${folder}'`,
    'printf \'%s\\n\' "$*" >> "$d/helm.log"',
    'case " $* " in',
    "  *' get values '*)",
    '    if [ -f "$d/helm-error.txt" ]; then cat "$d/helm-error.txt" >&2; exit 1; fi',
    '    cat "$d/helm-values.yaml"; exit 0 ;;',
    "  *' version '*) echo 'v3.16.2+g13654a5'; exit 0 ;;",
    "  *' list '*)",
    "    printf 'NAME\\tNAMESPACE\\tREVISION\\tUPDATED\\tSTATUS\\tCHART\\tAPP VERSION\\n'",
    "    printf 'oneuptime\\toneuptime\\t3\\t2026-12-01 10:00:00 +0000 UTC\\tdeployed\\toneuptime-18.4.0\\t18.4.0\\n'",
    "    exit 0 ;;",
    "esac",
    "printf 'fake helm: nothing answers %s\\n' \"$*\" >&2",
    "exit 1",
  ];
};

/*
 * The support bundles a run wrote in its folder (diagnose.sh --bundle), as
 * { name, mode, entries } (Tests/Ops/Utils/TarArchive.js's entries).
 */
const archivesIn = (folder) => {
  return fs
    .readdirSync(folder)
    .filter((name) => {
      return /^oneuptime-support-.*\.tar\.gz$/.test(name);
    })
    .map((name) => {
      const file = path.join(folder, name);

      return {
        name: name,
        mode: fs.statSync(file).mode & 0o777,
        entries: entriesOfTarGz(fs.readFileSync(file)),
      };
    });
};

/*
 * A kubectl in bash alone, for an image without node: it gives the answer
 * the node one recorded for the same arguments (their md5), and fails a
 * call it never saw, logging it.
 */
const replayKubectl = (folder) => {
  return [
    "#!/usr/bin/env bash",
    `d='${folder}'`,
    "key=$(printf '%s' \"$*\" | md5sum | cut -d' ' -f1)",
    'printf \'%s\\n\' "$*" | head -n 1 >> "$d/replayed-calls.log"',
    'if [ -f "$d/replay/$key.exit" ]; then',
    '  cat "$d/replay/$key.out"',
    '  cat "$d/replay/$key.err" >&2',
    '  exit "$(cat "$d/replay/$key.exit")"',
    "fi",
    "printf 'fake kubectl: never answered: %s\\n' \"$*\" >&2",
    "exit 1",
  ];
};

const readIf = (file) => {
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
};

/*
 * The findings in the report's summary, as { severity, component, message,
 * action }: severity CRIT, WARN, SKIP or INFO, from the group they are
 * listed under.
 */
const SEVERITY_OF_GROUP = {
  CRITICAL: "CRIT",
  WARNING: "WARN",
  "COULD NOT CHECK": "SKIP",
  INFO: "INFO",
};

const summaryOf = (report) => {
  const findings = [];
  const at = report.lastIndexOf("  SUMMARY");

  if (at === -1) {
    return findings;
  }

  let severity = "";
  let current = null;

  for (const line of report.slice(at).split("\n")) {
    const group = /^-- (.+) \(\d+\) --$/.exec(line);
    const entry = /^ {2}\d+\. \[([^\]]*)\] (.*)$/.exec(line);
    const action = /^ {5}action: (.*)$/.exec(line);

    if (group) {
      severity = SEVERITY_OF_GROUP[group[1]] || group[1];
    } else if (entry) {
      current = {
        severity: severity,
        component: entry[1],
        message: entry[2],
        action: "",
      };
      findings.push(current);
    } else if (action && current) {
      current.action = action[1];
    } else if (/^=+$/.test(line.trim()) && findings.length > 0) {
      break;
    }
  }

  return findings;
};

/*
 * Runs diagnose.sh with `args` against `cluster`. options.userland:
 * "host" (this machine's tools, the default) or "busybox". options.image:
 * run it in that Docker image instead, replaying the answers of a run here
 * with the same arguments, made first. options.kubectl: false runs it with
 * no kubectl on its PATH. options.helm: { values } gives it a helm that
 * answers helm get values with that YAML, or { error } one that fails it
 * so; left out, it has no helm. Returns { status, stdout, stderr, report,
 * calls, findings, curl, unanswered, helm, archives }, and for an image
 * `here`, the run here (the image has no helm), and the image's archives.
 */
const runDiagnose = (cluster, args, options) => {
  const given = options || {};
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-run-"));
  const bin = path.join(folder, "bin");

  fs.mkdirSync(bin);
  fs.writeFileSync(path.join(folder, "cluster.json"), JSON.stringify(cluster));
  fs.copyFileSync(DIAGNOSE, path.join(folder, "diagnose.sh"));

  try {
    const busybox = given.userland === "busybox" ? which("busybox") : "";

    for (const tool of TOOLS) {
      if (tool === "bash" || !busybox) {
        const found = which(tool);

        if (found) {
          fs.symlinkSync(found, path.join(bin, tool));
        }
      } else {
        fs.symlinkSync(busybox, path.join(bin, tool));
      }
    }

    for (const tool of given.tools || []) {
      fs.symlinkSync(which(tool), path.join(bin, tool));
    }

    if (given.kubectl !== false) {
      writeExecutable(path.join(bin, "kubectl"), [
        "#!/bin/sh",
        `exec '${process.execPath}' '${BIN}' '${folder}' "$@"`,
      ]);
    }
    writeExecutable(path.join(bin, "curl"), fakeCurl(folder));

    if (given.helm) {
      fs.writeFileSync(
        path.join(folder, "helm-values.yaml"),
        given.helm.values || "",
      );
      if (given.helm.error) {
        fs.writeFileSync(
          path.join(folder, "helm-error.txt"),
          `${given.helm.error}\n`,
        );
      }
      writeExecutable(path.join(bin, "helm"), fakeHelm(folder));
    }

    const scriptArgs = [
      "--no-color",
      "--output",
      path.join(folder, "report.txt"),
    ].concat(args || []);
    let result = spawnSync(
      path.join(bin, "bash"),
      [path.join(folder, "diagnose.sh")].concat(scriptArgs),
      {
        cwd: folder,
        encoding: "utf8",
        env: { PATH: bin, HOME: folder, TZ: "UTC", LC_ALL: "C" },
        timeout: 120000,
      },
    );
    const here = {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      report: readIf(path.join(folder, "report.txt")),
      calls: readIf(path.join(folder, "calls.log")),
      curl: readIf(path.join(folder, "curl.log")),
      unanswered: readIf(path.join(folder, "unanswered.log")),
      helm: readIf(path.join(folder, "helm.log")),
      archives: archivesIn(folder),
    };

    if (!given.image) {
      return Object.assign(here, { findings: summaryOf(here.report) });
    }

    // The same run in the image: bash and BusyBox, with the recorded answers.
    const replayBin = path.join(folder, "replay-bin");

    // The image's run writes its own archive here: the first run's goes first.
    for (const archive of here.archives) {
      fs.rmSync(path.join(folder, archive.name), { force: true });
    }

    fs.mkdirSync(replayBin);
    writeExecutable(path.join(replayBin, "kubectl"), replayKubectl(folder));
    writeExecutable(path.join(replayBin, "curl"), fakeCurl(folder));
    fs.rmSync(path.join(folder, "curl.log"), { force: true });

    result = spawnSync(
      "docker",
      [
        "run",
        "--rm",
        // The image Ops Config Test warmed, never one pulled now.
        "--pull",
        "never",
        "--network",
        "none",
        "--user",
        `${process.getuid()}:${process.getgid()}`,
        "--volume",
        `${folder}:${folder}`,
        "--workdir",
        folder,
        "--env",
        `PATH=${replayBin}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`,
        "--env",
        `HOME=${folder}`,
        "--env",
        "TZ=UTC",
        "--env",
        "LC_ALL=C",
        given.image,
        "bash",
        path.join(folder, "diagnose.sh"),
      ].concat(
        ["--no-color", "--output", path.join(folder, "report-image.txt")],
        args || [],
      ),
      { encoding: "utf8", timeout: 300000 },
    );

    const report = readIf(path.join(folder, "report-image.txt"));

    return {
      here: Object.assign(here, { findings: summaryOf(here.report) }),
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      report: report,
      calls: readIf(path.join(folder, "replayed-calls.log")),
      curl: readIf(path.join(folder, "curl.log")),
      findings: summaryOf(report),
      error: result.error,
      archives: archivesIn(folder),
    };
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
};

module.exports = {
  DAY,
  DIAGNOSE,
  HOUR,
  MINUTE,
  ago,
  component,
  event,
  healthyCluster,
  node,
  pod,
  podOf,
  pvc,
  runDiagnose,
  running,
  status,
  summaryOf,
  terminated,
  waiting,
};

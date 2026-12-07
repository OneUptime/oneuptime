"use strict";

/**
 * `./diagnose.sh --logs` shows the errors every OneUptime pod logged
 * (#12811), as `npm run doctor -- --logs` does for every service on Docker
 * Compose. Its log scan read five components written into the script, "home"
 * among them, which no longer exists, and never nginx, ingest, the
 * telemetry writer, the datastores or the migrate Job; it read one pod of
 * each, its current container only, and showed the five patterns it
 * repeated, without their times. An operator of a multi-replica install had
 * to know the labels and run kubectl logs for each pod.
 *
 * Now --logs reads, for each component of OneUptime's pods (their app
 * labels), every pod and every container, init containers too, and the run a
 * restart replaced, in the last hour or --since's window. It shows the last
 * 10 errors of each component, each line with its pod and its time, and how
 * many there were. --component reads one. The log scan of every run
 * (check_logs) takes its components from the same labels.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js), whose kubectl logs gives each line the
 * time it was logged (--timestamps) and keeps those of --since's window.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");

const {
  DIAGNOSE,
  HOUR,
  MINUTE,
  ago,
  component,
  healthyCluster,
  pod,
  podOf,
  runDiagnose,
  status,
  terminated,
  waiting,
} = require("./Utils/FakeKubectl");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");
const GUIDE = fs.readFileSync(
  path.join(REPO_ROOT, "HelmChart/Public/oneuptime/docs/troubleshooting.md"),
  "utf8",
);

const AT = { namespace: "oneuptime" };
const MIGRATE_POD = "oneuptime-migrate-1-x7k2p";

// A line of a pod's log, logged `seconds` ago.
const logged = (seconds, text) => {
  return { time: ago(seconds), text: text };
};

// The lines of the report's section of this title, up to the next one.
const sectionOf = (report, title) => {
  const start = report.indexOf(`== ${title} ==`);

  if (start === -1) {
    return "";
  }

  const next = report.indexOf("\n== ", start + 1);

  return report.slice(start, next === -1 ? undefined : next);
};

const recentErrorsOf = (result) => {
  const start = result.report.indexOf("== Errors logged ");

  expect(start).not.toBe(-1);

  return sectionOf(
    result.report,
    result.report.slice(start + 3, result.report.indexOf(" ==", start)),
  );
};

// The error lines of the section, as { who, line }: "      <who>  <line>".
const errorLinesOf = (section) => {
  return section
    .split("\n")
    .filter((line) => {
      return /^ {6}\S/.test(line);
    })
    .map((line) => {
      const match = /^ {6}(\S+(?: \(previous\))?) {2}(.*)$/.exec(line);

      return { who: match[1], line: match[2] };
    });
};

const logCalls = (result) => {
  return result.calls.split("\n").filter((call) => {
    return / logs /.test(call);
  });
};

/*
 * A healthy OneUptime with every component a values file turns on and its
 * migrate Job done, and an error in each component's log: nginx's, its own
 * services' in either LOG_FORMAT, the datastores' and the migrate Job's,
 * each as that program writes it.
 */
const clusterWithAnErrorEach = () => {
  const cluster = healthyCluster();
  const ingest = component("oneuptime", "ingest", AT);
  const writer = component("oneuptime", "telemetry-writer", AT);
  const migrate = pod({
    name: MIGRATE_POD,
    namespace: "oneuptime",
    labels: {
      app: "oneuptime-migrate",
      appname: "oneuptime",
      "job-name": "oneuptime-migrate-1",
    },
    phase: "Succeeded",
    containers: [
      status("oneuptime-migrate", {
        state: terminated("Completed", 0, ago(30 * MINUTE)),
        ready: false,
      }),
    ],
    initContainers: [
      status("wait-for-postgres", {
        state: terminated("Completed", 0, ago(40 * MINUTE)),
        ready: true,
      }),
    ],
  });
  const name = (prefix) => {
    return podOf(cluster, prefix).metadata.name;
  };

  cluster.pods.push(ingest, writer, migrate);
  Object.assign(cluster.logs, {
    [name("oneuptime-nginx-")]: [
      logged(
        20 * MINUTE,
        '10.0.0.1 - - [04/Dec/2026:10:00:00 +0000] "GET / HTTP/1.1" 200 512 "-" "curl"',
      ),
      logged(
        19 * MINUTE,
        "2026/12/04 10:41:00 [error] 29#29: *1 connect() failed (111: Connection refused) while connecting to upstream",
      ),
    ],
    [ingest.metadata.name]: [
      logged(
        18 * MINUTE,
        "2026-12-04T10:42:00.120Z ERROR [ref 1a2b3c4d] Telemetry batch failed: the queue is full",
      ),
    ],
    [writer.metadata.name]: [
      logged(
        17 * MINUTE,
        JSON.stringify({
          time: "2026-12-04T10:43:00.000Z",
          level: "ERROR",
          service: "telemetry-writer",
          message: "Insert into ClickHouse failed: Code: 252. Too many parts",
          reference: "5e6f7a8b",
          "error.class": "code-fault",
        }),
      ),
    ],
    [name("oneuptime-postgresql-")]: [
      logged(
        16 * MINUTE,
        '2026-12-04 10:44:00.123 UTC [27] ERROR:  duplicate key value violates unique constraint "Monitor_pkey"',
      ),
    ],
    [name("oneuptime-valkey-")]: [
      logged(
        15 * MINUTE,
        "1:M 04 Dec 2026 10:45:00.123 # Error accepting a client connection: Connection reset by peer",
      ),
    ],
    [name("oneuptime-clickhouse-")]: [
      logged(
        14 * MINUTE,
        "2026.12.04 10:46:00.123456 [ 1 ] {} <Error> TCPHandler: Code: 241. DB::Exception: Memory limit (total) exceeded",
      ),
    ],
    [MIGRATE_POD]: [
      logged(
        31 * MINUTE,
        "2026-12-04T10:29:00.000Z ERROR Migrate failed: lock timeout",
      ),
    ],
  });
  return cluster;
};

describe("./diagnose.sh --logs shows the errors every OneUptime pod logged (#12811)", () => {
  test("of each component, nginx, ingest, the telemetry writer, the datastores and the migrate Job too, each line with its pod and its time", () => {
    const cluster = clusterWithAnErrorEach();
    const result = runDiagnose(cluster, ["--logs"]);
    const section = recentErrorsOf(result);
    const lines = errorLinesOf(section);
    const names = cluster.pods.map((entry) => {
      return entry.metadata.name;
    });

    expect(section).toContain("== Errors logged in the last hour ==");
    for (const [name, pods] of [
      ["nginx", 1],
      ["ingest", 1],
      ["telemetry-writer", 1],
      ["postgresql", 1],
      ["valkey", 1],
      ["clickhouse", 1],
      ["migrate", 1],
    ]) {
      expect(section).toContain(`WARN  ${name} (${pods} pod): 1 error:`);
    }
    expect(section).toContain("OK    app (1 pod): no errors");
    expect(lines).toHaveLength(7);
    // Each line starts with its pod and its time: the line's own when it
    // has one, else the time kubelet gave it, in UTC.
    for (const entry of lines) {
      expect(names).toContain(entry.who);
      expect(entry.line).toMatch(
        /^\d{4}[-/.]\d\d[-/.]\d\d[ T]\d\d:\d\d:\d\d(\.\d+)?( UTC)?\S* /,
      );
    }
    expect(lines).toEqual(
      expect.arrayContaining([
        {
          who: podOf(cluster, "oneuptime-nginx-").metadata.name,
          line: "2026/12/04 10:41:00 [error] 29#29: *1 connect() failed (111: Connection refused) while connecting to upstream",
        },
        {
          who: podOf(cluster, "oneuptime-ingest-").metadata.name,
          line: "2026-12-04T10:42:00.120Z ERROR [ref 1a2b3c4d] Telemetry batch failed: the queue is full",
        },
        {
          who: MIGRATE_POD,
          line: "2026-12-04T10:29:00.000Z ERROR Migrate failed: lock timeout",
        },
        {
          who: "oneuptime-clickhouse-0",
          line: "2026.12.04 10:46:00.123456 [ 1 ] {} <Error> TCPHandler: Code: 241. DB::Exception: Memory limit (total) exceeded",
        },
      ]),
    );
    // A line with no time of its own gets kubelet's, as npm run doctor --
    // --logs gives it Docker's.
    const valkey = lines.find((entry) => {
      return entry.who === "oneuptime-valkey-0";
    });

    expect(valkey.line).toMatch(
      /^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d UTC {2}1:M 04 Dec 2026 10:45:00\.123 # Error accepting a client connection/,
    );
    // nginx's access log line is no error.
    expect(section).not.toContain('"GET / HTTP/1.1" 200');
    // Its findings are those of the checks: the errors are shown, not judged.
    expect(result.status).toBe(0);
    expect(result.findings).toEqual([]);
  });

  test("reads a LOG_FORMAT=json line as its level, reference and message, and leaves out stack frames and lines that only name an error in a key", () => {
    const cluster = clusterWithAnErrorEach();
    const writer = podOf(cluster, "oneuptime-telemetry-writer-");

    cluster.logs[writer.metadata.name].push(
      logged(
        16 * MINUTE,
        "    at ClickHouseClient.insert (/usr/src/app/x.js:1:1)",
      ),
      logged(
        15 * MINUTE,
        JSON.stringify({
          time: "2026-12-04T10:45:00.000Z",
          level: "WARN",
          service: "telemetry-writer",
          message: "Monitor ping returned 503",
          "error.class": "user-error",
        }),
      ),
    );

    const lines = errorLinesOf(
      recentErrorsOf(runDiagnose(cluster, ["--logs"])),
    ).filter((entry) => {
      return entry.who === writer.metadata.name;
    });

    expect(lines).toHaveLength(1);
    expect(lines[0].line).toMatch(
      /^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d UTC {2}ERROR \[ref 5e6f7a8b\] Insert into ClickHouse failed: Code: 252\. Too many parts$/,
    );
  });

  test("includes the run a restart replaced, and reads a container in CrashLoopBackOff once", () => {
    const cluster = healthyCluster();
    const app = podOf(cluster, "oneuptime-app-");
    const worker = podOf(cluster, "oneuptime-worker-");
    const lastRun = [
      logged(3 * MINUTE, "2026-12-04T10:57:00.000Z INFO Server starting"),
      logged(
        3 * MINUTE,
        "2026-12-04T10:57:01.000Z ERROR Uncaught exception in worker (APP_ROLE=worker), version 18.4.0. Exiting with code 1",
      ),
    ];

    // The app restarted once and runs again: its last run's log is its
    // previous container's.
    app.status.containerStatuses[0].restartCount = 1;
    app.status.containerStatuses[0].lastState = terminated(
      "Error",
      1,
      ago(10 * MINUTE),
    );
    cluster.logs[`${app.metadata.name}/oneuptime-app:previous`] = [
      logged(
        11 * MINUTE,
        '2026-12-04T10:49:00.000Z ERROR password authentication failed for user "postgres"',
      ),
    ];
    // The worker waits to start again: kubelet gives its last run's log
    // for the container, and as its previous one.
    worker.status.containerStatuses = [
      status("oneuptime-worker", {
        state: waiting("CrashLoopBackOff", "back-off 2m40s"),
        lastState: terminated("Error", 1, ago(3 * MINUTE)),
        restartCount: 4,
        ready: false,
      }),
    ];
    cluster.logs[`${worker.metadata.name}/oneuptime-worker`] = lastRun;
    cluster.logs[`${worker.metadata.name}/oneuptime-worker:previous`] = lastRun;

    const result = runDiagnose(cluster, ["--logs"]);
    const section = recentErrorsOf(result);

    expect(errorLinesOf(section)).toEqual([
      {
        who: `${app.metadata.name} (previous)`,
        line: '2026-12-04T10:49:00.000Z ERROR password authentication failed for user "postgres"',
      },
      {
        who: worker.metadata.name,
        line: "2026-12-04T10:57:01.000Z ERROR Uncaught exception in worker (APP_ROLE=worker), version 18.4.0. Exiting with code 1",
      },
    ]);
    expect(logCalls(result)).toEqual(
      expect.arrayContaining([
        `-n oneuptime logs ${app.metadata.name} -c oneuptime-app --previous --timestamps --since=1h`,
        `-n oneuptime logs ${worker.metadata.name} -c oneuptime-worker --timestamps --since=1h`,
      ]),
    );
    expect(logCalls(result)).not.toContain(
      `-n oneuptime logs ${worker.metadata.name} -c oneuptime-worker --previous --timestamps --since=1h`,
    );
    // An init container that ran reads as its pod's and its own name.
    expect(logCalls(result)).toContain(
      `-n oneuptime logs ${app.metadata.name} -c wait-for-postgres --timestamps --since=1h`,
    );
  });

  test("reads no container that has not started yet", () => {
    const cluster = healthyCluster();
    const worker = podOf(cluster, "oneuptime-worker-");

    worker.status.phase = "Pending";
    worker.status.containerStatuses = [
      status("oneuptime-worker", {
        state: waiting("ContainerCreating"),
        ready: false,
      }),
    ];

    const result = runDiagnose(cluster, ["--logs"]);

    expect(recentErrorsOf(result)).toContain("OK    worker (1 pod): no errors");
    expect(recentErrorsOf(result)).not.toContain("Could not read");
    expect(
      logCalls(result).filter((call) => {
        return (
          call.includes(`logs ${worker.metadata.name} `) &&
          call.includes("--timestamps")
        );
      }),
    ).toEqual([]);
  });

  test("shows the last 10 of a component's errors, of all its pods in time order, and how many there were", () => {
    const cluster = healthyCluster();
    const first = podOf(cluster, "oneuptime-app-");
    const second = component(
      "oneuptime",
      "app",
      Object.assign({ name: "oneuptime-app-6d9c7b8f5-zzzzz" }, AT),
    );

    cluster.pods.push(second);
    // Twelve errors, every other one from each replica, a minute apart.
    cluster.logs[first.metadata.name] = [];
    cluster.logs[second.metadata.name] = [];
    for (let index = 0; index < 12; index++) {
      cluster.logs[(index % 2 ? second : first).metadata.name].push(
        logged(
          (30 - index) * MINUTE,
          `2026-12-04T10:${String(index).padStart(2, "0")}:00.000Z ERROR Error number ${index + 1}`,
        ),
      );
    }

    const section = recentErrorsOf(runDiagnose(cluster, ["--logs"]));
    const lines = errorLinesOf(section);

    expect(section).toContain("WARN  app (2 pods): 12 errors, the last 10:");
    expect(
      lines.map((entry) => {
        return entry.line.replace(/^.* ERROR /, "");
      }),
    ).toEqual(
      Array.from({ length: 10 }, (_, index) => {
        return `Error number ${index + 3}`;
      }),
    );
    expect(lines[0].who).toBe(first.metadata.name);
    expect(lines[1].who).toBe(second.metadata.name);
  });

  test("--since reads another window, which the section names", () => {
    const cluster = healthyCluster();
    const app = podOf(cluster, "oneuptime-app-");

    cluster.logs[app.metadata.name] = [
      logged(
        3 * HOUR,
        "2026-12-04T08:00:00.000Z ERROR An error three hours ago",
      ),
      logged(MINUTE, "2026-12-04T10:59:00.000Z ERROR An error a minute ago"),
    ];

    const hour = runDiagnose(cluster, ["--logs"]);
    const sixHours = runDiagnose(cluster, ["--since", "6h"]);
    const twoDays = runDiagnose(cluster, ["--since", "2d"]);

    expect(
      errorLinesOf(recentErrorsOf(hour)).map((entry) => {
        return entry.line;
      }),
    ).toEqual(["2026-12-04T10:59:00.000Z ERROR An error a minute ago"]);
    // --since reads the logs, as --logs does.
    expect(recentErrorsOf(sixHours)).toContain(
      "== Errors logged in the last 6 hours ==",
    );
    expect(errorLinesOf(recentErrorsOf(sixHours))).toHaveLength(2);
    expect(logCalls(sixHours)).toContain(
      `-n oneuptime logs ${app.metadata.name} -c oneuptime-app --timestamps --since=6h`,
    );
    // kubectl takes days as hours.
    expect(recentErrorsOf(twoDays)).toContain(
      "== Errors logged in the last 2 days ==",
    );
    expect(logCalls(twoDays)).toContain(
      `-n oneuptime logs ${app.metadata.name} -c oneuptime-app --timestamps --since=48h`,
    );
  });

  test.each([["6x"], ["yesterday"], ["0h"], ["-1h"]])(
    "--since %s is a usage error, said before anything is asked of the cluster",
    (since) => {
      const result = runDiagnose(healthyCluster(), ["--since", since]);

      expect(result.status).toBe(2);
      expect(result.stdout + result.stderr).toContain(
        `--since ${since} is not a time to read the logs from. Give how far back to read, such as --since 30m, --since 6h or --since 2d.`,
      );
      expect(result.calls).toBe("");
    },
  );

  test("--component reads one component's pods: the one it names, or those it starts", () => {
    const cluster = clusterWithAnErrorEach();
    const nginx = runDiagnose(cluster, ["--logs", "--component", "nginx"]);
    const probes = runDiagnose(cluster, ["--component", "probe"]);

    expect(recentErrorsOf(nginx)).toContain(
      "== Errors logged in the last hour by nginx ==",
    );
    expect(
      errorLinesOf(recentErrorsOf(nginx)).map((entry) => {
        return entry.who;
      }),
    ).toEqual([podOf(cluster, "oneuptime-nginx-").metadata.name]);
    expect(
      logCalls(nginx).filter((call) => {
        return call.includes("--timestamps");
      }),
    ).toEqual([
      `-n oneuptime logs ${podOf(cluster, "oneuptime-nginx-").metadata.name} -c oneuptime-nginx --timestamps --since=1h`,
    ]);
    expect(recentErrorsOf(probes)).toContain(
      "OK    probe-1 (1 pod): no errors",
    );
    expect(recentErrorsOf(probes)).not.toContain(" app ");
  });

  test("--component that names no component says which there are, as a check that could not run", () => {
    const result = runDiagnose(healthyCluster(), ["--component", "home"]);

    expect(result.status).toBe(2);
    expect(result.findings).toEqual([
      {
        severity: "SKIP",
        component: "logs",
        message: "No OneUptime pod is of component home, so no log was read",
        action:
          "Run it again with --component and one of: app, worker, probe-1, nginx, postgresql, valkey, clickhouse.",
      },
    ]);
  });

  test("without --logs there is no such section, and the log scan reads a pod of every component, not a list written in the script", () => {
    const cluster = healthyCluster();
    const result = runDiagnose(cluster, []);

    expect(result.report).not.toContain("== Errors logged");
    expect(
      logCalls(result).filter((call) => {
        return call.includes("--timestamps");
      }),
    ).toEqual([]);
    expect(
      logCalls(result).filter((call) => {
        return call.endsWith(" --tail=500");
      }),
    ).toEqual(
      cluster.pods.map((entry) => {
        return `-n oneuptime logs ${entry.metadata.name} --tail=500`;
      }),
    );
    expect(
      sectionOf(result.report, "Application logs (last 500 lines)"),
    ).toContain(
      "OK    clickhouse (oneuptime-clickhouse-0): no notable errors in last 500 lines",
    );
    expect(SOURCE).not.toMatch(/components="app worker/);
  });

  test("where Kubernetes does not let it read pod logs, says so once, as for the log scan", () => {
    const cluster = healthyCluster();

    cluster.refused.push("get pods/log");

    const result = runDiagnose(cluster, ["--logs"]);

    expect(result.status).toBe(2);
    expect(
      result.findings.map((finding) => {
        return `${finding.severity} ${finding.component}`;
      }),
    ).toEqual(["SKIP access"]);
    expect(recentErrorsOf(result)).toContain(
      "SKIP  Not checked: Kubernetes does not let you read pod logs in oneuptime.",
    );
  });

  const BUSYBOX = spawnSync("bash", ["--norc", "-c", "command -v busybox"], {
    encoding: "utf8",
  }).stdout.trim();
  const withBusyBox = BUSYBOX ? test : test.skip;

  withBusyBox(
    "shows the same under BusyBox's tools, as on an Alpine bastion",
    () => {
      const cluster = clusterWithAnErrorEach();
      const gnu = errorLinesOf(
        recentErrorsOf(runDiagnose(cluster, ["--logs"])),
      );
      const busybox = errorLinesOf(
        recentErrorsOf(
          runDiagnose(cluster, ["--logs"], { userland: "busybox" }),
        ),
      );

      expect(busybox).toHaveLength(7);
      // The same lines; a line without a time of its own carries the time of
      // each run's kubectl.
      const timeless = (lines) => {
        return lines.map((entry) => {
          return `${entry.who} ${entry.line.replace(/^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d UTC {2}/, "")}`;
        });
      };

      expect(timeless(busybox)).toEqual(timeless(gnu));
    },
  );
});

describe("--logs, documented (#12811)", () => {
  test("in the script's help", () => {
    for (const line of [
      "#   ./diagnose.sh --logs                         # and the errors each pod logged in the last hour",
      "#   ./diagnose.sh --logs --since 6h              # in the last 6 hours (90m, 2d)",
      "#   ./diagnose.sh --logs --component nginx       # of one component's pods",
    ]) {
      expect(SOURCE).toContain(line);
    }
  });

  test("in the chart's troubleshooting guide, with a kubectl logs line for anyone without the script", () => {
    expect(GUIDE).toContain("\n## Errors in the logs\n");
    expect(GUIDE).toContain("./diagnose.sh --logs --since 6h");
    expect(GUIDE).toContain("./diagnose.sh --logs --component nginx");
    expect(GUIDE).toContain(
      "kubectl logs -n <namespace> -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors",
    );
  });
});

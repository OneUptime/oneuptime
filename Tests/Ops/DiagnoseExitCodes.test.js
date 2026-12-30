"use strict";

/**
 * HelmChart/Public/diagnose.sh exits as `npm run doctor` does (#12809): 0
 * when every check ran and none found anything critical, 1 when something
 * needs fixing (a CRITICAL finding), 2 when it could not run its checks, or
 * some of them. --exit-zero always exits 0, for a pipeline that only wants
 * the report.
 *
 * "Could not check" is a class of its own in the summary, COULD NOT CHECK,
 * so a run in which Kubernetes refused half the checks no longer reads as a
 * quiet, healthy cluster.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js).
 */

const fs = require("fs");
const path = require("path");

const {
  DIAGNOSE,
  MINUTE,
  ago,
  component,
  healthyCluster,
  podOf,
  runDiagnose,
} = require("./Utils/FakeKubectl");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");

const read = (relative) => {
  return fs.readFileSync(path.join(REPO_ROOT, relative), "utf8");
};

const execRule = (cluster, command) => {
  return cluster.exec.find((rule) => {
    return rule.command === command;
  });
};

// Valkey evicted keys: a CRITICAL finding.
const withEvictions = (cluster) => {
  execRule(cluster, "INFO stats$").stdout = "evicted_keys:42\r\n";
  return cluster;
};

// PostgreSQL at three quarters of its connections: a warning.
const withAWarning = (cluster) => {
  execRule(cluster, "pg_stat_activity;").stdout = "75\n";
  return cluster;
};

const severities = (result) => {
  return result.findings.map((finding) => {
    return `${finding.severity} ${finding.component}`;
  });
};

describe("diagnose.sh's exit code", () => {
  test("is 0 on a healthy cluster, whose summary finds nothing", () => {
    const result = runDiagnose(healthyCluster(), []);

    expect(result.status).toBe(0);
    expect(result.findings).toEqual([]);
    expect(result.report).toContain("No issues detected by automated checks.");
    expect(result.report).toContain("  skipped  : 0\n");
  });

  test("is 0 with warnings alone", () => {
    const result = runDiagnose(withAWarning(healthyCluster()), []);

    expect(severities(result)).toEqual(["WARN postgresql"]);
    expect(result.status).toBe(0);
  });

  test("is 1 when a finding is critical", () => {
    const result = runDiagnose(withEvictions(healthyCluster()), []);

    expect(severities(result)).toEqual(["CRIT valkey"]);
    expect(result.status).toBe(1);
  });

  test("is 2 when the app pod could not be exec'd into, which the summary lists under COULD NOT CHECK with kubectl's reason", () => {
    const cluster = healthyCluster();
    const app = podOf(cluster, "oneuptime-app-").metadata.name;

    cluster.failures.push({
      match: `^-n oneuptime exec ${app} `,
      stderr: [
        'Defaulted container "oneuptime-app" out of: oneuptime-app, wait-for-postgres (init)',
        `error: unable to upgrade connection: container not found ("oneuptime-app")`,
      ].join("\n"),
    });

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(2);
    // #13099: the app container is not running, which no permission changes.
    expect(result.findings).toEqual([
      {
        severity: "SKIP",
        component: "app",
        message: `Could not run oneuptime in the app pod ${app}, whose app container is not running (error: unable to upgrade connection: container not found ("oneuptime-app")), so OneUptime could not say how its databases, migrations, queues and setup are`,
        action: `Read why the app container is not running or not ready: kubectl -n oneuptime describe pod ${app}, and its log, kubectl -n oneuptime logs ${app} -c oneuptime-app --previous (the run before its last restart). A crash-looping pod's own finding quotes the error it ended with. Then run this again.`,
      },
    ]);
    expect(result.report).not.toContain("auth can-i");
    expect(result.report).toContain("\n-- COULD NOT CHECK (1) --\n");
    expect(result.report).toContain("  skipped  : 1\n");
    // The address check runs node there too, and says so once.
    expect(result.report).toContain(
      `SKIP  Could not run oneuptime in ${app}, so the address was not checked either.`,
    );
    expect(result.report).toContain(
      "5. The checks under COULD NOT CHECK did not run",
    );
  });

  /*
   * #13099: why node could not run in the app pod, from what kubectl said
   * and the pod's state, never the exec permission: one Kubernetes refuses
   * is access-exec-refused.
   */
  describe("says why node could not run in the app pod", () => {
    const failingExec = (cluster, stderr) => {
      const app = podOf(cluster, "oneuptime-app-").metadata.name;

      cluster.failures.push({
        match: `^-n oneuptime exec ${app} `,
        stderr: stderr,
      });
      return app;
    };
    const skippedOf = (result) => {
      return result.findings.filter((finding) => {
        return finding.severity === "SKIP";
      });
    };

    test("its node does not answer: the node, by name", () => {
      const cluster = healthyCluster();
      const app = failingExec(
        cluster,
        "Error from server: error dialing backend: dial tcp 10.0.0.12:10250: connect: connection refused",
      );
      const result = runDiagnose(cluster, []);

      expect(result.status).toBe(2);
      expect(skippedOf(result)).toEqual([
        {
          severity: "SKIP",
          component: "app",
          message: `Could not run oneuptime in the app pod ${app}: the API server could not reach the Kubernetes node it runs on, node-1 (Error from server: error dialing backend: dial tcp 10.0.0.12:10250: connect: connection refused), so OneUptime could not say how its databases, migrations, queues and setup are`,
          action:
            "Check that node: kubectl get node node-1, then kubectl describe node node-1. The API server reaches a pod's containers through its node's kubelet (port 10250), for kubectl exec and logs alike: a node that is down or NotReady, or a firewall in between, stops both. Then run this again.",
        },
      ]);
    });

    test("node ends printing nothing, killed for its memory: how it ended, and to run this again", () => {
      const cluster = healthyCluster();
      const app = failingExec(cluster, "command terminated with exit code 137");
      const result = runDiagnose(cluster, []);

      expect(skippedOf(result)).toEqual([
        {
          severity: "SKIP",
          component: "app",
          message: `Could not run oneuptime in the app pod ${app} (oneuptime printed nothing: command terminated with exit code 137), so OneUptime could not say how its databases, migrations, queues and setup are`,
          action:
            "Run this again. If it fails the same way, kubectl's error says what stopped it.",
        },
      ]);
    });

    test("the address check, which runs node there too, says the same of its own failure", () => {
      const cluster = healthyCluster();
      const app = podOf(cluster, "oneuptime-app-").metadata.name;

      // OneUptime's own checks ran; then the node went away.
      cluster.failures.push({
        match: `^-n oneuptime exec ${app} -- node -e [\\s\\S]*custom-domain-readiness`,
        stderr:
          "Error from server: error dialing backend: dial tcp 10.0.0.12:10250: i/o timeout",
      });

      const result = runDiagnose(cluster, []);

      expect(skippedOf(result)).toEqual([
        expect.objectContaining({
          component: "Address",
          message: `Could not run node in the app pod ${app}: the API server could not reach the Kubernetes node it runs on, node-1 (Error from server: error dialing backend: dial tcp 10.0.0.12:10250: i/o timeout), so the address people open was not checked`,
          action: expect.stringMatching(
            /^Check that node: kubectl get node node-1, /,
          ),
        }),
      ]);
    });

    test("a pod being deleted is never the one asked: a replica that stays is", () => {
      const cluster = healthyCluster();
      const app = podOf(cluster, "oneuptime-app-");
      const leaving = component("oneuptime", "app", {
        name: "oneuptime-app-6d9c7b8f5-leave",
        deletionTimestamp: ago(MINUTE),
      });

      // Listed first, and Ready still, as a pod is in its grace period.
      cluster.pods.unshift(leaving);

      const result = runDiagnose(cluster, []);

      expect(result.calls).toContain(
        `-n oneuptime exec ${app.metadata.name} -- node -e `,
      );
      expect(result.calls).not.toContain(`exec ${leaving.metadata.name} `);
      expect(skippedOf(result)).toEqual([]);
    });
  });

  test("is 2 when a datastore's Secret could not be read, and says which and why", () => {
    const cluster = healthyCluster();

    cluster.refused.push("get secrets");

    const result = runDiagnose(cluster, []);
    const refusal = (name) => {
      return `Error from server (Forbidden): secrets "${name}" is forbidden: User "jane@example.com" cannot get resource "secrets" in API group "" in the namespace "oneuptime"`;
    };

    expect(result.status).toBe(2);
    expect(severities(result)).toEqual([
      "SKIP postgresql",
      "SKIP clickhouse",
      "SKIP valkey",
    ]);
    expect(result.findings[0].message).toBe(
      `Could not read postgres password from Secret oneuptime-postgresql (${refusal("oneuptime-postgresql")}), so its connections, queries, size and cache were not checked`,
    );
    expect(result.findings[1].message).toContain(
      `(${refusal("oneuptime-clickhouse")})`,
    );
    expect(result.findings[2].message).toContain(
      `(${refusal("oneuptime-valkey")})`,
    );
    // None of them asked a database anything without its password.
    expect(result.calls).not.toMatch(/psql|clickhouse-client|INFO memory/);
  });

  test("is 0 when ClickHouse has no Secret of the chart's: it is asked with no password, as before", () => {
    const cluster = healthyCluster();

    delete cluster.secrets["oneuptime/oneuptime-clickhouse"];

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(result.calls).toContain(
      "exec oneuptime-clickhouse-0 -- clickhouse-client --user oneuptime --database default --query SELECT count() FROM system.merges",
    );
  });

  test("never places PostgreSQL, ClickHouse, or Valkey passwords on kubectl exec argv even with shell metacharacters", () => {
    const cluster = healthyCluster();
    const pgPw = "pg'$(id);`whoami`!secret";
    const chPw = "ch-secret-value-98765";
    const vkPw = "vk-secret-value-54321";

    cluster.secrets["oneuptime/oneuptime-postgresql"]["postgres-password"] =
      pgPw;
    cluster.secrets["oneuptime/oneuptime-clickhouse"]["admin-password"] = chPw;
    cluster.secrets["oneuptime/oneuptime-valkey"]["valkey-password"] = vkPw;

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(result.calls).not.toContain(pgPw);
    expect(result.calls).not.toContain(chPw);
    expect(result.calls).not.toContain(vkPw);
    expect(result.calls).not.toMatch(/PGPASSWORD=|--password\s|-a\s/);
  });

  test("is 1 when a finding is critical and a check could not run too: something needs fixing comes first", () => {
    const cluster = withEvictions(healthyCluster());

    cluster.failures.push({
      match: "get secret oneuptime-postgresql ",
      stderr:
        'Error from server (Forbidden): secrets "oneuptime-postgresql" is forbidden: User "jane@example.com" cannot get resource "secrets" in API group "" in the namespace "oneuptime"',
    });

    const result = runDiagnose(cluster, []);

    expect(severities(result)).toEqual(["CRIT valkey", "SKIP postgresql"]);
    expect(result.status).toBe(1);
  });

  test("is 2, with what is wrong, when there is no kubectl", () => {
    const result = runDiagnose(healthyCluster(), [], { kubectl: false });

    expect(result.status).toBe(2);
    expect(result.stdout).toContain("ERROR: kubectl not found on PATH");
  });

  test("is 2 when no namespace runs OneUptime", () => {
    const cluster = healthyCluster();

    cluster.pods = [];

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(2);
    expect(result.stdout).toContain(
      "ERROR: could not auto-detect OneUptime namespace.",
    );
  });

  test.each([
    ["a critical finding", withEvictions(healthyCluster()), {}],
    [
      "a check that could not run",
      (() => {
        const cluster = healthyCluster();

        cluster.refused.push("get secrets");
        return cluster;
      })(),
      {},
    ],
    ["no kubectl", healthyCluster(), { kubectl: false }],
  ])("is 0 with --exit-zero, after %s", (what, cluster, options) => {
    const result = runDiagnose(cluster, ["--exit-zero"], options);

    expect(result.status).toBe(0);
  });

  test("is 2 for an option it does not know, --exit-zero or not", () => {
    const result = runDiagnose(healthyCluster(), ["--exit-zero", "--colour"]);

    expect(result.status).toBe(2);
    expect(result.stderr).toContain("Unknown argument: --colour");
    expect(result.calls).toBe("");
  });
});

describe("the exit codes are written down", () => {
  test("in the script's help", () => {
    expect(SOURCE).toContain(
      "# Exit codes, the same as oneuptime doctor --kubernetes's:\n#   0  every check ran, and none found anything CRITICAL\n#   1  something needs fixing: at least one CRITICAL finding\n#   2  it could not run its checks, or some of them",
    );
    expect(SOURCE).toContain(
      "#   ./diagnose.sh --exit-zero                    # exit 0 whatever it finds",
    );
  });

  test("in the chart's troubleshooting guide, with --exit-zero", () => {
    const guide = read("HelmChart/Public/oneuptime/docs/troubleshooting.md");

    expect(guide).toContain("\n## Exit codes\n");
    expect(guide).toContain(
      "| `0` | Every check ran, and none found anything critical. |",
    );
    expect(guide).toContain(
      "| `1` | Something needs fixing: at least one finding is `CRITICAL`. |",
    );
    expect(guide).toContain(
      "| `2` | It could not run its checks, or some of them",
    );
    expect(guide).toContain("./diagnose.sh --exit-zero");
  });

  test("in the self-hosting guide, the same for npm run doctor and diagnose.sh", () => {
    const guide = read(
      "packages/App/FeatureSet/Docs/Content/en/installation/self-hosting-guide.md",
    );

    expect(guide).toContain(
      "It exits with `1` when something needs fixing, and with `2` when it could not run its checks. On Kubernetes, the diagnostics script exits the same way: with `0` when its summary has no `CRITICAL` finding and every check ran, `1` when something needs fixing, and `2` when it could not run a check, which its summary lists under `COULD NOT CHECK`.",
    );
    expect(guide).not.toContain("On Kubernetes, the summary has no");
  });
});

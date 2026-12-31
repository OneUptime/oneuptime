"use strict";

/**
 * HelmChart/Public/diagnose.sh says when Kubernetes refuses it (#12816),
 * rather than reading as a quiet, healthy cluster:
 *
 * - it first checks that the cluster answers, and stops with kubectl's error
 *   when it does not (down, unreachable, credentials refused, no such
 *   context);
 * - it picks no namespace when OneUptime runs in several, and when it may not
 *   list pods in every namespace it looks in the context's;
 * - it asks Kubernetes what it may do (kubectl auth can-i) before its checks,
 *   and names, once, each permission it lacks and the checks that skips; a
 *   refusal met along the way (a policy that turns exec away, HPAs, pod
 *   metrics) is named the same way, with kubectl's words;
 * - --context runs every kubectl call against that context.
 *
 * The chart's troubleshooting guide has a Role with all the script needs: a
 * run under that Role alone skips nothing.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js), whose RBAC refuses what `refused` lists,
 * or what the Role's `rules` do not allow, in kubectl's words.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const {
  DIAGNOSE,
  healthyCluster,
  podOf,
  runDiagnose,
} = require("./Utils/FakeKubectl");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");
const GUIDE = fs.readFileSync(
  path.join(REPO_ROOT, "HelmChart/Public/oneuptime/docs/troubleshooting.md"),
  "utf8",
);

const EXEC_CHECKS =
  "OneUptime's own checks, the address people open, PostgreSQL, ClickHouse, Valkey, and how full their volumes are";
const LOGS_CHECKS =
  "each OneUptime component's log, nginx's access log, and the log of a container that stopped";

const callsOf = (result) => {
  return result.calls.split("\n").filter(Boolean);
};

const severities = (result) => {
  return result.findings.map((finding) => {
    return `${finding.severity} ${finding.component}`;
  });
};

// What the report prints under "== <name> ==", up to the next section.
const sectionOf = (report, name) => {
  const heading = `== ${name} ==\n`;
  const start = report.indexOf(heading);

  expect({ name, found: start !== -1 }).toEqual({ name, found: true });

  const rest = report.slice(start + heading.length);
  const end = rest.search(/\n== |\n={20}/);

  return end === -1 ? rest : rest.slice(0, end);
};

// PostgreSQL at three quarters of its connections: a warning, so the summary
// prints its next steps.
const withAWarning = (cluster) => {
  cluster.exec.find((rule) => {
    return rule.command === "pg_stat_activity;";
  }).stdout = "75\n";
  return cluster;
};

/*
 * The Role and RoleBinding the troubleshooting guide gives: the one YAML
 * block of it that holds a Role. Its other YAML blocks are the chart's
 * values, such as the extraEnv that keeps pods running after an uncaught
 * exception (#12922).
 */
const guideRbac = () => {
  const fences = (GUIDE.match(/```yaml\n[\s\S]*?```/g) || []).filter(
    (fence) => {
      return /^kind: Role$/m.test(fence);
    },
  );

  expect(fences).toHaveLength(1);

  const documents = yaml.loadAll(fences[0].replace(/^```yaml\n|```$/g, ""));

  return {
    role: documents.find((document) => {
      return document.kind === "Role";
    }),
    binding: documents.find((document) => {
      return document.kind === "RoleBinding";
    }),
  };
};

describe("diagnose.sh, when Kubernetes does not let it do something", () => {
  test("without pods/exec, names the checks it skipped and why, runs nothing in a pod, and exits 2", () => {
    const cluster = healthyCluster();

    cluster.refused.push("create pods/exec");

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(2);
    expect(result.findings).toEqual([
      {
        severity: "SKIP",
        component: "access",
        message: `Kubernetes does not let you exec into pods in namespace oneuptime, so these were not checked: ${EXEC_CHECKS}`,
        action: expect.stringContaining(
          "the Role in the chart's docs/troubleshooting.md gives all this script needs",
        ),
      },
    ]);
    expect(result.findings[0].action).toContain(
      "To see what you may do: kubectl auth can-i create pods --subresource=exec -n oneuptime",
    );
    expect(result.calls).toContain(
      "auth can-i create pods --subresource=exec -n oneuptime",
    );
    // Each check it skipped says so where it would have run.
    for (const name of [
      "OneUptime's own checks",
      "The address people open",
      "PostgreSQL",
      "Clickhouse",
      "Valkey (cache and locks)",
    ]) {
      expect({
        name,
        section: sectionOf(result.report, name),
      }).toEqual({
        name,
        section: expect.stringContaining(
          "SKIP  Not checked: Kubernetes does not let you exec into pods in oneuptime.",
        ),
      });
    }
    expect(sectionOf(result.report, "Storage / PVCs")).toContain(
      "SKIP  How full the volumes are is not checked: Kubernetes does not let you exec into pods in oneuptime.",
    );
    expect(
      callsOf(result).filter((call) => {
        return / exec /.test(call);
      }),
    ).toEqual([]);
    // Nor did it read a password it could not use.
    expect(result.calls).not.toContain(" get secret ");
    expect(result.report).toContain(
      "5. The checks under COULD NOT CHECK did not run",
    );
  });

  test("when a policy turns exec away though RBAC allows it, says so once, in kubectl's words, and skips the rest", () => {
    const cluster = healthyCluster();
    const refusal =
      'Error from server (Forbidden): admission webhook "validation.gatekeeper.sh" denied the request: [deny-exec] exec into pods is not allowed';

    cluster.failures.push({ match: "^-n oneuptime exec ", stderr: refusal });

    const result = runDiagnose(cluster, []);
    const execs = callsOf(result).filter((call) => {
      return / exec /.test(call);
    });

    expect(result.status).toBe(2);
    expect(result.findings).toEqual([
      {
        severity: "SKIP",
        component: "access",
        message: `Kubernetes does not let you exec into pods in namespace oneuptime (${refusal}), so these were not checked: ${EXEC_CHECKS}`,
        action: expect.any(String),
      },
    ]);
    // The app pod's was the one exec it tried.
    expect(execs).toHaveLength(1);
    expect(execs[0]).toMatch(
      /^-n oneuptime exec oneuptime-app-\S+ -- oneuptime in-container server-findings /,
    );
  });

  test.each([
    [
      "pod logs",
      "get pods/log",
      "read pod logs",
      "get pods --subresource=log",
      LOGS_CHECKS,
      ["Application logs (last 500 lines)", "Ingress / Nginx"],
      / logs /,
    ],
    [
      "events",
      "list events",
      "list events",
      "list events",
      "the namespace's recent warning events",
      ["Pod health"],
      / get events /,
    ],
    [
      "PersistentVolumeClaims",
      "list persistentvolumeclaims",
      "list PersistentVolumeClaims",
      "list persistentvolumeclaims",
      "the PersistentVolumeClaims, and how full they are",
      ["Storage / PVCs"],
      // ClickHouse's own check reads its disk too, and still runs.
      / get pvc| df -h \/var\/lib\/postgresql\/data$| df -h \/data$/,
    ],
  ])(
    "without %s, names what it skipped, asks for nothing it may not, and exits 2",
    (what, refused, may, asked, checks, sections, calls) => {
      const cluster = healthyCluster();

      cluster.refused.push(refused);

      const result = runDiagnose(cluster, []);

      expect(result.status).toBe(2);
      expect(result.findings).toEqual([
        {
          severity: "SKIP",
          component: "access",
          message: `Kubernetes does not let you ${may} in namespace oneuptime, so these were not checked: ${checks}`,
          action: expect.stringContaining(
            `kubectl auth can-i ${asked} -n oneuptime`,
          ),
        },
      ]);
      for (const name of sections) {
        expect(sectionOf(result.report, name)).toContain(
          `SKIP  Not checked: Kubernetes does not let you ${may} in oneuptime.`,
        );
      }
      expect(
        callsOf(result).filter((call) => {
          return calls.test(call);
        }),
      ).toEqual([]);
    },
  );

  test("names the HPAs and pod metrics Kubernetes refused when it asked, in kubectl's words", () => {
    const cluster = healthyCluster();

    cluster.refused.push(
      "list horizontalpodautoscalers.autoscaling",
      "list pods.metrics.k8s.io",
    );

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(2);
    expect(severities(result)).toEqual(["SKIP metrics", "SKIP access"]);
    expect(result.findings[0].message).toBe(
      `Could not read the pods' CPU and memory (Error from server (Forbidden): pods.metrics.k8s.io is forbidden: User "jane@example.com" cannot list resource "pods" in API group "metrics.k8s.io" in the namespace "oneuptime"), so their use against their limits was not checked`,
    );
    expect(result.findings[1].message).toBe(
      `Kubernetes does not let you list HorizontalPodAutoscalers in namespace oneuptime (Error from server (Forbidden): horizontalpodautoscalers.autoscaling is forbidden: User "jane@example.com" cannot list resource "horizontalpodautoscalers" in API group "autoscaling" in the namespace "oneuptime"), so these were not checked: the HorizontalPodAutoscalers`,
    );
    // Not taken for a cluster without metrics-server.
    expect(result.report).not.toContain("metrics-server not available");
  });

  test("without leave to list pods in the namespace, stops: nothing can be checked", () => {
    const cluster = healthyCluster();

    cluster.refused.push("list pods");

    const result = runDiagnose(cluster, ["-n", "oneuptime"]);

    expect(result.status).toBe(2);
    expect(result.stdout).toContain(
      "ERROR: Kubernetes does not let you list pods in namespace oneuptime, so nothing here can be checked.",
    );
    expect(result.stdout).toContain("kubectl auth can-i --list -n oneuptime");
    expect(result.stdout).not.toContain("SUMMARY");
    expect(callsOf(result).pop()).toBe("auth can-i list pods -n oneuptime");
  });
});

describe("diagnose.sh, when the cluster does not answer", () => {
  test.each([
    [
      "refuses the connection",
      "The connection to the server 10.0.0.1:6443 was refused - did you specify the right host or port?",
      "cannot be reached",
    ],
    [
      "does not answer in time",
      "Unable to connect to the server: net/http: request canceled while waiting for connection (Client.Timeout exceeded while awaiting headers)",
      "cannot be reached",
    ],
    [
      "does not accept the credentials",
      "error: You must be logged in to the server (Unauthorized)",
      "did not accept your credentials",
    ],
  ])(
    "says so when it %s, with kubectl's error, and stops with 2",
    (what, error, says) => {
      const cluster = healthyCluster();

      cluster.unreachable = error;

      const result = runDiagnose(cluster, []);

      expect(result.status).toBe(2);
      expect(result.stdout).toContain(
        `ERROR: the cluster of context fake-context ${says}: ${error}\n`,
      );
      // It asked the cluster one thing, with a time limit, and stopped.
      expect(callsOf(result)).toEqual([
        "version --client=true --output=json",
        "config current-context",
        "get --raw /version --request-timeout=10s",
      ]);
    },
  );

  /*
   * #22198: kubectl reads a pod's service account only while no flag changes
   * its configuration. With the time limit above it asked localhost, so the
   * chart's scheduled doctor never checked anything.
   */
  test("in a pod, with no context, asks the pod's own cluster: without the time limit, which keeps kubectl from it", () => {
    const cluster = healthyCluster();

    cluster.inPod = true;

    const result = runDiagnose(cluster, ["-n", "oneuptime"]);

    expect({ status: result.status, findings: result.findings }).toEqual({
      status: 0,
      findings: [],
    });
    expect(result.report).toContain("kube context : unknown\n");
    expect(callsOf(result).slice(0, 4)).toEqual([
      "version --client=true --output=json",
      "config current-context",
      "get --raw /version",
      expect.stringMatching(/^-n oneuptime /),
    ]);
    expect(result.calls).not.toContain("--request-timeout");
  });

  test("in a pod whose cluster does not answer, says so and stops with 2", () => {
    const cluster = healthyCluster();
    const error =
      "Unable to connect to the server: dial tcp 10.96.0.1:443: i/o timeout";

    cluster.inPod = true;
    cluster.unreachable = error;

    const result = runDiagnose(cluster, ["-n", "oneuptime"]);

    expect(result.status).toBe(2);
    expect(result.stdout).toContain(
      `ERROR: the cluster cannot be reached: ${error}\n`,
    );
  });

  test("says so when kubectl has no context of the name --context gives", () => {
    const result = runDiagnose(healthyCluster(), ["--context", "nosuch"]);

    expect(result.status).toBe(2);
    expect(result.stdout).toContain(
      'ERROR: kubectl has no context named nosuch: error: context "nosuch" does not exist\nkubectl config get-contexts lists the ones it has.\n',
    );
  });
});

describe("diagnose.sh's namespace, when -n names none", () => {
  const twoNamespaces = () => {
    const cluster = healthyCluster();
    const staging = healthyCluster({ namespace: "oneuptime-staging" });

    cluster.pods = cluster.pods.concat(staging.pods);
    cluster.pvcs = cluster.pvcs.concat(staging.pvcs);
    Object.assign(cluster.secrets, staging.secrets);
    return cluster;
  };

  test("with OneUptime in two namespaces, lists both and stops", () => {
    const result = runDiagnose(twoNamespaces(), []);

    expect(result.status).toBe(2);
    expect(result.stdout).toContain(
      "ERROR: OneUptime runs in more than one namespace:\n  oneuptime\n  oneuptime-staging\nPass the one to check: ./diagnose.sh --namespace <name>\n",
    );
    expect(
      callsOf(result).filter((call) => {
        return / exec |auth can-i/.test(call);
      }),
    ).toEqual([]);
  });

  test("-n picks one of them, and every call is made there", () => {
    const result = runDiagnose(twoNamespaces(), ["-n", "oneuptime-staging"]);
    const namespaced = callsOf(result).filter((call) => {
      return call.startsWith("-n ");
    });

    expect(result.status).toBe(0);
    expect(result.report).toContain("namespace    : oneuptime-staging\n");
    expect(namespaced.length).toBeGreaterThan(30);
    expect(
      namespaced.filter((call) => {
        return !call.startsWith("-n oneuptime-staging ");
      }),
    ).toEqual([]);
  });

  test("when it may not list pods in every namespace, looks in the context's namespace", () => {
    const cluster = healthyCluster();

    cluster.refused.push("list pods -A");
    cluster.contextNamespace = "oneuptime";

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(result.findings).toEqual([]);
    expect(result.report).toContain(
      "namespace    : oneuptime (the context's: Kubernetes does not let you list pods in every namespace)\n",
    );
  });

  test("...and when OneUptime is not there, says why it could not look further, and asks for -n", () => {
    const cluster = healthyCluster();

    cluster.refused.push("list pods -A");

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(2);
    expect(result.stdout).toContain(
      'ERROR: could not auto-detect OneUptime namespace.\nKubernetes did not let you list pods in every namespace (Error from server (Forbidden): pods is forbidden: User "jane@example.com" cannot list resource "pods" in API group "" at the cluster scope), and the context\'s namespace, default, runs none of OneUptime\'s.\nPass --namespace <name>.\n',
    );
  });
});

describe("diagnose.sh --context", () => {
  test("runs every kubectl call against that context, and its next steps name it", () => {
    const cluster = withAWarning(healthyCluster());

    cluster.contexts = ["fake-context", "staging"];

    const result = runDiagnose(cluster, ["--context", "staging"]);
    const calls = callsOf(result);

    expect(result.status).toBe(0);
    expect(calls.length).toBeGreaterThan(50);
    expect(
      calls.filter((call) => {
        return !call.startsWith("--context staging ");
      }),
    ).toEqual([]);
    expect(result.report).toContain("kube context : staging\n");
    expect(result.report).toContain(
      "     helm upgrade oneuptime oneuptime/oneuptime -n oneuptime -f values.yaml --kube-context staging\n",
    );
    expect(result.report).toContain(
      "     ./diagnose.sh --context staging -n oneuptime -r oneuptime\n",
    );
    expect(result.report).toContain(
      "findings use your current context: add --context staging to them.",
    );
  });

  test("without it, no call names a context: kubectl's current one is used (control)", () => {
    const result = runDiagnose(withAWarning(healthyCluster()), []);

    expect(result.calls).not.toContain("--context");
    expect(result.report).toContain("kube context : fake-context\n");
    expect(result.report).toContain(
      "     ./diagnose.sh -n oneuptime -r oneuptime\n",
    );
  });
});

describe("the chart's troubleshooting guide", () => {
  test("has a Role, in OneUptime's namespace, that reads and runs commands in pods and does nothing else", () => {
    const { role, binding } = guideRbac();

    expect(role.metadata).toEqual({
      name: "oneuptime-diagnose",
      namespace: "oneuptime",
    });
    expect(binding.roleRef).toEqual({
      kind: "Role",
      name: "oneuptime-diagnose",
      apiGroup: "rbac.authorization.k8s.io",
    });
    expect(binding.metadata.namespace).toBe("oneuptime");
    for (const rule of role.rules) {
      for (const verb of rule.verbs) {
        expect({ resources: rule.resources, verb }).toEqual({
          resources: rule.resources,
          verb:
            rule.resources.join() === "pods/exec"
              ? expect.stringMatching(/^(create|get)$/)
              : expect.stringMatching(/^(get|list)$/),
        });
      }
    }
    // Secrets: the databases' passwords alone.
    expect(
      role.rules.find((rule) => {
        return rule.resources.includes("secrets");
      }),
    ).toEqual({
      apiGroups: [""],
      resources: ["secrets"],
      resourceNames: [
        "oneuptime-postgresql",
        "oneuptime-clickhouse",
        "oneuptime-valkey",
      ],
      verbs: ["get"],
    });
  });

  test("its Role gives all the script asks for: run under it alone, it skips nothing", () => {
    const cluster = healthyCluster();

    cluster.rules = guideRbac().role.rules;
    // A Role cannot list pods in every namespace: the context names its own.
    cluster.contextNamespace = "oneuptime";

    const result = runDiagnose(cluster, []);

    expect(result.findings).toEqual([]);
    expect(result.status).toBe(0);
    expect(result.calls).toContain(
      "-n oneuptime get secret oneuptime-postgresql ",
    );
    expect(result.calls).toContain(
      `-n oneuptime exec -i ${podOf(cluster, "oneuptime-postgresql-").metadata.name} -- sh -c `,
    );
    expect(result.calls).toContain(" logs ");
  });

  test("...and without its pods/exec rule, the run says what that skipped (control)", () => {
    const cluster = healthyCluster();

    cluster.rules = guideRbac().role.rules.filter((rule) => {
      return !rule.resources.includes("pods/exec");
    });
    cluster.contextNamespace = "oneuptime";

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(2);
    expect(result.findings[0].message).toContain(
      "Kubernetes does not let you exec into pods in namespace oneuptime",
    );
  });

  test("says what the script needs, how to check another cluster, and that an unreachable one exits 2", () => {
    expect(GUIDE).toContain("\n## What it needs from Kubernetes\n");
    expect(GUIDE).toContain("\n./diagnose.sh --context staging\n");
    expect(GUIDE).toContain(
      "./diagnose.sh --context staging   # check the cluster of another kubectl context",
    );
    // ... or one of OneUptime's own checks could not run (#13101).
    expect(GUIDE).toContain(
      "| `2` | It could not run its checks, or some of them: there is no `kubectl`, the cluster cannot be reached, Kubernetes did not give a permission a check needs (see [What it needs from Kubernetes](#what-it-needs-from-kubernetes)), or one of OneUptime's own checks could not run.",
    );
    expect(SOURCE).toContain(
      "#   ./diagnose.sh --context staging              # a kubectl context, not the current one",
    );
  });
});

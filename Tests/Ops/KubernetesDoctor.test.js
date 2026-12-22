/*
 * `oneuptime doctor --kubernetes` (Scripts/Install/KubernetesDoctor.js,
 * #12819): the doctor of a Helm release on any computer with kubectl -
 * Windows included - with diagnose.sh's ids and levels, npm run doctor's
 * output and JSON, and OneUptime's own findings said by the one renderer
 * every doctor calls (ServerFindings.js).
 */

const fs = require("fs");
const http = require("http");
const http2 = require("http2");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const {
  DOCTOR_COMMAND,
  OTLP_GRPC_ANSWER_MARK,
  addressFromHereFindings,
  appExecFailureOf,
  autoscalingFindings,
  chartFindingsOf,
  chartVersionOf,
  claimFindings,
  isMissingBinary,
  logErrorsOf,
  logReadsOf,
  logsSinceOf,
  logsWindowWords,
  migrateJobFindings,
  nodeFindings,
  optionsOf,
  otlpGrpcAnswerOf,
  otlpGrpcFindingOf,
  otlpGrpcProbeScript,
  podSignalFindings,
  run,
} = require("../../Scripts/Install/KubernetesDoctor");
const {
  askOtlpGrpc,
  TRACE_EXPORT_PATH,
} = require("../../Scripts/Install/OtlpGrpcCheck");
const {
  serverFindings: composeServerFindings,
} = require("../../Scripts/Install/Doctor");
const { appDoctorScript } = require("../../Scripts/Install/AppDoctorAnswer");
const { FINDING_ID_PATTERN } = require("../../Scripts/Install/DoctorFinding");
const { reportProblemsOf } = require("./Utils/DoctorReportSchema");

const REPO_ROOT = path.resolve(__dirname, "../..");
const DOCTOR_FILE = path.join(REPO_ROOT, "Scripts/Install/KubernetesDoctor.js");
const NOW = new Date("2026-12-04T09:30:00.000Z");
const PROOF = `${"a".repeat(32)}.${"b".repeat(64)}`;

const minutesAgo = (minutes) => {
  return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
};

const podOf = (component, changes) => {
  const pod = {
    metadata: {
      name: `oneuptime-${component}-5d9f-abcde`,
      namespace: "oneuptime",
      labels: { appname: "oneuptime", app: `oneuptime-${component}` },
    },
    spec: { nodeName: "node-1", containers: [{ name: component, env: [] }] },
    status: {
      phase: "Running",
      conditions: [
        { type: "Ready", status: "True", lastTransitionTime: minutesAgo(60) },
      ],
      containerStatuses: [
        { name: component, restartCount: 0, state: { running: {} } },
      ],
    },
  };

  return changes ? changes(pod) || pod : pod;
};

const APP_POD = podOf("app", (pod) => {
  pod.spec.containers[0].env = [
    { name: "HOST", value: "oneuptime.example.com" },
    { name: "HTTP_PROTOCOL", value: "https" },
    { name: "ONEUPTIME_SECRET", valueFrom: { secretKeyRef: { name: "x" } } },
  ];
});

const HEALTHY_ANSWER = {
  findings: [],
  checked: ["postgres", "clickhouse", "valkey", "migrations", "queue-workers"],
  unchecked: [],
  version: { current: "18.4.0", latest: "18.4.0", isUpdateAvailable: false },
  products: { switchedOff: [], source: "environment" },
  addressProof: PROOF,
};

const EMAIL_ANSWER = Object.assign({}, HEALTHY_ANSWER, {
  findings: [
    {
      id: "email-not-set-up",
      level: "fix",
      title: "Email",
      sentence: "OneUptime cannot send email.",
      fixSentence: "Set up SMTP.",
      adminPath: "/admin/settings/smtp",
      guidePath: "/docs/self-hosted/email",
    },
    {
      id: "chart-configuration-host-unset",
      level: "warn",
      title: "Helm chart",
      sentence: "host is not set.",
      fixSentence: "Set host.",
    },
  ],
});

// What DoctorInAppContainer.js prints in the app pod.
const answered = (answer) => {
  return {
    status: 0,
    stdout: `oneuptime-doctor-answer:${JSON.stringify(answer)}\n`,
    stderr: "",
  };
};

const ok = (value) => {
  return {
    status: 0,
    stdout: typeof value === "string" ? value : JSON.stringify(value),
    stderr: "",
  };
};

const failed = (stderr) => {
  return { status: 1, stdout: "", stderr: stderr };
};

// What kubectl says when the app's image has no such command.
const missingCommand = (command) => {
  return failed(
    `error: Internal error occurred: error executing command in container: failed to exec in container: failed to start exec "4f2a": OCI runtime exec failed: exec failed: unable to start container process: exec: "${command}": executable file not found in $PATH: unknown`,
  );
};

/*
 * A cluster kubectl answers for: each call's arguments are kept, and
 * anything not described here fails the test.
 */
const clusterOf = (changes) => {
  const state = Object.assign(
    {
      context: "kind-oneuptime",
      reachable: null,
      podsEverywhere: null,
      canI: {},
      pods: [APP_POD, podOf("worker")],
      podsError: null,
      events: [],
      nodes: [
        {
          metadata: { name: "node-1" },
          status: { conditions: [{ type: "Ready", status: "True" }] },
        },
      ],
      jobs: [
        {
          metadata: {
            name: "oneuptime-migrate-1",
            creationTimestamp: minutesAgo(90),
          },
          spec: {
            template: {
              spec: { containers: [{ image: "oneuptime/app:18.4.0" }] },
            },
          },
          status: {
            startTime: minutesAgo(90),
            completionTime: minutesAgo(80),
            conditions: [{ type: "Complete", status: "True" }],
          },
        },
      ],
      claims: [{ metadata: { name: "data" }, status: { phase: "Bound" } }],
      classes: [],
      hpas: [],
      chartFindings: "",
      nginxService: null,
      nginxServiceError: null,
      nginxDeployment: null,
      exec: () => {
        return answered({ status: 200, body: JSON.stringify(HEALTHY_ANSWER) });
      },
      otlpExec: null,
      // The app's image: "rust" has the oneuptime binary and no Node.js, "node" (before Rust) the reverse.
      runtime: "rust",
      logs: {},
    },
    changes || {},
  );
  const calls = [];
  const kubectl = (args, options) => {
    calls.push({ args: args, options: options });

    let rest = args.slice();

    if (rest[0] === "--context") {
      rest = rest.slice(2);
    }

    if (rest[0] === "-n") {
      rest = rest.slice(2);
    }

    const said = rest.join(" ");

    if (rest[0] === "version") {
      return ok("{}");
    }

    if (said === "config current-context") {
      return ok(`${state.context}\n`);
    }

    if (said.indexOf("get --raw /version") === 0) {
      return state.reachable ? failed(state.reachable) : ok("{}");
    }

    if (said === "get pods -A -l appname=oneuptime -o json") {
      return state.podsEverywhere || ok({ items: state.pods });
    }

    if (rest[0] === "auth" && rest[1] === "can-i") {
      const asked = rest.slice(2, rest.indexOf("-n")).join(" ");

      return ok(`${state.canI[asked] || "yes"}\n`);
    }

    if (said === "get pods -o json") {
      return state.podsError
        ? failed(state.podsError)
        : ok({ items: state.pods });
    }

    if (said === "get events -o json") {
      return ok({ items: state.events });
    }

    if (said === "get nodes -o json") {
      return ok({ items: state.nodes });
    }

    if (said.indexOf("get jobs") === 0) {
      return ok({ items: state.jobs });
    }

    if (said === "get pvc -o json") {
      return ok({ items: state.claims });
    }

    if (said === "get storageclass -o json") {
      return ok({ items: state.classes });
    }

    if (said === "get hpa -o json") {
      return ok({ items: state.hpas });
    }

    if (said.indexOf("get configmap oneuptime-chart-findings") === 0) {
      return state.chartFindings === null
        ? failed(
            'Error from server (NotFound): configmaps "oneuptime-chart-findings" not found',
          )
        : ok({ data: { "findings.txt": state.chartFindings } });
    }

    if (
      said.indexOf("get service ") === 0 &&
      said.indexOf("-nginx -o json") !== -1
    ) {
      if (state.nginxServiceError) {
        return failed(state.nginxServiceError);
      }

      return state.nginxService
        ? ok(state.nginxService)
        : failed(
            `Error from server (NotFound): services "${rest[2]}" not found`,
          );
    }

    if (
      said.indexOf("get deployment ") === 0 &&
      said.indexOf("-nginx -o json") !== -1
    ) {
      return state.nginxDeployment
        ? ok(state.nginxDeployment)
        : failed(
            `Error from server (NotFound): deployments.apps "${rest[2]}" not found`,
          );
    }

    if (rest[0] === "exec") {
      const command = rest.slice(rest.indexOf("--") + 1);

      if (command[0] !== (state.runtime === "node" ? "node" : "oneuptime")) {
        return missingCommand(command[0]);
      }

      const otlp =
        command[0] === "oneuptime"
          ? command[2] === "otlp-grpc"
          : command.some((part) => {
              return String(part).indexOf(OTLP_GRPC_ANSWER_MARK) !== -1;
            });

      if (state.otlpExec && otlp) {
        return state.otlpExec(rest);
      }

      return state.exec(rest);
    }

    if (rest[0] === "logs") {
      return ok(state.logs[rest.slice(1).join(" ")] || "");
    }

    throw new Error(`kubectl was asked what the test does not answer: ${said}`);
  };

  return { kubectl: kubectl, calls: calls };
};

// Runs the doctor against a cluster: its exit code, what it printed, and the calls made.
const runAgainst = async (cluster, argv, extra) => {
  const printed = [];
  const code = await run(
    Object.assign(
      {
        argv: argv || [],
        log: (line) => {
          printed.push(line);
        },
        kubectl: cluster.kubectl,
        request: () => {
          return Promise.resolve({ status: 200 });
        },
        now: NOW,
      },
      extra || {},
    ),
  );

  return { code: code, output: printed.join("\n"), calls: cluster.calls };
};

const reportOf = async (cluster, argv, extra) => {
  const result = await runAgainst(
    cluster,
    ["--json"].concat(argv || []),
    extra,
  );

  return Object.assign(result, { report: JSON.parse(result.output) });
};

const idsOf = (report) => {
  return report.findings.map((entry) => {
    return entry.id;
  });
};

describe("a healthy release", () => {
  test("prints npm run doctor's lines and summary, and exits 0", async () => {
    const { code, output } = await runAgainst(clusterOf(), ["--all"]);

    expect(code).toBe(0);
    expect(output).toContain(
      "Checking OneUptime on Kubernetes: namespace oneuptime, release oneuptime, context kind-oneuptime.",
    );
    expect(output).toContain(
      "  ✓ PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up.",
    );
    expect(output).toContain(
      "  ✓ From this computer, https://oneuptime.example.com reaches this OneUptime.",
    );
    expect(output).toContain(
      "  ✓ The migrate Job oneuptime-migrate-1 applied its release's migrations 80 minutes ago.",
    );
    expect(output.split("\n").pop()).toBe("Everything looks right.");
  });

  test("--json prints one doctor report of schema version 1, by the CLI's doctor, of the release", async () => {
    const { code, report } = await reportOf(clusterOf());

    expect(code).toBe(0);
    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.tool).toBe("oneuptime-doctor");
    expect(report.version).toBe("18.4.0");
    expect(report.target).toEqual({
      kind: "kubernetes",
      context: "kind-oneuptime",
      namespace: "oneuptime",
      release: "oneuptime",
      folder: null,
      host: "oneuptime.example.com",
    });
    expect(report.skipped).toEqual([]);
    expect(report.exitCode).toBe(0);

    for (const id of idsOf(report)) {
      expect(id).toMatch(FINDING_ID_PATTERN);
    }
  });

  test("--quiet prints nothing when all is well", async () => {
    const { code, output } = await runAgainst(clusterOf(), ["--quiet"]);

    expect(code).toBe(0);
    expect(output).toBe("");
  });

  test("asks the app with its own binary, oneuptime in-container doctor, which holds no key", async () => {
    const { calls } = await runAgainst(clusterOf());
    const execs = calls.filter((call) => {
      return call.args.indexOf("exec") !== -1;
    });

    // The Rust image has no Node.js: the binary reads the key in the pod.
    expect(execs.map((call) => call.args)).toEqual([
      [
        "--context",
        "kind-oneuptime",
        "-n",
        "oneuptime",
        "exec",
        "oneuptime-app-5d9f-abcde",
        "--",
        "oneuptime",
        "in-container",
        "doctor",
      ],
    ]);
  });

  test("asks a Node.js app image from before Rust with DoctorInAppContainer.js's script, which holds no key", async () => {
    const { code, calls } = await runAgainst(clusterOf({ runtime: "node" }));
    const execs = calls.filter((call) => {
      return call.args.indexOf("exec") !== -1;
    });

    expect(code).toBe(0);
    expect(
      execs.map((call) => {
        return call.args.slice(call.args.indexOf("--") + 1);
      }),
    ).toEqual([
      ["oneuptime", "in-container", "doctor"],
      ["node", "-e", appDoctorScript()],
    ]);
    expect(appDoctorScript()).toContain("process.env.ONEUPTIME_SECRET");
    // The script reads the key in the pod: no argument holds one.
    expect(
      execs.some((call) => {
        return call.args.some((argument) => {
          return /ONEUPTIME_SECRET=/.test(argument);
        });
      }),
    ).toBe(false);
  });
});

describe("OneUptime's own findings, said as on Docker Compose (#12819)", () => {
  const cluster = () => {
    return clusterOf({
      chartFindings: null,
      exec: () => {
        return answered({ status: 200, body: JSON.stringify(EMAIL_ANSWER) });
      },
    });
  };

  test("with the server's ids and levels, and the same fix and link as npm run doctor's", async () => {
    const { code, report } = await reportOf(cluster());
    const compose = composeServerFindings(
      { status: 200, json: EMAIL_ANSWER },
      "https://oneuptime.example.com",
    ).filter((entry) => {
      return entry.source === "server";
    });
    const kubernetes = report.findings.filter((entry) => {
      return entry.source === "server";
    });

    expect(code).toBe(1);
    expect(
      kubernetes.map((entry) => {
        return [entry.id, entry.level, entry.title, entry.fix];
      }),
    ).toEqual(
      compose.map((entry) => {
        return [entry.id, entry.level, entry.sentence, entry.fix];
      }),
    );
    expect(kubernetes[0].fix).toBe(
      "Set up SMTP. https://oneuptime.example.com/admin/settings/smtp",
    );
  });

  /*
   * #13101: a check of OneUptime's own that could not run - here whether
   * the queues have workers, as Valkey does not list its connections - is
   * no clean pass: it exits 2, as diagnose.sh does, unless something is to
   * fix. A check whose own read failed is a finding of its own, a warning.
   */
  test("exits 2 when only checks of OneUptime's own could not run, each skipped in --json", async () => {
    const answer = Object.assign({}, HEALTHY_ANSWER, {
      checked: ["postgres", "clickhouse", "valkey", "migrations"],
      unchecked: [
        {
          check: "queue-workers",
          title: "Queue workers",
          sentence:
            "Could not be checked: Valkey did not list its connections.",
        },
      ],
    });
    const uncheckedCluster = () => {
      return clusterOf({
        exec: () => {
          return answered({ status: 200, body: JSON.stringify(answer) });
        },
      });
    };
    const { code, report } = await reportOf(uncheckedCluster());

    expect(code).toBe(2);
    expect(report.exitCode).toBe(2);
    expect(report.skipped).toEqual([
      {
        id: "queue-workers",
        source: "server",
        component: "Queue workers",
        title: "Could not be checked: Valkey did not list its connections.",
        fix: null,
      },
    ]);
    expect(report.summary).toBe(
      "Nothing wrong found in 4 of the server's 5 checks; 1 could not run.",
    );

    const printed = await runAgainst(uncheckedCluster());

    expect(printed.code).toBe(2);
    expect(printed.output).toContain(
      "  • Queue workers: Could not be checked: Valkey did not list its connections.",
    );

    // Something to fix still exits 1.
    const withAFix = await runAgainst(
      clusterOf({
        exec: () => {
          return answered({
            status: 200,
            body: JSON.stringify(
              Object.assign({}, answer, { findings: EMAIL_ANSWER.findings }),
            ),
          });
        },
      }),
    );

    expect(withAFix.code).toBe(1);
  });

  test("an old server's 404 says to upgrade, as npm run doctor says to update", async () => {
    const { report } = await reportOf(
      clusterOf({
        exec: () => {
          return answered({ status: 404, body: "Not Found" });
        },
      }),
    );
    const entry = report.findings.find((each) => {
      return each.id === "server-too-old";
    });

    expect(entry.level).toBe("warn");
    expect(entry.title).toBe(
      "This version of OneUptime cannot tell the doctor how its databases, migrations, queues and setup are.",
    );
    expect(entry.fix).toBe(
      `Upgrade OneUptime to the latest chart with helm upgrade, then run ${DOCTOR_COMMAND} again.`,
    );
    expect(
      composeServerFindings({ status: 404 }, null).map((each) => {
        return [each.id, each.level];
      }),
    ).toEqual([["server-too-old", "warn"]]);
  });

  test("a key the app refuses from every caller is server-key-placeholder, in Helm's words", async () => {
    const { report } = await reportOf(
      clusterOf({
        exec: () => {
          return answered({ skipped: true });
        },
      }),
    );
    const entry = report.findings.find((each) => {
      return each.id === "server-key-placeholder";
    });

    expect(entry.level).toBe("warn");
    expect(entry.fix).toContain("Set oneuptimeSecret in your Helm values");
  });

  /*
   * #13114: the app pod reads its key from the file ONEUPTIME_SECRET_FILE
   * names, which wins over oneuptimeSecret (#12881), and only as it starts.
   * The script in the pod reads the same file, and its answer names it: a
   * key in it the app refuses is a file that changed since, not pods with
   * different values of oneuptimeSecret.
   */
  test("a key the app refuses, read from ONEUPTIME_SECRET_FILE, says to restart OneUptime's pods, and names the file", async () => {
    const { report } = await reportOf(
      clusterOf({
        exec: () => {
          return answered({
            keyFile: "/mnt/secrets/oneuptime-secret",
            status: 400,
            body: '{"message":"Invalid cluster key provided"}',
          });
        },
      }),
    );
    const entry = report.findings.find((each) => {
      return each.id === "server-key-refused";
    });

    expect(entry.level).toBe("warn");
    expect(entry.title).toBe(
      "OneUptime did not accept ONEUPTIME_SECRET, read from /mnt/secrets/oneuptime-secret (ONEUPTIME_SECRET_FILE) where it runs, so the doctor cannot ask it how it is: OneUptime reads that file only as it starts, and it held another key then.",
    );
    expect(entry.fix).toBe(
      `Restart OneUptime's pods, so that each reads the file again: kubectl -n oneuptime rollout restart deployment. Then run ${DOCTOR_COMMAND} again.`,
    );
  });

  test("a key file the app pod cannot read is server-key-file-unreadable, naming the file and why", async () => {
    const { report } = await reportOf(
      clusterOf({
        exec: () => {
          return answered({
            keyFile: "/mnt/secrets/oneuptime-secret",
            skipped: true,
            keyFileError: "EACCES",
          });
        },
      }),
    );
    const entry = report.findings.find((each) => {
      return each.id === "server-key-file-unreadable";
    });

    expect(entry.level).toBe("warn");
    expect(entry.title).toBe(
      "Could not ask OneUptime how it is: ONEUPTIME_SECRET_FILE names /mnt/secrets/oneuptime-secret, which could not be read where OneUptime runs (EACCES).",
    );
    expect(entry.fix).toContain(
      "make it readable by the user OneUptime runs as",
    );
    expect(entry.fix).toContain(
      "kubectl -n oneuptime rollout restart deployment",
    );
    expect(
      report.findings.some((each) => {
        return each.id === "server-key-placeholder";
      }),
    ).toBe(false);
  });

  test("an app that does not answer in time is server-not-answering, to fix", async () => {
    const { code, report } = await reportOf(
      clusterOf({
        exec: () => {
          return {
            error: { code: "ETIMEDOUT" },
            status: null,
            stdout: "",
            stderr: "",
          };
        },
      }),
    );
    const entry = report.findings.find((each) => {
      return each.id === "server-not-answering";
    });

    expect(code).toBe(1);
    expect(entry.level).toBe("fix");
    expect(entry.title).toContain("within 20 seconds");
    expect(entry.fix).toBe(
      `Read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200. Then run ${DOCTOR_COMMAND} again.`,
    );
  });

  test("the chart's findings are said from its ConfigMap, and left out of the server's copy", async () => {
    const { report } = await reportOf(
      clusterOf({
        chartFindings:
          "warn|host-unset|host is not set, so links point at localhost.|Set host in your Helm values.\n",
        exec: () => {
          return answered({ status: 200, body: JSON.stringify(EMAIL_ANSWER) });
        },
      }),
    );
    const chart = report.findings.filter((entry) => {
      return entry.id === "chart-configuration-host-unset";
    });

    expect(chart).toHaveLength(1);
    expect(chart[0]).toMatchObject({
      level: "warn",
      source: "host",
      component: "Helm chart",
      title: "host is not set, so links point at localhost.",
    });
  });
});

describe("what Kubernetes does not let it do", () => {
  test("a refused exec is a check that could not run: skipped, and exit 2", async () => {
    const { code, report } = await reportOf(
      clusterOf({ canI: { "create pods --subresource=exec": "no" } }),
    );

    expect(code).toBe(2);
    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.skipped).toEqual([
      expect.objectContaining({
        id: "access-exec-refused",
        source: "host",
        component: "access",
      }),
    ]);
    expect(idsOf(report)).not.toContain("access-exec-refused");
  });

  test("an exec Kubernetes refuses when it is tried says so once", async () => {
    const { code, report } = await reportOf(
      clusterOf({
        exec: () => {
          return failed(
            'Error from server (Forbidden): pods "oneuptime-app" is forbidden: User "me" cannot create resource "pods/exec"',
          );
        },
      }),
    );

    expect(code).toBe(2);
    expect(
      report.skipped.map((entry) => {
        return entry.id;
      }),
    ).toEqual(["access-exec-refused"]);
  });

  /*
   * #13099: an exec Kubernetes did not refuse failed for another reason,
   * which the finding says, in diagnose.sh's words: never the exec
   * permission, which the doctor has.
   */
  describe("an exec that fails for another reason", () => {
    const APP = APP_POD.metadata.name;
    const uncheckedOf = async (stderr) => {
      const { code, report } = await reportOf(
        clusterOf({
          exec: () => {
            return failed(stderr);
          },
        }),
      );

      expect(code).toBe(2);
      return report.skipped.find((entry) => {
        return entry.id === "server-unchecked";
      });
    };

    test("the app container is not running, past kubectl's notice of the container it chose", async () => {
      const entry = await uncheckedOf(
        [
          'Defaulted container "oneuptime-app" out of: oneuptime-app, wait-for-postgres (init)',
          'error: unable to upgrade connection: container not found ("oneuptime-app")',
        ].join("\n"),
      );

      expect(entry).toEqual({
        id: "server-unchecked",
        source: "host",
        component: "app",
        title: `Could not run oneuptime in the app pod ${APP}, whose app container is not running (error: unable to upgrade connection: container not found ("oneuptime-app")), so OneUptime could not say how its databases, migrations, queues and setup are`,
        fix: `Read why the app container is not running or not ready: kubectl -n oneuptime describe pod ${APP}, and its log, kubectl -n oneuptime logs ${APP} -c oneuptime-app --previous (the run before its last restart). A crash-looping pod's own finding quotes the error it ended with. Then run ${DOCTOR_COMMAND} again.`,
      });
    });

    test("its node does not answer: the node, by name", async () => {
      const entry = await uncheckedOf(
        "Error from server: error dialing backend: dial tcp 10.0.0.12:10250: connect: connection refused",
      );

      expect(entry.title).toBe(
        `Could not run oneuptime in the app pod ${APP}: the API server could not reach the Kubernetes node it runs on, node-1 (Error from server: error dialing backend: dial tcp 10.0.0.12:10250: connect: connection refused), so OneUptime could not say how its databases, migrations, queues and setup are`,
      );
      expect(entry.fix).toBe(
        `Check that node: kubectl get node node-1, then kubectl describe node node-1. The API server reaches a pod's containers through its node's kubelet (port 10250), for kubectl exec and logs alike: a node that is down or NotReady, or a firewall in between, stops both. Then run ${DOCTOR_COMMAND} again.`,
      );
    });

    test("the command ends printing nothing, killed for its memory: how it ended, and to run it again", async () => {
      const entry = await uncheckedOf("command terminated with exit code 137");

      expect(entry.title).toBe(
        `Could not run oneuptime in the app pod ${APP} (oneuptime printed nothing: command terminated with exit code 137), so OneUptime could not say how its databases, migrations, queues and setup are`,
      );
      expect(entry.fix).toBe(
        `Run ${DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it.`,
      );
    });

    test("from the pod's state when kubectl's words do not say: a container waiting to restart, or a pod not Ready", () => {
      const pod = (containerState, ready) => {
        return {
          metadata: { name: "oneuptime-app-5d9f-abcde" },
          spec: { nodeName: "node-1" },
          status: {
            phase: "Running",
            conditions: [{ type: "Ready", status: ready }],
            containerStatuses: [
              { name: "oneuptime-app", state: containerState },
            ],
          },
        };
      };
      const timedOut = failed("error: Timeout occurred");

      expect(
        appExecFailureOf(
          pod({ waiting: { reason: "CrashLoopBackOff" } }, "False"),
          "oneuptime",
          "oneuptime",
          timedOut,
        ).cause,
      ).toBe(
        ", whose app container is in CrashLoopBackOff (error: Timeout occurred)",
      );
      expect(
        appExecFailureOf(
          pod({ running: {} }, "False"),
          "oneuptime",
          "oneuptime",
          timedOut,
        ).cause,
      ).toBe(", which is not Ready (error: Timeout occurred)");
      expect(
        appExecFailureOf(
          pod({ running: {} }, "True"),
          "oneuptime",
          "oneuptime",
          timedOut,
        ),
      ).toEqual({
        cause: " (error: Timeout occurred)",
        fix: `Run ${DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it.`,
      });
    });
  });

  test.each([
    ["kubectl is not installed", { kubectlMissing: true }, "kubectl-missing"],
    [
      "the cluster cannot be reached",
      {
        reachable:
          "Unable to connect to the server: dial tcp 10.0.0.1:443: i/o timeout",
      },
      "cluster-unreachable",
    ],
    [
      "the cluster refuses the credentials",
      {
        reachable: "error: You must be logged in to the server (Unauthorized)",
      },
      "cluster-credentials-refused",
    ],
    [
      "OneUptime runs in two namespaces",
      {
        podsEverywhere: ok({
          items: [
            { metadata: { name: "a", namespace: "production" } },
            { metadata: { name: "b", namespace: "staging" } },
          ],
        }),
      },
      "namespace-ambiguous",
    ],
    [
      "OneUptime runs in no namespace",
      { podsEverywhere: ok({ items: [] }) },
      "namespace-not-found",
    ],
    [
      "pods cannot be listed",
      { canI: { "list pods": "no" } },
      "access-pods-refused",
    ],
  ])("%s: nothing is checked, and it exits 2", async (_title, changes, id) => {
    const cluster = clusterOf(changes);
    const kubectl = changes.kubectlMissing
      ? () => {
          return {
            error: { code: "ENOENT" },
            status: null,
            stdout: "",
            stderr: "",
          };
        }
      : cluster.kubectl;
    const { code, report } = await reportOf({ kubectl: kubectl, calls: [] });

    expect(code).toBe(2);
    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.skipped.map((entry) => entry.id)).toEqual([id]);
    expect(report.summary).toBe("Nothing could be checked.");
  });
});

describe("what stops a pod (diagnose.sh's ids)", () => {
  const signalsOf = (pods, extra) => {
    return podSignalFindings(
      Object.assign(
        {
          pods: pods,
          events: [],
          now: NOW,
          namespace: "oneuptime",
          canListEvents: true,
          readCrash: () => {
            return { log: "" };
          },
        },
        extra || {},
      ),
    ).findings;
  };

  test("a container in CrashLoopBackOff: why its last run ended, and its log's error", () => {
    const pod = podOf("app", (each) => {
      each.status.containerStatuses[0] = {
        name: "app",
        restartCount: 7,
        state: { waiting: { reason: "CrashLoopBackOff" } },
        lastState: {
          terminated: {
            reason: "Error",
            exitCode: 1,
            finishedAt: minutesAgo(2),
          },
        },
      };
    });
    const [entry] = signalsOf([pod], {
      readCrash: () => {
        return {
          log: "Starting\nError: connect ECONNREFUSED 10.0.0.5:5432\n    at TCPConnectWrap.afterConnect\nExiting",
        };
      },
    });

    expect(entry).toMatchObject({
      id: "container-crashing",
      level: "fix",
      component: "oneuptime-app-5d9f-abcde",
      message:
        "oneuptime-app-5d9f-abcde: Container app is in CrashLoopBackOff: its last run ended with exit code 1. Its log says: Error: connect ECONNREFUSED 10.0.0.5:5432",
    });
    expect(entry.details[0]).toBe(
      "Its last run ended 2 minutes ago with exit code 1.",
    );
    expect(entry.details).toContain(
      "  Error: connect ECONNREFUSED 10.0.0.5:5432",
    );
  });

  test.each([
    ["ImagePullBackOff", "image-pull-failing"],
    ["CreateContainerConfigError", "container-not-created"],
  ])("a container waiting in %s is %s, to fix", (reason, id) => {
    const pod = podOf("worker", (each) => {
      each.status.phase = "Pending";
      each.status.containerStatuses[0].state = {
        waiting: { reason: reason, message: 'secret "x" not found' },
      };
    });

    expect(signalsOf([pod]).map((entry) => [entry.id, entry.level])).toEqual([
      [id, "fix"],
    ]);
  });

  test("an init container that fails holds the pod: init-container-crashing", () => {
    const pod = podOf("app", (each) => {
      each.status.phase = "Pending";
      each.status.initContainerStatuses = [
        {
          name: "wait-for-postgres",
          restartCount: 3,
          state: { waiting: { reason: "CrashLoopBackOff" } },
        },
      ];
    });

    expect(signalsOf([pod])[0].id).toBe("init-container-crashing");
  });

  test("killed for memory in the last day, restarting, not ready, evicted", () => {
    const oom = podOf("worker", (each) => {
      each.status.containerStatuses[0] = {
        name: "worker",
        restartCount: 1,
        state: { running: {} },
        lastState: {
          terminated: {
            reason: "OOMKilled",
            exitCode: 137,
            finishedAt: minutesAgo(180),
          },
        },
      };
    });
    const restarting = podOf("probe-one", (each) => {
      each.status.containerStatuses[0] = {
        name: "probe",
        restartCount: 6,
        state: { running: {} },
        lastState: {
          terminated: {
            reason: "Error",
            exitCode: 1,
            finishedAt: minutesAgo(300),
          },
        },
      };
    });
    const notReady = podOf("home", (each) => {
      each.status.conditions = [
        { type: "Ready", status: "False", lastTransitionTime: minutesAgo(10) },
      ];
    });
    const evicted = podOf("ingress", (each) => {
      each.status.phase = "Failed";
      each.status.reason = "Evicted";
      each.status.message = "The node was low on resource: memory.";
    });
    const findings = signalsOf([oom, restarting, notReady, evicted], {
      events: [
        {
          kind: "Pod",
          name: "oneuptime-home-5d9f-abcde",
          reason: "Unhealthy",
          time: minutesAgo(1),
          message:
            "Readiness probe failed: HTTP probe failed with statuscode: 503",
        },
      ],
    });

    expect(findings.map((entry) => [entry.id, entry.level])).toEqual([
      ["container-oom-killed", "fix"],
      ["container-restarting", "warn"],
      ["pod-not-ready", "fix"],
      ["pods-evicted", "warn"],
    ]);
    expect(findings[2].message).toBe(
      "oneuptime-home-5d9f-abcde is Running but not Ready for 10 minutes: Readiness probe failed: HTTP probe failed with statuscode: 503",
    );
  });

  test("a volume that would not mount in the last hour is to fix while its pod waits", () => {
    const pod = podOf("postgresql", (each) => {
      each.status.phase = "Pending";
      each.status.containerStatuses = [];
    });
    const findings = signalsOf([pod], {
      events: [
        {
          kind: "Pod",
          name: pod.metadata.name,
          reason: "FailedMount",
          time: minutesAgo(5),
          message: 'MountVolume.SetUp failed for volume "data"',
        },
      ],
    });

    expect(findings.map((entry) => [entry.id, entry.level])).toEqual([
      ["volume-mount-failing", "fix"],
    ]);
  });

  test("the nodes the pods run on: NotReady is to fix, pressure worth a look", () => {
    const nodes = {
      items: [
        {
          metadata: { name: "node-1" },
          status: { conditions: [{ type: "Ready", status: "False" }] },
        },
        {
          metadata: { name: "node-2" },
          status: {
            conditions: [
              { type: "Ready", status: "True" },
              { type: "DiskPressure", status: "True" },
            ],
          },
        },
        {
          metadata: { name: "elsewhere" },
          status: { conditions: [{ type: "Ready", status: "False" }] },
        },
      ],
    };

    expect(
      nodeFindings(nodes, ["node-1", "node-2"]).map((entry) => [
        entry.id,
        entry.level,
      ]),
    ).toEqual([
      ["node-not-ready", "fix"],
      ["node-disk-pressure", "warn"],
    ]);
  });
});

describe("the migrate Job, the claims, the autoscalers and the chart", () => {
  const job = (status, image) => {
    return {
      metadata: {
        name: "oneuptime-migrate-2",
        creationTimestamp: minutesAgo(30),
      },
      spec: {
        template: {
          spec: { containers: [{ image: image || "oneuptime/app:18.5.0" }] },
        },
      },
      status: status,
    };
  };
  const jobFindings = (status, lines) => {
    return migrateJobFindings({
      jobs: { items: [job(status)] },
      now: NOW,
      namespace: "oneuptime",
      release: "oneuptime",
      kubectl: "kubectl",
      context: null,
      readLog: () => {
        return lines || [];
      },
    });
  };

  test("a failed migrate Job names its error and how to run it again", () => {
    const [entry] = jobFindings(
      {
        startTime: minutesAgo(30),
        failed: 6,
        conditions: [
          { type: "Failed", status: "True", reason: "BackoffLimitExceeded" },
        ],
      },
      ["Running migration 1809", 'Error: column "x" already exists'],
    );

    expect(entry.id).toBe("migrate-job-failed");
    expect(entry.level).toBe("fix");
    expect(entry.message).toContain(
      'Its log says: Error: column "x" already exists',
    );
    expect(entry.fix).toContain(
      "kubectl -n oneuptime delete job oneuptime-migrate-2, then helm upgrade oneuptime oneuptime/oneuptime -n oneuptime --version 18.5.0 --reset-then-reuse-values.",
    );
  });

  /*
   * The migrate Job refuses an upgrade that skips a major version before it
   * migrates anything (#12864), the same way each time it runs: its fix
   * takes the major versions in turn, as diagnose.sh's and OneUptime
   * Health's do (#13116), not the same chart again.
   */
  test("one that refused the upgrade as it skips a major version says to take the major versions in turn, not to run it again", () => {
    const refused = [
      "INFO OneUptime migrate: checking the version this database is migrated to",
      "ERROR Migrate failed:",
      "ERROR MajorVersionSkipError: Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 16.2.0, and this is 18.5.0. Upgrade one major version at a time (v16 -> v17 -> v18) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (v17, v18) with helm upgrade --version, and let its migrate Job finish between steps. Nothing was migrated.",
    ];
    const steps =
      "Upgrade one major version at a time (v16 -> v17 -> v18), with the latest chart of each in turn: helm upgrade oneuptime oneuptime/oneuptime -n oneuptime --version <chart version> --reset-then-reuse-values, and let its migrate Job finish before the next. Under Argo CD, set the chart version and sync, one major version at a time. To skip one anyway, with a backup you have checked, set migrate.allowMajorSkip: true for that upgrade.";

    const [failed] = jobFindings(
      {
        startTime: minutesAgo(5),
        failed: 7,
        conditions: [
          { type: "Failed", status: "True", reason: "BackoffLimitExceeded" },
        ],
      },
      refused,
    );

    expect(failed.id).toBe("migrate-job-failed");
    expect(failed.level).toBe("fix");
    expect(failed.message).toContain(
      "Its log says: ERROR MajorVersionSkipError: Refusing to skip multiple major versions in one upgrade",
    );
    expect(failed.fix).toBe(
      `It refused the upgrade before it migrated anything, as it skips a major version, and refuses it again each time it runs. ${steps}`,
    );
    expect(failed.fix).not.toContain("delete job");

    const [retrying] = jobFindings(
      { startTime: minutesAgo(5), failed: 2, conditions: [] },
      refused,
    );

    expect(retrying.id).toBe("migrate-job-retrying");
    expect(retrying.fix).toBe(
      `It refuses the upgrade before it migrates anything, as it skips a major version, and each of its tries, up to migrate.backoffLimit, refuses it again. ${steps}`,
    );

    // With --context, its helm upgrade names that context.
    const [inContext] = migrateJobFindings({
      jobs: {
        items: [
          job({
            startTime: minutesAgo(5),
            failed: 7,
            conditions: [{ type: "Failed", status: "True" }],
          }),
        ],
      },
      now: NOW,
      namespace: "oneuptime",
      release: "oneuptime",
      kubectl: "kubectl --context staging",
      context: "staging",
      readLog: () => {
        return refused;
      },
    });

    expect(inContext.fix).toContain(
      "--reset-then-reuse-values --kube-context staging, and let its migrate Job finish before the next.",
    );
  });

  test("a slow one, and one that tries again, are worth a look", () => {
    expect(
      jobFindings({ startTime: minutesAgo(20), conditions: [] })[0].id,
    ).toBe("migrate-job-slow");
    expect(
      jobFindings({ startTime: minutesAgo(5), failed: 1, conditions: [] })[0]
        .id,
    ).toBe("migrate-job-retrying");
    expect(chartVersionOf("oneuptime/app:enterprise-18.5.1")).toBe("18.5.1");
    expect(chartVersionOf("oneuptime/app:release")).toBe("<chart version>");
  });

  test("a claim that names no class waits for a default the cluster does not have", () => {
    const findings = claimFindings({
      claims: {
        items: [
          {
            metadata: { name: "data-postgresql-0" },
            spec: {},
            status: { phase: "Pending" },
          },
        ],
      },
      classes: { items: [{ metadata: { name: "standard" } }] },
      events: [],
      namespace: "oneuptime",
      kubectl: "kubectl",
    });

    expect(findings[0].id).toBe("volume-claim-no-default-class");
    expect(findings[0].fix).toContain("kubectl patch storageclass standard");
  });

  test("an autoscaler at its maximum, and the chart's own lines", () => {
    expect(
      autoscalingFindings({
        items: [
          {
            metadata: { name: "oneuptime-app" },
            spec: { maxReplicas: 4 },
            status: { currentReplicas: 4 },
          },
        ],
      })[0].id,
    ).toBe("autoscaling-at-max");
    expect(
      chartFindingsOf(
        "fix|tls-secret-missing|The TLS Secret is missing.|Create it.\n",
      ).map((entry) => {
        return [entry.id, entry.level, entry.fix];
      }),
    ).toEqual([
      ["chart-configuration-tls-secret-missing", "fix", "Create it."],
    ]);
  });
});

describe("the address people open, from this computer", () => {
  test.each([
    [{ status: 200 }, "address-reaches-from-here", "ok"],
    [{ status: 404 }, "address-not-this-oneuptime-from-here", "fix"],
    [{ error: "ENOTFOUND" }, "host-does-not-resolve-from-here", "warn"],
    [{ error: "ECONNREFUSED" }, "address-refused-from-here", "warn"],
    [{ error: "ETIMEDOUT" }, "address-timed-out-from-here", "warn"],
    [
      { error: "CERT_HAS_EXPIRED", message: "certificate has expired" },
      "certificate-refused-from-here",
      "fix",
    ],
    [
      { error: "EPROTO", message: "write EPROTO" },
      "address-unreachable-from-here",
      "warn",
    ],
  ])("%j is %s", (response, id, level) => {
    const [entry] = addressFromHereFindings(
      "https://oneuptime.example.com",
      "oneuptime.example.com",
      PROOF,
      response,
    );

    expect([entry.id, entry.level]).toEqual([id, level]);
  });

  test("is asked with the proof the server gave, at HOST from the app pod", async () => {
    const asked = [];

    await runAgainst(clusterOf(), [], {
      request: (url) => {
        asked.push(url);
        return Promise.resolve({ status: 200 });
      },
    });

    expect(asked).toEqual([
      `https://oneuptime.example.com/status-page-api/custom-domain-readiness/${PROOF}`,
    ]);
  });
});

describe("--logs", () => {
  test("shows the errors each component logged, the last ten at most", async () => {
    const log = [
      "2026-12-04T09:00:00.000000000Z Starting",
      '2026-12-04T09:01:00.000000000Z {"time":"x","level":"ERROR","message":"Valkey is not connected","reference":"1a2b3c4d"}',
      "2026-12-04T09:02:00.000000000Z     at Object.<anonymous> (/usr/src/app/Index.ts:1:1)",
    ].join("\n");
    const { output } = await runAgainst(
      clusterOf({
        logs: {
          "oneuptime-app-5d9f-abcde -c app --timestamps --since=30m": log,
        },
      }),
      ["--since", "30m"],
    );

    expect(output).toContain("Errors logged in the last 30 minutes:");
    expect(output).toContain("  ! app (1 pod): 1 error:");
    expect(output).toContain(
      "        oneuptime-app-5d9f-abcde  2026-12-04 09:01:00 UTC  ERROR [ref 1a2b3c4d] Valkey is not connected",
    );
    expect(output).toContain("  ✓ worker (1 pod): no errors");
    expect(logErrorsOf(log, 10).count).toBe(1);
  });

  test("reads the run a restart replaced, and init containers, and keeps lines that carry their own time (#12819)", async () => {
    const restarted = podOf("worker", (pod) => {
      pod.status.containerStatuses[0].restartCount = 2;
      pod.status.initContainerStatuses = [
        {
          name: "wait-for-postgres",
          restartCount: 0,
          state: { terminated: { exitCode: 0 } },
        },
      ];
    });
    const cluster = clusterOf({
      pods: [APP_POD, restarted],
      logs: {
        "oneuptime-worker-5d9f-abcde -c worker --timestamps --since=1h --previous":
          "2026-12-04T09:05:00.5Z 2026-12-04 09:05:00 Unhandled rejection: connect ECONNREFUSED",
        "oneuptime-worker-5d9f-abcde -c wait-for-postgres --timestamps --since=1h":
          "2026-12-04T09:00:00Z Error: PostgreSQL is not ready",
      },
    });
    const { output } = await runAgainst(cluster, ["--logs"]);

    expect(output).toContain("Errors logged in the last hour:");
    expect(output).toContain("  ! worker (1 pod): 2 errors:");
    expect(output).toContain(
      "        oneuptime-worker-5d9f-abcde/wait-for-postgres  2026-12-04 09:00:00 UTC  Error: PostgreSQL is not ready",
    );
    expect(output).toContain(
      "        oneuptime-worker-5d9f-abcde (previous)  2026-12-04 09:05:00 Unhandled rejection: connect ECONNREFUSED",
    );
    expect(
      logReadsOf(restarted).map((entry) => {
        return entry.who;
      }),
    ).toEqual([
      "oneuptime-worker-5d9f-abcde/wait-for-postgres",
      "oneuptime-worker-5d9f-abcde",
      "oneuptime-worker-5d9f-abcde (previous)",
    ]);
  });

  test("does not read a container that waits to start and never ran", () => {
    const waiting = podOf("app", (pod) => {
      pod.status.containerStatuses[0].state = {
        waiting: { reason: "ContainerCreating" },
      };
    });

    expect(logReadsOf(waiting)).toEqual([]);
  });

  test("--component reads one component's logs, and names the others when none is of it", async () => {
    const { output, code } = await runAgainst(clusterOf(), [
      "--component",
      "nginx",
    ]);

    expect(output).toContain("Errors logged in the last hour by nginx:");
    expect(output).toContain(
      "  • No OneUptime pod is of component nginx. Its components: app, worker.",
    );
    expect(output).toContain(
      "No OneUptime pod is of component nginx, so no log was read",
    );
    expect(code).toBe(2);

    const { output: appOnly } = await runAgainst(clusterOf(), [
      "--component",
      "app",
    ]);

    expect(appOnly).toContain("  ✓ app (1 pod): no errors");
    expect(appOnly).not.toContain("worker (1 pod)");
  });

  test.each([
    ["30m", "30m", "in the last 30 minutes"],
    ["1h", "1h", "in the last hour"],
    ["2d", "48h", "in the last 2 days"],
    ["06h", "6h", "in the last 6 hours"],
    ["1h30m", "1h30m", "in the last 1h30m"],
  ])("reads --since %s as kubectl's %s, %s", (given, since, words) => {
    expect(logsSinceOf(given)).toBe(since);
    expect(logsWindowWords(since)).toBe(words);
  });
});

describe("its options", () => {
  test("takes the namespace, the release, the kube context and what to print", () => {
    expect(
      optionsOf([
        "-n",
        "prod",
        "--release=one",
        "--kube-context",
        "gke",
        "--json",
        "--since",
        "2h",
      ]),
    ).toEqual({
      namespace: "prod",
      release: "one",
      context: "gke",
      json: true,
      quiet: false,
      all: false,
      logs: true,
      since: "2h",
      component: null,
    });
  });

  test("lets --json win over --quiet, as npm run doctor and diagnose.sh do", () => {
    expect(optionsOf(["--quiet", "--json"])).toMatchObject({
      json: true,
      quiet: false,
    });
    expect(optionsOf(["--quiet"])).toMatchObject({ json: false, quiet: true });
  });

  test.each([
    [["--since", "0m"], "--since 0m is not a time to read the logs from."],
    [["--since", "1w"], "--since 1w is not a time to read the logs from."],
    [
      ["--fix"],
      "--fix is npm run doctor's, on Docker Compose, so it goes with oneuptime doctor --compose, not --kubernetes.",
    ],
    [
      ["--reference=1a2b3c4d"],
      "--reference is npm run doctor's, on Docker Compose, so it goes with oneuptime doctor --compose, not --kubernetes.",
    ],
    [["--watch"], `--watch is not an option of ${DOCTOR_COMMAND}.`],
    [["-n"], "-n needs a value."],
    [["--component"], "--component needs a value."],
  ])("refuses %j", (argv, problem) => {
    expect(optionsOf(argv).problem).toBe(problem);
  });

  test("--bundle points at diagnose.sh from the OneUptime it checks, which writes it on Kubernetes, and exits 2", async () => {
    const { code, report } = await reportOf(clusterOf(), ["--bundle"]);

    expect(code).toBe(2);
    expect(report.findings[0].id).toBe("doctor-option-invalid");
    // As the Kubernetes guide says: the reader's own OneUptime serves the script of its release.
    expect(report.findings[0].fix).toContain(
      "https://<your OneUptime>/install/diagnose -o diagnose.sh",
    );
    expect(report.findings[0].fix).toContain("bash diagnose.sh --bundle");
    expect(report.findings[0].fix).not.toMatch(/github/i);
  });
});

describe("on any computer: kubectl and Node.js are all it runs (#12819)", () => {
  let work;

  beforeEach(() => {
    work = fs.mkdtempSync(path.join(os.tmpdir(), "kubernetes-doctor-"));
  });

  afterEach(() => {
    fs.rmSync(work, { recursive: true, force: true });
  });

  test("runs with a PATH that holds kubectl and node alone: no bash, jq or curl", () => {
    // A kubectl that answers as clusterOf's does, run as a program; an app pod with no HOST, so nothing is asked of the network.
    const appPod = podOf("app");
    const answers = {
      version: "{}",
      "config current-context": "kind-oneuptime\n",
      "get pods -A -l appname=oneuptime -o json": JSON.stringify({
        items: [appPod],
      }),
      "get pods -o json": JSON.stringify({ items: [appPod] }),
      "get events -o json": '{"items":[]}',
      "get nodes -o json": '{"items":[]}',
      "get pvc -o json": '{"items":[]}',
      "get hpa -o json": '{"items":[]}',
    };
    const kubectl = path.join(work, "kubectl");

    fs.writeFileSync(
      kubectl,
      [
        "#!/usr/bin/env node",
        `const answers = ${JSON.stringify(answers)};`,
        "let args = process.argv.slice(2);",
        'if (args[0] === "--context") args = args.slice(2);',
        'if (args[0] === "-n") args = args.slice(2);',
        'const said = args.join(" ");',
        'if (args[0] === "version") { process.stdout.write("{}"); process.exit(0); }',
        'if (said.indexOf("get --raw") === 0) { process.stdout.write("{}"); process.exit(0); }',
        'if (args[0] === "auth") { process.stdout.write("yes\\n"); process.exit(0); }',
        'if (said.indexOf("get jobs") === 0) { process.stdout.write(\'{"items":[]}\'); process.exit(0); }',
        'if (args[0] === "exec") { process.stdout.write("oneuptime-doctor-answer:" + JSON.stringify({ status: 200, body: JSON.stringify({ findings: [], checked: ["queue-workers"], version: { current: "18.4.0" } }) }) + "\\n"); process.exit(0); }',
        "if (answers[said] !== undefined) { process.stdout.write(answers[said]); process.exit(0); }",
        'process.stderr.write("not found\\n"); process.exit(1);',
      ].join("\n"),
    );
    fs.chmodSync(kubectl, 0o755);
    fs.symlinkSync(process.execPath, path.join(work, "node"));

    const result = spawnSync(process.execPath, [DOCTOR_FILE, "--json"], {
      cwd: work,
      env: { PATH: work, HOME: work },
      encoding: "utf8",
      timeout: 60000,
    });
    const report = JSON.parse(result.stdout);

    expect(result.stderr).toBe("");
    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.findings.map((entry) => entry.id)).toContain(
      "server-healthy",
    );
    expect(result.status).toBe(0);
  }, 60000);

  test("names no shell, jq or curl in what it runs", () => {
    const text = fs.readFileSync(DOCTOR_FILE, "utf8");

    expect(text).toContain('spawnSync("kubectl", args, {');
    expect(text).not.toMatch(/spawnSync\("(bash|sh|jq|curl)"/);
    expect(text).not.toMatch(/shell:\s*true/);
  });
});

describe("the gateway Service's OTLP over gRPC port (#13104)", () => {
  const otlpAnswered = (answer) => {
    return {
      status: 0,
      stdout: `${OTLP_GRPC_ANSWER_MARK}${JSON.stringify(answer)}\n`,
      stderr: "",
    };
  };
  const nginxServiceOf = (options) => {
    const given = options || {};

    return {
      metadata: { name: "oneuptime-nginx", namespace: "oneuptime" },
      spec: {
        type: given.type || "ClusterIP",
        ports: given.closePort
          ? [{ name: "oneuptime-http", port: 80 }]
          : [
              { name: "oneuptime-http", port: 80 },
              { name: "otlp-grpc", port: given.port || 4317 },
            ],
        externalIPs: given.externalIPs || undefined,
      },
      status: given.externalIp
        ? { loadBalancer: { ingress: [{ ip: given.externalIp }] } }
        : given.externalHostname
          ? {
              loadBalancer: {
                ingress: [{ hostname: given.externalHostname }],
              },
            }
          : {},
    };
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
  const runProbe = (target, proxyProtocol) => {
    return new Promise((resolve, reject) => {
      const child = spawn(
        process.execPath,
        [
          "-e",
          otlpGrpcProbeScript(),
          target.address,
          String(target.port),
          proxyProtocol ? "true" : "false",
        ],
        { env: { PATH: process.env.PATH } },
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
        resolve({ status: status, stdout: stdout, stderr: stderr });
      });
    });
  };

  describe("the in-pod probe script (otlpGrpcProbeScript & otlpGrpcAnswerOf)", () => {
    test("matches askOtlpGrpc against a real HTTP/2 gRPC server, with and without PROXY protocol", async () => {
      const asked = [];
      const grpc = http2.createServer();

      grpc.on("stream", (stream, headers) => {
        asked.push({ method: headers[":method"], path: headers[":path"] });
        stream.on("data", () => {});
        stream.on("end", () => {
          stream.respond(
            { ":status": 200, "content-type": "application/grpc" },
            { waitForTrailers: true },
          );
          stream.on("wantTrailers", () => {
            stream.sendTrailers({ "grpc-status": "16" });
          });
          stream.end();
        });
      });

      const directTarget = await listen(grpc);

      try {
        const probeResult = await runProbe(directTarget, false);

        expect(probeResult.status).toBe(0);
        expect(otlpGrpcAnswerOf(probeResult)).toEqual(
          await askOtlpGrpc(directTarget),
        );
        expect(asked[0]).toEqual({ method: "POST", path: TRACE_EXPORT_PATH });
      } finally {
        await close(grpc);
      }

      // With PROXY protocol: opens with PROXY UNKNOWN\r\n before HTTP/2 preface.
      const proxyHeaders = [];
      const innerGrpc = http2.createServer();

      innerGrpc.on("stream", (stream) => {
        stream.respond(
          {
            ":status": 200,
            "content-type": "application/grpc",
            "grpc-status": "12",
          },
          { endStream: true },
        );
      });

      const proxyServer = net.createServer((socket) => {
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
          innerGrpc.emit("connection", socket);
        };

        socket.on("data", onData);
      });
      const proxyTarget = await listen(proxyServer);

      try {
        const probeResult = await runProbe(proxyTarget, true);

        expect(probeResult.status).toBe(0);
        expect(otlpGrpcAnswerOf(probeResult)).toEqual({
          httpStatus: 200,
          grpcStatus: "12",
        });
        expect(proxyHeaders).toEqual(["PROXY UNKNOWN\r\n"]);
      } finally {
        innerGrpc.close();
        await close(proxyServer);
      }
    });

    test("reports ECONNREFUSED on a closed port and an error on HTTP/1.1 only", async () => {
      const closed = net.createServer();
      const closedTarget = await listen(closed);

      await close(closed);

      expect(otlpGrpcAnswerOf(await runProbe(closedTarget, false))).toEqual({
        error: "ECONNREFUSED",
      });

      const http1 = http.createServer((_req, res) => {
        res.writeHead(400);
        res.end();
      });
      const http1Target = await listen(http1);

      try {
        const answer = otlpGrpcAnswerOf(await runProbe(http1Target, false));

        expect(typeof answer.error).toBe("string");
      } finally {
        await close(http1);
      }
    });

    test("otlpGrpcAnswerOf returns null when no valid marked answer is present", () => {
      expect(otlpGrpcAnswerOf(null)).toBeNull();
      expect(
        otlpGrpcAnswerOf({ error: new Error("boom"), stdout: "" }),
      ).toBeNull();
      expect(otlpGrpcAnswerOf({ stdout: "no mark here\n" })).toBeNull();
      expect(
        otlpGrpcAnswerOf({ stdout: `${OTLP_GRPC_ANSWER_MARK}not-json\n` }),
      ).toBeNull();
    });
  });

  test("healthy otlp-grpc port answers ok in cluster and from this computer, with valid JSON report", async () => {
    const externalAsked = [];
    const cluster = clusterOf({
      nginxService: nginxServiceOf({
        type: "LoadBalancer",
        externalIp: "203.0.113.7",
      }),
      // A Node.js app image from before Rust: the node -e probe answers.
      runtime: "node",
      otlpExec: (rest) => {
        expect(rest.slice(-3)).toEqual(["oneuptime-nginx", "4317", "false"]);
        return otlpAnswered({ httpStatus: 200, grpcStatus: "16" });
      },
    });
    const { code, report } = await reportOf(cluster, [], {
      askOtlpGrpc: (target, options) => {
        externalAsked.push({ target: target, options: options });
        return Promise.resolve({ httpStatus: 200, grpcStatus: "16" });
      },
    });

    expect(code).toBe(0);
    expect(reportProblemsOf(report)).toEqual([]);
    expect(externalAsked).toEqual([
      { target: { address: "203.0.113.7", port: 4317 }, options: undefined },
    ]);
    expect(
      report.findings.filter((entry) => {
        return entry.id.indexOf("otlp-grpc-") === 0;
      }),
    ).toEqual([
      expect.objectContaining({
        id: "otlp-grpc-answers",
        level: "ok",
        component: "nginx",
        title:
          "OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.",
      }),
      expect.objectContaining({
        id: "otlp-grpc-answers-from-here",
        level: "ok",
        component: "nginx",
        title:
          "From this computer, OTLP over gRPC without TLS answers at 203.0.113.7:4317 (oneuptime-nginx): grpc-status 16 UNAUTHENTICATED.",
      }),
    ]);
  });

  test("unreachable and ingest-down otlp-grpc ports produce diagnose.sh's stable warning ids", async () => {
    const cluster = clusterOf({
      nginxService: nginxServiceOf({
        type: "LoadBalancer",
        port: 14317,
        externalHostname: "a1b2c3.elb.us-east-1.amazonaws.com",
      }),
      // A Node.js app image from before Rust: the node -e probe answers.
      runtime: "node",
      otlpExec: (rest) => {
        expect(rest.slice(-3)).toEqual(["oneuptime-nginx", "14317", "false"]);
        return otlpAnswered({ httpStatus: 502, grpcStatus: null });
      },
    });
    const { code, report } = await reportOf(cluster, [], {
      askOtlpGrpc: () => {
        return Promise.resolve({ error: "ETIMEDOUT" });
      },
    });

    expect(code).toBe(0);
    expect(reportProblemsOf(report)).toEqual([]);
    expect(
      report.findings
        .filter((entry) => {
          return entry.id.indexOf("otlp-grpc-") === 0;
        })
        .map((entry) => {
          return [entry.id, entry.level, entry.component];
        }),
    ).toEqual([
      ["otlp-grpc-ingest-down", "warn", "nginx"],
      ["otlp-grpc-unreachable-from-here", "warn", "nginx"],
    ]);
  });

  test("with NGINX_PROXY_PROTOCOL=true on the nginx pod, opens with PROXY UNKNOWN in cluster and plain h2c externally", async () => {
    const nginxPod = podOf("nginx", (pod) => {
      pod.spec.containers[0].env = [
        { name: "NGINX_PROXY_PROTOCOL", value: "true" },
      ];
    });
    const externalCalls = [];
    const cluster = clusterOf({
      pods: [APP_POD, podOf("worker"), nginxPod],
      nginxService: nginxServiceOf({
        type: "LoadBalancer",
        externalIp: "198.51.100.4",
      }),
      // A Node.js app image from before Rust: the node -e probe answers.
      runtime: "node",
      otlpExec: (rest) => {
        expect(rest.slice(-3)).toEqual(["oneuptime-nginx", "4317", "true"]);
        return otlpAnswered({ httpStatus: 200, grpcStatus: "16" });
      },
    });
    const { code, report } = await reportOf(cluster, [], {
      askOtlpGrpc: (target, options) => {
        externalCalls.push({ target: target, options: options });
        return Promise.resolve({ error: "ECONNRESET" });
      },
    });

    expect(code).toBe(0);
    expect(externalCalls).toEqual([
      { target: { address: "198.51.100.4", port: 4317 }, options: undefined },
    ]);

    const fromHere = report.findings.find((entry) => {
      return entry.id === "otlp-grpc-unreachable-from-here";
    });

    expect(fromHere.level).toBe("warn");
    expect(fromHere.fix).toContain("nginx.proxyProtocol.enabled");
  });

  test("falls back to reading NGINX_HTTP2=off from the nginx Deployment when no nginx pod exists, and skips redundant external check", async () => {
    const externalCalls = [];
    const cluster = clusterOf({
      nginxService: nginxServiceOf({
        type: "LoadBalancer",
        externalIp: "203.0.113.7",
      }),
      nginxDeployment: {
        spec: {
          template: {
            spec: {
              containers: [
                {
                  name: "oneuptime-nginx",
                  env: [{ name: "NGINX_HTTP2", value: "off" }],
                },
              ],
            },
          },
        },
      },
      // A Node.js app image from before Rust: the node -e probe answers.
      runtime: "node",
      otlpExec: () => {
        return otlpAnswered({ error: "ERR_HTTP2_ERROR" });
      },
    });
    const { report } = await reportOf(cluster, [], {
      askOtlpGrpc: () => {
        externalCalls.push("called");
        return Promise.resolve({ error: "ERR_HTTP2_ERROR" });
      },
    });

    expect(externalCalls).toEqual([]);
    expect(
      report.findings
        .filter((entry) => {
          return entry.id.indexOf("otlp-grpc-") === 0;
        })
        .map((entry) => {
          return entry.id;
        }),
    ).toEqual(["otlp-grpc-http2-off"]);
  });

  test("reports nothing and runs no OTLP probe when the otlp-grpc port is closed on purpose", async () => {
    const otlpExecCalls = [];
    const externalCalls = [];
    const cluster = clusterOf({
      nginxService: nginxServiceOf({
        closePort: true,
        type: "LoadBalancer",
        externalIp: "203.0.113.7",
      }),
      // A Node.js app image from before Rust: the node -e probe answers.
      runtime: "node",
      otlpExec: () => {
        otlpExecCalls.push("called");
        return otlpAnswered({ error: "ECONNREFUSED" });
      },
    });
    const { code, report } = await reportOf(cluster, [], {
      askOtlpGrpc: () => {
        externalCalls.push("called");
        return Promise.resolve({ error: "ECONNREFUSED" });
      },
    });

    expect(code).toBe(0);
    expect(otlpExecCalls).toEqual([]);
    expect(externalCalls).toEqual([]);
    expect(
      report.findings.some((entry) => {
        return entry.id.indexOf("otlp-grpc-") === 0;
      }),
    ).toBe(false);
  });

  test("service read refused or errored is skipped with exit 2", async () => {
    const refused = await reportOf(
      clusterOf({
        nginxServiceError:
          'Error from server (Forbidden): services "oneuptime-nginx" is forbidden',
      }),
    );

    expect(refused.code).toBe(2);
    expect(refused.report.skipped.map((entry) => entry.id)).toContain(
      "access-services-refused",
    );

    const errored = await reportOf(
      clusterOf({
        nginxServiceError: "Unable to connect to the server: i/o timeout",
      }),
    );

    expect(errored.code).toBe(2);
    expect(errored.report.skipped.map((entry) => entry.id)).toContain(
      "otlp-grpc-unchecked",
    );
  });

  test("when exec is refused, adds no duplicate exec finding and still checks an external address", async () => {
    const cluster = clusterOf({
      canI: { "create pods --subresource=exec": "no" },
      nginxService: nginxServiceOf({
        type: "LoadBalancer",
        externalIp: "203.0.113.7",
      }),
    });
    const { code, report } = await reportOf(cluster, [], {
      askOtlpGrpc: () => {
        return Promise.resolve({ httpStatus: 200, grpcStatus: "16" });
      },
    });

    expect(code).toBe(2);
    expect(report.skipped.map((entry) => entry.id)).toEqual([
      "access-exec-refused",
    ]);
    expect(idsOf(report)).toContain("otlp-grpc-answers-from-here");
    expect(idsOf(report)).not.toContain("otlp-grpc-answers");
  });

  test("when the in-pod OTLP exec fails after the server check passed, reports otlp-grpc-unchecked", async () => {
    const cluster = clusterOf({
      nginxService: nginxServiceOf(),
      // A Node.js app image from before Rust: the node -e probe answers.
      runtime: "node",
      otlpExec: () => {
        return failed("command terminated with exit code 137");
      },
    });
    const { code, report } = await reportOf(cluster);

    expect(code).toBe(2);
    expect(report.skipped).toEqual([
      expect.objectContaining({
        id: "otlp-grpc-unchecked",
        component: "nginx",
      }),
    ]);
  });

  describe("on the Rust image, which has no Node.js (#14400)", () => {
    const ANSWERS =
      "ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.|";
    const commandOf = (rest) => {
      return rest.slice(rest.indexOf("--") + 1);
    };

    test("the binary checks the port from the app pod and says the finding in the Node.js probe's words", async () => {
      const asked = [];
      const cluster = clusterOf({
        nginxService: nginxServiceOf({
          type: "LoadBalancer",
          externalIp: "203.0.113.7",
        }),
        otlpExec: (rest) => {
          asked.push(commandOf(rest));
          return ok(`${ANSWERS}\n`);
        },
      });
      const { code, report } = await reportOf(cluster, [], {
        askOtlpGrpc: () => {
          return Promise.resolve({ httpStatus: 200, grpcStatus: "16" });
        },
      });

      expect(code).toBe(0);
      expect(asked).toEqual([
        [
          "oneuptime",
          "in-container",
          "otlp-grpc",
          "cluster",
          "oneuptime-nginx",
          "4317",
          "oneuptime",
          "oneuptime",
          "kubectl",
          "false",
          "false",
        ],
      ]);
      expect(
        report.findings.find((entry) => {
          return entry.id === "otlp-grpc-answers";
        }),
      ).toEqual(
        expect.objectContaining({
          id: "otlp-grpc-answers",
          level: "ok",
          component: "nginx",
          title:
            "OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.",
        }),
      );
      expect(idsOf(report)).toContain("otlp-grpc-answers-from-here");
    });

    test("HTTP/2 turned off, said by the binary, skips the check from this computer", async () => {
      const externalCalls = [];
      const asked = [];
      const cluster = clusterOf({
        nginxService: nginxServiceOf({
          type: "LoadBalancer",
          externalIp: "203.0.113.7",
        }),
        nginxDeployment: {
          spec: {
            template: {
              spec: {
                containers: [
                  {
                    name: "oneuptime-nginx",
                    env: [{ name: "NGINX_HTTP2", value: "off" }],
                  },
                ],
              },
            },
          },
        },
        otlpExec: (rest) => {
          asked.push(commandOf(rest).slice(-2));
          return ok(
            "warn|otlp-grpc-http2-off|nginx|The Service oneuptime-nginx publishes OTLP over gRPC at oneuptime-nginx:4317 (nginx.ports.otlpGrpc), but nginx.http2: false (NGINX_HTTP2=off) turns HTTP/2 off there.|Remove nginx.http2: false from your Helm values.\n",
          );
        },
      });
      const { report } = await reportOf(cluster, [], {
        askOtlpGrpc: () => {
          externalCalls.push("called");
          return Promise.resolve({ error: "ERR_HTTP2_ERROR" });
        },
      });

      // The PROXY protocol is off, and so is HTTP/2.
      expect(asked).toEqual([["false", "true"]]);
      expect(externalCalls).toEqual([]);
      expect(
        report.findings.filter((entry) => {
          return entry.id.indexOf("otlp-grpc-") === 0;
        }),
      ).toEqual([
        expect.objectContaining({
          id: "otlp-grpc-http2-off",
          level: "warn",
          fix: "Remove nginx.http2: false from your Helm values.",
        }),
      ]);
    });

    test("a binary that says no finding leaves the port unchecked, in its own name", async () => {
      const cluster = clusterOf({
        nginxService: nginxServiceOf(),
        otlpExec: () => {
          return failed("command terminated with exit code 137");
        },
      });
      const { code, report } = await reportOf(cluster);

      expect(code).toBe(2);
      expect(report.skipped).toEqual([
        expect.objectContaining({
          id: "otlp-grpc-unchecked",
          component: "nginx",
          title: `Could not run oneuptime in the app pod ${APP_POD.metadata.name} (oneuptime printed nothing: command terminated with exit code 137), so the gateway's OTLP over gRPC port (oneuptime-nginx:4317) was not checked`,
        }),
      ]);
    });

    test("a Node.js image is asked with node -e from the first time the binary is missing on", async () => {
      const cluster = clusterOf({
        runtime: "node",
        nginxService: nginxServiceOf(),
        otlpExec: () => {
          return otlpAnswered({ httpStatus: 200, grpcStatus: "16" });
        },
      });
      const { code, calls, report } = await reportOf(cluster);
      const commands = calls
        .filter((call) => {
          return call.args.indexOf("exec") !== -1;
        })
        .map((call) => {
          return commandOf(call.args).slice(0, 3);
        });

      expect(code).toBe(0);
      expect(commands).toEqual([
        ["oneuptime", "in-container", "doctor"],
        ["node", "-e", appDoctorScript()],
        ["node", "-e", otlpGrpcProbeScript()],
      ]);
      expect(idsOf(report)).toContain("otlp-grpc-answers");
    });

    test("otlpGrpcFindingOf reads the binary's line, and nothing else", () => {
      expect(otlpGrpcFindingOf(ok(`${ANSWERS}\n`))).toEqual({
        id: "otlp-grpc-answers",
        component: "nginx",
        level: "ok",
        message:
          "OneUptime takes OTLP over gRPC without TLS at oneuptime-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.",
        fix: null,
        details: [],
      });
      expect(
        otlpGrpcFindingOf(
          ok("warn|otlp-grpc-unreachable|nginx|Nothing.|Check.\n"),
        ),
      ).toEqual(
        expect.objectContaining({
          level: "warn",
          message: "Nothing.",
          fix: "Check.",
        }),
      );
      expect(otlpGrpcFindingOf(null)).toBeNull();
      expect(otlpGrpcFindingOf({ error: new Error("boom") })).toBeNull();
      expect(otlpGrpcFindingOf(ok("oneuptime-doctor-answer:{}\n"))).toBeNull();
      expect(
        otlpGrpcFindingOf(ok("ok|server-reachable|app|Fine.|\n")),
      ).toBeNull();
    });
  });
});

describe("isMissingBinary, as diagnose.sh's app_exec_missing_binary (#14400)", () => {
  test("a command the image does not have, in each runtime's words", () => {
    expect(isMissingBinary(missingCommand("oneuptime"), "oneuptime")).toBe(
      true,
    );
    expect(
      isMissingBinary(
        failed('exec: "oneuptime": executable file not found in $PATH'),
        "oneuptime",
      ),
    ).toBe(true);
    expect(
      isMissingBinary(failed("sh: 1: oneuptime: not found"), "oneuptime"),
    ).toBe(true);
    expect(
      isMissingBinary(
        failed("oneuptime: No such file or directory"),
        "oneuptime",
      ),
    ).toBe(true);
  });

  test("never a refusal, a container that is not running, or a command that ran", () => {
    expect(
      isMissingBinary(
        failed(
          'Error from server (Forbidden): pods "oneuptime-app" is forbidden: User "me" cannot create resource "pods/exec"',
        ),
        "oneuptime",
      ),
    ).toBe(false);
    expect(
      isMissingBinary(
        failed(
          'error: unable to upgrade connection: container not found ("oneuptime-app")',
        ),
        "oneuptime",
      ),
    ).toBe(false);
    expect(isMissingBinary(ok("fine"), "oneuptime")).toBe(false);
    expect(isMissingBinary({ error: { code: "ETIMEDOUT" } }, "oneuptime")).toBe(
      false,
    );
    expect(isMissingBinary(null, "oneuptime")).toBe(false);
  });
});

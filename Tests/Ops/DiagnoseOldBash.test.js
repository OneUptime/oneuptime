"use strict";

/**
 * HelmChart/Public/diagnose.sh runs to its summary under the bash a stock Mac
 * ships, 3.2, and the 4.2 of CentOS 7 and Amazon Linux 2 bastions (#12805).
 *
 * Before bash 4.4, "${list[@]}" of an empty array is an "unbound variable"
 * error under set -u. kc_exec expanded one for every command it ran in a
 * pod: inside $(...) each check got nothing, and in check_valkey's `if` the
 * whole script stopped there, its error sent to /dev/null, with no summary.
 *
 * Held here:
 *
 *   - its text: every array expanded the way bash 3.2 takes under set -u, and
 *     nothing bash 3.2, macOS's tools or BusyBox's lack;
 *   - the whole script, run against a fake cluster
 *     (Tests/Ops/Utils/FakeKubectl.js), under this machine's bash, and under
 *     BusyBox's tools when BusyBox is installed;
 *   - with RUN_DIAGNOSE_OLD_BASH_TESTS=1, which Ops Config Test sets on every
 *     pull request, the same run in the bash:3.2 and bash:4.2 images.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");

const {
  DIAGNOSE,
  HOUR,
  MINUTE,
  ago,
  component,
  event,
  healthyCluster,
  node,
  podOf,
  pvc,
  runDiagnose,
  status,
  terminated,
  waiting,
} = require("./Utils/FakeKubectl");
const { stepCommand } = require("./Utils/WorkflowStep");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");
const WORKFLOW = path.join(REPO_ROOT, ".github", "workflows", "test.ops.yaml");
const IMAGES = [
  "public.ecr.aws/docker/library/bash:3.2",
  "public.ecr.aws/docker/library/bash:4.2",
];
const RUN_IMAGES = process.env.RUN_DIAGNOSE_OLD_BASH_TESTS === "1";
const HOST_BASH = spawnSync(
  "bash",
  ["--norc", "-c", 'printf "%s" "$BASH_VERSION"'],
  {
    encoding: "utf8",
  },
).stdout;

// The script's shell, numbered: its comments and the two node scripts it hands the app pod left out.
const shellLines = () => {
  const lines = SOURCE.split("\n");
  const shell = [];
  let inScript = false;

  lines.forEach((line, index) => {
    if (/^[A-Z_]+_SCRIPT='$/.test(line)) {
      inScript = true;
      return;
    }

    if (inScript) {
      inScript = line !== "'";
      return;
    }

    if (!line.trim().startsWith("#")) {
      shell.push({ number: index + 1, line: line });
    }
  });

  return shell;
};

const offending = (pattern) => {
  return shellLines()
    .filter((entry) => {
      return pattern.test(entry.line);
    })
    .map((entry) => {
      return `${entry.number}: ${entry.line.trim()}`;
    });
};

/*
 * The case statements written inside a $(...). Before 4.0, bash finds the
 * end of a command substitution by counting parentheses, so the ) of a case
 * pattern ends it there, and the rest of the script fails to parse. Read
 * through quotes, as the shell reads them: a $(...) inside "..." has quotes
 * of its own.
 */
const casesInCommandSubstitutions = (lines) => {
  const found = [];
  // What is being read: the script, then each $(...) within, innermost last.
  const open = [{ substitution: false, parentheses: 0, doubleQuoted: false }];
  let singleQuoted = false;

  for (const entry of lines || shellLines()) {
    const line = entry.line;

    for (let at = 0; at < line.length; at++) {
      const here = open[open.length - 1];
      const character = line[at];
      const substitution =
        line.startsWith("$(", at) && !line.startsWith("$((", at);

      if (singleQuoted) {
        singleQuoted = character !== "'";
      } else if (character === "\\") {
        at++;
      } else if (substitution) {
        open.push({ substitution: true, parentheses: 0, doubleQuoted: false });
        at++;
      } else if (character === '"') {
        here.doubleQuoted = !here.doubleQuoted;
      } else if (here.doubleQuoted) {
        continue;
      } else if (character === "'") {
        singleQuoted = true;
      } else if (character === "#" && (at === 0 || /\s/.test(line[at - 1]))) {
        break;
      } else if (!here.substitution) {
        continue;
      } else if (character === "(") {
        here.parentheses++;
      } else if (character === ")") {
        if (here.parentheses === 0) {
          open.pop();
        } else {
          here.parentheses--;
        }
      } else if (
        /^case\s/.test(line.slice(at)) &&
        (at === 0 || !/\w/.test(line[at - 1]))
      ) {
        found.push(`${entry.number}: ${line.trim()}`);
      }
    }
  }

  return found;
};

/*
 * A cluster with one warning, so the summary lists a finding and the next
 * steps: PostgreSQL's connections at three quarters of its maximum.
 */
const clusterWithAWarning = () => {
  const cluster = healthyCluster();
  const connections = cluster.exec.find((rule) => {
    return rule.command === "pg_stat_activity;";
  });

  connections.stdout = "75\n";
  return cluster;
};

const POSTGRES_WARNING = {
  severity: "WARN",
  component: "postgresql",
  message: "Connection pool at 75% (75/100)",
  action:
    "Monitor; if it climbs further, bump max_connections or add pgbouncer.",
};

const appPod = (cluster) => {
  return podOf(cluster, "oneuptime-app-").metadata.name;
};

/*
 * A cluster in trouble, so that the checks of the pods' containers take
 * their branches (#12812, #12814): an app replica crash-looping on
 * PostgreSQL's password, its previous run's log read, listed before a
 * healthy one, and on the next release's image (#12822); the worker held
 * by an init container; ClickHouse
 * OOM-killed; the probe Running and not Ready; an evicted pod, and one no
 * node was found for; the node under DiskPressure; and a claim Pending.
 * With events to quote, as kubelet and the scheduler write them.
 */
const clusterInTrouble = () => {
  const cluster = clusterWithAWarning();
  const worker = podOf(cluster, "oneuptime-worker-");
  const probe = podOf(cluster, "oneuptime-probe-");
  const clickhouse = podOf(cluster, "oneuptime-clickhouse-");
  const crashing = component("oneuptime", "app", {
    name: "oneuptime-app-6d9c7b8f5-crash",
    readySince: ago(HOUR),
    containers: [
      status("oneuptime-app", {
        image: "oneuptime/app:18.4.1",
        state: waiting("CrashLoopBackOff", "back-off 2m40s"),
        lastState: terminated("Error", 1, ago(3 * MINUTE)),
        restartCount: 4,
        ready: false,
      }),
    ],
  });

  cluster.pods.unshift(crashing);
  cluster.logs[`${crashing.metadata.name}/oneuptime-app:previous`] = [
    "Server starting on port 3002",
    'error: password authentication failed for user "postgres"',
    "    at Parser.parseErrorMessage (pg-protocol/dist/parser.js:283:98)",
    "Node.js v22.11.0",
  ].join("\n");

  worker.status.phase = "Pending";
  worker.status.initContainerStatuses = [
    status("wait-for-valkey", {
      state: waiting("CrashLoopBackOff", "back-off 1m20s"),
      lastState: terminated("Error", 2, ago(MINUTE)),
      restartCount: 3,
      ready: false,
    }),
  ];
  worker.status.containerStatuses = [
    status("oneuptime-worker", {
      state: waiting("PodInitializing"),
      ready: false,
    }),
  ];

  clickhouse.status.containerStatuses[0] = status("clickhouse", {
    lastState: terminated("OOMKilled", 137, ago(3 * HOUR)),
    restartCount: 1,
  });

  probe.status.containerStatuses[0].ready = false;
  Object.assign(
    probe.status.conditions.find((condition) => {
      return condition.type === "Ready";
    }),
    { status: "False", lastTransitionTime: ago(2 * HOUR) },
  );

  cluster.pods.push(
    component("oneuptime", "worker", {
      name: "oneuptime-worker-6d9c7b8f5-evict",
      phase: "Failed",
      reason: "Evicted",
      message: "The node was low on resource: memory.",
      containers: [
        status("oneuptime-worker", {
          state: terminated("Error", 137, ago(3 * HOUR)),
          ready: false,
        }),
      ],
    }),
    component("oneuptime", "home", {
      name: "oneuptime-home-6d9c7b8f5-wait",
      phase: "Pending",
      node: "",
    }),
  );
  cluster.nodes = [node("node-1", { DiskPressure: "True" })];
  cluster.pvcs.push(pvc("data-oneuptime-clickhouse-1", "Pending"));
  cluster.events.push(
    event({
      name: probe.metadata.name,
      reason: "Unhealthy",
      message: "Readiness probe failed: HTTP probe failed with statuscode: 503",
      last: MINUTE,
      count: 40,
    }),
    event({
      name: "oneuptime-home-6d9c7b8f5-wait",
      reason: "FailedScheduling",
      message:
        "0/1 nodes are available: 1 Insufficient memory. preemption: 0/1 nodes are available: 1 No preemption victims found for incoming pod.",
      asNewEvent: true,
    }),
    event({
      kind: "PersistentVolumeClaim",
      name: "data-oneuptime-clickhouse-1",
      reason: "ProvisioningFailed",
      message: 'storageclass.storage.k8s.io "fast" not found',
    }),
  );
  return cluster;
};

// Findings without the times they give in words: two runs of one cluster
// are seconds apart.
const timeless = (findings) => {
  return JSON.parse(
    JSON.stringify(findings).replace(
      /\b\d+ (seconds|minutes|hours|days)\b/g,
      "N $1",
    ),
  );
};

// What a run of the cluster in trouble says, under whichever bash it was.
const expectTheTroubledRun = (result, cluster, bashVersion) => {
  const text = `${result.report}\n${result.stdout}\n${result.stderr}`;
  const healthyApp = cluster.pods.find((entry) => {
    return (
      entry.metadata.labels.app === "oneuptime-app" &&
      entry.status.containerStatuses[0].ready
    );
  });

  expect(result.report).toContain(`bash         : ${bashVersion}`);
  expect(result.report).toContain("\n  NEXT STEPS\n");
  expect(
    result.findings.map((finding) => {
      return `${finding.severity} ${finding.component}`;
    }),
  ).toEqual([
    "CRIT scheduler",
    "CRIT oneuptime-app-6d9c7b8f5-crash",
    `CRIT ${podOf(cluster, "oneuptime-worker-").metadata.name}`,
    `CRIT ${podOf(cluster, "oneuptime-probe-").metadata.name}`,
    "CRIT oneuptime-clickhouse-0",
    "CRIT storage",
    "WARN pods",
    "WARN node/node-1",
    "WARN images",
    "WARN postgresql",
  ]);
  expect(result.findings[1].message).toContain(
    'Its log says: error: password authentication failed for user "postgres"',
  );
  // OneUptime's own checks ran node in the Ready app replica.
  expect(result.calls).toContain(
    `-n oneuptime exec ${healthyApp.metadata.name} -- node -e `,
  );
  expect(text).not.toContain("unbound variable");
  expect(text).not.toMatch(/command not found|bad substitution|syntax error/);
};

// What a run that went the whole way says, under whichever bash it was.
const expectTheWholeRun = (result, cluster, bashVersion) => {
  const text = `${result.report}\n${result.stdout}\n${result.stderr}`;

  expect(result.report).toContain(`bash         : ${bashVersion}`);
  expect(result.report).toContain("\n  SUMMARY\n");
  expect(result.report).toContain("\n  NEXT STEPS\n");
  expect(result.findings).toEqual([POSTGRES_WARNING]);
  // OneUptime's own checks ran node in the app pod.
  expect(result.calls).toContain(
    `-n oneuptime exec ${appPod(cluster)} -- node -e `,
  );
  expect(result.report).not.toContain("Could not run node");
  expect(text).not.toContain("unbound variable");
  expect(text).not.toMatch(/command not found|bad substitution|syntax error/);
};

describe("diagnose.sh's text, held to bash 3.2", () => {
  test("bash -n accepts it", () => {
    const check = spawnSync("bash", ["-n", DIAGNOSE], { encoding: "utf8" });

    expect(check.stderr).toBe("");
    expect(check.status).toBe(0);
  });

  test("keeps set -u, which still catches a misspelt name", () => {
    expect(SOURCE).toMatch(/^set -u$/m);
    expect(SOURCE).toMatch(/^set -o pipefail$/m);
  });

  test('expands every array as ${list[@]+"${list[@]}"}, which bash 3.2 takes when the list is empty', () => {
    const guarded = /\$\{(\w+)\[@\]\+"\$\{\1\[@\]\}"\}/g;
    const unguarded = shellLines()
      .filter((entry) => {
        return /\$\{#?\w+\[[@*]\]/.test(entry.line.replace(guarded, ""));
      })
      .map((entry) => {
        return `${entry.number}: ${entry.line.trim()}`;
      });

    expect(unguarded).toEqual([]);
    // The checks above are not vacuous: the script has guarded arrays to find.
    expect(SOURCE.match(guarded).length).toBeGreaterThan(5);
  });

  test.each([
    [
      "associative arrays, namerefs and globals (bash 4)",
      /\b(?:declare|local|typeset)\s+-\w*[Ang]\b/,
    ],
    [
      "mapfile, readarray and coproc (bash 4)",
      /\b(?:mapfile|readarray|coproc)\b/,
    ],
    [
      "case changes such as ${x,,} and ${x^^} (bash 4)",
      /\$\{\w+(?:\[[^\]]*\])?(?:,|\^)/,
    ],
    ["transformations such as ${x@Q} (bash 4.4)", /\$\{\w+@[QEPAaKkUuL]\}/],
    ["a negative substring length (bash 4.2)", /\$\{\w+:\s*-?\d+:\s*-\d+\}/],
    ["|& and &>> (bash 4)", /\|&|&>>/],
    ["the case fall-throughs ;& and ;;& (bash 4)", /;;&|\s;&\s*$/],
    ["-v tests (bash 4.2)", /(?:\[\[?|\btest)\s+-v\s/],
    ["wait -n (bash 4.3)", /\bwait\s+-n\b/],
    ["a variable's file descriptor, {fd}> (bash 4.1)", /\{\w+\}[<>]/],
    [
      "globstar and lastpipe (bash 4)",
      /\bshopt\s+-s\s+(?:globstar|lastpipe)\b/,
    ],
    ["printf's %(...)T (bash 4.2)", /%\([^)]*\)T/],
    [
      "BASHPID and EPOCHSECONDS (bash 4 and 5)",
      /\$\{?(?:BASHPID|EPOCHSECONDS|EPOCHREALTIME)\b/,
    ],
  ])("uses no %s", (what, pattern) => {
    expect(offending(pattern)).toEqual([]);
  });

  test.each([
    [
      "date -d or --date, which macOS's date lacks",
      /\bdate\b[^|;]*\s(?:-d|--date)\b/,
    ],
    [
      "sed -i, which writes, or sed -r, which macOS's sed lacks",
      /\bsed\s+(?:-\w+\s+)*-\w*[ir]\b/,
    ],
    [
      "grep -P, which macOS's and BusyBox's grep lack",
      /\bgrep\s+(?:-\w+\s+)*-\w*P/,
    ],
    [
      "tac, timeout, numfmt or readlink -f, which macOS lacks",
      /(?:^|[;&|(]|\$\()\s*(?:tac|timeout|numfmt)\s|\breadlink\s+-f\b/,
    ],
    [
      "stat -c, xargs -r, sort -V or find -printf, which macOS's lack",
      /\bstat\s+-c\b|\bxargs\s+-r\b|\bsort\s+-\w*V|\bfind\b.*-printf\b/,
    ],
    [
      "head with a negative count, which macOS's head lacks",
      /\bhead\s+-[nc]\s*-\d/,
    ],
    [
      "base64 -w or -D, which one of GNU, macOS and BusyBox lacks",
      /\bbase64\s+(?:-\w+\s+)*-(?:w|D)\b/,
    ],
    [
      "gawk's functions, which macOS's awk lacks",
      /\b(?:gensub|strftime|systime|mktime|asorti?|PROCINFO)\b/,
    ],
  ])("runs no %s", (what, pattern) => {
    expect(offending(pattern)).toEqual([]);
  });

  test("writes \\| \\+ and \\? only in an extended pattern (grep -E), as macOS's grep and sed read them", () => {
    const gnuOnly = shellLines()
      .filter((entry) => {
        return (
          /\b(?:grep|sed)\s/.test(entry.line) &&
          /\\[|+?]/.test(entry.line) &&
          !/\s-\w*E\b/.test(entry.line)
        );
      })
      .map((entry) => {
        return `${entry.number}: ${entry.line.trim()}`;
      });

    expect(gnuOnly).toEqual([]);
  });

  test("writes no case statement inside $(...), which bash 3.2 ends at the ) of a case pattern", () => {
    expect(casesInCommandSubstitutions()).toEqual([]);
    // The scan finds one: inside a $(...) in quotes, past an apostrophe in
    // a string.
    expect(
      casesInCommandSubstitutions([
        {
          number: 1,
          line: `say "it's $(printf '%s' "$x" | while read -r v; do`,
        },
        { number: 2, line: '  case "$v" in' },
        { number: 3, line: '    a|b) echo "($v)" ;;' },
        { number: 4, line: "  esac" },
        { number: 5, line: 'done)"; case "$x" in' },
        { number: 6, line: "  *) ;;" },
        { number: 7, line: "esac" },
      ]),
    ).toEqual(['2: case "$v" in']);
  });

  test("its help is the comment block it opens with, whatever its length", () => {
    const help = spawnSync("bash", [DIAGNOSE, "--help"], {
      encoding: "utf8",
    });
    const header = SOURCE.split("\n")
      .slice(1)
      .filter((line, index, lines) => {
        return lines.slice(0, index + 1).every((above) => {
          return above.startsWith("#");
        });
      })
      .map((line) => {
        return line.replace(/^# ?/, "");
      });

    expect(help.status).toBe(0);
    expect(help.stdout).toBe(`${header.join("\n")}\n`);
    expect(help.stdout).toContain("Usage:");
    expect(help.stdout).toContain("bash 3.2 or later");
  });

  test("an option given no value says so, rather than stopping at an unbound $2", () => {
    const run = spawnSync("bash", [DIAGNOSE, "--namespace"], {
      encoding: "utf8",
    });

    expect(run.status).toBe(2);
    expect(run.stderr).toContain("--namespace needs a value.");
    expect(run.stderr).not.toContain("unbound variable");
  });
});

describe("diagnose.sh, run whole against a fake cluster", () => {
  test("goes the whole way to its summary and next steps, asking OneUptime from the app pod", () => {
    const cluster = clusterWithAWarning();
    const result = runDiagnose(cluster, []);

    expectTheWholeRun(result, cluster, HOST_BASH);
    expect(result.unanswered).toBe("");
    // Every check ran: the last ones too.
    expect(result.report).toContain("== Storage / PVCs ==");
    expect(result.report).toContain("== Ingress / Nginx ==");
  });

  test("with no app or worker pod running, the Valkey check reads no unset name", () => {
    const cluster = clusterWithAWarning();

    cluster.pods = cluster.pods.filter((pod) => {
      return !/^oneuptime-(app|worker)-/.test(pod.metadata.name);
    });

    const result = runDiagnose(cluster, []);
    const text = `${result.report}\n${result.stderr}`;

    expect(text).not.toContain("unbound variable");
    expect(result.report).toContain("== Valkey (cache and queues) ==");
    expect(result.report).toContain("\n  NEXT STEPS\n");
  });

  const busybox = spawnSync("bash", ["--norc", "-c", "command -v busybox"], {
    encoding: "utf8",
  }).stdout.trim();

  (busybox ? test : test.skip)(
    "goes the whole way with BusyBox's tools, those of the bash images, as it does with this machine's",
    () => {
      const cluster = clusterWithAWarning();
      const here = runDiagnose(cluster, []);
      const result = runDiagnose(cluster, [], { userland: "busybox" });

      expectTheWholeRun(result, cluster, HOST_BASH);
      expect(result.findings).toEqual(here.findings);
      expect(result.calls).toBe(here.calls);
    },
  );

  test("goes the whole way with a cluster in trouble, each of its pods' findings made", () => {
    const cluster = clusterInTrouble();
    const result = runDiagnose(cluster, []);

    expectTheTroubledRun(result, cluster, HOST_BASH);
    expect(result.status).toBe(1);
    expect(result.unanswered).toBe("");
  });

  (busybox ? test : test.skip)(
    "...and with BusyBox's tools, to the same findings by the same calls",
    () => {
      const cluster = clusterInTrouble();
      const here = runDiagnose(cluster, []);
      const result = runDiagnose(cluster, [], { userland: "busybox" });

      expectTheTroubledRun(result, cluster, HOST_BASH);
      expect(timeless(result.findings)).toEqual(timeless(here.findings));
      expect(result.calls).toBe(here.calls);
    },
  );
});

describe("Ops Config Test runs it under the old bash images on every pull request", () => {
  const workflow = yaml.load(fs.readFileSync(WORKFLOW, "utf8"));
  const steps = workflow.jobs.test.steps;
  const jestIndex = steps.findIndex((step) => {
    return stepCommand(step) === "cd Tests/Ops && npm run test";
  });

  test("the workflow runs on every pull request, whatever files it changes", () => {
    expect(Object.keys(workflow.on)).toContain("pull_request");
    expect(workflow.on.pull_request || {}).not.toHaveProperty("paths");
    expect(workflow.on.pull_request || {}).not.toHaveProperty("paths-ignore");
  });

  test("its jest step sets RUN_DIAGNOSE_OLD_BASH_TESTS=1, so the image runs never skip there", () => {
    expect(jestIndex).toBeGreaterThan(-1);
    expect(steps[jestIndex].env).toEqual(
      expect.objectContaining({ RUN_DIAGNOSE_OLD_BASH_TESTS: "1" }),
    );
  });

  test("it warms both images before that step, so the runs below pull nothing", () => {
    const warm = steps.findIndex((step) => {
      const command = stepCommand(step);

      return IMAGES.every((image) => {
        return (
          command.includes("warm_base_images.sh") &&
          command.includes(`--image ${image}`)
        );
      });
    });

    expect(warm).toBeGreaterThan(-1);
    expect(warm).toBeLessThan(jestIndex);
  });
});

(RUN_IMAGES ? describe.each(IMAGES) : describe.skip.each(IMAGES))(
  "diagnose.sh in %s",
  (image) => {
    beforeAll(() => {
      const version = spawnSync(
        "docker",
        ["image", "inspect", "--format", "{{.Id}}", image],
        { encoding: "utf8" },
      );

      if (version.status !== 0) {
        throw new Error(
          `RUN_DIAGNOSE_OLD_BASH_TESTS=1, but ${image} is not in docker's image store (Ops Config Test warms it): ${version.stderr}`,
        );
      }
    });

    test("goes the whole way to its summary and next steps, asking OneUptime from the app pod", () => {
      const cluster = clusterWithAWarning();
      const result = runDiagnose(cluster, [], { image: image });
      const tag = image.slice(image.lastIndexOf(":") + 1);

      expect(result.error).toBeUndefined();
      expectTheWholeRun(result, cluster, `${tag}.`);
      // The same calls, answered the same, came to the same findings.
      expect(result.calls).toBe(result.here.calls);
      expect(result.findings).toEqual(result.here.findings);
      expect(result.status).toBe(result.here.status);
    });

    test("goes the whole way with a cluster in trouble, to the same findings by the same calls", () => {
      const cluster = clusterInTrouble();
      const result = runDiagnose(cluster, [], { image: image });
      const tag = image.slice(image.lastIndexOf(":") + 1);

      expect(result.error).toBeUndefined();
      expectTheTroubledRun(result, cluster, `${tag}.`);
      expect(result.calls).toBe(result.here.calls);
      expect(timeless(result.findings)).toEqual(timeless(result.here.findings));
      expect(result.status).toBe(result.here.status);
    });
  },
);

"use strict";

/**
 * HelmChart/Public/diagnose.sh --json and --quiet (#12821).
 *
 * --json prints the run as one JSON document, of the shape `npm run doctor
 * -- --json` prints too (Scripts/Install/DoctorReport.schema.json), and
 * exits as the run without it does. Each finding has an id that stays the
 * same from run to run, whatever its words say; OneUptime's own findings
 * keep the id OneUptime gives them. Scheduled checks (#12820) and support
 * tooling read it, so its shape only ever grows.
 *
 * --quiet prints nothing when every check ran and none found anything
 * critical or worth a warning, else only what needs attention.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js). With RUN_DIAGNOSE_OLD_BASH_TESTS=1, as
 * in Ops Config Test, the JSON is also made in the bash:3.2 and bash:4.2
 * images, where macOS's bash and BusyBox's awk write it.
 */

const fs = require("fs");

const {
  DIAGNOSE,
  healthyCluster,
  runDiagnose,
} = require("./Utils/FakeKubectl");
const { SCHEMA, reportProblemsOf } = require("./Utils/DoctorReportSchema");

const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");
const ID = new RegExp(SCHEMA.definitions.id.pattern);

const IMAGES = [
  "public.ecr.aws/docker/library/bash:3.2",
  "public.ecr.aws/docker/library/bash:4.2",
];
const RUN_IMAGES = process.env.RUN_DIAGNOSE_OLD_BASH_TESTS === "1";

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

// OneUptime's own findings, as the script diagnose.sh hands the app pod
// prints them, and one of its checks that could not run.
const withServerFindings = (cluster) => {
  execRule(cluster, "admin/health/doctor").stdout = [
    'fix|Email|Not set up yet: OneUptime cannot send "invitations" \\ resets.|Finish it on the Server setup page.|setup-email',
    "warn|Probes|No probe is connected.|Connect a probe.|setup-probes",
    "UNCHECKED_CHECK|queue-workers|Queue workers|Could not be checked: Valkey did not list its connections.",
    "UNCHECKED|Queue workers|Could not be checked: Valkey did not list its connections.",
    "UNCHECKED_COUNT|1|23",
    "VERSION|18.4.0",
    "",
  ].join("\n");
  return cluster;
};

// One of OneUptime's checks could not run, and nothing is wrong.
const withAnUncheckedCheck = (cluster) => {
  execRule(cluster, "admin/health/doctor").stdout = [
    "UNCHECKED_CHECK|queue-workers|Queue workers|Could not be checked: Valkey did not list its connections.",
    "UNCHECKED|Queue workers|Could not be checked: Valkey did not list its connections.",
    "UNCHECKED_COUNT|1|23",
    "VERSION|18.4.0",
    "",
  ].join("\n");
  return cluster;
};

// The address check, in the app pod, finds the certificate expired.
const withAnExpiredCertificate = (cluster) => {
  execRule(cluster, "custom-domain-readiness").stdout = [
    "HOST|oneuptime.example.com|https",
    "ok|Address|oneuptime.example.com resolves to 203.0.113.10 inside the cluster.||host-resolves",
    "fix|HTTPS|The certificate oneuptime.example.com presents expired on 2026-11-01, so browsers refuse it.|Renew the certificate.|certificate-expired",
    "ok|Address|From inside the cluster, https://oneuptime.example.com reaches this OneUptime.||address-reaches",
    "",
  ].join("\n");
  return cluster;
};

// The run's JSON document, which matches the schema.
const reportOf = (result) => {
  const report = JSON.parse(result.stdout);

  expect(reportProblemsOf(report)).toEqual([]);
  return report;
};

const VALKEY_EVICTIONS = {
  id: "valkey-evictions",
  level: "fix",
  source: "host",
  component: "valkey",
  title: "Valkey has evicted 42 keys",
  fix: "Increase Valkey memory immediately (values.yaml: valkey.master.resources.limits.memory), and set maxmemory-policy to 'noeviction': OneUptime keeps its locks and counts in Valkey, and an evicted one is lost.",
  details: [],
};

const POSTGRES_CONNECTIONS = {
  id: "postgres-connections",
  level: "warn",
  source: "host",
  component: "postgresql",
  title: "Connection pool at 75% (75/100)",
  fix: "Monitor; if it climbs further, bump max_connections or add pgbouncer.",
  details: [],
};

const KUBECTL_MISSING = {
  id: "kubectl-missing",
  source: "host",
  component: "kubectl",
  title: "kubectl is not on PATH, so nothing could be checked",
  fix: "Install kubectl, with access to the cluster OneUptime runs in, then run this again.",
};

describe("diagnose.sh --json (#12821)", () => {
  test("prints one JSON document, of the doctors' shape, naming the cluster it checked", () => {
    const result = runDiagnose(healthyCluster(), ["--json"]);

    expect(result.status).toBe(0);
    expect(result.stderr).toBe("");
    expect(reportOf(result)).toEqual({
      schemaVersion: 1,
      tool: "diagnose-sh",
      toolVersion: "unreleased",
      version: "18.4.0",
      checkedAt: expect.stringMatching(
        /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/,
      ),
      target: {
        kind: "kubernetes",
        context: "fake-context",
        namespace: "oneuptime",
        release: "oneuptime",
        folder: null,
        host: "oneuptime.example.com",
      },
      findings: [],
      skipped: [],
      summary: "No issues detected by automated checks.",
      exitCode: 0,
    });
    // The report --output names still gets the whole run, as without --json.
    expect(result.report).toContain("SUMMARY");
    expect(result.report).toContain("No issues detected by automated checks.");
  });

  test.each([
    ["a healthy cluster", healthyCluster, [], {}, 0],
    ["a warning alone", () => withAWarning(healthyCluster()), [], {}, 0],
    ["a critical finding", () => withEvictions(healthyCluster()), [], {}, 1],
    ["a run that cannot start", healthyCluster, [], { kubectl: false }, 2],
    [
      "a check of OneUptime's own that could not run (#13101)",
      () => withAnUncheckedCheck(healthyCluster()),
      [],
      {},
      2,
    ],
    [
      "--exit-zero and a critical finding",
      () => withEvictions(healthyCluster()),
      ["--exit-zero"],
      {},
      0,
    ],
  ])(
    "exits with the code the run without it exits with: %s",
    (name, cluster, args, options, code) => {
      const plain = runDiagnose(cluster(), args, options);
      const json = runDiagnose(cluster(), args.concat(["--json"]), options);

      expect(plain.status).toBe(code);
      expect(json.status).toBe(code);
      expect(reportOf(json).exitCode).toBe(code);
    },
  );

  test("names each finding by its id, with its level, component, words and fix", () => {
    const result = runDiagnose(withAWarning(withEvictions(healthyCluster())), [
      "--json",
    ]);
    const report = reportOf(result);

    expect(result.status).toBe(1);
    expect(report.findings).toEqual([POSTGRES_CONNECTIONS, VALKEY_EVICTIONS]);
    expect(report.skipped).toEqual([]);
    expect(report.summary).toBe(
      "1 critical, 1 warning, 0 could not check, 0 info.",
    );
  });

  test("OneUptime's own findings keep OneUptime's ids, and each of its checks that could not run is skipped", () => {
    const result = runDiagnose(withServerFindings(healthyCluster()), [
      "--json",
    ]);
    const report = reportOf(result);

    expect(result.status).toBe(1);
    expect(report.version).toBe("18.4.0");
    expect(report.findings).toEqual([
      {
        id: "setup-email",
        level: "fix",
        source: "server",
        component: "Email",
        // Quotes and backslashes come back as they went in.
        title: 'Not set up yet: OneUptime cannot send "invitations" \\ resets.',
        fix: "Finish it on the Server setup page.",
        details: [],
      },
      {
        id: "setup-probes",
        level: "warn",
        source: "server",
        component: "Probes",
        title: "No probe is connected.",
        fix: "Connect a probe.",
        details: [],
      },
    ]);
    // A check at a time, by OneUptime's name for it, not the note grouping them.
    expect(report.skipped).toEqual([
      {
        id: "queue-workers",
        source: "server",
        component: "Queue workers",
        title: "Could not be checked: Valkey did not list its connections.",
        fix: null,
      },
    ]);
  });

  // #13101: a run that could not tell whether the queues have workers is no clean pass.
  test("a check of OneUptime's own that could not run, and nothing wrong: skipped, counted, and exit 2", () => {
    const result = runDiagnose(withAnUncheckedCheck(healthyCluster()), [
      "--json",
    ]);
    const report = reportOf(result);

    expect(result.status).toBe(2);
    expect(report.findings).toEqual([]);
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
      "0 critical, 0 warnings, 1 could not check, 0 info.",
    );
    expect(report.exitCode).toBe(2);
    // The report lists it under COULD NOT CHECK, and says what that means.
    expect(result.report).toContain("-- COULD NOT CHECK (1) --");
    expect(result.report).toContain(
      "5. The checks under COULD NOT CHECK did not run",
    );
  });

  test("the address check's findings keep their ids", () => {
    const report = reportOf(
      runDiagnose(withAnExpiredCertificate(healthyCluster()), ["--json"]),
    );

    expect(report.findings).toEqual([
      {
        id: "certificate-expired",
        level: "fix",
        source: "host",
        component: "HTTPS",
        title:
          "The certificate oneuptime.example.com presents expired on 2026-11-01, so browsers refuse it.",
        fix: "Renew the certificate.",
        details: [],
      },
    ]);
  });

  test("the OTLP over gRPC port check's findings keep their stable ids (#13104)", () => {
    const cluster = healthyCluster();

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
      },
    ];
    cluster.exec.push({
      pod: "^oneuptime-app-",
      command: "otlpGrpcModule",
      stdout:
        "warn|otlp-grpc-unreachable|nginx|Nothing answers OTLP over gRPC at oneuptime-nginx:4317, which the Service oneuptime-nginx publishes as nginx.ports.otlpGrpc (ECONNREFUSED): exporters that send OTLP over gRPC get nothing through.|Check that the gateway pods are running.\n",
    });

    const result = runDiagnose(cluster, ["--json"]);
    const report = reportOf(result);

    expect(result.status).toBe(0);
    expect(report.findings).toEqual([
      {
        id: "otlp-grpc-unreachable",
        level: "warn",
        source: "host",
        component: "nginx",
        title:
          "Nothing answers OTLP over gRPC at oneuptime-nginx:4317, which the Service oneuptime-nginx publishes as nginx.ports.otlpGrpc (ECONNREFUSED): exporters that send OTLP over gRPC get nothing through.",
        fix: "Check that the gateway pods are running.",
        details: [],
      },
    ]);
  });

  test("a run that cannot start is one JSON document too, saying why", () => {
    const result = runDiagnose(healthyCluster(), ["--json"], {
      kubectl: false,
    });
    const report = reportOf(result);

    expect(result.status).toBe(2);
    expect(report.toolVersion).toBe("unreleased");
    expect(report.version).toBeNull();
    expect(report.target).toEqual({
      kind: "kubernetes",
      context: null,
      namespace: null,
      release: null,
      folder: null,
      host: null,
    });
    expect(report.findings).toEqual([]);
    expect(report.skipped).toEqual([KUBECTL_MISSING]);
    expect(report.exitCode).toBe(2);
  });

  test.each([[["--json", "--quiet"]], [["--quiet", "--json"]]])(
    "wins over --quiet: %j",
    (args) => {
      const result = runDiagnose(withEvictions(healthyCluster()), args);

      expect(result.status).toBe(1);
      expect(reportOf(result).findings).toEqual([VALKEY_EVICTIONS]);
    },
  );

  describe("every finding the script can add has an id", () => {
    test("each add_finding names one, kebab-case, or passes on the one it was given", () => {
      const calls = Array.from(
        SOURCE.matchAll(/\badd_finding "([^"]*)" "([^"]*)"/g),
      );
      // The reasons for which a run can check nothing (stop_unchecked).
      const stops = Array.from(SOURCE.matchAll(/\bstop_unchecked "([^"]*)"/g));
      const written = calls
        .map((call) => {
          return call[2];
        })
        .filter((id) => {
          return !id.startsWith("$");
        })
        .concat(
          stops.map((call) => {
            return call[1];
          }),
        );

      expect(calls.length).toBeGreaterThan(80);
      expect(stops.length).toBeGreaterThan(7);
      expect(
        written.filter((id) => {
          return !ID.test(id);
        }),
      ).toEqual([]);
      expect(
        calls
          .map((call) => {
            return call[2];
          })
          .filter((id) => {
            return id.startsWith("$");
          })
          .sort(),
      ).toEqual([
        "$1",
        "$1",
        // stop_unchecked's own, whose callers name it (#22198).
        "$1",
        "$id",
        "$id",
        "$id",
        "$id",
        "$id",
        // The chart's findings: chart-configuration-<the chart's id>.
        "$id",
        "$id",
        // OneUptime's own info, a note (#12885).
        "$id",
        // Your own certificate for host, as the gateway names it (#12971).
        "$id",
        "$id",
        // The doctor's own findings on OneUptime's answer, as every doctor makes them (#12819).
        "$id",
        "$id",
        // OneUptime's address check (#12976): its fix, warn and info, with their own ids.
        "$id",
        "$id",
        "$id",
        // The gateway's OTLP over gRPC port check (#13104): warn and fix, with OtlpGrpcCheck.js's ids.
        "$id",
        "$id",
      ]);
      /*
       * No add_finding without its id: each line that calls it gives three
       * quoted words, its level, id and component. A call of the form
       * before ids (level, component, then its words on the next line)
       * gives two, and stops the script where it runs.
       */
      expect(
        SOURCE.split("\n").filter((line) => {
          return (
            /\badd_finding\s/.test(line) &&
            !/^\s*#/.test(line) &&
            !/\badd_finding "[^"]*" "[^"]*" "[^"]*"/.test(line)
          );
        }),
      ).toEqual([]);
    });

    test("so does each could_not and could_not_read", () => {
      const lines = SOURCE.split("\n").filter((line) => {
        return /\bcould_not(_read)? /.test(line) && !/^\s*#/.test(line);
      });

      expect(lines.length).toBeGreaterThan(5);
      expect(
        lines.filter((line) => {
          const match = /\bcould_not(?:_read)? "([^"]*)"/.exec(line);

          return !match || !ID.test(match[1]);
        }),
      ).toEqual([]);
      /*
       * could_not gives its id, component and what it could not do, and
       * could_not_read kubectl's error too. A call of the form before ids
       * gives one word fewer, and stops the script where it runs.
       */
      expect(
        lines.filter((line) => {
          return /\bcould_not_read /.test(line)
            ? !/\bcould_not_read "[^"]*" "[^"]*" "[^"]*" "/.test(line)
            : !/\bcould_not "[^"]*" "[^"]*" "[^"]*"/.test(line);
        }),
      ).toEqual([]);
    });

    test("and each line the address check prints of what it saw", () => {
      const says = SOURCE.split("\n").filter((line) => {
        return /\bsay\(/.test(line);
      });

      expect(says.length).toBeGreaterThan(15);
      expect(
        says.filter((line) => {
          const match = /, "([^"]+)"\);$/.exec(line.trim());

          return !match || !ID.test(match[1]);
        }),
      ).toEqual([]);
    });
  });
});

describe("diagnose.sh --quiet (#12821)", () => {
  test("prints nothing on a healthy cluster, and exits 0", () => {
    const result = runDiagnose(healthyCluster(), ["--quiet"]);

    expect(result.status).toBe(0);
    expect(result.stdout).toBe("");
    expect(result.stderr).toBe("");
  });

  test("prints what needs attention, worst first, each with its fix, then the counts", () => {
    const result = runDiagnose(withAWarning(withEvictions(healthyCluster())), [
      "--quiet",
    ]);

    expect(result.status).toBe(1);
    expect(result.stdout).toBe(
      [
        "What needs attention in OneUptime in namespace oneuptime:",
        `  CRIT  [valkey] ${VALKEY_EVICTIONS.title}`,
        `        action: ${VALKEY_EVICTIONS.fix}`,
        `  WARN  [postgresql] ${POSTGRES_CONNECTIONS.title}`,
        `        action: ${POSTGRES_CONNECTIONS.fix}`,
        "",
        "1 critical, 1 warning, 0 could not check, 0 info.",
        "",
      ].join("\n"),
    );
  });

  // #13101: and exits 2, as for a check of its own that could not run.
  test("names the checks of OneUptime's own that could not run, which are no pass", () => {
    const result = runDiagnose(withAnUncheckedCheck(healthyCluster()), [
      "--quiet",
    ]);

    expect(result.status).toBe(2);
    expect(result.stdout).toBe(
      [
        "What needs attention in OneUptime in namespace oneuptime:",
        "  SKIP  [Queue workers] Could not be checked: Valkey did not list its connections.",
        "        action: See Admin > OneUptime Health, and read the app pod's log: kubectl -n oneuptime logs deploy/oneuptime-app --tail=200",
        "",
        "0 critical, 0 warnings, 1 could not check, 0 info.",
        "",
      ].join("\n"),
    );
  });

  test("says why a run could not start", () => {
    const result = runDiagnose(healthyCluster(), ["--quiet"], {
      kubectl: false,
    });

    expect(result.status).toBe(2);
    expect(result.stdout).toBe(
      [
        "What needs attention in OneUptime:",
        `  SKIP  [kubectl] ${KUBECTL_MISSING.title}`,
        `        action: ${KUBECTL_MISSING.fix}`,
        "",
        "0 critical, 0 warnings, 1 could not check, 0 info.",
        "",
      ].join("\n"),
    );
  });
});

describe("diagnose.sh's header", () => {
  test("shows --json and --quiet, and names the schema the JSON follows", () => {
    expect(SOURCE).toContain("./diagnose.sh --json");
    expect(SOURCE).toContain("./diagnose.sh --quiet");
    expect(SOURCE).toContain("Scripts/Install/DoctorReport.schema.json");
  });
});

(RUN_IMAGES ? describe.each(IMAGES) : describe.skip.each(IMAGES))(
  "diagnose.sh --json in %s",
  (image) => {
    test("prints the JSON document the run here prints, and exits the same", () => {
      const cluster = withServerFindings(
        withAWarning(withEvictions(healthyCluster())),
      );
      const result = runDiagnose(cluster, ["--json"], { image: image });
      const timeless = (report) => {
        return Object.assign({}, report, { checkedAt: null });
      };

      expect(result.error).toBeUndefined();
      expect(result.status).toBe(1);
      expect(result.here.status).toBe(1);
      expect(timeless(reportOf(result))).toEqual(
        timeless(reportOf(result.here)),
      );
      expect(reportOf(result).findings.length).toBe(4);
    });
  },
);

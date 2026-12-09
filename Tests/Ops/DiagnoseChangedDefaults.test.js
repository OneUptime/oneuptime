"use strict";

/**
 * HelmChart/Public/diagnose.sh says when OneUptime's pods run with
 * TELEMETRY_WAIT_FOR_ASYNC_INSERT off (#12836). The chart's values.yaml set
 * telemetryWaitForAsyncInsert to false from 11.6.0, and 18.1.0 changed it to
 * true; a values file copied from an older chart keeps false through every
 * upgrade, as if someone had chosen it, and OneUptime then acknowledges
 * telemetry before ClickHouse has stored it: a write ClickHouse refuses is
 * lost. OneUptime's own checks say so (Telemetry writes) when they run; the
 * script reads the setting from the pods' environment, so it is said when
 * they cannot too, and once when they do.
 *
 * The whole script runs against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js), whose pods are given the environment the
 * chart gives them (oneuptime.env.common). The read that fails runs the
 * check alone, sourced (DIAGNOSE_SOURCE_ONLY=1), with a kubectl that fails.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  DIAGNOSE,
  healthyCluster,
  podOf,
  runDiagnose,
} = require("./Utils/FakeKubectl");

const SETTING = "TELEMETRY_WAIT_FOR_ASYNC_INSERT";
const GUIDE =
  "https://oneuptime.com/docs/installation/upgrading#settings-whose-default-changed";

// The lines of the report's section of this title, up to the next one.
const sectionOf = (report, title) => {
  const start = report.indexOf(`== ${title} ==`);

  if (start === -1) {
    return "";
  }

  const next = report.indexOf("\n== ", start + 1);

  return report.slice(start, next === -1 ? undefined : next);
};

const telemetryFindings = (result) => {
  return result.findings.filter((finding) => {
    return finding.component === "Telemetry writes";
  });
};

/*
 * The healthy cluster, its app, worker and nginx pods each with these
 * values of the setting in its container's environment, in order: the
 * chart's, then extraEnv's.
 */
const clusterWith = (...values) => {
  const cluster = healthyCluster();

  for (const name of [
    "oneuptime-app-",
    "oneuptime-worker-",
    "oneuptime-nginx-",
  ]) {
    podOf(cluster, name).spec.containers[0].env = [
      { name: "LOG_LEVEL", value: "INFO" },
    ].concat(
      values.map((value) => {
        return { name: SETTING, value: value };
      }),
    );
  }

  return cluster;
};

describe("diagnose.sh: settings whose default changed (#12836)", () => {
  test("pods that run with telemetryWaitForAsyncInsert: false, the chart's default before 18.1.0, are a warning that says how to change it", () => {
    const result = runDiagnose(clusterWith("false"), []);

    expect(result.status).toBe(0);
    expect(telemetryFindings(result)).toEqual([
      {
        severity: "WARN",
        component: "Telemetry writes",
        message:
          "telemetryWaitForAsyncInsert is false, the chart's default before 18.1.0 (3 of OneUptime's pods run with TELEMETRY_WAIT_FOR_ASYNC_INSERT=false), so OneUptime acknowledges telemetry, audit log entries and metrics before ClickHouse has stored them: a write ClickHouse refuses, or holds when it stops, is lost",
        action: `Set telemetryWaitForAsyncInsert to true in your Helm values, or remove it (true is the default since 18.1.0), and run helm upgrade, so each write is acknowledged once ClickHouse has stored it. ${GUIDE}`,
      },
    ]);
    expect(
      sectionOf(result.report, "Settings whose default changed"),
    ).toContain(
      "WARN  telemetryWaitForAsyncInsert is false, the chart's default before 18.1.0: 3 of OneUptime's pods run with TELEMETRY_WAIT_FOR_ASYNC_INSERT=false, so OneUptime acknowledges telemetry before ClickHouse has stored it.",
    );
    // Read from the pods kubectl get pods lists: no Secret, no exec.
    expect(result.calls).toContain(
      `get pods -l appname=oneuptime -o jsonpath={range .items[*]}{.metadata.name}{range .spec.containers[*]}{"|"}{.env[?(@.name=="${SETTING}")].value}{end}{"\\n"}{end}`,
    );
  });

  test.each([
    ["at the new default", ["true"]],
    ["set by no pod, as by a chart from before the setting", []],
    ["false in the chart's values, then true in extraEnv", ["false", "true"]],
  ])(
    "%s, the pods wait for ClickHouse to store each write",
    (_case, values) => {
      const result = runDiagnose(clusterWith(...values), []);

      expect(telemetryFindings(result)).toEqual([]);
      expect(
        sectionOf(result.report, "Settings whose default changed"),
      ).toContain(
        "OK    telemetryWaitForAsyncInsert: OneUptime acknowledges telemetry once ClickHouse has stored it",
      );
    },
  );

  test.each([
    [
      "true in the chart's values, then false in extraEnv",
      ["true", "false"],
      "false",
    ],
    ["0, which OneUptime reads as off", ["0"], "0"],
    ["FALSE, in any case", ["FALSE"], "FALSE"],
  ])("%s is off", (_case, values, shown) => {
    const result = runDiagnose(clusterWith(...values), []);

    expect(
      telemetryFindings(result).map((finding) => {
        return finding.severity;
      }),
    ).toEqual(["WARN"]);
    expect(telemetryFindings(result)[0].message).toContain(
      `(3 of OneUptime's pods run with ${SETTING}=${shown})`,
    );
  });

  test("said once when OneUptime's own checks said it: theirs is the finding", () => {
    const cluster = clusterWith("false");
    const doctor = cluster.exec.find((answer) => {
      return answer.command === "admin/health/doctor";
    });
    doctor.stdout =
      "warn|Telemetry writes|TELEMETRY_WAIT_FOR_ASYNC_INSERT is off, so OneUptime acknowledges telemetry, audit log entries and metrics before ClickHouse has stored them: a write ClickHouse refuses, or holds when it stops, is lost.|Set telemetryWaitForAsyncInsert to true in your Helm values and run helm upgrade, so each write is acknowledged once ClickHouse has stored it.\n" +
      doctor.stdout;

    const result = runDiagnose(cluster, []);

    expect(telemetryFindings(result)).toEqual([
      expect.objectContaining({
        severity: "WARN",
        message: expect.stringMatching(
          /^TELEMETRY_WAIT_FOR_ASYNC_INSERT is off, so OneUptime acknowledges/,
        ),
      }),
    ]);
    expect(
      sectionOf(result.report, "Settings whose default changed"),
    ).toContain(
      "info  telemetryWaitForAsyncInsert is false, the chart's default before 18.1.0: 3 of OneUptime's pods run with TELEMETRY_WAIT_FOR_ASYNC_INSERT=false, as OneUptime's own checks said above (Telemetry writes).",
    );
  });

  test("pods that could not be read are a check that did not run, never a pass", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "diagnose-defaults-"),
    );

    try {
      const script = [
        `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
        // Not the "Report saved to" line the script ends with.
        "trap - EXIT",
        "NAMESPACE=oneuptime",
        "RELEASE=oneuptime",
        `KUBE_ERR_FILE="${path.join(directory, "kubectl-error")}"`,
        `kc() { echo 'Error from server (InternalError): etcdserver: request timed out' >&2; return 1; }`,
        "check_changed_defaults",
        'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
      ].join("\n");
      const result = spawnSync("bash", ["--norc", "-c", script], {
        cwd: directory,
        encoding: "utf8",
      });

      expect(result.stdout).toContain(
        "SKIP  Could not read OneUptime's pods (Error from server (InternalError): etcdserver: request timed out), so their settings were not checked.",
      );
      expect(
        result.stdout.split("\n").filter((line) => {
          return line.startsWith("FINDING ");
        }),
      ).toEqual([
        "FINDING SKIP|Telemetry writes|Could not read OneUptime's pods (Error from server (InternalError): etcdserver: request timed out), so whether they acknowledge telemetry before ClickHouse has stored it was not checked|Run 'kubectl -n oneuptime get pods -l appname=oneuptime' and fix what it says, then run this again.",
      ]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

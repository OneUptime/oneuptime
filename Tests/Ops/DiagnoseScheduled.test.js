"use strict";

/**
 * HelmChart/Public/diagnose.sh --scheduled (#12820): the checks the chart's
 * doctor CronJob makes, every few minutes, before it posts the --json to
 * OneUptime Health (templates/doctor-cron-job.yaml).
 *
 * Its Role reads the namespace's pods, events, Jobs, Deployments,
 * ReplicaSets, PersistentVolumeClaims and HorizontalPodAutoscalers, and
 * gives no exec, no pod log and no Secret. So with --scheduled:
 *
 * - it runs the checks that Role lets it make, and no other: none in a pod,
 *   no log, no Secret, none of OneUptime's own checks, which OneUptime
 *   makes itself;
 * - what it may not do by design is no check that could not run: a healthy
 *   cluster reports nothing, and exits 0;
 * - no finding quotes what a container wrote, not even the message it left
 *   in its status: OneUptime Health is sent no log line.
 *
 * Each case renders the chart's Role (helm on PATH; CI has it) and runs the
 * whole script under it against a fake cluster (Tests/Ops/Utils/FakeKubectl.js).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
  DIAGNOSE,
  HOUR,
  MINUTE,
  ago,
  component,
  healthyCluster,
  podOf,
  runDiagnose,
  status,
  terminated,
  waiting,
} = require("./Utils/FakeKubectl");
const { reportProblemsOf } = require("./Utils/DoctorReportSchema");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;
const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

const LEFT = 'FATAL: password authentication failed for user "postgres"';

// As the CronJob runs it: its release's namespace and name given.
const AS_THE_CRONJOB = ["-n", "oneuptime", "-r", "oneuptime"];

// The rules of the Role the chart gives its doctor CronJob, as helm renders them.
const chartRules = () => {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "doctor-role-"));

  try {
    const result = spawnSync(
      "helm",
      [
        "template",
        "oneuptime",
        CHART,
        "--namespace",
        "oneuptime",
        "--show-only",
        "templates/doctor-cron-job.yaml",
      ],
      { cwd: folder, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    expect({ status: result.status, error: result.stderr }).toEqual({
      status: 0,
      error: "",
    });

    return yaml
      .loadAll(result.stdout)
      .filter(Boolean)
      .find((document) => {
        return document.kind === "Role";
      }).rules;
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
};

const callsOf = (result) => {
  return result.calls.split("\n").filter(Boolean);
};

// The report's section headings, in order.
const sectionsOf = (report) => {
  return (report.match(/^== .* ==$/gm) || []).map((line) => {
    return line.slice(3, -3);
  });
};

// The cluster with its app replica crash-looping, having left a message in its status.
const appCrashLooping = () => {
  const cluster = healthyCluster();
  const app = podOf(cluster, "oneuptime-app-");
  const crashing = component("oneuptime", "app", {
    name: app.metadata.name,
    namespace: "oneuptime",
    readySince: ago(HOUR),
    containers: [
      status("oneuptime-app", {
        state: waiting(
          "CrashLoopBackOff",
          `back-off 2m40s restarting failed container=oneuptime-app pod=${app.metadata.name}`,
        ),
        lastState: terminated("Error", 1, ago(3 * MINUTE)),
        restartCount: 4,
        ready: false,
      }),
    ],
  });

  crashing.status.containerStatuses[0].lastState.terminated.message = `${LEFT}\n`;
  cluster.pods[cluster.pods.indexOf(app)] = crashing;
  cluster.logs[`${app.metadata.name}/oneuptime-app:previous`] =
    `Connecting to PostgreSQL\n${LEFT}\n`;
  return { cluster: cluster, app: crashing };
};

describe("diagnose.sh --scheduled", () => {
  test("is an option its usage lists", () => {
    expect(SOURCE).toContain(
      "#   ./diagnose.sh --scheduled --json             # as the chart's doctor CronJob runs it",
    );
    expect(SOURCE).toMatch(/^ {4}--scheduled\) {4}SCHEDULED=1; shift ;;$/m);
  });

  // Its checks alone, where --bundle's archive (#12797) holds what a whole run says.
  test("does not run with --bundle: it says so, checks nothing and writes no archive", () => {
    const result = runDiagnose(healthyCluster(), [
      "--scheduled",
      "--bundle",
      ...AS_THE_CRONJOB,
    ]);

    expect(result.status).toBe(2);
    expect(result.stderr).toContain(
      "--scheduled makes only the checks of the chart's doctor CronJob, so it does not run with --bundle.",
    );
    expect(callsOf(result)).toEqual([]);
    expect(result.archives).toEqual([]);
  });
});

describeWithHelm(
  "diagnose.sh --scheduled, under the Role the chart gives its doctor",
  () => {
    let rules;

    beforeAll(() => {
      rules = chartRules();
    });

    test("a healthy cluster: every check it makes runs, nothing is refused or skipped, and its report is the doctors' one shape", () => {
      const cluster = healthyCluster();

      cluster.rules = rules;

      const result = runDiagnose(cluster, [
        "--scheduled",
        "--json",
        ...AS_THE_CRONJOB,
      ]);
      const report = JSON.parse(result.stdout);

      expect({ status: result.status, stderr: result.stderr }).toEqual({
        status: 0,
        stderr: "",
      });
      expect(reportProblemsOf(report)).toEqual([]);
      expect(report.findings).toEqual([]);
      expect(report.skipped).toEqual([]);
      expect(report.exitCode).toBe(0);
    });

    test("runs only its own checks: none in a pod, no log, no Secret, none of OneUptime's own", () => {
      const cluster = healthyCluster();

      cluster.rules = rules;

      const result = runDiagnose(cluster, ["--scheduled", ...AS_THE_CRONJOB]);

      expect(result.status).toBe(0);
      expect(sectionsOf(result.report)).toEqual([
        "Discovery",
        "Pod health",
        "Upgrade rollout",
        "Images",
        "Storage / PVCs",
        "Autoscaling (HPA / KEDA)",
      ]);
      expect(
        callsOf(result).filter((call) => {
          return / exec | logs | get secret|top /.test(call);
        }),
      ).toEqual([]);
      expect(result.findings).toEqual([]);
    });

    test("the same Role without --scheduled is named as refusing exec and logs: --scheduled is what leaves them out", () => {
      const cluster = healthyCluster();

      cluster.rules = rules;

      const result = runDiagnose(cluster, ["--json", ...AS_THE_CRONJOB]);
      const report = JSON.parse(result.stdout);

      expect(
        report.skipped.map((entry) => {
          return entry.id;
        }),
      ).toEqual(
        expect.arrayContaining(["access-exec-refused", "access-logs-refused"]),
      );
    });

    test("a container that keeps crashing is a finding to fix, without what it wrote: not its log, not the message it left", () => {
      const { cluster, app } = appCrashLooping();

      cluster.rules = rules;

      const result = runDiagnose(cluster, [
        "--scheduled",
        "--json",
        ...AS_THE_CRONJOB,
      ]);
      const report = JSON.parse(result.stdout);

      expect(result.status).toBe(1);
      expect(report.findings).toEqual([
        {
          id: "container-crashing",
          level: "fix",
          source: "host",
          component: app.metadata.name,
          title:
            "Container oneuptime-app is in CrashLoopBackOff: its last run ended with exit code 1",
          fix: expect.stringContaining("Read why it stopped"),
          details: [],
        },
      ]);
      expect(result.stdout).not.toContain("password authentication failed");
      expect(result.report).not.toContain("password authentication failed");
      expect(result.calls).not.toContain(" logs ");
    });

    test("--exit-zero, as the CronJob runs it, still says what it found", () => {
      const { cluster } = appCrashLooping();

      cluster.rules = rules;

      const result = runDiagnose(cluster, [
        "--scheduled",
        "--json",
        "--exit-zero",
        ...AS_THE_CRONJOB,
      ]);
      const report = JSON.parse(result.stdout);

      expect(result.status).toBe(0);
      expect(
        report.findings.map((finding) => {
          return `${finding.level} ${finding.id}`;
        }),
      ).toEqual(["fix container-crashing"]);
    });
  },
);

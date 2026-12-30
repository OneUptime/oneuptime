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
 *   in its status: OneUptime Health is sent no log line;
 * - a run that can check nothing is something to fix, not a check that could
 *   not run (#22198);
 * - a check it could not make is said of the doctor, with what helps the
 *   doctor: OneUptime Health lists each in these words, to people who are
 *   refused nothing (#22232).
 *
 * Each case renders the chart's Role (helm on PATH; CI has it) and runs the
 * whole script under it against a fake cluster (Tests/Ops/Utils/FakeKubectl.js),
 * from inside a pod, as the CronJob does: there kubectl has no context, only
 * the pod's service account (#22198).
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
  deployment,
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

    // The cluster as the CronJob's pod sees it: with its Role, and no kubeconfig.
    const fromItsPod = (cluster) => {
      cluster.rules = rules;
      cluster.inPod = true;
      return cluster;
    };

    test("a healthy cluster: every check it makes runs, nothing is refused or skipped, and its report is the doctors' one shape", () => {
      const cluster = fromItsPod(healthyCluster());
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
      const cluster = fromItsPod(healthyCluster());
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
      const cluster = fromItsPod(healthyCluster());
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

      fromItsPod(cluster);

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

    /*
     * #22198: OneUptime Health listed such a run as "Could not check: cluster",
     * above a green "Nothing to fix or to look at", so nobody saw that the
     * doctor saw nothing.
     */
    describe("a run that can check nothing", () => {
      const WHAT_ITS_POD_NEEDS =
        "The doctor's pod needs a way to the Kubernetes API server, which a NetworkPolicy or a service mesh may block, and the token of the ServiceAccount oneuptime-doctor with its Role and RoleBinding, which helm upgrade puts back.";
      const NO_ANSWER =
        "Unable to connect to the server: dial tcp 10.96.0.1:443: i/o timeout";
      const LOCALHOST =
        "The connection to the server localhost:8080 was refused - did you specify the right host or port?";
      const UNAUTHORIZED =
        "error: You must be logged in to the server (Unauthorized)";
      const REFUSED =
        'Error from server (Forbidden): pods is forbidden: User "system:serviceaccount:oneuptime:oneuptime-doctor" cannot list resource "pods" in API group "" in the namespace "oneuptime"';

      test.each([
        [
          "the cluster does not answer the pod",
          { unreachable: NO_ANSWER },
          `The cluster cannot be reached (${NO_ANSWER}), so nothing could be checked`,
        ],
        [
          "the pod is given no token, and kubectl asks localhost",
          { unreachable: LOCALHOST },
          `The cluster cannot be reached (${LOCALHOST}), so nothing could be checked`,
        ],
        [
          "the cluster refuses its token",
          { unreachable: UNAUTHORIZED },
          `The cluster did not accept the doctor's credentials (${UNAUTHORIZED}), so nothing could be checked`,
        ],
        [
          "its Role gives nothing any more",
          { rules: [] },
          "Kubernetes does not let the doctor list pods in namespace oneuptime, so nothing could be checked",
        ],
        [
          "it may list the pods, and Kubernetes refuses the list",
          {
            failures: [
              { match: "^-n oneuptime get pods? ", stderr: REFUSED, exit: 1 },
            ],
          },
          `OneUptime's pods in namespace oneuptime could not be listed (${REFUSED}), so nothing was checked`,
        ],
      ])(
        "is something to fix, with the reason and what its pod needs: %s",
        (_label, state, title) => {
          const cluster = Object.assign(fromItsPod(healthyCluster()), state);
          const result = runDiagnose(cluster, [
            "--scheduled",
            "--json",
            "--exit-zero",
            ...AS_THE_CRONJOB,
          ]);
          const report = JSON.parse(result.stdout);

          expect(result.status).toBe(0);
          expect(reportProblemsOf(report)).toEqual([]);
          expect(report.findings).toEqual([
            {
              id: "nothing-checked",
              level: "fix",
              source: "host",
              component: null,
              title,
              fix: WHAT_ITS_POD_NEEDS,
              details: [],
            },
          ]);
          expect(report.skipped).toEqual([]);
        },
      );

      test("on an image of your own without kubectl, says which value names it", () => {
        const result = runDiagnose(
          fromItsPod(healthyCluster()),
          ["--scheduled", "--json", ...AS_THE_CRONJOB],
          { kubectl: false },
        );
        const report = JSON.parse(result.stdout);

        // Without --exit-zero, as any run that could not make its checks.
        expect(result.status).toBe(2);
        expect(report.findings).toEqual([
          {
            id: "nothing-checked",
            level: "fix",
            source: "host",
            component: null,
            title: "kubectl is not on PATH, so nothing could be checked",
            fix: "The doctor runs on the Runner's image, which has kubectl. Add kubectl to the image your values put in its place (image.overrides.runner), or take that out of them.",
            details: [],
          },
        ]);
      });

      test("without --scheduled is a check that could not run, as before: the person who ran it reads why", () => {
        const cluster = fromItsPod(healthyCluster());

        cluster.unreachable = NO_ANSWER;

        const report = JSON.parse(
          runDiagnose(cluster, ["--json", ...AS_THE_CRONJOB]).stdout,
        );

        expect(report.findings).toEqual([]);
        expect(report.skipped).toEqual([
          {
            id: "cluster-unreachable",
            source: "host",
            component: "cluster",
            title: `The cluster cannot be reached (${NO_ANSWER}), so nothing could be checked`,
            fix: "Check that its address is right and reachable from here (a VPN, a bastion), and run this again.",
          },
        ]);
      });
    });

    /*
     * #22232: OneUptime Health lists each check the doctor left out, with why
     * and the fix, in these words. They said "Kubernetes does not let you",
     * of whoever reads the page, and sent them to their cluster's admin for
     * rights the chart itself gives.
     */
    describe("a check it could not make", () => {
      // What Kubernetes answers the doctor of a list its Role does not give.
      const refusal = (resource, group) => {
        return `Error from server (Forbidden): ${resource}${group ? `.${group}` : ""} is forbidden: User "jane@example.com" cannot list resource "${resource}" in API group "${group}" in the namespace "oneuptime"`;
      };

      // The report of a doctor whose Role lost these rights, as an upgrade
      // rolls out: only then does it read the ReplicaSets.
      const reportWithout = (...lost) => {
        const cluster = fromItsPod(healthyCluster());

        cluster.deployments = [
          deployment({ name: "oneuptime-app", revision: 2, updated: 0 }),
        ];
        cluster.rules = rules
          .map((rule) => {
            return {
              ...rule,
              resources: rule.resources.filter((resource) => {
                return !lost.includes(resource);
              }),
            };
          })
          .filter((rule) => {
            return rule.resources.length > 0;
          });

        const result = runDiagnose(cluster, [
          "--scheduled",
          "--json",
          ...AS_THE_CRONJOB,
        ]);

        // A check left out is never a run that went well (#12800).
        expect(result.status).toBe(2);
        return JSON.parse(result.stdout);
      };

      test.each([
        {
          resource: "events",
          asked: "list events",
          id: "access-events-refused",
          title:
            "Kubernetes does not let the doctor list events in namespace oneuptime, so these were not checked: the namespace's recent warning events",
        },
        {
          resource: "persistentvolumeclaims",
          asked: "list persistentvolumeclaims",
          id: "access-volumes-refused",
          // How full they are OneUptime reads itself: the doctor never does.
          title:
            "Kubernetes does not let the doctor list PersistentVolumeClaims in namespace oneuptime, so these were not checked: whether every PersistentVolumeClaim is bound",
        },
        {
          resource: "jobs",
          asked: "list jobs.batch",
          id: "access-jobs-refused",
          title: `Kubernetes does not let the doctor list Jobs in namespace oneuptime (${refusal("jobs", "batch")}), so these were not checked: whether the migrate Job of an upgrade failed or runs on`,
        },
        {
          resource: "deployments",
          asked: "list deployments.apps",
          id: "access-deployments-refused",
          title: `Kubernetes does not let the doctor list Deployments in namespace oneuptime (${refusal("deployments", "apps")}), so these were not checked: whether an upgrade's rollout has stalled`,
        },
        {
          resource: "replicasets",
          asked: "list replicasets.apps",
          id: "access-replicasets-refused",
          title: `Kubernetes does not let the doctor list ReplicaSets in namespace oneuptime (${refusal("replicasets", "apps")}), so these were not checked: whether an upgrade's rollout has stalled`,
        },
        {
          resource: "horizontalpodautoscalers",
          asked: "list horizontalpodautoscalers.autoscaling",
          id: "access-autoscalers-refused",
          title: `Kubernetes does not let the doctor list HorizontalPodAutoscalers in namespace oneuptime (${refusal("horizontalpodautoscalers", "autoscaling")}), so these were not checked: the HorizontalPodAutoscalers`,
        },
      ])(
        "as Kubernetes refuses it $resource, is said of the doctor, and helm upgrade gives the right back",
        ({ resource, asked, id, title }) => {
          const report = reportWithout(resource);

          expect(reportProblemsOf(report)).toEqual([]);
          expect(report.findings).toEqual([]);
          expect(report.skipped).toEqual([
            {
              id,
              source: "host",
              component: "access",
              title,
              fix: `Run helm upgrade: it puts back the Role and the RoleBinding the chart gives the doctor's ServiceAccount, oneuptime-doctor. To see what it may do: kubectl auth can-i ${asked} -n oneuptime --as=system:serviceaccount:oneuptime:oneuptime-doctor`,
            },
          ]);
        },
      );

      test("as a call failed, is made again at its next run, which nobody has to start", () => {
        const TIMED_OUT =
          "Error from server (Timeout): the server was unable to return a response in the time allotted";
        const cluster = fromItsPod(healthyCluster());

        cluster.failures = [
          { match: "^-n oneuptime get hpa", stderr: TIMED_OUT, exit: 1 },
        ];

        const report = JSON.parse(
          runDiagnose(cluster, ["--scheduled", "--json", ...AS_THE_CRONJOB])
            .stdout,
        );

        expect(report.skipped).toEqual([
          {
            id: "autoscaling-unchecked",
            source: "host",
            component: "autoscaling",
            title: `Could not list the HorizontalPodAutoscalers (${TIMED_OUT})`,
            fix: "The doctor checks again at its next run. If it fails the same way, kubectl's error says what stopped it.",
          },
        ]);
      });

      test("is not laid at the reader's door by what it found either: a pod that is not ready, whose events it may not list", () => {
        const cluster = fromItsPod(healthyCluster());
        const app = podOf(cluster, "oneuptime-app-");

        app.status.containerStatuses[0].ready = false;
        Object.assign(
          app.status.conditions.find((condition) => {
            return condition.type === "Ready";
          }),
          { status: "False", lastTransitionTime: ago(HOUR) },
        );
        cluster.rules = rules.map((rule) => {
          return {
            ...rule,
            resources: rule.resources.filter((resource) => {
              return resource !== "events";
            }),
          };
        });

        const report = JSON.parse(
          runDiagnose(cluster, ["--scheduled", "--json", ...AS_THE_CRONJOB])
            .stdout,
        );

        expect(
          report.findings.map((finding) => {
            return finding.title;
          }),
        ).toEqual([
          "Running but not Ready for 60 minutes: its readiness probe's failures are in its events, which Kubernetes does not let the doctor list",
        ]);
      });

      test("whatever its Role lost, no sentence of its report speaks to its reader as if they had run it", () => {
        const report = reportWithout(
          "events",
          "persistentvolumeclaims",
          "jobs",
          "deployments",
          "horizontalpodautoscalers",
        );

        expect(report.skipped).toHaveLength(5);
        expect(JSON.stringify(report)).not.toMatch(
          /let you|your cluster's admin|you may do|run (it|this) again/i,
        );
      });
    });

    test("--exit-zero, as the CronJob runs it, still says what it found", () => {
      const { cluster } = appCrashLooping();

      fromItsPod(cluster);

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

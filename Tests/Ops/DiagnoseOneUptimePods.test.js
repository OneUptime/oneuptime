"use strict";

/**
 * HelmChart/Public/diagnose.sh finds every pod of OneUptime (#12813), not
 * only those labelled appname=oneuptime: the chart's ClickHouse and Keeper
 * pods carried only app.kubernetes.io labels until this release, and the
 * pods CloudNativePG and the Altinity operator make carry theirs. So the pod
 * listing and the CPU and memory against limits left out ClickHouse, the
 * component most often killed for its memory or stuck Pending on its volume.
 *
 * A pod is OneUptime's when it is labelled appname=oneuptime, or
 * app.kubernetes.io/instance=<release> (a release installed before its
 * ClickHouse had appname), or is CloudNativePG's or the Altinity operator's
 * for the release (cnpg.io/cluster=<release>-postgresql-cnpg,
 * clickhouse.altinity.com/chi=<release>-clickhouse-altinity). The
 * namespace's other pods are not listed or judged.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js), whose ClickHouse pod carries the labels
 * of a release installed before #12813, and whose kubectl top picks what -l
 * names.
 */

const {
  DAY,
  MINUTE,
  ago,
  healthyCluster,
  pod,
  podOf,
  runDiagnose,
  status,
  terminated,
  waiting,
} = require("./Utils/FakeKubectl");

const CLICKHOUSE = "oneuptime-clickhouse-0";

// The lines of the report's section of this title, up to the next one.
const sectionOf = (report, title) => {
  const start = report.indexOf(`== ${title} ==`);

  if (start === -1) {
    return "";
  }

  const next = report.indexOf("\n== ", start + 1);

  return report.slice(start, next === -1 ? undefined : next);
};

const severities = (result) => {
  return result.findings.map((finding) => {
    return `${finding.severity} ${finding.component}`;
  });
};

// The rows of the pod listing, by their pod's name.
const listedPods = (result) => {
  return sectionOf(result.report, "Pod health")
    .split("\n")
    .filter((line) => {
      return /^ {4}\S/.test(line);
    })
    .map((line) => {
      return line.trim().split(/\s+/)[0];
    });
};

// The rows of kubectl top's table, by their pod's name.
const measuredPods = (result) => {
  return sectionOf(result.report, "Resource usage")
    .split("\n")
    .filter((line) => {
      return /^ {4}\S+ +\d+m +\d+Mi$/.test(line);
    })
    .map((line) => {
      return line.trim().split(/\s+/)[0];
    });
};

// kubectl top's row for a pod of the cluster.
const topRow = (cluster, name, cpu, memory) => {
  cluster.top.pods = cluster.top.pods
    .split("\n")
    .filter((line) => {
      return line && !line.startsWith(`${name} `);
    })
    .concat(`${name}   ${cpu}   ${memory}`)
    .map((line) => {
      return `${line}\n`;
    })
    .join("");
};

// A pod of the namespace, as kubectl top measures it.
const addPod = (cluster, data) => {
  const added = pod(Object.assign({ namespace: cluster.namespace }, data));

  cluster.pods.push(added);
  topRow(cluster, added.metadata.name, "20m", "100Mi");
  return added;
};

describe("diagnose.sh finds OneUptime's pods by more than appname (#12813)", () => {
  test("lists ClickHouse's pod, and reads its CPU and memory, on a release whose ClickHouse has no appname label", () => {
    const cluster = healthyCluster();

    // The labels of a release installed before #12813.
    expect(podOf(cluster, CLICKHOUSE).metadata.labels).toEqual({
      "app.kubernetes.io/name": "clickhouse",
      "app.kubernetes.io/instance": "oneuptime",
    });

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(result.findings).toEqual([]);
    expect(listedPods(result)).toContain(CLICKHOUSE);
    expect(measuredPods(result)).toContain(CLICKHOUSE);
    // Every pod of OneUptime, and the table's header.
    expect(listedPods(result)).toEqual([
      "NAME",
      ...cluster.pods.map((entry) => {
        return entry.metadata.name;
      }),
    ]);
  });

  test("...and on a release that labels ClickHouse as the chart does now", () => {
    const cluster = healthyCluster();

    podOf(cluster, CLICKHOUSE).metadata.labels = {
      "app.kubernetes.io/name": "clickhouse",
      "app.kubernetes.io/instance": "oneuptime",
      app: "oneuptime-clickhouse",
      appname: "oneuptime",
    };

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(listedPods(result)).toContain(CLICKHOUSE);
    expect(measuredPods(result)).toContain(CLICKHOUSE);
  });

  test("judges ClickHouse's memory against its limit", () => {
    const cluster = healthyCluster();

    topRow(cluster, CLICKHOUSE, "300m", "1900Mi");

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: CLICKHOUSE,
        message: "Memory at 92% of configured limit — imminent OOMKill risk",
        action:
          "Raise the memory limit for this component in values.yaml and run 'helm upgrade'.",
      },
    ]);
  });

  test("lists the pods CloudNativePG and the Altinity operator make for the release", () => {
    const cluster = healthyCluster();

    addPod(cluster, {
      name: "oneuptime-postgresql-cnpg-1",
      labels: { "cnpg.io/cluster": "oneuptime-postgresql-cnpg" },
      containers: [status("postgres")],
    });
    addPod(cluster, {
      name: "chi-oneuptime-clickhouse-altinity-oneuptime-0-0-0",
      labels: {
        "clickhouse.altinity.com/chi": "oneuptime-clickhouse-altinity",
      },
      containers: [status("clickhouse")],
    });

    const result = runDiagnose(cluster, []);

    for (const name of [
      "oneuptime-postgresql-cnpg-1",
      "chi-oneuptime-clickhouse-altinity-oneuptime-0-0-0",
    ]) {
      expect(listedPods(result)).toContain(name);
      expect(measuredPods(result)).toContain(name);
    }
  });

  test("leaves out the namespace's other pods: they are not OneUptime's to list or judge", () => {
    const cluster = healthyCluster();

    addPod(cluster, { name: "web-7c9f8b6d5-abcde", labels: { app: "web" } });
    addPod(cluster, {
      name: "other-clickhouse-0",
      labels: {
        "app.kubernetes.io/name": "clickhouse",
        "app.kubernetes.io/instance": "other",
      },
      containers: [status("clickhouse")],
    });
    // At its memory limit, which would be a finding of OneUptime's.
    topRow(cluster, "web-7c9f8b6d5-abcde", "900m", "2000Mi");

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(result.findings).toEqual([]);
    expect(listedPods(result)).not.toContain("web-7c9f8b6d5-abcde");
    expect(listedPods(result)).not.toContain("other-clickhouse-0");
    expect(measuredPods(result)).not.toContain("web-7c9f8b6d5-abcde");
    expect(measuredPods(result)).not.toContain("other-clickhouse-0");
    expect(listedPods(result)).toContain(CLICKHOUSE);
  });

  test("names a ClickHouse pod no node was found for, as it names OneUptime's other pods", () => {
    const cluster = healthyCluster();
    const clickhouse = podOf(cluster, CLICKHOUSE);

    clickhouse.status.phase = "Pending";
    delete clickhouse.spec.nodeName;
    clickhouse.status.containerStatuses = [
      status("clickhouse", {
        state: waiting("ContainerCreating"),
        ready: false,
      }),
    ];

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    // (Its queries cannot run while it is not Running.)
    expect(severities(result)).toEqual(["CRIT scheduler", "INFO clickhouse"]);
    expect(result.findings[0].message).toBe(
      `Pods are Pending and not scheduled: ${CLICKHOUSE} `,
    );
  });

  test("reports a ClickHouse pod in CrashLoopBackOff, whatever its labels", () => {
    const cluster = healthyCluster();

    podOf(cluster, CLICKHOUSE).status.containerStatuses = [
      status("clickhouse", {
        state: waiting("CrashLoopBackOff", "back-off 5m0s"),
        lastState: terminated("Error", 70, ago(2 * MINUTE)),
        restartCount: 3,
        ready: false,
      }),
    ];

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(severities(result)).toContain(`CRIT ${CLICKHOUSE}`);
    expect(
      result.findings.find((finding) => {
        return finding.component === CLICKHOUSE;
      }).message,
    ).toBe(
      "Container clickhouse is in CrashLoopBackOff: its last run ended with exit code 70",
    );
  });

  test("reports a ClickHouse pod OOM-killed 5 times, the last two days ago", () => {
    const cluster = healthyCluster();

    podOf(cluster, CLICKHOUSE).status.containerStatuses = [
      status("clickhouse", {
        lastState: terminated("OOMKilled", 137, ago(2 * DAY)),
        restartCount: 5,
      }),
    ];

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      expect.objectContaining({
        severity: "CRIT",
        component: CLICKHOUSE,
        message:
          "OOMKilled — container memory limit too low (Container clickhouse, killed 2 days ago, restarted 5x)",
      }),
    ]);
  });
});

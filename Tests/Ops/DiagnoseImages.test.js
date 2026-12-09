"use strict";

/**
 * HelmChart/Public/diagnose.sh lists the image each of OneUptime's pods
 * runs, by digest, and warns when the pods of one of OneUptime's images do
 * not all run one build of it (#12822): a rollout that did not finish, or a
 * moving tag pulled again when one pod restarted, leaves pods on different
 * releases beside each other. The datastores' images are others', and a pod
 * going away, or not started yet, has nothing to compare. With helm on its
 * PATH, it prints the chart the release runs.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js).
 */

const {
  component,
  healthyCluster,
  podOf,
  runDiagnose,
  status,
  waiting,
} = require("./Utils/FakeKubectl");

// A digest, as a registry gives one: sha256 and 64 hex digits.
const digest = (start) => {
  return `sha256:${start.padEnd(64, "0")}`;
};

const APP_NOW = digest("1a2b3c4d5e6f");
const APP_BEFORE = digest("9f8e7d6c5b4a");

// The images one release of the chart gives each pod, as kubelet reports them.
const IMAGES = {
  "oneuptime-app-": ["docker.io/oneuptime/app:release", APP_NOW],
  "oneuptime-worker-": ["docker.io/oneuptime/app:release", APP_NOW],
  "oneuptime-probe-1-": ["docker.io/oneuptime/probe:release", digest("a1")],
  "oneuptime-nginx-": ["docker.io/oneuptime/nginx:release", digest("b2")],
  "oneuptime-postgresql-": ["docker.io/library/postgres:15", digest("c3")],
  "oneuptime-valkey-": ["docker.io/valkey/valkey:9.1-alpine", digest("d4")],
  "oneuptime-clickhouse-": [
    "docker.io/clickhouse/clickhouse-server:26.7",
    digest("e5"),
  ],
};

// A container runs `image`, pulled by `imageDigest`.
const runs = (container, image, imageDigest) => {
  container.image = image;
  container.imageID = `${image.replace(/:[^/:]*$/, "")}@${imageDigest}`;
};

// A healthy cluster whose pods run the images of one release.
const releasedCluster = () => {
  const cluster = healthyCluster();

  for (const prefix of Object.keys(IMAGES)) {
    for (const container of podOf(cluster, prefix).status.containerStatuses) {
      runs(container, IMAGES[prefix][0], IMAGES[prefix][1]);
    }
  }

  return cluster;
};

// Another app replica beside the first, pulled by `imageDigest`.
const anotherApp = (cluster, name, imageDigest, extra) => {
  const replica = component(
    "oneuptime",
    "app",
    Object.assign({ name: name, containers: [status("oneuptime-app")] }, extra),
  );

  for (const container of replica.status.containerStatuses || []) {
    runs(container, "docker.io/oneuptime/app:release", imageDigest);
  }

  cluster.pods.push(replica);
  cluster.logs[name] = "Server started on port 3002\n";
  return replica;
};

const imageFindings = (result) => {
  return result.findings.filter((finding) => {
    return finding.component === "images";
  });
};

// What the report prints under "== Images ==", up to the next section.
const imagesSection = (report) => {
  const start = report.indexOf("== Images ==");

  return report.slice(start, report.indexOf("\n== ", start + 1));
};

describe("the images OneUptime's pods run", () => {
  test("two app pods on different image digests: a warning that names both pods and both digests", () => {
    const cluster = releasedCluster();
    const app = podOf(cluster, "oneuptime-app-").metadata.name;
    const worker = podOf(cluster, "oneuptime-worker-").metadata.name;

    anotherApp(cluster, "oneuptime-app-5c4b3a291-7k2pq", APP_BEFORE);

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(0);
    expect(imageFindings(result)).toEqual([
      {
        severity: "WARN",
        component: "images",
        message: `The pods of docker.io/oneuptime/app do not all run one image of it, so they may run different releases of OneUptime: sha256:1a2b3c4d5e6f on ${app}, ${worker}; sha256:9f8e7d6c5b4a on oneuptime-app-5c4b3a291-7k2pq`,
        action:
          "Find why not every pod was replaced: kubectl -n oneuptime rollout status deployment/<name> for the Deployments of the pods named, and kubectl -n oneuptime describe pod <name> for one that does not start. A moving tag (image.tag: release, with pullPolicy: Always) is pulled again whenever a pod restarts: pin image.tag to a release in your Helm values, as the packaged chart does, and run helm upgrade.",
      },
    ]);
    expect(imagesSection(result.report)).toContain(
      "  info  docker.io/oneuptime/app:release sha256:9f8e7d6c5b4a: 1 pod\n",
    );
  });

  test("one image of each, as a release of the chart runs them: listed by digest, and no finding", () => {
    const result = runDiagnose(releasedCluster(), []);
    const section = imagesSection(result.report);

    expect(result.findings).toEqual([]);
    expect(section).toContain(
      "  info  docker.io/oneuptime/app:release sha256:1a2b3c4d5e6f: 2 pods\n",
    );
    expect(section).toContain(
      "  info  docker.io/oneuptime/probe:release sha256:a10000000000: 1 pod\n",
    );
    expect(section).toContain(
      "  info  docker.io/oneuptime/nginx:release sha256:b20000000000: 1 pod\n",
    );
    // The datastores' images are not OneUptime's.
    expect(section).not.toContain("postgres");
  });

  test("a pod going away on the image before, or one still pulling the next, is no finding", () => {
    const cluster = releasedCluster();

    anotherApp(cluster, "oneuptime-app-5c4b3a291-7k2pq", APP_BEFORE, {
      deletionTimestamp: new Date().toISOString(),
    });
    anotherApp(cluster, "oneuptime-app-7e6d5c4b3-9m8nq", digest("77"), {
      phase: "Pending",
      containers: [
        status("oneuptime-app", { state: waiting("ContainerCreating") }),
      ],
    });
    podOf(
      cluster,
      "oneuptime-app-7e6d5c4b3-",
    ).status.containerStatuses[0].imageID = "";

    expect(imageFindings(runDiagnose(cluster, []))).toEqual([]);
  });

  test("the datastores' pods on different digests of their images are not OneUptime's to compare", () => {
    const cluster = releasedCluster();

    runs(
      podOf(cluster, "oneuptime-valkey-").status.containerStatuses[0],
      "docker.io/library/postgres:15",
      digest("f6"),
    );

    expect(imageFindings(runDiagnose(cluster, []))).toEqual([]);
  });

  test("the pods it could not read are a check that could not run", () => {
    const cluster = releasedCluster();

    cluster.failures.push({
      match:
        "get pods -l appname=oneuptime -o jsonpath=\\{range \\.items\\[\\*\\]\\}P\\|\\{\\.metadata\\.name\\}\\|\\{\\.status\\.phase\\}\\|\\{\\.metadata\\.deletionTimestamp\\}",
      stderr:
        "Error from server (ServiceUnavailable): the server is currently unable to handle the request (get pods)",
    });

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(2);
    expect(imageFindings(result)).toEqual([
      {
        severity: "SKIP",
        component: "images",
        message:
          "Could not read the images OneUptime's pods run (Error from server (ServiceUnavailable): the server is currently unable to handle the request (get pods))",
        action:
          "Run this again. If it fails the same way, kubectl's error says what stopped it.",
      },
    ]);
  });
});

describe("the chart the release runs", () => {
  const HELM_LIST = JSON.stringify([
    {
      name: "oneuptime",
      namespace: "oneuptime",
      revision: "3",
      updated: "2026-12-01 10:00:00.123456 +0000 UTC",
      status: "deployed",
      chart: "oneuptime-18.4.0",
      app_version: "18.4.0",
    },
  ]);

  test("with helm on its PATH: the chart, OneUptime's release, the revision and its status, under the release", () => {
    const result = runDiagnose(releasedCluster(), [], {
      helm: { stdout: `${HELM_LIST}\n` },
    });

    expect(result.report).toContain(
      "release      : oneuptime\nchart        : oneuptime-18.4.0 (OneUptime 18.4.0), revision 3, deployed\n",
    );
    expect(result.helm).toBe(
      "list -n oneuptime --filter ^oneuptime$ -o json\n",
    );
  });

  test("...asked of the context --context names", () => {
    const cluster = releasedCluster();

    cluster.contexts = ["fake-context", "staging"];

    const result = runDiagnose(cluster, ["--context", "staging"], {
      helm: { stdout: `${HELM_LIST}\n` },
    });

    expect(result.helm).toBe(
      "list --kube-context staging -n oneuptime --filter ^oneuptime$ -o json\n",
    );
  });

  test("helm missing, refused, or with no such release: the chart is not known, with why, and no finding", () => {
    const cases = [
      [undefined, "not known (helm is not on PATH)"],
      [
        {
          stdout: "",
          stderr:
            'Error: list: failed to list: secrets is forbidden: User "jane@example.com" cannot list resource "secrets" in API group "" in the namespace "oneuptime"\n',
          status: 1,
        },
        'not known (helm list: Error: list: failed to list: secrets is forbidden: User "jane@example.com" cannot list resource "secrets" in API group "" in the namespace "oneuptime")',
      ],
      [
        { stdout: "[]\n" },
        "not known (helm lists no release oneuptime in namespace oneuptime)",
      ],
    ];

    for (const [helm, said] of cases) {
      const result = runDiagnose(releasedCluster(), [], { helm: helm });

      expect(result.report).toContain(`\nchart        : ${said}\n`);
      // The chart is no check: without it, the run is as healthy as before.
      expect(result.findings).toEqual([]);
      expect(result.status).toBe(0);
    }
  });
});

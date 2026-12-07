"use strict";

/**
 * HelmChart/Public/diagnose.sh names a missing default StorageClass as the
 * cause of a claim that never binds (#12866). The chart's databases ask for
 * volumes of the cluster's default class unless global.storageClass, or
 * their own storageClass, names one, and clusters with no default class are
 * common (kubeadm, bare metal, MicroK8s without its storage add-on): their
 * claims stay Pending, and so do the databases and the pods that wait for
 * them.
 *
 * - A Pending claim that names no class, on a cluster whose classes have no
 *   default, is critical with the classes the cluster has and the commands
 *   that make one the default or name it; on a cluster with no class at all,
 *   with what to install.
 * - A claim of the empty class (storageClass "-"), one that names a class,
 *   and one on a cluster with a default class (either annotation) get the
 *   finding of any claim that is Pending: the missing default is not why.
 * - StorageClasses are the cluster's, so a kubeconfig of one namespace may
 *   not list them: that is said in a line, and not counted as a check that
 *   could not run.
 *
 * Each case runs the whole script against a fake cluster
 * (Tests/Ops/Utils/FakeKubectl.js).
 */

const {
  event,
  healthyCluster,
  pvc,
  runDiagnose,
  storageClass,
} = require("./Utils/FakeKubectl");

const CLAIM = "data-oneuptime-clickhouse-1";

const MAKE_DEFAULT = (name, kubectl) => {
  return `${kubectl || "kubectl"} patch storageclass ${name} -p '{"metadata":{"annotations":{"storageclass.kubernetes.io/is-default-class":"true"}}}'`;
};

// The cluster with one more ClickHouse claim, Pending, that names the class
// given (null for none), and the claim's event from the volume controller.
const withPendingClaim = (classes, claimClass) => {
  const cluster = healthyCluster();

  cluster.storageclasses = classes;
  cluster.pvcs.push(pvc(CLAIM, "Pending", { storageClass: claimClass }));
  cluster.events.push(
    event({
      kind: "PersistentVolumeClaim",
      name: CLAIM,
      reason: "FailedBinding",
      message:
        "no persistent volumes available for this claim and no storage class is set",
      type: "Normal",
    }),
  );
  return cluster;
};

const classCalls = (result) => {
  return result.calls.split("\n").filter((call) => {
    return / get storageclass /.test(` ${call} `);
  });
};

describe("diagnose.sh: a claim that waits for a default StorageClass", () => {
  test("names the missing default as the cause, the class the cluster has, and the commands that use it", () => {
    const result = runDiagnose(
      withPendingClaim([storageClass("standard")], null),
      [],
    );

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: "storage",
        message: `PersistentVolumeClaim ${CLAIM} is Pending, and so is the pod that mounts it: it names no StorageClass, so it waits for the cluster's default one, and none of the cluster's classes (standard) is the default`,
        action: `Make one the default, and Kubernetes gives it to the claims that wait: ${MAKE_DEFAULT("standard")}. Or set global.storageClass: standard in values.yaml and install again: a claim keeps the class it was made with, so after helm uninstall delete the claims that are Pending.`,
      },
    ]);
    expect(result.report).toContain(
      `CRIT  PVC ${CLAIM} is Pending: it names no StorageClass, so it waits for the cluster's default one, and none of the cluster's classes (standard) is the default`,
    );
  });

  test("with several classes, lists them all and leaves the one to pick to the reader", () => {
    const result = runDiagnose(
      withPendingClaim([storageClass("fast"), storageClass("slow")], null),
      [],
    );

    expect(result.findings).toEqual([
      expect.objectContaining({
        message: expect.stringContaining(
          "none of the cluster's classes (fast, slow) is the default",
        ),
        action: expect.stringContaining(
          `${MAKE_DEFAULT("<name>")}. Or set global.storageClass: <name> in values.yaml`,
        ),
      }),
    ]);
  });

  test("on a cluster with no StorageClass at all, says nothing makes the volume, and what to install", () => {
    const result = runDiagnose(withPendingClaim([], null), []);

    expect(result.findings).toEqual([
      {
        severity: "CRIT",
        component: "storage",
        message: `PersistentVolumeClaim ${CLAIM} is Pending, and so is the pod that mounts it: it names no StorageClass, and the cluster has none, so nothing makes a volume for it`,
        action:
          "Install a storage provisioner that makes a default StorageClass (your platform's CSI driver; on a single node, local-path-provisioner): Kubernetes gives that class to the claims that wait, and they bind. Or make a PersistentVolume with no class for each claim yourself.",
      },
    ]);
  });

  test("its commands name the kubectl context it was run against", () => {
    const result = runDiagnose(
      withPendingClaim([storageClass("standard")], null),
      ["--context", "fake-context"],
    );

    expect(result.findings[0].action).toContain(
      MAKE_DEFAULT("standard", "kubectl --context fake-context"),
    );
  });

  test("reads the classes once, however many claims wait", () => {
    const cluster = withPendingClaim([storageClass("standard")], null);

    cluster.pvcs.push(
      pvc("data-oneuptime-clickhouse-2", "Pending", { storageClass: null }),
    );

    const result = runDiagnose(cluster, []);

    expect(
      result.findings.map((finding) => {
        return finding.message.split(":")[0];
      }),
    ).toEqual([
      `PersistentVolumeClaim ${CLAIM} is Pending, and so is the pod that mounts it`,
      "PersistentVolumeClaim data-oneuptime-clickhouse-2 is Pending, and so is the pod that mounts it",
    ]);
    expect(classCalls(result)).toHaveLength(1);
  });

  // diagnose.sh --json names each finding by a stable id (#12821).
  test("--json names it by an id of its own, not the one of any claim that is Pending", () => {
    const idsOf = (result) => {
      return JSON.parse(result.stdout).findings.map((finding) => {
        return `${finding.id} (${finding.component})`;
      });
    };
    const waits = runDiagnose(
      withPendingClaim([storageClass("standard")], null),
      ["--json"],
    );

    expect(waits.status).toBe(1);
    expect(idsOf(waits)).toEqual(["volume-claim-no-default-class (storage)"]);
    expect(
      idsOf(
        runDiagnose(withPendingClaim([storageClass("standard")], "fast"), [
          "--json",
        ]),
      ),
    ).toEqual(["volume-claim-pending (storage)"]);
  });
});

describe("...and the claims it is not why for (controls)", () => {
  const anyPending = {
    severity: "CRIT",
    component: "storage",
    message: `PersistentVolumeClaim ${CLAIM} is Pending: no persistent volumes available for this claim and no storage class is set`,
    action: expect.stringContaining(`describe pvc ${CLAIM} says why`),
  };

  test.each([
    ["the GA annotation", "ga"],
    ["the beta annotation", "beta"],
  ])(
    "a cluster whose default class has %s: the claim gets the finding of any Pending claim",
    (_name, annotation) => {
      const result = runDiagnose(
        withPendingClaim(
          [storageClass("slow"), storageClass("standard", annotation)],
          null,
        ),
        [],
      );

      expect(result.findings).toEqual([anyPending]);
    },
  );

  test('a claim of the empty class (storageClass "-"), which no default class is given to', () => {
    const result = runDiagnose(
      withPendingClaim([storageClass("standard")], ""),
      [],
    );

    expect(result.findings).toEqual([anyPending]);
    expect(classCalls(result)).toEqual([]);
  });

  test("a claim that names a class: the classes are not read", () => {
    const result = runDiagnose(
      withPendingClaim([storageClass("standard")], "fast"),
      [],
    );

    expect(result.findings).toEqual([anyPending]);
    expect(classCalls(result)).toEqual([]);
  });

  test("a healthy cluster does not read them either", () => {
    expect(classCalls(runDiagnose(healthyCluster(), []))).toEqual([]);
  });

  test("when Kubernetes does not let it list them, says so in a line, gives the finding of any Pending claim, and skips nothing", () => {
    const cluster = withPendingClaim([storageClass("standard")], null);

    cluster.refused.push("list storageclasses.storage.k8s.io");

    const result = runDiagnose(cluster, []);

    expect(result.status).toBe(1);
    expect(result.findings).toEqual([anyPending]);
    expect(result.report).toContain(
      'info  The cluster\'s StorageClasses were not read: Error from server (Forbidden): storageclasses.storage.k8s.io is forbidden: User "jane@example.com" cannot list resource "storageclasses" in API group "storage.k8s.io" at the cluster scope',
    );
  });
});

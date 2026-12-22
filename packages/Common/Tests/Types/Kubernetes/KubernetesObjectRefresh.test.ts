import {
  KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE,
  KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES,
  KUBERNETES_WATCHABLE_KINDS,
  getKubernetesObjectRefreshIntervalAttribute,
  getKubernetesObjectRefreshIntervalMinutes,
} from "../../../Types/Kubernetes/KubernetesObjectRefresh";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW OFTEN THE AGENT SAYS IT SENDS AN OBJECT THAT DID NOT CHANGE (#12488).
 *
 * A watched kind's records say how often its unchanged objects come (the
 * hourly resync), so their rows outlive the stale sweep between two
 * resyncs. What a record's value is read as, for which kinds, and the
 * attribute's name - the agent's contract (#12449).
 */

describe("getKubernetesObjectRefreshIntervalMinutes", () => {
  test("the attribute's name is the agent's contract", () => {
    expect(KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE).toBe(
      "oneuptime.k8s.object.refresh_interval",
    );
  });

  test("the compliance kinds and PersistentVolumes are the kinds that can be watched", () => {
    expect(Array.from(KUBERNETES_WATCHABLE_KINDS).sort()).toEqual([
      "ClusterRole",
      "ClusterRoleBinding",
      "NetworkPolicy",
      "PersistentVolume",
      "Role",
      "RoleBinding",
      "ServiceAccount",
    ]);
  });

  test.each([
    [3600, 60],
    ["3600", 60],
    [" 3600 ", 60],
    ["3600s", 60],
    ["60m", 60],
    ["1h", 60],
    ["1H", 60],
    ["1h30m", 90],
    ["1h0m30s", 61],
    ["90", 2],
    [59, 1],
    [61, 2],
  ])(
    "%p is read as %p minutes, a part of a minute as a whole one",
    (value: string | number, minutes: number) => {
      expect(
        getKubernetesObjectRefreshIntervalMinutes({ kind: "Role", value }),
      ).toBe(minutes);
    },
  );

  test("a value longer than a day is kept as a day", () => {
    expect(
      getKubernetesObjectRefreshIntervalMinutes({
        kind: "ClusterRole",
        value: "720h",
      }),
    ).toBe(KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES);
    expect(KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES).toBe(1440);
  });

  test.each([
    undefined,
    null,
    "",
    "   ",
    0,
    "0",
    "0s",
    -60,
    "-60",
    Number.NaN,
    Number.POSITIVE_INFINITY,
    "1.5h",
    "1d",
    "60 minutes",
    "m",
    "h1",
    "30m1h",
    true,
    { seconds: 3600 },
    ["3600"],
    `${"9".repeat(40)}s`,
  ])("%p says no interval: the default, every pull", (value: unknown) => {
    expect(
      getKubernetesObjectRefreshIntervalMinutes({ kind: "Role", value }),
    ).toBeNull();
  });

  test.each([
    "Pod",
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "ReplicaSet",
    "Job",
    "CronJob",
    "Namespace",
    "Node",
    "PersistentVolumeClaim",
    "HorizontalPodAutoscaler",
    "Service",
    "ClusterOperator",
  ])(
    "a %s keeps the five-minute pull whatever its record says: its verdicts are judged against when it was seen",
    (kind: string) => {
      expect(
        getKubernetesObjectRefreshIntervalMinutes({ kind, value: "1h" }),
      ).toBeNull();
    },
  );

  test("each watchable kind keeps what its record says", () => {
    for (const kind of KUBERNETES_WATCHABLE_KINDS) {
      expect(
        getKubernetesObjectRefreshIntervalMinutes({ kind, value: "1h" }),
      ).toBe(60);
    }
  });
});

describe("getKubernetesObjectRefreshIntervalAttribute", () => {
  const RESOURCE_KEY: string = `resource.${KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE}`;

  test("the record's own value", () => {
    expect(
      getKubernetesObjectRefreshIntervalAttribute({
        [KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE]: "1h",
        "k8s.resource.name": "roles",
      }),
    ).toBe("1h");
  });

  test("else its resource's, which ingest keeps under resource.", () => {
    expect(
      getKubernetesObjectRefreshIntervalAttribute({
        [RESOURCE_KEY]: 3600,
      }),
    ).toBe(3600);
    expect(
      getKubernetesObjectRefreshIntervalAttribute({
        [KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE]: "",
        [RESOURCE_KEY]: "1h",
      }),
    ).toBe("1h");
  });

  test("the record's own wins over its resource's", () => {
    expect(
      getKubernetesObjectRefreshIntervalAttribute({
        [KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE]: "30m",
        [RESOURCE_KEY]: "1h",
      }),
    ).toBe("30m");
  });

  test("neither: none", () => {
    expect(
      getKubernetesObjectRefreshIntervalAttribute({
        "k8s.resource.name": "roles",
      }),
    ).toBeUndefined();
  });
});

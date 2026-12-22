import {
  KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE,
  KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES,
  KUBERNETES_WATCHABLE_KINDS,
  getKubernetesObjectRefreshIntervalMinutes,
} from "../../../Types/Kubernetes/KubernetesObjectRefresh";
import { POLICY_KIND_BY_RESOURCE_TYPE } from "../../../Types/Kubernetes/KubernetesPolicyObjects";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import yaml from "js-yaml";
import path from "path";

/*
 * WHAT THE KUBERNETES AGENT WATCHES, AND WHAT ONEUPTIME KEEPS FOR IT (#12449).
 *
 * The kubernetes-agent chart watches the resource specs whose verdicts read
 * nothing of elapsed time, and pulls them again every
 * resourceSpecs.watchResyncInterval (an hour). Each record of those kinds
 * says that interval (oneuptime.k8s.object.refresh_interval), and OneUptime
 * keeps the row of such an object three intervals after it last came,
 * where any other row goes after three pulls (15 minutes).
 *
 * So the two must agree. A kind the chart watched and OneUptime kept no
 * interval for would lose its rows between two resyncs, 45 minutes of every
 * hour; a kind OneUptime expected to be watched and the chart pulled would
 * only be swept later. And OneUptime must read the interval the chart
 * writes. The chart's own render is held by its helm-unittest suite
 * (tests/watch-specs_test.yaml); this holds it to the server.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CHART_DIR: string = path.join(
  REPO_ROOT,
  "HelmChart",
  "Public",
  "kubernetes-agent",
);

// The resources kubernetes-agent.watchedSpecResources lists, in order.
function chartWatchedResources(): Array<string> {
  const helpers: string = fs.readFileSync(
    path.join(CHART_DIR, "templates", "_helpers.tpl"),
    "utf8",
  );
  const start: number = helpers.indexOf(
    '{{- define "kubernetes-agent.watchedSpecResources" -}}',
  );
  expect(start).toBeGreaterThan(-1);
  // The define ends where it prints the list.
  const end: number = helpers.indexOf("{{- $resources | toJson -}}", start);
  expect(end).toBeGreaterThan(start);
  const body: string = helpers.substring(start, end);

  const resources: Array<string> = [];
  for (const list of body.matchAll(/\blist((?: "[a-z]+")+)/g)) {
    for (const name of list[1]!.matchAll(/"([a-z]+)"/g)) {
      resources.push(name[1]!);
    }
  }
  return resources;
}

const KIND_BY_WATCHED_RESOURCE: Readonly<Record<string, string>> = {
  ...POLICY_KIND_BY_RESOURCE_TYPE,
  persistentvolumes: "PersistentVolume",
};

function chartDefaults(): { watch: unknown; watchResyncInterval: unknown } {
  const values: { resourceSpecs: Record<string, unknown> } = yaml.load(
    fs.readFileSync(path.join(CHART_DIR, "values.yaml"), "utf8"),
  ) as { resourceSpecs: Record<string, unknown> };
  return {
    watch: values.resourceSpecs["watch"],
    watchResyncInterval: values.resourceSpecs["watchResyncInterval"],
  };
}

describe("the kinds the kubernetes-agent chart watches", () => {
  test("are the kinds OneUptime keeps a refresh interval for, no more and no fewer", () => {
    const resources: Array<string> = chartWatchedResources();

    expect(resources.sort()).toEqual([
      "clusterrolebindings",
      "clusterroles",
      "networkpolicies",
      "persistentvolumes",
      "rolebindings",
      "roles",
      "serviceaccounts",
    ]);
    expect(
      resources
        .map((resource: string): string => {
          return KIND_BY_WATCHED_RESOURCE[resource]!;
        })
        .sort(),
    ).toEqual(Array.from(KUBERNETES_WATCHABLE_KINDS).sort());
  });

  test("are told by the attribute OneUptime reads", () => {
    const helpers: string = fs.readFileSync(
      path.join(CHART_DIR, "templates", "configmap-deployment.yaml"),
      "utf8",
    );

    expect(helpers).toContain(
      `set(attributes["${KUBERNETES_OBJECT_REFRESH_INTERVAL_ATTRIBUTE}"], `,
    );
  });

  test("are watched by default, and OneUptime reads the default resync interval as an hour for every one of them", () => {
    const defaults: { watch: unknown; watchResyncInterval: unknown } =
      chartDefaults();

    expect(defaults.watch).toBe(true);
    expect(defaults.watchResyncInterval).toBe("1h");
    for (const kind of KUBERNETES_WATCHABLE_KINDS) {
      expect(
        getKubernetesObjectRefreshIntervalMinutes({
          kind,
          value: defaults.watchResyncInterval,
        }),
      ).toBe(60);
    }
  });

  test("take no resync interval longer than the longest refresh interval OneUptime keeps", () => {
    const helpers: string = fs.readFileSync(
      path.join(CHART_DIR, "templates", "_helpers.tpl"),
      "utf8",
    );
    const start: number = helpers.indexOf(
      '{{- define "kubernetes-agent.watchResyncInterval" -}}',
    );
    expect(start).toBeGreaterThan(-1);
    const maxSeconds: RegExpMatchArray | null = helpers
      .substring(start)
      .match(/\{\{- \$maxSeconds := (\d+) -\}\}/);

    expect(Number(maxSeconds?.[1])).toBe(
      KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES * 60,
    );
  });

  test.each([
    ["90m", 90],
    ["1h30m", 90],
    ["3600s", 60],
    ["2h", 120],
    ["24h", KUBERNETES_OBJECT_REFRESH_INTERVAL_MAX_MINUTES],
  ])(
    "a resync interval the chart accepts, %s, is read by OneUptime as %i minutes",
    (value: string, minutes: number) => {
      expect(
        getKubernetesObjectRefreshIntervalMinutes({ kind: "Role", value }),
      ).toBe(minutes);
    },
  );
});

"use strict";

/**
 * `scale: auto` under helm template, and in a template that asks too early
 * (#12916).
 *
 * `scale: auto` has the chart choose small or medium from the cluster's
 * nodes, once, and keep the choice in the ConfigMap <release>-scale-auto
 * (templates/_scale.tpl). helm template (Argo CD) cannot see the nodes, so
 * there auto runs small: the render is small's, but for the scale as set the
 * app is told (#12915), and the ConfigMap keeps no choice, so the first helm
 * upgrade that sees the nodes chooses.
 * tests/scale-auto_test.yaml holds the choice itself, against a stand-in
 * cluster.
 *
 * Templates ask which profile runs with a context that holds the values
 * alone, which cannot look the choice up: templates/scale/auto/configmap.yaml,
 * the deepest of the chart's templates, which Helm renders first, settles it
 * before any of them asks. A template deeper still that asked first would
 * get no answer, so the chart refuses to render, saying why, rather than run
 * one profile in some templates and another in the rest.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { REPO_ROOT } = require("./Utils/ComposePorts");

const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "scale: auto renders skipped: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

const helmTemplate = (chart, scale) => {
  return spawnSync(
    "helm",
    [
      "template",
      "ou",
      chart,
      "--namespace",
      "oneuptime",
      "--set",
      `scale=${scale}`,
    ],
    { encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
  );
};

/*
 * A render's objects by kind and name, without what each render generates at
 * random: the data of the Secrets the chart makes.
 */
const objectsOf = (scale) => {
  const result = helmTemplate(CHART, scale);

  if (result.status !== 0) {
    throw new Error(`helm template failed: ${result.stderr}`);
  }

  const objects = {};

  for (const object of yaml.loadAll(result.stdout).filter(Boolean)) {
    if (object.kind === "Secret") {
      delete object.data;
      delete object.stringData;
    }

    objects[`${object.kind}/${object.metadata.name}`] = object;
  }

  return objects;
};

/*
 * The values of a render's ONEUPTIME_SCALE variables: the scale as set,
 * which the app reads for OneUptime Health > Capacity > Plan beside the
 * profile that runs (templates/_capacity-plan.tpl, #12915). Each is set to
 * `to` when one is given.
 */
const scaleAsSet = (node, to) => {
  if (Array.isArray(node)) {
    return node.flatMap((item) => {
      return scaleAsSet(item, to);
    });
  }

  if (!node || typeof node !== "object") {
    return [];
  }

  if (node.name === "ONEUPTIME_SCALE" && "value" in node) {
    const value = node.value;

    if (to !== undefined) {
      node.value = to;
    }

    return [value];
  }

  return Object.values(node).flatMap((child) => {
    return scaleAsSet(child, to);
  });
};

describeWithHelm("scale: auto", () => {
  test("renders under helm template as scale: small, with a ConfigMap that keeps no choice", () => {
    const auto = objectsOf("auto");
    const small = objectsOf("small");
    const configMap = auto["ConfigMap/ou-scale-auto"];

    expect(configMap && configMap.data).toEqual({
      profile: "small",
      chosenFrom: "",
    });

    delete auto["ConfigMap/ou-scale-auto"];

    // The app is told the scale as set: auto here, where small's says small.
    const told = scaleAsSet(auto, "small");

    expect(told.length).toBeGreaterThan(0);
    expect([...new Set(told)]).toEqual(["auto"]);
    expect([...new Set(scaleAsSet(small))]).toEqual(["small"]);

    expect(Object.keys(auto).sort()).toEqual(Object.keys(small).sort());

    for (const key of Object.keys(small)) {
      expect({ key: key, object: auto[key] }).toEqual({
        key: key,
        object: small[key],
      });
    }
  });

  test("refuses, saying why, a template that asks which profile it runs before it is settled", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "scale-auto-chart-"));
    const chart = path.join(dir, "oneuptime");

    try {
      fs.cpSync(CHART, chart, {
        recursive: true,
        filter: (source) => {
          return !source.startsWith(path.join(CHART, "tests"));
        },
      });
      fs.mkdirSync(path.join(chart, "templates", "a", "b", "c"), {
        recursive: true,
      });
      fs.writeFileSync(
        path.join(chart, "templates", "a", "b", "c", "asks-first.yaml"),
        '{{- $_ := include "oneuptime.scale" (dict "Values" .Values) -}}\n',
      );

      expect(helmTemplate(chart, "medium").status).toBe(0);

      const result = helmTemplate(chart, "auto");

      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain(
        "scale is auto, and a template asked which profile that is before templates/scale/auto/configmap.yaml settled it: that template has to stay the deepest of the chart's, which Helm renders first.",
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

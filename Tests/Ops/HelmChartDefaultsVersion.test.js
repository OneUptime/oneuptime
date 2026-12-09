"use strict";

/**
 * chartDefaultsVersion: the version of the oneuptime chart a values.yaml
 * comes with (#12863).
 *
 * The published chart pins image.tag to its own version. `helm upgrade
 * --reuse-values` renders the new chart with the previous release's values,
 * the old chart's values.yaml included, so the release kept the previous
 * chart's image.tag: the operator "upgraded", kept running the old OneUptime
 * under the new chart's templates, and nothing said so. The chart's NOTES.txt
 * now warns when the values it renders with come from another chart
 * (templates/_stale-defaults.tpl, as the kubernetes-agent chart does): it
 * compares chartDefaultsVersion with .Chart.Version, and names the image.tag
 * left behind. That only works when the published chart's values.yaml
 * carries the version it is published as: release.yml packages the chart
 * with `helm package --version <release>`, which leaves values.yaml alone, so
 * it stamps values.yaml itself first, beside image.tag, and fails when the
 * stamp does not land. A stamp that is not the chart's version would warn
 * every install; one that never changes would warn nobody.
 *
 * In the repository the stamp equals Chart.yaml's version, so a chart
 * rendered from a checkout never warns; tests/stale-defaults_test.yaml holds
 * the template side, and KubernetesAgentChartDefaultsVersion.test.js the
 * kubernetes-agent chart's.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART_DIR = "HelmChart/Public/oneuptime";
const RELEASE_WORKFLOW = ".github/workflows/release.yml";
const DEPLOY_JOB = "helm-chart-deploy";
const RELEASE_VERSION = "${{needs.read-version.outputs.major_minor}}";
const STAMP_LINE = /^chartDefaultsVersion: .*$/gm;
const VALUES_FILE = "oneuptime/values.yaml";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

// The shell of the step that packages the oneuptime chart, line by line.
function packageStepLines() {
  const workflow = yaml.load(read(RELEASE_WORKFLOW));
  const steps = (workflow.jobs[DEPLOY_JOB] || {}).steps || [];
  const packaging = steps.filter((step) => {
    return (
      typeof step.run === "string" &&
      /helm package\b[^\n]* oneuptime --version /.test(step.run)
    );
  });
  expect(packaging).toHaveLength(1);
  return packaging[0].run.split("\n").map((line) => {
    return line.trim();
  });
}

/**
 * The stamp release.yml runs, as `sed -i 's/<pattern>/<replacement>/'
 * oneuptime/values.yaml`, read so it can be applied here the way GNU sed
 * applies it.
 */
function stampCommand() {
  const lines = packageStepLines().filter((line) => {
    return (
      line.startsWith("sed ") &&
      line.includes("chartDefaultsVersion") &&
      line.endsWith(` ${VALUES_FILE}`)
    );
  });
  expect(lines).toHaveLength(1);
  const match = lines[0].match(/^sed -i 's\/(.+?)\/(.+?)\/' (\S+)$/);
  expect(match).not.toBeNull();
  return { line: lines[0], pattern: match[1], replacement: match[2] };
}

function applyStamp(valuesText, version) {
  const { pattern, replacement } = stampCommand();
  // A sed basic regular expression here: ^, literal text and `.*`.
  expect(pattern).toMatch(/^\^[\w: ]+\.\*$/);
  const regex = new RegExp(pattern, "gm");
  return valuesText.replace(
    regex,
    replacement.split(RELEASE_VERSION).join(version),
  );
}

describe("the oneuptime chart carries its own version in values.yaml", () => {
  test("values.yaml's chartDefaultsVersion is Chart.yaml's version, on one top-level line", () => {
    const valuesText = read(`${CHART_DIR}/values.yaml`);
    const chart = yaml.load(read(`${CHART_DIR}/Chart.yaml`));
    const values = yaml.load(valuesText);

    expect(valuesText.match(STAMP_LINE)).toEqual([
      `chartDefaultsVersion: "${chart.version}"`,
    ]);
    expect(values.chartDefaultsVersion).toBe(String(chart.version));
  });

  test("the values schema accepts it as a string, and does not require it", () => {
    const schema = JSON.parse(read(`${CHART_DIR}/values.schema.json`));
    expect(schema.properties.chartDefaultsVersion.type).toBe("string");
    expect(schema.required || []).not.toContain("chartDefaultsVersion");
  });

  test("release.yml stamps it beside image.tag, with the version it packages the chart as, and fails when the stamp does not land", () => {
    const lines = packageStepLines();
    const { line } = stampCommand();
    const at = (wanted) => {
      return lines.findIndex((candidate) => {
        return typeof wanted === "string"
          ? candidate === wanted
          : wanted.test(candidate);
      });
    };

    const publishes = at("if publishes oneuptime; then");
    const imageTagCheck = at(/^grep -qx "  tag: \\"\$\{IMAGE_TAG\}\\"" /);
    const stamp = at(line);
    const check = at(
      `grep -qx 'chartDefaultsVersion: "${RELEASE_VERSION}"' ${VALUES_FILE}`,
    );
    const packageLine = at(/^helm package\b.* oneuptime --version /);
    const restore = at(`git checkout -- ${VALUES_FILE}`);
    // The lint that runs on the stamped chart, before it is packaged.
    const lint = lines.findIndex((candidate, index) => {
      return index > check && candidate === "helm lint oneuptime";
    });

    expect(publishes).toBeGreaterThan(-1);
    expect(imageTagCheck).toBeGreaterThan(publishes);
    expect(stamp).toBeGreaterThan(publishes);
    expect(check).toBeGreaterThan(stamp);
    expect(lint).toBeGreaterThan(check);
    expect(packageLine).toBeGreaterThan(lint);
    expect(restore).toBeGreaterThan(packageLine);
    // The same version the package gets.
    expect(lines[packageLine]).toContain(`--version ${RELEASE_VERSION}`);
    expect(stampCommand().replacement).toBe(
      `chartDefaultsVersion: "${RELEASE_VERSION}"`,
    );
  });

  test("the stamp sets exactly that one value, and the grep after it accepts the result", () => {
    const valuesText = read(`${CHART_DIR}/values.yaml`);
    const stamped = applyStamp(valuesText, "18.1.0");

    expect(stamped.match(STAMP_LINE)).toEqual([
      'chartDefaultsVersion: "18.1.0"',
    ]);
    // `grep -qx` matches a whole line.
    expect(stamped.split("\n")).toContain('chartDefaultsVersion: "18.1.0"');

    const before = yaml.load(valuesText);
    const after = yaml.load(stamped);
    expect(after.chartDefaultsVersion).toBe("18.1.0");
    delete before.chartDefaultsVersion;
    delete after.chartDefaultsVersion;
    expect(after).toEqual(before);
    // Nothing else changed, comments included.
    expect(stamped.split("\n").length).toBe(valuesText.split("\n").length);
  });

  test("the chart's notes compare it with the chart's version", () => {
    const helper = read(
      `${CHART_DIR}/charts/oneuptime-partials/templates/_stale-defaults.tpl`,
    );
    expect(helper).toContain(
      '{{- $from := toString (.Values.chartDefaultsVersion | default "") -}}',
    );
    expect(helper).toContain(
      "{{- $stale := ne $from (toString .Chart.Version) -}}",
    );
    expect(read(`${CHART_DIR}/templates/NOTES.txt`)).toContain(
      'include "oneuptime.staleDefaults" . | fromJson',
    );
  });

  test("the marketplace editions stamp it with the version they package the chart as", () => {
    const build = read("HelmChart/Marketplace/build.py");
    const commonValues = build.slice(
      build.indexOf("def common_values("),
      build.indexOf("\ndef ", build.indexOf("def common_values(") + 1),
    );
    expect(commonValues).toContain(
      'editor.set(["chartDefaultsVersion"], version)',
    );
  });
});

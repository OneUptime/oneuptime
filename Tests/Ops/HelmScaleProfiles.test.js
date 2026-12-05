"use strict";

/**
 * The chart's scale profiles are defined in one place a script can read.
 *
 * `scale: small`, `medium`, `large` and `petabyte` size a Helm install. The
 * chart defines each in HelmChart/Public/oneuptime/templates/
 * _scale-profiles.tpl, a define of YAML and nothing else, and
 * Scripts/Install/HelmScaleProfiles.js reads that file for scripts that size
 * an install (#12870). Two overlays, profiles/small.yaml and
 * profiles/production.yaml, sized the chart another way, with numbers of
 * their own that drifted from the profiles'.
 *
 * This holds each define to YAML a script reads without the chart: no
 * template action, and what the script reads of it is what js-yaml reads.
 * It then renders the chart with each profile, and holds what the templates
 * are given (oneuptime.scale.config) to what the script reads.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { REPO_ROOT } = require("./Utils/ComposePorts");
const {
  CHART_DIR,
  PROFILES_FILE,
  PROFILE_NAMES,
  profileDefine,
  readDefines,
  readYaml,
  readScaleProfiles,
} = require("../../Scripts/Install/HelmScaleProfiles");

const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const PROFILE_CONFIGMAP = "scale-profiles-test-config";

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The chart's scale profiles were not rendered: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

describe("Scripts/Install/HelmScaleProfiles.js", () => {
  test("reads the chart in this repository", () => {
    expect(CHART_DIR).toBe(CHART);
    expect(PROFILES_FILE).toBe(
      path.join(CHART, "templates", "_scale-profiles.tpl"),
    );
  });

  test("reads YAML as js-yaml does, for the kinds the profiles hold", () => {
    const text = [
      "# a comment",
      "enabled: true",
      "off: false",
      "count: 25",
      "ratio: 0.5",
      'cpu: "2"',
      "memory: 512Mi",
      "empty:",
      "nested:",
      "  # a comment inside",
      "  requests:",
      "    cpu: 500m",
      "    memory: 1Gi",
      "  limits:",
      "    memory: 2Gi",
      "after: null",
      "",
    ].join("\n");

    expect(readYaml(text)).toEqual(yaml.load(text));
  });

  test.each([
    ["a list", "hosts:\n  - a\n  - b\n"],
    ["a flow mapping", "resources: {cpu: 1}\n"],
    ["a comment after a value", "replicas: 2 # two\n"],
    ["a value on several lines", "text: >\n  one\n  two\n"],
    ["a key twice", "a: 1\na: 2\n"],
    ["keys indented unlike each other", "a:\n    b: 1\n  c: 2\n"],
  ])("refuses %s rather than read it wrong", (_kind, text) => {
    expect(() => {
      return readYaml(text, "test");
    }).toThrow(/^test, line \d+: /);
  });

  test("names the profile a file does not define", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "scale-profiles-"));
    const file = path.join(dir, "_scale-profiles.tpl");

    try {
      fs.writeFileSync(
        file,
        '{{- define "oneuptime.scale.profile.small" -}}\nworkerEnabled: true\n{{- end -}}\n',
      );

      expect(() => {
        return readScaleProfiles(file);
      }).toThrow("does not define oneuptime.scale.profile.medium");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("templates/_scale-profiles.tpl", () => {
  const text = fs.readFileSync(PROFILES_FILE, "utf8");
  const defines = readDefines(text);

  test("defines each profile the chart takes, and nothing else", () => {
    expect(Object.keys(defines).sort()).toEqual(
      PROFILE_NAMES.map(profileDefine).sort(),
    );
  });

  test.each(Object.keys(defines))(
    "%s holds YAML and nothing else, which the script reads as js-yaml does",
    (name) => {
      expect(defines[name]).not.toMatch(/\{\{|\}\}/);
      expect(readYaml(defines[name], name)).toEqual(yaml.load(defines[name]));
    },
  );

  test("each profile sizes the same things", () => {
    const { profiles } = readScaleProfiles();
    const keys = (profile) => {
      return {
        top: Object.keys(profile).sort(),
        replicas: Object.keys(profile.replicas).sort(),
        resources: Object.keys(profile.resources).sort(),
        persistence: Object.keys(profile.persistence).sort(),
      };
    };

    for (const name of PROFILE_NAMES) {
      expect({ name: name, keys: keys(profiles[name]) }).toEqual({
        name: name,
        keys: keys(profiles.small),
      });
    }
  });
});

let chartCopy = null;

/*
 * A copy of the chart that also renders what oneuptime.scale.config gives
 * the templates into a ConfigMap, as JSON.
 */
const chartWithProfileConfig = () => {
  if (chartCopy) {
    return chartCopy;
  }

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "scale-profiles-chart-"));
  const chart = path.join(dir, "oneuptime");

  fs.cpSync(CHART, chart, {
    recursive: true,
    filter: (source) => {
      return !source.startsWith(path.join(CHART, "tests"));
    },
  });
  fs.writeFileSync(
    path.join(chart, "templates", "scale-profiles-test-config.yaml"),
    [
      "apiVersion: v1",
      "kind: ConfigMap",
      "metadata:",
      `  name: ${PROFILE_CONFIGMAP}`,
      "data:",
      '  config: {{ include "oneuptime.scale.config" . | fromYaml | toJson | quote }}',
      "",
    ].join("\n"),
  );

  chartCopy = { dir: dir, chart: chart };

  return chartCopy;
};

afterAll(() => {
  if (chartCopy) {
    fs.rmSync(chartCopy.dir, { recursive: true, force: true });
  }
});

// What oneuptime.scale.config gives the templates with this scale value.
const renderedConfig = (scale) => {
  const { chart } = chartWithProfileConfig();
  const result = spawnSync(
    "helm",
    [
      "template",
      "ou",
      chart,
      "--namespace",
      "oneuptime",
      "--set",
      `scale=${scale}`,
      "--show-only",
      "templates/scale-profiles-test-config.yaml",
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );

  if (result.status !== 0) {
    throw new Error(`helm template failed: ${result.stderr}`);
  }

  return JSON.parse(yaml.load(result.stdout).data.config);
};

describeWithHelm("the chart's render", () => {
  test.each(PROFILE_NAMES)(
    "gives the templates, under scale: %s, the profile the script reads",
    (name) => {
      expect(renderedConfig(name)).toEqual(readScaleProfiles().profiles[name]);
    },
  );

  test("gives the templates no profile when scale is empty", () => {
    expect(renderedConfig("")).toEqual({});
  });
});

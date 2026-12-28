"use strict";

/**
 * The chart's scale profiles are defined in one place a script can read.
 *
 * `scale: small`, `medium`, `large` and `petabyte` size a Helm install. The
 * chart defines each in HelmChart/Public/oneuptime/charts/oneuptime-partials/
 * templates/_scale-profiles.tpl (its partials, a library subchart, #13471),
 * a define of YAML and nothing else, and
 * Scripts/Install/HelmScaleProfiles.js reads that file for scripts that size
 * an install (#12870). Two overlays, profiles/small.yaml and
 * profiles/production.yaml, sized the chart another way, with numbers of
 * their own that drifted from the profiles'.
 *
 * Beside the profiles, the file defines what `scale: auto` needs of a
 * cluster to choose one, and the numbers the install notes and the sizing
 * pages turn a day of telemetry into ClickHouse disk with (#12916).
 *
 * This holds each define to YAML a script reads without the chart: no
 * template action, and what the script reads of it is what js-yaml reads.
 * It then renders the chart with each profile, and holds what the templates
 * are given (oneuptime.scale.config, and the defines beside it) to what the
 * script reads.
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
  AUTO_THRESHOLDS_DEFINE,
  TELEMETRY_STORAGE_DEFINE,
  profileDefine,
  readDefines,
  readYaml,
  readScaleProfiles,
  quantityBytes,
  quantityMillicores,
  clickhouseBytesFor,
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
      path.join(
        CHART,
        "charts",
        "oneuptime-partials",
        "templates",
        "_scale-profiles.tpl",
      ),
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

  test("reads the quantities Kubernetes writes", () => {
    expect(quantityBytes("512Mi")).toBe(512 * 1024 * 1024);
    expect(quantityBytes("1Ti")).toBe(Math.pow(1024, 4));
    expect(quantityBytes("30350324Ki")).toBe(30350324 * 1024);
    expect(quantityBytes("2G")).toBe(2e9);
    expect(quantityBytes("1000")).toBe(1000);
    expect(quantityMillicores("250m")).toBe(250);
    expect(quantityMillicores("2")).toBe(2000);
    expect(quantityMillicores("0.5")).toBe(500);
    expect(() => {
      return quantityBytes("12 Gi");
    }).toThrow('"12 Gi" is not a quantity of bytes.');
    expect(() => {
      return quantityMillicores("1.5m");
    }).toThrow('"1.5m" is not a quantity of CPU.');
  });

  test("works ClickHouse's disk out as the sizing pages do: GB a day / compression x (days kept + 1) x headroom", () => {
    expect(
      clickhouseBytesFor(6, 15, {
        compression: 3,
        retentionDays: 15,
        headroom: 1.5,
      }),
    ).toBe(2e9 * 16 * 1.5);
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

describe("charts/oneuptime-partials/templates/_scale-profiles.tpl", () => {
  const text = fs.readFileSync(PROFILES_FILE, "utf8");
  const defines = readDefines(text);

  test("defines each profile the chart takes, what scale: auto needs to choose one, and the numbers telemetry is sized with, and nothing else", () => {
    expect(Object.keys(defines).sort()).toEqual(
      [
        ...PROFILE_NAMES.map(profileDefine),
        AUTO_THRESHOLDS_DEFINE,
        TELEMETRY_STORAGE_DEFINE,
      ].sort(),
    );
  });

  test("scale: auto chooses only profiles there are, each from CPU and memory", () => {
    const { autoThresholds } = readScaleProfiles();

    for (const [name, threshold] of Object.entries(autoThresholds)) {
      expect({
        name: name,
        known: PROFILE_NAMES.slice(1).includes(name),
      }).toEqual({ name: name, known: true });
      expect(Object.keys(threshold).sort()).toEqual(["cpu", "memory"]);
      expect(quantityMillicores(threshold.cpu)).toBeGreaterThan(0);
      expect(quantityBytes(threshold.memory)).toBeGreaterThan(0);
    }
  });

  test("the telemetry numbers keep it for as long as a project does unless told otherwise", () => {
    const { telemetryStorage } = readScaleProfiles();
    const retention =
      /export const HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS: number = (\d+);/.exec(
        fs.readFileSync(
          path.join(
            REPO_ROOT,
            "packages",
            "Common",
            "Types",
            "Telemetry",
            "TelemetryRetentionConfig.ts",
          ),
          "utf8",
        ),
      );

    expect(retention).not.toBeNull();
    expect(telemetryStorage.retentionDays).toBe(Number(retention[1]));
    expect(telemetryStorage.compression).toBeGreaterThan(1);
    expect(telemetryStorage.headroom).toBeGreaterThanOrEqual(1);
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
      `  autoThresholds: {{ include "${AUTO_THRESHOLDS_DEFINE}" . | fromYaml | toJson | quote }}`,
      `  telemetryStorage: {{ include "${TELEMETRY_STORAGE_DEFINE}" . | fromYaml | toJson | quote }}`,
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

// What the profiles' file gives the templates with this scale value.
const renderedData = (scale) => {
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

  const data = yaml.load(result.stdout).data;

  return {
    config: JSON.parse(data.config),
    autoThresholds: JSON.parse(data.autoThresholds),
    telemetryStorage: JSON.parse(data.telemetryStorage),
  };
};

// What oneuptime.scale.config gives the templates with this scale value.
const renderedConfig = (scale) => {
  return renderedData(scale).config;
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

  test("gives the templates small under scale: auto with no cluster to look at, as helm template renders it", () => {
    expect(renderedConfig("auto")).toEqual(readScaleProfiles().profiles.small);
  });

  test("gives the templates the thresholds and the telemetry numbers the script reads", () => {
    const { autoThresholds, telemetryStorage } = readScaleProfiles();

    expect(renderedData("medium")).toMatchObject({
      autoThresholds: autoThresholds,
      telemetryStorage: telemetryStorage,
    });
  });
});

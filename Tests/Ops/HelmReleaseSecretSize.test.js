"use strict";

/**
 * Every release of the oneuptime chart fits the Secret Helm keeps it in.
 *
 * helm install and helm upgrade keep each release in a Secret of its
 * namespace, sh.helm.release.v1.<release>.v<revision>: base64 of the gzip of
 * the release's JSON (Helm's storage driver, encodeRelease). The release holds
 * the chart - its metadata, its templates, its values, its schema and every
 * other file of it, each file's bytes in base64 - but not its subcharts, and
 * with it the values the install set, the manifest and hooks it rendered, and
 * its notes. Kubernetes refuses a Secret whose data is over 1 MiB, and the
 * install or upgrade then fails before anything is applied:
 *
 *   Error: INSTALLATION FAILED: create: failed to create: Secret
 *   "sh.helm.release.v1.ou.v1" is invalid: data: Too long: may not be more
 *   than 1048576 bytes
 *
 * 18.5.0's chart took twice what 18.4.0's did. Its stock release came to 93%
 * of the limit, and the installs that bring KEDA or the Altinity ClickHouse
 * operator went past it, as those charts render their CRDs into the release
 * (KEDA's as templates, Altinity's into its CRD hook's ConfigMap):
 * helm-test's keda-bootstrap and secrets-lifecycle suites failed so. Its
 * docs/, 380 kB that no template reads, was in every release, and 231 kB of
 * each release's Secret; .helmignore leaves it out now.
 *
 * Its partials (the _*.tpl every other template includes) were another
 * 277 kB of each release's Secret, and a new install with highAvailability:
 * true, on both database operators, came to 99.9% of the limit, and with
 * KEDA to 112%: it failed (#13471). They are a library subchart of their own
 * now, charts/oneuptime-partials, which no release holds, and those installs
 * come to 74% and 86% of the limit.
 *
 * This packages the chart as the release workflow does (helm package, which
 * reads .helmignore), renders it as helm install does (helm template, and
 * NOTES.txt), and encodes the release as Helm does, with zlib's gzip in place
 * of Go's, which writes within a percent of it. The chart's values in the
 * release are not its values.yaml alone: helm install merges into them the
 * values of each subchart the install installs, and keeps in the chart's
 * metadata only those subcharts (chartutil.ProcessDependencies). Measured so,
 * the release of the install secrets-lifecycle's case 7 makes came to
 * 1,050,180 bytes, which Kubernetes refused, and the stock one to 976,268,
 * which it took; and each install below comes within 1% of the release Helm
 * 3.22 itself builds (helm install --dry-run=client --output json). Each
 * install the chart's suites make must stay within BUDGET_BYTES. And the
 * package may hold, besides its templates and subcharts, only what Helm or a
 * template reads.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { entriesOfTarGz } = require("./Utils/TarArchive");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
// The chart's partials, a library subchart of their own (#13471).
const PARTIALS = path.join(CHART, "charts", "oneuptime-partials");
const RELEASE = "oneuptime";
const NAMESPACE = "oneuptime";

// The most a Secret's data may hold: Kubernetes' MaxSecretSize.
const SECRET_LIMIT_BYTES = 1024 * 1024;
/*
 * What one release of the chart may take of it. The tenth left is for what
 * an install adds to its release, the values it sets (a CA bundle, a long
 * extraEnv) and the notes they bring, and for the estimate's own error.
 */
const BUDGET_BYTES = Math.floor(SECRET_LIMIT_BYTES * 0.9);

// The files of a chart Helm reads by their names, besides templates/ and charts/.
const HELM_FILES = [
  ".helmignore",
  "Chart.lock",
  "Chart.yaml",
  "README.md",
  "values.schema.json",
  "values.yaml",
];

/*
 * What highAvailability: true runs on a new install: both database
 * operators, and its databases on them. helm template cannot look at the
 * cluster to tell a new install, so it is told.
 */
const HIGH_AVAILABILITY = {
  highAvailability: true,
  postgresOperator: { cnpg: { enabled: true } },
  clickhouseOperator: { altinity: { enabled: true } },
};

/*
 * The installs helm-test's suites make, which a real cluster refuses when
 * too big, and the highly available ones that went over the limit (#13471).
 */
const INSTALLS = [
  { name: "a stock install", values: {} },
  {
    name: "an install that brings KEDA in one pass (keda-bootstrap, case 1)",
    values: {
      worker: { enabled: true, keda: { enabled: true } },
      keda: { enabled: true },
    },
  },
  {
    name: "KEDA's bootstrap pass (keda-bootstrap, case 2)",
    values: {
      worker: { enabled: true, keda: { enabled: true } },
      keda: { install: true, enabled: false },
    },
  },
  {
    name: "an install with the Altinity ClickHouse operator (secrets-lifecycle, case 7)",
    values: {
      keda: { enabled: false },
      clickhouseOperator: { altinity: { enabled: true } },
      "altinity-clickhouse-operator": {
        secret: { create: true, password: "clickhouse_operator_password" },
      },
    },
  },
  {
    name: "a new install with highAvailability: true (#13471)",
    values: HIGH_AVAILABILITY,
  },
  {
    name: "a new install with highAvailability: true and KEDA, in one pass (#13471)",
    values: {
      ...HIGH_AVAILABILITY,
      worker: { enabled: true, keda: { enabled: true } },
      keda: { enabled: true },
    },
  },
];

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The size of the chart's release is not checked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

// helm, which must succeed; its stdout.
function helm(args) {
  const result = spawnSync("helm", args, {
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });

  // Helm's stderr only on a failure: it also warns there, of a kubeconfig's mode.
  expect({
    helm: args.slice(0, 2).join(" "),
    status: result.status,
    error: result.status === 0 ? "" : result.stderr || String(result.error),
  }).toEqual({ helm: args.slice(0, 2).join(" "), status: 0, error: "" });

  return result.stdout;
}

// Go's encoding/json escapes these in every string it writes, and JSON.stringify does not.
function goEscapeHtml(json) {
  return json
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e")
    .replace(/&/g, "\\u0026")
    .split(String.fromCharCode(0x2028))
    .join("\\u2028")
    .split(String.fromCharCode(0x2029))
    .join("\\u2029");
}

// A value as encoding/json writes it: a map's keys sorted, as Go sorts them.
function goJson(value) {
  if (Array.isArray(value)) {
    return `[${value.map(goJson).join(",")}]`;
  }
  if (value instanceof Date) {
    return JSON.stringify(value);
  }
  if (value && typeof value === "object") {
    return `{${Object.keys(value)
      .sort()
      .map((key) => {
        return `${goEscapeHtml(JSON.stringify(key))}:${goJson(value[key])}`;
      })
      .join(",")}}`;
  }
  if (value === undefined) {
    return "null";
  }
  return goEscapeHtml(JSON.stringify(value));
}

// The bytes of the Secret's data that holds a release, as Helm encodes it.
function storedBytes(release) {
  const gzipped = zlib.gzipSync(Buffer.from(goJson(release), "utf8"), {
    level: 9,
  });
  return Buffer.byteLength(gzipped.toString("base64"));
}

// A file of the chart as the release holds it: chart.File, its bytes in base64.
function chartFile(name, bytes) {
  return { name: name, data: bytes.toString("base64") };
}

function isMap(value) {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function copyOf(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

// The files of a chart archive, by their path in the chart.
function filesOfArchive(bytes) {
  return entriesOfTarGz(bytes)
    .filter((entry) => {
      return entry.type === "file";
    })
    .map((entry) => {
      return [entry.path.split("/").slice(1).join("/"), entry.bytes];
    });
}

/*
 * A chart of its files, for the values Helm keeps of it: its Chart.yaml, its
 * values.yaml, and each subchart in its charts/, an archive or unpacked.
 */
function chartOfFiles(files) {
  const read = (name) => {
    const file = files.find(([each]) => {
      return each === name;
    });
    return file ? yaml.load(file[1].toString("utf8")) : null;
  };
  const subcharts = new Map();

  for (const [name, bytes] of files) {
    const inCharts = /^charts\/([^/]+)(?:\/(.+))?$/.exec(name);
    if (inCharts && inCharts[2] !== undefined) {
      subcharts.set(inCharts[1], [
        ...(subcharts.get(inCharts[1]) || []),
        [inCharts[2], bytes],
      ]);
    } else if (inCharts && name.endsWith(".tgz")) {
      subcharts.set(inCharts[1], filesOfArchive(bytes));
    }
  }

  return {
    metadata: read("Chart.yaml") || {},
    values: read("values.yaml") || {},
    subcharts: [...subcharts.values()].map(chartOfFiles),
  };
}

// `values` with each key of `defaults` it lacks, all the way down; its own win.
function withDefaults(values, defaults) {
  for (const [key, value] of Object.entries(defaults || {})) {
    if (!(key in values)) {
      values[key] = copyOf(value);
    } else if (isMap(values[key]) && isMap(value)) {
      withDefaults(values[key], value);
    }
  }
  return values;
}

// The key of a subchart's values in its chart's: its alias, or its name.
function subchartsOf(chart) {
  return chart.subcharts.map((subchart) => {
    const dependency = (chart.metadata.dependencies || []).find((each) => {
      return each.name === subchart.metadata.name;
    }) || { name: subchart.metadata.name };
    return {
      key: dependency.alias || dependency.name,
      dependency: dependency,
      chart: subchart,
    };
  });
}

/*
 * The install's values over every chart's, where Helm reads the subcharts'
 * conditions (chartutil.processDependencyEnabled).
 */
function valuesWithEveryDefault(chart, values) {
  const all = withDefaults(copyOf(values), chart.values);
  for (const { key, chart: subchart } of subchartsOf(chart)) {
    all[key] = valuesWithEveryDefault(
      subchart,
      isMap(all[key]) ? all[key] : {},
    );
  }
  return all;
}

/*
 * The subcharts of a chart the install installs: the first path of a
 * dependency's condition that holds a bool decides, and with none, it is
 * installed.
 */
function installedSubcharts(chart, conditionValues, prefix) {
  return subchartsOf(chart).filter(({ dependency }) => {
    for (const condition of String(dependency.condition || "").split(",")) {
      const decided = `${prefix}${condition.trim()}`
        .split(".")
        .reduce((node, key) => {
          return isMap(node) ? node[key] : undefined;
        }, conditionValues);
      if (condition.trim() && typeof decided === "boolean") {
        return decided;
      }
    }
    return true;
  });
}

// A subchart's globals: its chart's, handed down over its own (coalesceGlobals).
function globalsOf(own, handedDown) {
  const globals = isMap(own) ? own : {};
  for (const [key, value] of Object.entries(
    isMap(handedDown) ? handedDown : {},
  )) {
    if (isMap(value)) {
      if (isMap(globals[key])) {
        globals[key] = withDefaults(copyOf(value), globals[key]);
      } else if (!(key in globals)) {
        globals[key] = copyOf(value);
      }
    } else if (!isMap(globals[key])) {
      globals[key] = value;
    }
  }
  return globals;
}

/*
 * A chart's values as the release keeps them (chartutil.MergeValues, with
 * none of the install's): its own, and under the key of each subchart the
 * install installs, that subchart's, the chart's own for it winning, with
 * the chart's globals handed down.
 */
function keptValues(chart, values, conditionValues, prefix) {
  withDefaults(values, chart.values);
  for (const { key, chart: subchart } of installedSubcharts(
    chart,
    conditionValues,
    prefix,
  )) {
    const own = isMap(values[key]) ? values[key] : {};
    own.global = globalsOf(own.global, values.global);
    values[key] = keptValues(
      subchart,
      own,
      conditionValues,
      `${prefix}${key}.`,
    );
  }
  return values;
}

/*
 * The chart as Helm's loader reads the package into the release: Chart.yaml,
 * Chart.lock, values.yaml and values.schema.json by name, templates/, and
 * every other file but the subcharts in charts/. Then as helm install keeps
 * it for an install of these values: its values merged with those of each
 * subchart the install installs, and in its metadata only those subcharts.
 */
function chartOf(files, values) {
  const chart = {
    metadata: null,
    lock: null,
    templates: [],
    values: {},
    schema: "",
    files: [],
  };

  for (const [name, bytes] of files) {
    if (name.startsWith("charts/") && !name.endsWith(".prov")) {
      continue;
    }
    if (name === "Chart.yaml") {
      chart.metadata = yaml.load(bytes.toString("utf8"));
    } else if (name === "Chart.lock") {
      chart.lock = yaml.load(bytes.toString("utf8"));
    } else if (name === "values.schema.json") {
      chart.schema = bytes.toString("base64");
    } else if (name.startsWith("templates/")) {
      chart.templates.push(chartFile(name, bytes));
    } else if (name !== "values.yaml") {
      chart.files.push(chartFile(name, bytes));
    }
  }

  const loaded = chartOfFiles(files);
  const conditionValues = valuesWithEveryDefault(loaded, values);
  const installed = installedSubcharts(loaded, conditionValues, "").map(
    ({ key }) => {
      return key;
    },
  );

  chart.values = keptValues(loaded, {}, conditionValues, "");
  chart.metadata.dependencies = (chart.metadata.dependencies || [])
    .filter((dependency) => {
      return installed.includes(dependency.alias || dependency.name);
    })
    .map((dependency) => {
      return { ...dependency, enabled: true };
    });

  return chart;
}

/*
 * What the chart's templates and partials read with .Files, by path: a
 * partial reads the chart's files, as it is called with the chart's context.
 */
function filesTheTemplatesRead() {
  const read = new Set();
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const file = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(file);
        continue;
      }
      const text = fs.readFileSync(file, "utf8");
      for (const match of text.matchAll(
        /\.Files\.(?:Get|GetBytes|Lines)\s+"([^"]+)"/g,
      )) {
        read.add(match[1]);
      }
    }
  };

  walk(path.join(CHART, "templates"));
  walk(path.join(PARTIALS, "templates"));
  return read;
}

describeWithHelm(
  "the release of the oneuptime chart, as Helm stores it",
  () => {
    let work;
    let files;
    let packageDir;

    // Packaging the chart, then unpacking it for its notes, takes seconds.
    beforeAll(() => {
      work = fs.mkdtempSync(path.join(os.tmpdir(), "helm-release-size-"));

      helm(["package", CHART, "--destination", work]);
      const archive = fs.readdirSync(work).find((name) => {
        return name.endsWith(".tgz");
      });

      // Each file of the package, by its path in the chart.
      files = entriesOfTarGz(fs.readFileSync(path.join(work, archive)))
        .filter((entry) => {
          return entry.type === "file";
        })
        .map((entry) => {
          return [entry.path.split("/").slice(1).join("/"), entry.bytes];
        });

      /*
       * The package, unpacked, with a template that renders NOTES.txt as helm
       * install does, into a ConfigMap: helm template leaves the notes out.
       */
      packageDir = path.join(work, "chart");
      for (const [name, bytes] of files) {
        fs.mkdirSync(path.dirname(path.join(packageDir, name)), {
          recursive: true,
        });
        fs.writeFileSync(path.join(packageDir, name), bytes);
      }
      fs.copyFileSync(
        path.join(packageDir, "templates", "NOTES.txt"),
        path.join(packageDir, "release-notes.txt"),
      );
      fs.writeFileSync(
        path.join(packageDir, "templates", "zz-release-notes.yaml"),
        [
          "apiVersion: v1",
          "kind: ConfigMap",
          "metadata:",
          "  name: release-notes",
          "data:",
          '  notes: {{ tpl (.Files.Get "release-notes.txt") . | toJson }}',
          "",
        ].join("\n"),
      );
    }, 120000);

    afterAll(() => {
      if (work) {
        fs.rmSync(work, { recursive: true, force: true });
      }
    });

    // The release of an install with these values, as helm install keeps it.
    function releaseOf(values) {
      const valuesFile = path.join(work, "values.json");
      fs.writeFileSync(valuesFile, JSON.stringify(values));
      const args = ["--namespace", NAMESPACE, "--values", valuesFile];

      const rendered = helm(["template", RELEASE, packageDir, ...args]);
      const documents = rendered.split(/^---$/m);
      const notesSource = "# Source: oneuptime/templates/zz-release-notes.yaml";
      const notesDocument = documents.find((document) => {
        return document.includes(notesSource);
      });
      const manifest = documents
        .filter((document) => {
          return document !== notesDocument;
        })
        .join("---");

      return {
        name: RELEASE,
        info: {
          first_deployed: "2026-12-08T00:00:00Z",
          last_deployed: "2026-12-08T00:00:00Z",
          deleted: "",
          description: "Install complete",
          status: "deployed",
          notes: yaml.load(notesDocument).data.notes,
        },
        chart: chartOf(files, values),
        config: values,
        manifest: manifest,
        version: 1,
        namespace: NAMESPACE,
      };
    }

    test("the package holds, besides its templates and subcharts, only what Helm or a template reads", () => {
      const read = filesTheTemplatesRead();
      const names = files.map(([name]) => {
        return name;
      });

      // A file a template reads, left out of the package, renders as nothing.
      expect([...read].sort()).toEqual(
        [...read]
          .filter((name) => {
            return names.includes(name);
          })
          .sort(),
      );
      expect(read.size).toBeGreaterThan(0);

      /*
       * Anything else is in every release for nothing: docs/ and the unit
       * tests were. Leave it out in .helmignore, anchored to the chart's root.
       */
      expect(
        names.filter((name) => {
          return !(
            name.startsWith("templates/") ||
            name.startsWith("charts/") ||
            HELM_FILES.includes(name) ||
            read.has(name)
          );
        }),
      ).toEqual([]);
    });

    test("the release holds each file of the package but its subcharts, and what the install rendered", () => {
      const release = releaseOf({});
      const chart = release.chart;
      const outsideSubcharts = files.filter(([name]) => {
        return !name.startsWith("charts/");
      });

      expect(
        chart.templates.length +
          chart.files.length +
          ["Chart.yaml", "Chart.lock", "values.yaml", "values.schema.json"]
            .length,
      ).toBe(outsideSubcharts.length);
      expect(chart.templates.length).toBeGreaterThan(50);
      expect(release.manifest).toContain("kind: Deployment");
      expect(release.manifest).not.toContain("zz-release-notes");
      expect(release.info.notes).toContain(RELEASE);
    }, 120000);

    test("the chart's partials are in its library subchart, which the release leaves out (#13471)", () => {
      const partials = files.filter(([name]) => {
        return /^charts\/oneuptime-partials\/templates\/_[^/]+$/.test(name);
      });
      const chart = releaseOf({}).chart;

      expect(partials.length).toBeGreaterThan(20);
      expect(
        chart.templates
          .map((template) => {
            return template.name;
          })
          .filter((name) => {
            return path.posix.basename(name).startsWith("_");
          }),
      ).toEqual([]);
    }, 120000);

    test("the chart's values in the release are merged with those of each subchart the install installs, its own winning", () => {
      const stock = releaseOf(INSTALLS[0].values).chart;
      const withKeda = releaseOf(INSTALLS[1].values).chart;
      const names = (chart) => {
        return chart.metadata.dependencies.map((dependency) => {
          return dependency.name;
        });
      };

      // The library, which every install installs, takes the chart's globals.
      expect(stock.values["oneuptime-partials"]).toEqual({
        global: stock.values.global,
      });
      expect(names(stock)).toEqual(["oneuptime-partials"]);
      expect(stock.values.keda.operator).toBeUndefined();

      // KEDA's own values, under the chart's: keda.enabled stays the chart's.
      expect(names(withKeda)).toEqual(["keda", "oneuptime-partials"]);
      expect(withKeda.values.keda.operator.name).toBe("keda-operator");
      expect(withKeda.values.keda.enabled).toBe(false);
      expect(withKeda.values.keda.global).toEqual(
        expect.objectContaining(stock.values.global),
      );
    }, 120000);

    test.each(
      INSTALLS.map((install) => {
        return [install.name, install.values];
      }),
    )(
      "%s stays within the budget of its Secret",
      (name, values) => {
        const bytes = storedBytes(releaseOf(values));

        expect({
          install: name,
          bytes: bytes,
          withinBudget: bytes <= BUDGET_BYTES,
          budget: `${BUDGET_BYTES} bytes, 90% of the ${SECRET_LIMIT_BYTES} a Secret may hold`,
        }).toEqual({
          install: name,
          bytes: bytes,
          withinBudget: true,
          budget: `${BUDGET_BYTES} bytes, 90% of the ${SECRET_LIMIT_BYTES} a Secret may hold`,
        });
      },
      120000,
    );
  },
);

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
 * This packages the chart as the release workflow does (helm package, which
 * reads .helmignore), renders it as helm install does (helm template, and
 * NOTES.txt), and encodes the release as Helm does, with zlib's gzip in place
 * of Go's, which writes within a percent of it. Measured so, the release of
 * the install secrets-lifecycle's case 7 makes came to 1,050,180 bytes, which
 * Kubernetes refused, and the stock one to 976,268, which it took. Each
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

// The installs helm-test's suites make, which a real cluster refuses when too big.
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

/*
 * The chart as Helm's loader reads the package into the release: Chart.yaml,
 * Chart.lock, values.yaml and values.schema.json by name, templates/, and
 * every other file but the subcharts in charts/.
 */
function chartOf(files) {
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
    } else if (name === "values.yaml") {
      chart.values = yaml.load(bytes.toString("utf8")) || {};
    } else if (name === "values.schema.json") {
      chart.schema = bytes.toString("base64");
    } else if (name.startsWith("templates/")) {
      chart.templates.push(chartFile(name, bytes));
    } else {
      chart.files.push(chartFile(name, bytes));
    }
  }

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
        chart: chartOf(files),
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

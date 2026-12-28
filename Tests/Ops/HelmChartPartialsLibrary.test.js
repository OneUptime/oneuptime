"use strict";

/**
 * The oneuptime chart's partials are a library subchart of their own
 * (#13471).
 *
 * Helm keeps each release in a Secret of its namespace, and Kubernetes
 * refuses a Secret over 1 MiB. The release holds the chart, every template
 * and file of it, but none of its subcharts. The partials (the _*.tpl files,
 * the named templates every other template includes) were 277 kB of every
 * release's Secret, a quarter of what it may hold, and an install with
 * highAvailability: true and KEDA went over it
 * (Tests/Ops/HelmReleaseSecretSize.test.js). In charts/oneuptime-partials, a
 * library chart, they are in no release, and render as they did: Helm parses
 * a library's partials with the chart's own templates and renders nothing of
 * the library, and a define is called with its caller's context, so .Values,
 * .Release, .Chart, .Files and .Template in it are still the chart's.
 *
 * This holds the chart to that. A partial added to templates/ would be in
 * every release again. Helm reads nothing of a library but its partials.
 * Where two templates define the same name, the one Helm parses last wins:
 * the chart's own templates used to come last, and now the library's come
 * among the subcharts', ordered by their paths, so a name the chart and a
 * subchart both define would quietly change which one a template renders.
 * No name may be defined twice.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { entriesOfTarGz } = require("./Utils/TarArchive");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const LIBRARY_NAME = "oneuptime-partials";
const LIBRARY = path.join(CHART, "charts", LIBRARY_NAME);

// A define, as text/template reads one: {{ define "name" }}, any trim markers.
const DEFINE = /\{\{-?\s*define\s+"([^"]+)"/g;

function readYaml(file) {
  return yaml.load(fs.readFileSync(file, "utf8"));
}

// Every file under a directory, by its path from that directory.
function filesUnder(dir) {
  const found = [];
  const walk = (current) => {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else {
        found.push(path.relative(dir, full).split(path.sep).join("/"));
      }
    }
  };
  walk(dir);
  return found.sort();
}

// Whether Helm reads a template file as a partial: its name starts with "_".
function isPartial(file) {
  return path.posix.basename(file).startsWith("_");
}

describe("the oneuptime chart's partials, a library subchart (#13471)", () => {
  test("templates/ holds no partial: each is in the library, which no release holds", () => {
    expect(filesUnder(path.join(CHART, "templates")).filter(isPartial)).toEqual(
      [],
    );
  });

  test("the library is a library chart, and holds only partials, which Helm reads, and no values", () => {
    const library = readYaml(path.join(LIBRARY, "Chart.yaml"));
    const templates = filesUnder(path.join(LIBRARY, "templates"));

    expect({ name: library.name, type: library.type }).toEqual({
      name: LIBRARY_NAME,
      type: "library",
    });
    expect(templates.length).toBeGreaterThan(20);
    expect(templates).toContain("_helpers.tpl");
    expect(templates.filter((file) => !isPartial(file))).toEqual([]);
    // A library's values would be merged into the values of every release.
    expect(filesUnder(LIBRARY)).not.toContain("values.yaml");
  });

  test("Chart.yaml and its lock name the library, unpacked in charts/: no repository, no condition", () => {
    const library = readYaml(path.join(LIBRARY, "Chart.yaml"));
    const chart = readYaml(path.join(CHART, "Chart.yaml"));
    const lock = readYaml(path.join(CHART, "Chart.lock"));
    const named = (dependency) => dependency.name === LIBRARY_NAME;

    expect(chart.dependencies.filter(named)).toEqual([
      { name: LIBRARY_NAME, version: library.version, repository: "" },
    ]);
    expect(lock.dependencies.filter(named)).toEqual([
      { name: LIBRARY_NAME, version: library.version, repository: "" },
    ]);
  });

  test("the schema takes the library's values, the chart's globals Helm hands every subchart, or no install renders", () => {
    const schema = JSON.parse(
      fs.readFileSync(path.join(CHART, "values.schema.json"), "utf8"),
    );

    expect(schema.additionalProperties).toBe(false);
    expect(schema.properties[LIBRARY_NAME]).toEqual({
      type: "object",
      additionalProperties: true,
    });
  });

  test("no name is defined twice: in the chart, its library and its subcharts, each is defined once", () => {
    const definedIn = new Map();
    const record = (where, text) => {
      for (const match of text.matchAll(DEFINE)) {
        definedIn.set(match[1], [...(definedIn.get(match[1]) || []), where]);
      }
    };

    for (const file of filesUnder(path.join(CHART, "templates"))) {
      record(
        `templates/${file}`,
        fs.readFileSync(path.join(CHART, "templates", file), "utf8"),
      );
    }
    for (const file of filesUnder(path.join(LIBRARY, "templates"))) {
      record(
        `charts/${LIBRARY_NAME}/templates/${file}`,
        fs.readFileSync(path.join(LIBRARY, "templates", file), "utf8"),
      );
    }
    const archives = fs
      .readdirSync(path.join(CHART, "charts"))
      .filter((name) => name.endsWith(".tgz"));
    for (const archive of archives) {
      for (const entry of entriesOfTarGz(
        fs.readFileSync(path.join(CHART, "charts", archive)),
      )) {
        if (entry.type === "file" && entry.path.includes("/templates/")) {
          record(
            `charts/${archive}: ${entry.path}`,
            entry.bytes.toString("utf8"),
          );
        }
      }
    }

    // The scan reads the library, the chart's own templates and every archive.
    expect(archives.length).toBeGreaterThanOrEqual(3);
    expect(definedIn.get("oneuptime.deployment")).toEqual([
      `charts/${LIBRARY_NAME}/templates/_helpers.tpl`,
    ]);
    expect(definedIn.get("oneuptime.keda.customResources")).toEqual([
      "templates/keda-scaledobjects.yaml",
    ]);
    expect([...definedIn.keys()].some((name) => name.startsWith("keda."))).toBe(
      true,
    );

    expect(
      [...definedIn].filter(([, where]) => {
        return where.length > 1;
      }),
    ).toEqual([]);
  });
});

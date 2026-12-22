"use strict";

/**
 * Each published chart's Chart.lock says what its Chart.yaml depends on
 * (#13022).
 *
 * `helm dependency build` restores a chart's subcharts from its Chart.lock,
 * and refuses to run ("the lock file (Chart.lock) is out of sync with the
 * dependencies file (Chart.yaml). Please update the dependencies") unless
 * the lock's digest is Helm's hash of both dependency lists: Chart.yaml's
 * entries as written, conditions, tags and aliases included, and the lock's.
 * Two changes to the oneuptime chart's conditions (keda.install, then
 * highAvailability) left its lock stale: the subchart archives are kept in
 * charts/, so nothing in CI builds the dependencies, and only someone who
 * cleared charts/, vendored the chart from git and built its dependencies,
 * or ran `helm pull --untar` on the published chart (which packages the same
 * lock) was refused.
 *
 * This recomputes the digest offline, as Helm's resolver.HashReq does (the
 * JSON of [Chart.yaml's dependencies, the lock's], hashed with SHA-256), and
 * checks that recomputation against Helm itself where helm is on PATH (CI has
 * it, see .github/workflows/test.ops.yaml): a throwaway chart with local
 * dependencies, locked with `helm dependency update`, which needs no network
 * for them. A change to a dependency in Chart.yaml now fails here until
 * `helm dependency update HelmChart/Public/<chart>` regenerates its lock.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const PUBLIC_CHARTS = path.join(REPO_ROOT, "HelmChart", "Public");

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The check of the lock digest against helm itself is skipped: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

/*
 * The fields of Helm's chart.Dependency, in the struct's order, which is the
 * order encoding/json writes them in, and whether an empty one is left out
 * (`omitempty`). Chart.yaml and Chart.lock are read into that struct by
 * their JSON names, so these are their keys in the YAML too.
 */
const DEPENDENCY_FIELDS = [
  ["name", false],
  ["version", true],
  ["repository", false],
  ["condition", true],
  ["tags", true],
  ["enabled", true],
  ["import-values", true],
  ["alias", true],
];

// Go's encoding/json escapes these in every string it writes, and
// JSON.stringify does not.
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
  if (value && typeof value === "object") {
    return `{${Object.keys(value)
      .sort()
      .map((key) => {
        return `${goEscapeHtml(JSON.stringify(key))}:${goJson(value[key])}`;
      })
      .join(",")}}`;
  }
  return goEscapeHtml(JSON.stringify(value));
}

function isEmpty(value) {
  return (
    value === undefined ||
    value === null ||
    value === "" ||
    value === false ||
    (Array.isArray(value) && value.length === 0)
  );
}

// One chart.Dependency, as encoding/json writes it.
function dependencyJson(dependency) {
  const fields = DEPENDENCY_FIELDS.filter(([key, omitEmpty]) => {
    return !(omitEmpty && isEmpty(dependency[key]));
  }).map(([key]) => {
    const value = dependency[key];
    const written = value === undefined || value === null ? "" : value;
    return `${goJson(key)}:${goJson(
      key === "name" || key === "repository" || key === "version"
        ? String(written)
        : written,
    )}`;
  });
  return `{${fields.join(",")}}`;
}

/**
 * Helm's resolver.HashReq: the digest `helm dependency update` writes into
 * Chart.lock, and `helm dependency build` compares with the lock's.
 */
function hashReq(requirements, locked) {
  const list = (dependencies) => {
    return `[${(dependencies || []).map(dependencyJson).join(",")}]`;
  };
  const data = `[${list(requirements)},${list(locked)}]`;
  return `sha256:${crypto.createHash("sha256").update(data).digest("hex")}`;
}

function readYaml(file) {
  return yaml.load(fs.readFileSync(file, "utf8"));
}

// Every published chart that depends on another, with its Chart.yaml and lock.
function chartsWithDependencies() {
  return fs
    .readdirSync(PUBLIC_CHARTS)
    .filter((name) => {
      return fs.existsSync(path.join(PUBLIC_CHARTS, name, "Chart.yaml"));
    })
    .map((name) => {
      const dir = path.join(PUBLIC_CHARTS, name);
      const chart = readYaml(path.join(dir, "Chart.yaml"));
      const lockFile = path.join(dir, "Chart.lock");
      return {
        name: name,
        dir: dir,
        dependencies: chart.dependencies || [],
        lock: fs.existsSync(lockFile) ? readYaml(lockFile) : null,
      };
    })
    .filter((chart) => {
      return chart.dependencies.length > 0;
    });
}

const REGENERATE = (chart) => {
  return `run \`helm dependency update HelmChart/Public/${chart}\` and commit its Chart.lock`;
};

describe("each published chart's Chart.lock", () => {
  const charts = chartsWithDependencies();

  test("the oneuptime chart is among the charts with dependencies", () => {
    expect(
      charts.map((chart) => {
        return chart.name;
      }),
    ).toContain("oneuptime");
  });

  test.each(charts.map((chart) => [chart.name, chart]))(
    "%s: has a lock whose digest is Helm's hash of Chart.yaml's dependencies, so helm dependency build runs",
    (name, chart) => {
      expect({ chart: name, hasLock: Boolean(chart.lock) }).toEqual({
        chart: name,
        hasLock: true,
      });
      expect({
        chart: name,
        digest: chart.lock.digest,
        fix: REGENERATE(name),
      }).toEqual({
        chart: name,
        digest: hashReq(chart.dependencies, chart.lock.dependencies),
        fix: REGENERATE(name),
      });
    },
  );

  test.each(charts.map((chart) => [chart.name, chart]))(
    "%s: the lock holds Chart.yaml's dependencies, in order, from the same repositories, at the version each pins",
    (name, chart) => {
      const pinned = /^\d+\.\d+\.\d+$/;
      const expected = chart.dependencies.map((dependency) => {
        const version = String(dependency.version);
        return {
          name: dependency.name,
          repository: dependency.repository,
          // A range is the resolver's to settle; the digest covers it.
          version: pinned.test(version) ? version : expect.any(String),
        };
      });
      expect(
        (chart.lock.dependencies || []).map((dependency) => {
          return {
            name: dependency.name,
            repository: dependency.repository,
            version: String(dependency.version),
          };
        }),
      ).toEqual(expected);
    },
  );

  /*
   * A dependency with no repository is a chart kept unpacked in charts/, in a
   * folder of its name, where helm dependency build looks for it: the oneuptime
   * chart's partials, a library subchart (#13471).
   */
  test.each(charts.map((chart) => [chart.name, chart]))(
    "%s: charts/ holds the archive of each locked version, and no other, and each locked chart of no repository unpacked",
    (name, chart) => {
      const chartsDir = path.join(chart.dir, "charts");
      const entries = fs.existsSync(chartsDir)
        ? fs.readdirSync(chartsDir, { withFileTypes: true })
        : [];
      const archives = entries
        .filter((entry) => {
          return entry.isFile() && entry.name.endsWith(".tgz");
        })
        .map((entry) => {
          return entry.name;
        })
        .sort();
      const unpacked = entries
        .filter((entry) => {
          return entry.isDirectory();
        })
        .map((entry) => {
          const subchart = readYaml(
            path.join(chartsDir, entry.name, "Chart.yaml"),
          );
          return `${entry.name}/: ${subchart.name} ${subchart.version}`;
        })
        .sort();
      const fromRepository = (dependency) => {
        return dependency.repository !== "";
      };

      expect(archives).toEqual(
        chart.lock.dependencies
          .filter(fromRepository)
          .map((dependency) => {
            return `${dependency.name}-${dependency.version}.tgz`;
          })
          .sort(),
      );
      expect(unpacked).toEqual(
        chart.lock.dependencies
          .filter((dependency) => {
            return !fromRepository(dependency);
          })
          .map((dependency) => {
            return `${dependency.name}/: ${dependency.name} ${dependency.version}`;
          })
          .sort(),
      );
    },
  );
});

describe("the digest this test computes", () => {
  /*
   * The oneuptime chart's lock as `helm dependency update` wrote it in June
   * 2026, and Chart.yaml's conditions as they were then: the digest it holds
   * is Helm's, so the recomputation is checked against Helm even without
   * helm on PATH.
   */
  const JUNE_2026 = {
    digest:
      "sha256:519806c4a5ac6283eac81c018f5b5851bd0f332fe030d3d615aa48ffbac5eb3d",
    requirements: [
      {
        name: "keda",
        version: "2.20.1",
        repository: "https://kedacore.github.io/charts",
        condition: "keda.enabled",
      },
      {
        name: "cloudnative-pg",
        version: "0.28.2",
        repository: "https://cloudnative-pg.github.io/charts",
        condition: "postgresOperator.cnpg.enabled",
      },
      {
        name: "altinity-clickhouse-operator",
        version: "0.27.1",
        repository: "https://helm.altinity.com/",
        condition: "clickhouseOperator.altinity.enabled",
      },
    ],
  };
  const lockedFrom = (requirements) => {
    return requirements.map((dependency) => {
      return {
        name: dependency.name,
        repository: dependency.repository,
        version: dependency.version,
      };
    });
  };

  test("is the digest Helm wrote into the oneuptime chart's lock in June 2026, for Chart.yaml as it was then", () => {
    expect(
      hashReq(JUNE_2026.requirements, lockedFrom(JUNE_2026.requirements)),
    ).toBe(JUNE_2026.digest);
  });

  test("changes when only a dependency's condition changes, as keda.install and highAvailability changed it (#13022)", () => {
    const requirements = JUNE_2026.requirements.map((dependency) => {
      return { ...dependency };
    });
    requirements[0].condition = "keda.install,keda.enabled";
    expect(hashReq(requirements, lockedFrom(requirements))).not.toBe(
      JUNE_2026.digest,
    );
  });

  test("changes when a dependency's version changes, though the lock still names the old one", () => {
    const requirements = JUNE_2026.requirements.map((dependency) => {
      return { ...dependency };
    });
    const locked = lockedFrom(requirements);
    requirements[1].version = "0.28.3";
    expect(hashReq(requirements, locked)).not.toBe(JUNE_2026.digest);
  });

  test("writes strings as Go does, escaping <, > and &", () => {
    expect(goJson("https://example.com/charts?a=<1>&b")).toBe(
      '"https://example.com/charts?a=\\u003c1\\u003e\\u0026b"',
    );
    expect(dependencyJson({ name: "a", repository: "r" })).toBe(
      '{"name":"a","repository":"r"}',
    );
  });
});

describeWithHelm("the digest this test computes, checked against helm", () => {
  let dir;

  beforeAll(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "helm-chart-lock-"));
  });

  afterAll(() => {
    fs.rmSync(dir, { recursive: true, force: true });
  });

  function writeChart(name, chartYaml) {
    fs.mkdirSync(path.join(dir, name, "templates"), { recursive: true });
    fs.writeFileSync(path.join(dir, name, "Chart.yaml"), chartYaml);
  }

  test("is the digest helm dependency update writes, for every field a dependency can have", () => {
    writeChart("first", "apiVersion: v2\nname: first\nversion: 1.2.3\n");
    writeChart("second", "apiVersion: v2\nname: second\nversion: 0.4.0\n");
    writeChart(
      "parent",
      [
        "apiVersion: v2",
        "name: parent",
        "version: 0.1.0",
        "dependencies:",
        "  - name: first",
        '    version: "1.2.3"',
        '    repository: "file://../first"',
        "    # A comment, which Helm does not hash.",
        "    condition: first.install,first.enabled",
        "    tags: [front, back]",
        "    alias: renamed",
        "  - name: second",
        '    version: "~0.4.0"',
        '    repository: "file://../second"',
        "    import-values:",
        "      - child: data",
        "        parent: imported",
        "      - exported",
        "",
      ].join("\n"),
    );

    const helmHome = path.join(dir, "helm-home");
    const result = spawnSync(
      "helm",
      ["dependency", "update", "--skip-refresh", path.join(dir, "parent")],
      {
        encoding: "utf8",
        env: {
          ...process.env,
          // Nothing of this machine's own repositories or cache.
          HELM_REPOSITORY_CONFIG: path.join(helmHome, "repositories.yaml"),
          HELM_REPOSITORY_CACHE: path.join(helmHome, "cache"),
          HELM_CACHE_HOME: path.join(helmHome, "cache-home"),
          HELM_CONFIG_HOME: path.join(helmHome, "config"),
          HELM_DATA_HOME: path.join(helmHome, "data"),
        },
      },
    );
    expect({
      status: result.status,
      stderr: result.status ? result.stderr : "",
    }).toEqual({ status: 0, stderr: "" });

    const chart = readYaml(path.join(dir, "parent", "Chart.yaml"));
    const lock = readYaml(path.join(dir, "parent", "Chart.lock"));
    expect(lock.dependencies).toEqual([
      { name: "first", repository: "file://../first", version: "1.2.3" },
      { name: "second", repository: "file://../second", version: "0.4.0" },
    ]);
    expect(hashReq(chart.dependencies, lock.dependencies)).toBe(lock.digest);
  });
});

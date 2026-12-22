"use strict";

/**
 * What a release hands its containers is what OneUptime reads (#14400).
 *
 * The server names, as it starts, each setting it is given that nothing in
 * this release reads (rust/crates/ou-config/src/settings_not_read.txt, which
 * `npm run generate-settings` makes from the code), and `oneuptime doctor`,
 * `npm run doctor` and the chart's check name them too. So:
 *
 *   - the compose files, rendered with config.example.env's settings as
 *     `npm start` renders them, and the chart, rendered with its default
 *     values, hand no container a setting nothing reads at a value of their
 *     own: every start of every install would name it, for something no
 *     operator set. A value a release shipped for it is not named.
 *   - a setting OneUptime no longer reads
 *     (Scripts/Settings/Config/NoLongerRead.ts) is in no template, compose
 *     file or chart template, and `npm run export-helm-values` carries none.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  REPO_ROOT,
  hasDockerCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const { SETTINGS } = require("../../Scripts/Install/ExportHelmValues");

const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HAS_HELM = !HELM_PROBE.error && HELM_PROBE.status === 0;
const describeWithHelm = HAS_HELM || process.env.CI ? describe : describe.skip;
const describeWithCompose =
  hasDockerCompose() || process.env.CI ? describe : describe.skip;

// settings_not_read.txt: NAME, the last release that shipped it (none for a
// setting of the list's), why, and the values a release shipped for it.
function settingsNotRead() {
  const settings = new Map();
  const text = fs.readFileSync(
    path.join(REPO_ROOT, "rust/crates/ou-config/src/settings_not_read.txt"),
    "utf8",
  );

  for (const line of text.split("\n")) {
    if (line.trim() === "" || line.startsWith("#")) {
      continue;
    }

    const [name, lastShippedIn, why, ...shipped] = line.split("\t");

    settings.set(name, {
      lastShippedIn: lastShippedIn || null,
      why: why,
      shipped: shipped,
    });
  }

  return settings;
}

const NOT_READ = settingsNotRead();

const RETIRED = [...NOT_READ.entries()]
  .filter(([, setting]) => {
    return setting.lastShippedIn !== null;
  })
  .map(([name]) => {
    return name;
  });

// Whether the server would name `name` set to `value`, as settings_read.rs's is_set_by says.
function isNamed(name, value) {
  const setting = NOT_READ.get(name);

  if (!setting || value === undefined || value === null) {
    return false;
  }

  const text = String(value);

  return text.trim() !== "" && !setting.shipped.includes(text);
}

// Each container's environment of a `docker compose config --format json`.
function composeEnvironments(config) {
  return Object.entries(config.services || {}).map(([service, spec]) => {
    return { where: service, env: spec.environment || {} };
  });
}

// Each container's env entries with a value of a chart's documents.
function chartEnvironments(documents) {
  const found = [];

  for (const document of documents) {
    if (!document || !document.spec) {
      continue;
    }

    const pod =
      document.kind === "CronJob"
        ? document.spec.jobTemplate &&
          document.spec.jobTemplate.spec.template.spec
        : document.spec.template && document.spec.template.spec;

    if (!pod) {
      continue;
    }

    for (const container of [
      ...(pod.initContainers || []),
      ...(pod.containers || []),
    ]) {
      const env = {};

      for (const entry of container.env || []) {
        env[entry.name] = entry.value === undefined ? "" : entry.value;
      }

      found.push({
        where: `${document.kind}/${document.metadata.name}/${container.name}`,
        env: env,
      });
    }
  }

  return found;
}

function helmTemplate(values) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "settings-not-read-"));
  const file = path.join(dir, "values.yaml");

  try {
    fs.writeFileSync(file, JSON.stringify(values || {}));

    const result = spawnSync(
      "helm",
      ["template", "ou", CHART, "--namespace", "oneuptime", "--values", file],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    if (result.status !== 0) {
      throw new Error(`helm template failed: ${result.stderr}`);
    }

    return yaml.loadAll(result.stdout);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function namedIn(environments) {
  const named = [];

  for (const { where, env } of environments) {
    for (const [name, value] of Object.entries(env)) {
      if (isNamed(name, value)) {
        named.push(`${where}: ${name}=${value}`);
      }
    }
  }

  return named.sort();
}

function retiredIn(environments) {
  const found = [];

  for (const { where, env } of environments) {
    for (const name of Object.keys(env)) {
      if (RETIRED.includes(name)) {
        found.push(`${where}: ${name}`);
      }
    }
  }

  return found.sort();
}

test("settings_not_read.txt lists settings, and the retired ones say when they last shipped", () => {
  expect(NOT_READ.size).toBeGreaterThan(0);
  expect(RETIRED).toContain("FLUENT_LOGS_CONCURRENCY");

  for (const [name, setting] of NOT_READ) {
    expect({ name, why: setting.why.length > 0 }).toEqual({ name, why: true });
  }
});

describeWithCompose("the compose files, as npm start renders them", () => {
  const RENDERS = [
    ["docker-compose.yml"],
    ["docker-compose.yml", "docker-compose.scale.yml"],
    ["docker-compose.yml", "docker-compose.low-ram.yml"],
    ["compose.quickstart.yml"],
  ];

  test.each(RENDERS.map((files) => [files.join(" + "), files]))(
    "%s hands no container a setting nothing reads",
    (_, files) => {
      const environments = composeEnvironments(renderCompose(files));

      expect(namedIn(environments)).toEqual([]);
      expect(retiredIn(environments)).toEqual([]);
    },
  );
});

describeWithHelm("the chart, rendered with its default values", () => {
  test("hands no container a setting nothing reads", () => {
    const environments = chartEnvironments(helmTemplate({}));

    expect(environments.length).toBeGreaterThan(0);
    expect(namedIn(environments)).toEqual([]);
    expect(retiredIn(environments)).toEqual([]);
  });
});

describe("a setting OneUptime no longer reads", () => {
  const TEMPLATES = ["config.example.env", "config.cloud.example.env"];
  const SOURCES = [
    "docker-compose.base.yml",
    "docker-compose.yml",
    "docker-compose.scale.yml",
    "docker-compose.low-ram.yml",
    "compose.quickstart.yml",
    "HelmChart/Public/oneuptime/values.yaml",
    "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_helpers.tpl",
  ];

  test.each(TEMPLATES)("is no line of %s", (template) => {
    const lines = fs
      .readFileSync(path.join(REPO_ROOT, template), "utf8")
      .split("\n");

    for (const name of RETIRED) {
      expect({
        name,
        lines: lines.filter((line) => {
          return line.replace(/^#\s*/, "").startsWith(`${name}=`);
        }),
      }).toEqual({ name, lines: [] });
    }
  });

  test.each(SOURCES)("is named nowhere in %s", (source) => {
    const text = fs.readFileSync(path.join(REPO_ROOT, source), "utf8");

    for (const name of RETIRED) {
      expect({ name, named: new RegExp(`\\b${name}\\b`).test(text) }).toEqual({
        name,
        named: false,
      });
    }
  });

  test("is not carried by npm run export-helm-values", () => {
    for (const name of RETIRED) {
      expect({ name, carried: name in SETTINGS }).toEqual({
        name,
        carried: false,
      });
    }
  });
});

"use strict";

/**
 * Session replay's settings reach OneUptime on Docker Compose and on
 * Kubernetes, with one default (#12877).
 *
 * config.example.env documents eight SESSION_REPLAY_ settings, and the app
 * container on Docker Compose took two of them: SESSION_REPLAY_INGEST_ENABLED
 * =false, the kill switch the template documents, did nothing. The Helm chart
 * had no values for them at all, so a Helm install ran the code's default,
 * replay on, while the Compose template shipped it off: whether end users'
 * sessions were recorded depended on how OneUptime was installed.
 *
 * Now the app container takes each one, the chart's sessionReplay values
 * hold each one with the template's default, and every pod of the server
 * gets them from one place in the chart (oneuptime.env.runtime). The code's
 * own default is off too (packages/App/Tests/Telemetry/
 * SessionReplayDeploymentSwitches.test.ts).
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = "HelmChart/Public/oneuptime";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

const TEMPLATE = read("config.example.env");
const VALUES = yaml.load(read(`${CHART}/values.yaml`));
const HELPERS = read(
  `${CHART}/charts/oneuptime-partials/templates/_helpers.tpl`,
);
const COMPOSE = yaml.load(read("docker-compose.base.yml"));

// { SESSION_REPLAY_NAME: value } for each such setting of the template.
const templateSettings = () => {
  const settings = {};
  const line = /^(SESSION_REPLAY_[A-Z0-9_]+)=(.*)$/gm;
  let match;

  while ((match = line.exec(TEMPLATE)) !== null) {
    settings[match[1]] = match[2];
  }

  return settings;
};

// sessionReplay.maxBytesPerProjectPerDay is SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY.
const envNameOf = (key) => {
  return `SESSION_REPLAY_${key.replace(/[A-Z]/g, (letter) => {
    return `_${letter}`;
  })}`.toUpperCase();
};

describe("session replay's settings on Docker Compose and Kubernetes (#12877)", () => {
  // SESSION_REPLAY_INLINE_STAGING_MAX_BYTES and SESSION_REPLAY_WORKER_CONCURRENCY are retired: nothing reads them (#14400).
  test("config.example.env lists the six, the kill switch among them", () => {
    expect(Object.keys(templateSettings()).sort()).toEqual([
      "SESSION_REPLAY_DEBUG",
      "SESSION_REPLAY_ENABLED_BY_DEFAULT",
      "SESSION_REPLAY_INGEST_ENABLED",
      "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
      "SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE",
      "SESSION_REPLAY_TRUSTED_GEO_HEADER",
    ]);
  });

  test("the app container on Docker Compose takes each of them", () => {
    const environment = COMPOSE.services.app.environment;

    for (const name of Object.keys(templateSettings())) {
      expect({ name, inApp: name in environment }).toEqual({
        name,
        inApp: true,
      });
    }
  });

  test("the chart has a sessionReplay value for each of them, and for nothing else", () => {
    expect(Object.keys(VALUES.sessionReplay).map(envNameOf).sort()).toEqual(
      Object.keys(templateSettings()).sort(),
    );
  });

  test("a stock Helm install has the defaults a stock Docker Compose install has: session replay off", () => {
    const template = templateSettings();

    expect(template.SESSION_REPLAY_ENABLED_BY_DEFAULT).toBe("false");
    expect(VALUES.sessionReplay.enabledByDefault).toBe(false);

    for (const [key, value] of Object.entries(VALUES.sessionReplay)) {
      expect({ key, value: String(value) }).toEqual({
        key,
        value: template[envNameOf(key)],
      });
    }
  });

  test("the chart writes each value into the server's pods from one block of oneuptime.env.runtime", () => {
    const runtime = HELPERS.slice(
      HELPERS.indexOf('{{- define "oneuptime.env.runtime" }}'),
    );
    const block = runtime.slice(0, runtime.indexOf("{{- end }}\n\n{{- define"));

    for (const key of Object.keys(VALUES.sessionReplay)) {
      const entry = new RegExp(
        `^- name: ${envNameOf(key)}\\n {2}value: \\{\\{ .*dig "${key}" .*\\$sessionReplay.* \\}\\}$`,
        "m",
      );

      expect({ key, written: entry.test(block) }).toEqual({
        key,
        written: true,
      });
    }

    for (const workload of ["app", "worker", "ingest", "telemetry-writer"]) {
      expect(read(`${CHART}/templates/${workload}.yaml`)).toContain(
        '{{- include "oneuptime.env.runtime" (dict "Values" $.Values',
      );
    }
  });
});

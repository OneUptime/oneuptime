"use strict";

/**
 * Fan-in telemetry writer settings reach OneUptime on Docker Compose and on
 * Kubernetes with the same defaults (#13037).
 *
 * TELEMETRY_FANIN_MAX_BATCH_BYTES and TELEMETRY_FANIN_MAX_PENDING_BYTES are
 * wired alongside the rest of the TELEMETRY_FANIN_* family under app.*,
 * worker.* and telemetryWriter.* in the Helm chart, validated as whole numbers
 * >= 1 by values.schema.json, emitted through one partial
 * (oneuptime.env.telemetryFanIn) with int64 formatting so large byte caps
 * never render in scientific notation, and mapped in Performance.ts /
 * SettingRegistry.json and ExportHelmValues.js.
 *
 * Three that the Rust server does not read are retired (#14400): no longer
 * values of the chart's or written into a pod, deprecated in the schema so an
 * older values file still validates, and named when a values file sets one.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { readSettingRegistry } = require("../../Scripts/Install/SettingValues");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = "HelmChart/Public/oneuptime";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

const VALUES = yaml.load(read(`${CHART}/values.yaml`));
const SCHEMA = JSON.parse(read(`${CHART}/values.schema.json`));
const HELPERS = read(
  `${CHART}/charts/oneuptime-partials/templates/_helpers.tpl`,
);
const COMPOSE = yaml.load(read("docker-compose.base.yml"));
const TEMPLATE = read("config.example.env");
const REGISTRY = readSettingRegistry();

const FANIN_SETTINGS = [
  {
    env: "TELEMETRY_FANIN_MAX_BATCH_ROWS",
    key: "telemetryFanInMaxBatchRows",
    defaultValue: 100000,
    inTemplate: true,
  },
  {
    env: "TELEMETRY_FANIN_MAX_WAIT_MS",
    key: "telemetryFanInMaxWaitMs",
    defaultValue: 5000,
    inTemplate: true,
  },
  {
    env: "TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS",
    key: "telemetryFanInMaxConcurrentInserts",
    defaultValue: 4,
    inTemplate: true,
  },
  {
    env: "TELEMETRY_FANIN_MAX_BATCH_BYTES",
    key: "telemetryFanInMaxBatchBytes",
    defaultValue: 33554432,
    inTemplate: false,
  },
  {
    env: "TELEMETRY_FANIN_MAX_PENDING_BYTES",
    key: "telemetryFanInMaxPendingBytes",
    defaultValue: 134217728,
    inTemplate: false,
  },
  {
    env: "TELEMETRY_FANIN_RETRY_BASE_DELAY_MS",
    key: "telemetryFanInRetryBaseDelayMs",
    defaultValue: 250,
    inTemplate: true,
  },
  {
    env: "TELEMETRY_FANIN_RETRY_MAX_DELAY_MS",
    key: "telemetryFanInRetryMaxDelayMs",
    defaultValue: 10000,
    inTemplate: true,
  },
];

// Retired (Scripts/Settings/Config/NoLongerRead.ts), with the value 18.7.0 shipped.
const RETIRED_FANIN_SETTINGS = [
  {
    env: "TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY",
    key: "telemetryFanInMaxBatchRowsSessionReplay",
    shipped: 2000,
  },
  {
    env: "TELEMETRY_FANIN_MAX_PENDING_ROWS",
    key: "telemetryFanInMaxPendingRows",
    shipped: 200000,
  },
  {
    env: "TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS",
    key: "telemetryFanInRetryMaxAttempts",
    shipped: 6,
  },
];

const TIERS = ["app", "worker", "telemetryWriter"];

describe("fan-in telemetry writer settings on Docker Compose and Kubernetes (#13037)", () => {
  test("every fan-in value exists under app, worker and telemetryWriter in values.yaml with the registry's default", () => {
    for (const item of FANIN_SETTINGS) {
      const setting = REGISTRY.byName.get(item.env);
      expect(setting).toBeDefined();
      expect(Number(setting.default)).toBe(item.defaultValue);
      expect(setting.helm).toEqual(
        TIERS.map((tier) => {
          return `${tier}.${item.key}`;
        }),
      );

      for (const tier of TIERS) {
        expect({ tier, key: item.key, value: VALUES[tier][item.key] }).toEqual({
          tier,
          key: item.key,
          value: item.defaultValue,
        });
      }

      if (item.inTemplate) {
        expect(TEMPLATE).toContain(`${item.env}=${item.defaultValue}`);
      }

      expect(item.env in COMPOSE.services.app.environment).toBe(true);
    }
  });

  test("values.schema.json validates every fan-in value as an integer of at least 1 under app, worker and telemetryWriter", () => {
    for (const tier of TIERS) {
      const props = SCHEMA.properties[tier].properties;

      for (const item of FANIN_SETTINGS) {
        expect({ tier, key: item.key, schema: props[item.key] }).toEqual({
          tier,
          key: item.key,
          schema: {
            type: "integer",
            minimum: 1,
          },
        });
      }
    }
  });

  test("oneuptime.env.telemetryFanIn emits all seven env vars with int64 formatting and is included by all four fan-in workloads", () => {
    const start = HELPERS.indexOf(
      '{{- define "oneuptime.env.telemetryFanIn" }}',
    );
    expect(start).toBeGreaterThan(-1);
    const block = HELPERS.slice(start, HELPERS.indexOf("{{- end }}", start));

    for (const item of FANIN_SETTINGS) {
      const entry = new RegExp(
        `^- name: ${item.env}\\n {2}value: \\{\\{ dig "${item.key}" ${item.defaultValue} \\$cfg \\| int64 \\| squote \\}\\}$`,
        "m",
      );

      expect({ env: item.env, written: entry.test(block) }).toEqual({
        env: item.env,
        written: true,
      });
    }

    const workloadBindings = [
      ["app.yaml", "$.Values.app"],
      ["worker.yaml", "$.Values.worker"],
      ["critical-worker.yaml", "$.Values.worker"],
      ["telemetry-writer.yaml", "$.Values.telemetryWriter"],
    ];

    for (const [templateFile, valuesExpr] of workloadBindings) {
      expect(read(`${CHART}/templates/${templateFile}`)).toContain(
        `{{- include "oneuptime.env.telemetryFanIn" ${valuesExpr} | nindent 12 }}`,
      );
    }
  });

  test("the retired ones are no values of the chart's, written into no pod or container, deprecated in the schema, and named when a values file sets one", () => {
    for (const item of RETIRED_FANIN_SETTINGS) {
      const notRead = REGISTRY.notReadByName.get(item.env);

      expect(REGISTRY.byName.has(item.env)).toBe(false);
      expect(notRead.helm).toEqual(
        TIERS.map((tier) => {
          return `${tier}.${item.key}`;
        }),
      );
      expect(notRead.shipped).toContain(String(item.shipped));
      expect(HELPERS).not.toContain(`name: ${item.env}`);
      expect(TEMPLATE).not.toContain(`${item.env}=`);
      expect(item.env in COMPOSE.services.app.environment).toBe(false);

      for (const tier of TIERS) {
        expect({ tier, value: VALUES[tier][item.key] }).toEqual({
          tier,
          value: undefined,
        });
        expect(SCHEMA.properties[tier].properties[item.key]).toEqual({
          type: "integer",
          description: expect.stringMatching(/^Deprecated: /),
        });
      }
    }
  });
});

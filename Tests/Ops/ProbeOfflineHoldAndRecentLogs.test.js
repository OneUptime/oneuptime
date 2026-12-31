"use strict";

/**
 * Bundled global probes can configure PROBE_HOLD_RESULTS_WHEN_OFFLINE,
 * PROBE_INTERNET_ACCESS_CHECK_ENABLED (#16655),
 * PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED (#22198) and
 * PROBE_SEND_RECENT_LOGS from config.env, compose.quickstart.yml, and
 * `npm run export-helm-values` (#13081).
 *
 * Previously, neither docker-compose.base.yml, compose.quickstart.yml, nor
 * config.example.env passed them to probe-1 or probe-2, so self-hosted
 * global probes had no way to turn offline result holding or recent log
 * reporting off without a compose override.
 */

const fs = require("fs");
const path = require("path");
const {
  REPO_ROOT,
  configExampleSettings,
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const { exportHelmValues } = require("../../Scripts/Install/ExportHelmValues");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { readSettingRegistry } = require("../../Scripts/Install/SettingValues");
const { knownSettingNames } = require("../../Scripts/Install/ConfigSettings");
const { configCheckFindings } = require("../../Scripts/Install/Config");

const REQUIRE_DOCKER = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeWithCompose =
  REQUIRE_DOCKER || hasDockerCompose() ? describe : describe.skip;

const SETTINGS = [
  {
    env: "PROBE_HOLD_RESULTS_WHEN_OFFLINE",
    suffix: "HOLD_RESULTS_WHEN_OFFLINE",
    helmPath: "probes.one.holdResultsWhenOffline",
    helmKey: "holdResultsWhenOffline",
  },
  {
    env: "PROBE_INTERNET_ACCESS_CHECK_ENABLED",
    suffix: "INTERNET_ACCESS_CHECK_ENABLED",
    helmPath: "probes.one.internetAccessCheckEnabled",
    helmKey: "internetAccessCheckEnabled",
  },
  {
    env: "PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED",
    suffix: "CERTIFICATE_REVOCATION_CHECK_ENABLED",
    helmPath: "probes.one.certificateRevocationCheckEnabled",
    helmKey: "certificateRevocationCheckEnabled",
  },
  {
    env: "PROBE_SEND_RECENT_LOGS",
    suffix: "SEND_RECENT_LOGS",
    helmPath: "probes.one.sendRecentLogs",
    helmKey: "sendRecentLogs",
  },
];

const TEMPLATE = readSettings(
  fs.readFileSync(path.join(REPO_ROOT, "config.example.env"), "utf8"),
);

// Every setting of the probe whose settings start with `prefix`, at `value`.
function allAt(prefix, value) {
  return Object.fromEntries(
    SETTINGS.map((item) => {
      return [`${prefix}_${item.suffix}`, value];
    }),
  );
}

// What a rendered probe is handed of each setting, by its own name.
function handedTo(rendered, service) {
  return Object.fromEntries(
    SETTINGS.map((item) => {
      return [item.env, rendered.services[service].environment[item.env]];
    }),
  );
}

function installedConfig(changes) {
  const settings = new Map(TEMPLATE);

  for (const [key, value] of settings) {
    if (value.includes("please-change-this")) {
      settings.set(key, `generated-${key.toLowerCase()}-0123456789`);
    }
  }

  settings.set("HOST", "oneuptime.acme.org");
  settings.set("STATUS_PAGE_CNAME_RECORD", "oneuptime.acme.org");
  settings.set("DASHBOARD_CNAME_RECORD", "oneuptime.acme.org");

  for (const key of Object.keys(changes || {})) {
    settings.set(key, changes[key]);
  }

  return settings;
}

describe("config.example.env and SettingRegistry for probe offline hold, internet check, revocation check & recent logs (#13081, #16655, #22198)", () => {
  test("config.example.env lists every setting empty so the probe default (true) stays", () => {
    const settings = configExampleSettings();

    for (const prefix of ["GLOBAL_PROBE_1", "GLOBAL_PROBE_2"]) {
      for (const item of SETTINGS) {
        const key = `${prefix}_${item.suffix}`;

        expect({
          key,
          has: settings.has(key),
          value: settings.get(key),
        }).toEqual({
          key,
          has: true,
          value: "",
        });
      }
    }
  });

  test("SettingRegistry records each as a boolean defaulting to true, with a Helm value on probe 1", () => {
    const registry = readSettingRegistry();

    for (const item of SETTINGS) {
      const probe1 = registry.byName.get(`GLOBAL_PROBE_1_${item.suffix}`);
      const probe2 = registry.byName.get(`GLOBAL_PROBE_2_${item.suffix}`);

      expect(probe1).toEqual(
        expect.objectContaining({
          name: `GLOBAL_PROBE_1_${item.suffix}`,
          group: "probes",
          type: "boolean",
          default: "true",
          readBy: ["probe"],
          helm: item.helmPath,
          templateValue: "",
        }),
      );
      // On or off is no secret, a certificate in the name or not: the
      // settings page says the default, and a support bundle holds the value.
      expect([probe1.secret, probe2.secret]).toEqual([undefined, undefined]);
      expect(probe2).toEqual(
        expect.objectContaining({
          name: `GLOBAL_PROBE_2_${item.suffix}`,
          group: "probes",
          type: "boolean",
          default: "true",
          readBy: ["probe"],
          templateValue: "",
        }),
      );
      expect(probe2.helm).toBeUndefined();
    }
  });

  test("npm run config -- check accepts empty, true and false, and warns on an invalid value", () => {
    const valid = installedConfig({
      GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE: "false",
      GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED: "false",
      GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED: "false",
      GLOBAL_PROBE_1_SEND_RECENT_LOGS: "true",
      GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE: "",
      GLOBAL_PROBE_2_INTERNET_ACCESS_CHECK_ENABLED: "true",
      GLOBAL_PROBE_2_CERTIFICATE_REVOCATION_CHECK_ENABLED: "true",
      GLOBAL_PROBE_2_SEND_RECENT_LOGS: "false",
    });

    expect(
      configCheckFindings(valid, {
        known: knownSettingNames(REPO_ROOT, valid),
      }),
    ).toEqual([]);

    const invalid = installedConfig({
      GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE: "no",
      GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED: "off",
      GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED: "0",
      GLOBAL_PROBE_2_SEND_RECENT_LOGS: "nope",
    });
    const findings = configCheckFindings(invalid, {
      known: knownSettingNames(REPO_ROOT, invalid),
    });

    expect(
      findings.map((entry) => {
        return [entry.id, entry.component, entry.message];
      }),
    ).toEqual([
      [
        "invalid-environment-config",
        "GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE",
        "GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=no in config.env is not a value OneUptime reads (expected true or false), so it uses true instead.",
      ],
      [
        "invalid-environment-config",
        "GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED",
        "GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=off in config.env is not a value OneUptime reads (expected true or false), so it uses true instead.",
      ],
      [
        "invalid-environment-config",
        "GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED",
        "GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=0 in config.env is not a value OneUptime reads (expected true or false), so it uses true instead.",
      ],
      [
        "invalid-environment-config",
        "GLOBAL_PROBE_2_SEND_RECENT_LOGS",
        "GLOBAL_PROBE_2_SEND_RECENT_LOGS=nope in config.env is not a value OneUptime reads (expected true or false), so it uses true instead.",
      ],
    ]);
  });
});

describe("docker-compose.base.yml and compose.quickstart.yml wiring (#13081)", () => {
  test.each([
    ["docker-compose.base.yml", "probe-1", "GLOBAL_PROBE_1"],
    ["docker-compose.base.yml", "probe-2", "GLOBAL_PROBE_2"],
    ["compose.quickstart.yml", "probe-1", "GLOBAL_PROBE_1"],
  ])(
    "%s passes each setting to %s from %s_* with empty default",
    (file, service, prefix) => {
      const environment = readCompose(file).services[service].environment;

      for (const item of SETTINGS) {
        expect(environment[item.env]).toBe(`\${${prefix}_${item.suffix}:-}`);
      }
    },
  );
});

describe("npm run export-helm-values carries probe offline hold, internet check, revocation check & recent logs (#13081, #16655, #22198)", () => {
  test("leaves each unset in Helm values when config.env keeps them empty", () => {
    const result = exportHelmValues(installedConfig({}), TEMPLATE);

    for (const item of SETTINGS) {
      expect(result.values.probes.one[item.helmKey]).toBeUndefined();
    }
  });

  test.each([false, true])(
    "carries %s from GLOBAL_PROBE_1_* to probes.one.* as a boolean",
    (value) => {
      const result = exportHelmValues(
        installedConfig(allAt("GLOBAL_PROBE_1", String(value))),
        TEMPLATE,
      );

      for (const item of SETTINGS) {
        expect(result.values.probes.one[item.helmKey]).toBe(value);
      }
    },
  );

  test("notes GLOBAL_PROBE_2_* as not carried with the probe-2 explanation when set", () => {
    const result = exportHelmValues(
      installedConfig(allAt("GLOBAL_PROBE_2", "false")),
      TEMPLATE,
    );

    for (const item of SETTINGS) {
      const key = `GLOBAL_PROBE_2_${item.suffix}`;
      const entry = result.notCarried.find((candidate) => {
        return candidate.key === key;
      });

      expect(entry).toBeDefined();
      expect(entry.reason).toContain("probes.two");
    }
  });
});

describeWithCompose(
  "rendered Docker Compose config passes each setting through (#13081, #16655, #22198)",
  () => {
    test("full install passes GLOBAL_PROBE_1_*=false to probe-1 and leaves them empty by default", () => {
      const defaults = renderCompose(["docker-compose.yml"]);

      expect(handedTo(defaults, "probe-1")).toEqual({
        PROBE_HOLD_RESULTS_WHEN_OFFLINE: "",
        PROBE_INTERNET_ACCESS_CHECK_ENABLED: "",
        PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED: "",
        PROBE_SEND_RECENT_LOGS: "",
      });

      const disabled = renderCompose(
        ["docker-compose.yml"],
        allAt("GLOBAL_PROBE_1", "false"),
      );

      expect(handedTo(disabled, "probe-1")).toEqual({
        PROBE_HOLD_RESULTS_WHEN_OFFLINE: "false",
        PROBE_INTERNET_ACCESS_CHECK_ENABLED: "false",
        PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED: "false",
        PROBE_SEND_RECENT_LOGS: "false",
      });
    });

    test("dev stack passes GLOBAL_PROBE_1_* and GLOBAL_PROBE_2_* independently to probe-1 and probe-2", () => {
      const rendered = renderCompose(["Scripts/Dev/docker-compose.dev.yml"], {
        GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE: "false",
        GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED: "true",
        GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED: "false",
        GLOBAL_PROBE_1_SEND_RECENT_LOGS: "true",
        GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE: "true",
        GLOBAL_PROBE_2_INTERNET_ACCESS_CHECK_ENABLED: "false",
        GLOBAL_PROBE_2_CERTIFICATE_REVOCATION_CHECK_ENABLED: "true",
        GLOBAL_PROBE_2_SEND_RECENT_LOGS: "false",
      });

      expect(handedTo(rendered, "probe-1")).toEqual({
        PROBE_HOLD_RESULTS_WHEN_OFFLINE: "false",
        PROBE_INTERNET_ACCESS_CHECK_ENABLED: "true",
        PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED: "false",
        PROBE_SEND_RECENT_LOGS: "true",
      });
      expect(handedTo(rendered, "probe-2")).toEqual({
        PROBE_HOLD_RESULTS_WHEN_OFFLINE: "true",
        PROBE_INTERNET_ACCESS_CHECK_ENABLED: "false",
        PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED: "true",
        PROBE_SEND_RECENT_LOGS: "false",
      });
    });

    test("compose.quickstart.yml passes GLOBAL_PROBE_1_*=false to probe-1", () => {
      const rendered = renderCompose(
        ["compose.quickstart.yml"],
        allAt("GLOBAL_PROBE_1", "false"),
      );

      expect(handedTo(rendered, "probe-1")).toEqual({
        PROBE_HOLD_RESULTS_WHEN_OFFLINE: "false",
        PROBE_INTERNET_ACCESS_CHECK_ENABLED: "false",
        PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED: "false",
        PROBE_SEND_RECENT_LOGS: "false",
      });
    });
  },
);

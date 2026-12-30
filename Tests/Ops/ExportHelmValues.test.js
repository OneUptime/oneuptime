"use strict";

/**
 * `npm run export-helm-values` (Scripts/Install/ExportHelmValues.js) writes
 * the Helm chart's values for what a Docker Compose install's config.env
 * sets, to move it to Kubernetes (#12898,
 * https://oneuptime.com/docs/installation/move).
 *
 * 1. Every setting config.example.env assigns is handled: carried to a chart
 *    value, carried in extraEnv, or left behind with the reason. A setting
 *    added to config.example.env fails here until the export knows it.
 * 2. Every chart value it writes is one the chart's values.yaml has.
 * 3. What it carries: a setting at config.example.env's value leaves the
 *    chart's default, except the address, the keys and the probe's name; a
 *    placeholder, an emptied setting and one config.example.env does not have
 *    are named; a PostgreSQL, ClickHouse or Valkey of your own goes to the
 *    chart's external values; so do the scale overlay's PgBouncer, ClamAV,
 *    the probe's proxy and Valkey's older names. The file is the chart's
 *    values exactly, readable by its owner only, and not replaced without
 *    --force.
 * 4. The render (helm on PATH; CI has it): a config.env that sets everything
 *    the export carries, each to a value of its own, is exported and rendered
 *    with `helm template`, with the chart's own datastores and with ones of
 *    your own. Every value reaches the pods (env, read through the chart's
 *    Secrets) or the configuration the chart writes.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const RELEASE = "ou";

const {
  SETTINGS,
  OTHER_SETTINGS,
  SECRETS_READ_FROM_FILES,
  ALIASES,
  exportHelmValues,
  toYaml,
  describeExport,
  main,
} = require("../../Scripts/Install/ExportHelmValues");
const {
  readSettings,
  generateLetsEncryptAccountKey,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { readSettingRegistry } = require("../../Scripts/Install/SettingValues");

// config.example.env, and config.cloud.example.env for OneUptime Cloud's settings and the tests' (#12851).
const TEMPLATE = readSettings(
  fs.readFileSync(path.join(REPO_ROOT, "config.example.env"), "utf8") +
    "\n" +
    fs.readFileSync(path.join(REPO_ROOT, "config.cloud.example.env"), "utf8"),
);
const CHART_VALUES = yaml.load(
  fs.readFileSync(path.join(CHART, "values.yaml"), "utf8"),
);

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The values npm run export-helm-values writes are not rendered: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

// config.example.env, with the values npm start generates for its placeholders.
function installedConfig(changes) {
  const settings = new Map(TEMPLATE);

  for (const [key, value] of settings) {
    if (value.includes("please-change-this")) {
      settings.set(key, `generated-${key.toLowerCase()}-0123456789`);
    }
  }

  for (const key of Object.keys(changes || {})) {
    settings.set(key, changes[key]);
  }

  return settings;
}

function valueAt(values, dotted) {
  return dotted.split(".").reduce((node, part) => {
    return node && typeof node === "object" && part in node
      ? node[part]
      : undefined;
  }, values);
}

function hasPath(values, dotted) {
  let node = values;

  for (const part of dotted.split(".")) {
    if (!node || typeof node !== "object" || !(part in node)) {
      return false;
    }

    node = node[part];
  }

  return true;
}

function carriedKeys(result) {
  return result.carried.map((entry) => {
    return entry.key;
  });
}

function reasonFor(result, key) {
  const entry = result.notCarried.find((item) => {
    return item.key === key;
  });

  return entry ? entry.reason : undefined;
}

// Each side of a setting: itself, or the bundled and external sides of one.
function sidesOf(spec) {
  return spec.store ? [spec.bundled, spec.external] : [spec];
}

describe("every setting of config.example.env", () => {
  test("is carried to the chart, carried in extraEnv, or left behind with the reason", () => {
    const unhandled = [];

    for (const key of TEMPLATE.keys()) {
      const spec = SETTINGS[key];

      if (!spec) {
        unhandled.push(`${key}: not in SETTINGS`);
        continue;
      }

      for (const side of sidesOf(spec)) {
        const handled =
          (typeof side.path === "string" && side.path) ||
          (Array.isArray(side.path) && side.path.length > 0) ||
          side.extraEnv === true ||
          side.clamav === true ||
          (typeof side.reason === "string" && side.reason.length > 20);

        if (!handled) {
          unhandled.push(`${key}: neither a chart value nor a reason`);
        }
      }
    }

    expect(unhandled).toEqual([]);
  });

  test("and no other setting is in SETTINGS: one config.example.env no longer has goes to OTHER_SETTINGS", () => {
    const stale = Object.keys(SETTINGS).filter((key) => {
      return !TEMPLATE.has(key);
    });

    expect(stale).toEqual([]);

    for (const key of Object.keys(OTHER_SETTINGS)) {
      expect({ key, inTemplate: TEMPLATE.has(key) }).toEqual({
        key,
        inTemplate: false,
      });
    }
  });
});

/*
 * The export skips an older name (ALIASES) without a word, because the row of
 * its newer name reads it (fallback). An older name no row reads was dropped
 * unnamed: REDIS_TLS_CERT and REDIS_TLS_KEY were.
 */
describe("Valkey's older names", () => {
  test("are each read by exactly one row, as its fallback, and every fallback is one of them", () => {
    const readers = {};

    for (const table of [SETTINGS, OTHER_SETTINGS]) {
      for (const name of Object.keys(table)) {
        for (const older of table[name].fallback || []) {
          readers[older] = (readers[older] || []).concat(name);
        }
      }
    }

    expect(
      ALIASES.filter((older) => {
        return !readers[older] || readers[older].length !== 1;
      }),
    ).toEqual([]);
    expect(
      Object.keys(readers).filter((older) => {
        return ALIASES.indexOf(older) === -1;
      }),
    ).toEqual([]);
  });
});

describe("the keys OneUptime reads from a file (#12881)", () => {
  test("are those rust/crates/ou-config/src/lib.rs lists", () => {
    const source = fs.readFileSync(
      path.join(REPO_ROOT, "rust/crates/ou-config/src/lib.rs"),
      "utf8",
    );
    const list = source
      .split("pub const SECRETS_READ_FROM_FILES: &[&str] = &[")[1]
      .split("];")[0];
    const names = Array.from(list.matchAll(/"([A-Z0-9_]+)"/g), (match) => {
      return match[1];
    });

    expect(names.length).toBeGreaterThan(10);
    expect(SECRETS_READ_FROM_FILES.slice().sort()).toEqual(names.sort());
  });

  test("a key read only from its file: neither config.env's value nor its placeholder goes across, and both settings say what to do", () => {
    for (const held of ["", "please-change-this-to-random-value"]) {
      const result = exportHelmValues(
        installedConfig({
          ENCRYPTION_SECRET: held,
          ENCRYPTION_SECRET_FILE: "/run/secrets/encryption_secret",
        }),
        TEMPLATE,
      );

      expect(valueAt(result.values, "encryptionSecret")).toBeUndefined();
      expect(carriedKeys(result)).not.toContain("ENCRYPTION_SECRET");
      expect(reasonFor(result, "ENCRYPTION_SECRET")).toContain(
        "/run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names",
      );
      expect(reasonFor(result, "ENCRYPTION_SECRET")).toContain(
        "encryptionSecret",
      );
      expect(reasonFor(result, "ENCRYPTION_SECRET_FILE")).toContain(
        "OneUptime reads ENCRYPTION_SECRET from this file",
      );
    }
  });

  test("a key other containers read from config.env too goes across, and its file is named", () => {
    const result = exportHelmValues(
      installedConfig({
        ONEUPTIME_SECRET: "the-secret-the-ingress-reads",
        ONEUPTIME_SECRET_FILE: "/run/secrets/oneuptime_secret",
        DATABASE_PASSWORD_FILE: "/run/secrets/database_password",
      }),
      TEMPLATE,
    );

    expect(valueAt(result.values, "oneuptimeSecret")).toBe(
      "the-secret-the-ingress-reads",
    );
    expect(reasonFor(result, "ONEUPTIME_SECRET_FILE")).toContain(
      "OneUptime reads ONEUPTIME_SECRET from this file",
    );
    expect(reasonFor(result, "DATABASE_PASSWORD_FILE")).toContain(
      "OneUptime reads DATABASE_PASSWORD from this file",
    );
    // A setting that is no key's file is still one config.example.env does not have.
    expect(
      reasonFor(
        exportHelmValues(
          installedConfig({ APP_TAG_FILE: "/run/secrets/tag" }),
          TEMPLATE,
        ),
        "APP_TAG_FILE",
      ),
    ).toBe("config.example.env has no such setting");
  });
});

describe("the chart values the export writes", () => {
  test("are each one the chart's values.yaml has", () => {
    const paths = new Set([
      "postgresql.enabled",
      "clickhouse.enabled",
      "valkey.enabled",
      "pgbouncer.enabled",
      "clamav.enabled",
      "clamav.host",
      "extraEnv",
    ]);

    for (const spec of Object.values(SETTINGS)) {
      for (const side of sidesOf(spec)) {
        for (const dotted of [].concat(side.path || [])) {
          paths.add(dotted);
        }

        for (const dotted of Object.keys(side.also || {})) {
          paths.add(dotted);
        }
      }
    }

    const missing = Array.from(paths).filter((dotted) => {
      return !hasPath(CHART_VALUES, dotted);
    });

    expect(missing).toEqual([]);
  });
});

describe("what the export carries", () => {
  test("from an install that changed nothing: the address, the keys and the probe's name, and why the other keys stay", () => {
    const result = exportHelmValues(installedConfig(), TEMPLATE);

    expect(carriedKeys(result).sort()).toEqual(
      [
        "CLICKHOUSE_PASSWORD",
        "DATABASE_PASSWORD",
        "ENCRYPTION_SECRET",
        "GLOBAL_PROBE_1_DESCRIPTION",
        "GLOBAL_PROBE_1_KEY",
        "GLOBAL_PROBE_1_NAME",
        "GLOBAL_RUNNER_KEY",
        "HOST",
        "HTTP_PROTOCOL",
        "ONEUPTIME_SECRET",
        "REGISTER_PROBE_KEY",
        "VALKEY_PASSWORD",
      ].sort(),
    );
    expect(
      result.notCarried.map((entry) => {
        return entry.key;
      }),
    ).toEqual(["GLOBAL_PROBE_2_KEY", "ONEUPTIME_SETUP_TOKEN"]);
    expect(result.values).toEqual({
      host: "localhost",
      httpProtocol: "http",
      oneuptimeSecret: "generated-oneuptime_secret-0123456789",
      registerProbeKey: "generated-register_probe_key-0123456789",
      postgresql: {
        auth: { postgresPassword: "generated-database_password-0123456789" },
      },
      clickhouse: {
        auth: { password: "generated-clickhouse_password-0123456789" },
      },
      valkey: { auth: { password: "generated-valkey_password-0123456789" } },
      encryptionSecret: "generated-encryption_secret-0123456789",
      probes: {
        one: {
          key: "generated-global_probe_1_key-0123456789",
          name: "Probe-1",
          description: "Global probe to monitor oneuptime resources",
        },
      },
      globalRunner: { key: "generated-global_runner_key-0123456789" },
    });
    expect(result.unchanged).toBe(TEMPLATE.size - 14);
  });

  test("names a key still at its placeholder, a setting emptied and one config.example.env does not have", () => {
    const settings = installedConfig({
      ENCRYPTION_SECRET: TEMPLATE.get("ENCRYPTION_SECRET"),
      // One config.example.env sets: VAPID_SUBJECT ships empty since #12843.
      PUSH_NOTIFICATION_RELAY_URL: "",
      SOMETHING_OF_MY_OWN: "1",
      ENCRYPTION_SECRET_PREVIOUS: "the-old-key",
    });
    const result = exportHelmValues(settings, TEMPLATE);

    expect(reasonFor(result, "ENCRYPTION_SECRET")).toMatch(/placeholder/);
    expect(result.values.encryptionSecret).toBeUndefined();
    expect(reasonFor(result, "PUSH_NOTIFICATION_RELAY_URL")).toMatch(
      /^empty in config.env/,
    );
    expect(hasPath(result.values, "pushNotification.relayUrl")).toBe(false);
    expect(reasonFor(result, "SOMETHING_OF_MY_OWN")).toBe(
      "config.example.env has no such setting",
    );
    expect(reasonFor(result, "ENCRYPTION_SECRET_PREVIOUS")).toMatch(
      /npm run rotate-encryption-secret -- --apply/,
    );
    expect(
      reasonFor(
        exportHelmValues(
          installedConfig({
            ENCRYPTION_SECRET_PREVIOUS_FILE:
              "/run/secrets/encryption_secret_previous",
          }),
          TEMPLATE,
        ),
        "ENCRYPTION_SECRET_PREVIOUS_FILE",
      ),
    ).toMatch(/npm run rotate-encryption-secret -- --apply/);
  });

  /*
   * #12843: VAPID_SUBJECT ships empty, which OneUptime reads as https:// and
   * HOST, as the chart's vapid.subject does: an install that kept it as
   * shipped has nothing to carry over, and nothing to be told about it.
   */
  test("VAPID_SUBJECT as config.example.env ships it, empty, is the chart's default too", () => {
    const result = exportHelmValues(
      installedConfig({ VAPID_SUBJECT: "" }),
      TEMPLATE,
    );

    expect(TEMPLATE.get("VAPID_SUBJECT")).toBe("");
    expect(reasonFor(result, "VAPID_SUBJECT")).toBeUndefined();
    expect(hasPath(result.values, "vapid.subject")).toBe(false);
  });

  /*
   * #13082: a config.env made before #12843 holds the support desk's
   * address config.example.env shipped, which npm run update moves on its
   * own. Carried, it told the push services on Kubernetes that OneUptime's
   * support desk ran the server again.
   */
  test("VAPID_SUBJECT at the support desk's address an older config.example.env shipped is left to the chart's default, and named with why (#13082)", () => {
    const result = exportHelmValues(
      installedConfig({ VAPID_SUBJECT: "mailto:support@oneuptime.com" }),
      TEMPLATE,
    );

    expect(hasPath(result.values, "vapid.subject")).toBe(false);
    expect(carriedKeys(result)).not.toContain("VAPID_SUBJECT");
    expect(reasonFor(result, "VAPID_SUBJECT")).toBe(
      "mailto:support@oneuptime.com, the default up to OneUptime 18.4.0, which npm run update changes on its own, so the chart's default applies: the push services that deliver browser notifications are given this server's own address, https:// and HOST, to reach you on, not OneUptime's support desk. To keep mailto:support@oneuptime.com, add ONEUPTIME_KEEP_OLD_DEFAULTS=VAPID_SUBJECT to config.env and export again",
    );
    expect(result.toDecide).toEqual([]);
  });

  test("every old default npm run update moves on its own is left to the chart's default; a value no release shipped is yours, and carried (#13082)", () => {
    const old = exportHelmValues(
      installedConfig({
        TELEMETRY_WAIT_FOR_ASYNC_INSERT: "false",
        LOG_LEVEL: "ERROR",
      }),
      TEMPLATE,
    );

    expect(hasPath(old.values, "telemetryWaitForAsyncInsert")).toBe(false);
    expect(hasPath(old.values, "logLevel")).toBe(false);
    expect(reasonFor(old, "TELEMETRY_WAIT_FOR_ASYNC_INSERT")).toMatch(
      /^false, the default up to OneUptime 18\.0\.0, which npm run update changes on its own, so the chart's default applies: ClickHouse acknowledges telemetry/,
    );
    expect(reasonFor(old, "LOG_LEVEL")).toMatch(
      /^ERROR, the default up to OneUptime 18\.4\.0, which npm run update/,
    );

    const yours = exportHelmValues(
      installedConfig({ LOG_LEVEL: "WARN" }),
      TEMPLATE,
    );

    expect(yours.values.logLevel).toBe("WARN");
    expect(reasonFor(yours, "LOG_LEVEL")).toBeUndefined();
  });

  test("an old default ONEUPTIME_KEEP_OLD_DEFAULTS names, or that npm run update changed before, is yours, and carried (#13082)", () => {
    const kept = exportHelmValues(
      installedConfig({
        VAPID_SUBJECT: "mailto:support@oneuptime.com",
        LOG_LEVEL: "ERROR",
        ONEUPTIME_KEEP_OLD_DEFAULTS: "VAPID_SUBJECT",
      }),
      TEMPLATE,
    );

    expect(kept.values.vapid).toEqual({
      subject: "mailto:support@oneuptime.com",
    });
    // The one it does not name is left, and how to keep it said with the setting there already.
    expect(hasPath(kept.values, "logLevel")).toBe(false);
    expect(reasonFor(kept, "LOG_LEVEL")).toMatch(
      /To keep ERROR, add LOG_LEVEL to ONEUPTIME_KEEP_OLD_DEFAULTS in config\.env and export again$/,
    );
    expect(reasonFor(kept, "ONEUPTIME_KEEP_OLD_DEFAULTS")).toBe(
      "npm run update and npm run doctor read it, and Kubernetes runs neither: each old default it names is carried as a value of yours",
    );
    expect(
      exportHelmValues(
        installedConfig({
          VAPID_SUBJECT: "mailto:support@oneuptime.com",
          ONEUPTIME_KEEP_OLD_DEFAULTS: "true",
        }),
        TEMPLATE,
      ).values.vapid,
    ).toEqual({ subject: "mailto:support@oneuptime.com" });

    // Set back by hand after npm run update changed it: the comment above it says so.
    const settings = installedConfig({
      VAPID_SUBJECT: "mailto:support@oneuptime.com",
    });
    const contents = Array.from(settings)
      .map((setting) => {
        return `${setting[0] === "VAPID_SUBJECT" ? "# npm run update to 18.4.0 changed VAPID_SUBJECT from mailto:support@oneuptime.com:\n" : ""}${setting[0]}=${setting[1]}`;
      })
      .join("\n");

    expect(exportHelmValues(settings, TEMPLATE, contents).values.vapid).toEqual(
      { subject: "mailto:support@oneuptime.com" },
    );
  });

  test("an old default npm run update leaves for you to decide is carried, and named with why (#13082)", () => {
    const result = exportHelmValues(
      installedConfig({
        SESSION_REPLAY_ENABLED_BY_DEFAULT: "true",
        GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY: "4",
      }),
      TEMPLATE,
    );

    expect(result.values.extraEnv).toContainEqual({
      name: "SESSION_REPLAY_ENABLED_BY_DEFAULT",
      value: "true",
    });
    expect(result.values.probes.one.syntheticMonitorMaxConcurrency).toBe(4);
    expect(
      result.toDecide.map((entry) => {
        return [entry.key, entry.value, entry.entry.lastShippedIn];
      }),
    ).toEqual([
      ["GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY", "4", "18.4.0"],
      ["SESSION_REPLAY_ENABLED_BY_DEFAULT", "true", "18.0.0"],
    ]);

    const said = describeExport(result, "values.yaml", "config.env");

    expect(said).toContain(
      "\nCarried over at a default an older OneUptime shipped, which npm run update leaves for you to decide:\n",
    );
    expect(said).toMatch(
      / {2}SESSION_REPLAY_ENABLED_BY_DEFAULT +true, the default up to OneUptime 18\.0\.0\. OneUptime ships false now: session replay is off for every project until you turn it on/,
    );
    expect(said).toMatch(
      / {2}GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY +4, the default up to OneUptime 18\.4\.0\. OneUptime ships it empty now: probe-1 fits/,
    );
    expect(said).toContain(
      "To take OneUptime's default, take the setting out of values.yaml. To keep yours, name it in ONEUPTIME_KEEP_OLD_DEFAULTS in config.env, and it is not named here again.",
    );
    expect(
      describeExport(
        exportHelmValues(installedConfig(), TEMPLATE),
        "values.yaml",
        "config.env",
      ),
    ).not.toContain("leaves for you to decide");
  });

  test("a PostgreSQL, ClickHouse and Valkey of your own go to the chart's external values, every setting of them, with the chart's own off", () => {
    const result = exportHelmValues(
      installedConfig({
        DATABASE_HOST: "db.example.com",
        DATABASE_PASSWORD: "db-password",
        DATABASE_SSL_CA: "LS0tCA==",
        CLICKHOUSE_HOST: "ch.example.com",
        VALKEY_HOST: "cache.example.com",
        VALKEY_APPEND_ONLY: "yes",
      }),
      TEMPLATE,
    );

    expect(result.values.postgresql).toEqual({ enabled: false });
    /*
     * The certificate check as config.env has it, at config.example.env's
     * value too: left empty with a CA, the chart checks on a new helm
     * install only, and not under helm template (#13107).
     */
    expect(result.values.externalPostgres).toEqual({
      password: "db-password",
      port: 5432,
      username: "postgres",
      database: "oneuptimedb",
      host: "db.example.com",
      ssl: { ca: "LS0tCA==", enabled: true, verify: true },
    });
    expect(result.values.clickhouse).toEqual({ enabled: false });
    expect(result.values.externalClickhouse).toEqual({
      password: "generated-clickhouse_password-0123456789",
      username: "default",
      database: "oneuptime",
      host: "ch.example.com",
      port: 8123,
    });
    expect(result.values.valkey).toEqual({ enabled: false });
    expect(result.values.externalValkey).toEqual({
      password: "generated-valkey_password-0123456789",
      host: "cache.example.com",
      port: 6379,
      database: 0,
      username: "default",
    });
    expect(reasonFor(result, "VALKEY_APPEND_ONLY")).toMatch(
      /Valkey Docker Compose runs/,
    );
  });

  /*
   * TLS with no CA, and whether PostgreSQL's certificate is checked, are the
   * chart's own values (#12856): not extraEnv, which would give the pods
   * DATABASE_SSL_REJECT_UNAUTHORIZED beside the chart's.
   */
  test("TLS to a PostgreSQL and a Valkey of your own goes to the chart's TLS values, the certificate check too", () => {
    const result = exportHelmValues(
      installedConfig({
        DATABASE_HOST: "db.example.com",
        DATABASE_SSL_ENABLED: "true",
        DATABASE_SSL_REJECT_UNAUTHORIZED: "true",
        VALKEY_HOST: "cache.example.com",
        VALKEY_TLS_ENABLED: "true",
      }),
      TEMPLATE,
    );

    expect(result.values.externalPostgres.ssl).toEqual({
      verify: true,
      enabled: true,
    });
    expect(result.values.externalValkey.tls).toEqual({ enabled: true });
    expect(result.values.extraEnv).toBeUndefined();

    // Valkey's older name, where the new one is empty.
    const older = exportHelmValues(
      installedConfig({
        VALKEY_HOST: "cache.example.com",
        REDIS_TLS_ENABLED: "true",
      }),
      TEMPLATE,
    );

    expect(older.values.externalValkey.tls).toEqual({ enabled: true });
    expect(reasonFor(older, "REDIS_TLS_ENABLED")).toBeUndefined();
  });

  /*
   * config.example.env has none of these settings, so the test sets them:
   * Docker Compose hands each to OneUptime, and the chart has a value for
   * each. They were named as settings config.example.env does not know.
   */
  const CLICKHOUSE_AND_VALKEY_TLS = [
    "CLICKHOUSE_IS_HOST_HTTPS",
    "CLICKHOUSE_TLS_ENABLED",
    "CLICKHOUSE_TLS_CA",
    "CLICKHOUSE_TLS_CERT",
    "CLICKHOUSE_TLS_KEY",
    "VALKEY_TLS_CERT",
    "VALKEY_TLS_KEY",
  ];

  test("HTTPS and TLS to a ClickHouse of your own, and the client certificate of a Valkey of your own, go to the chart's TLS values, which config.example.env has no settings for", () => {
    const result = exportHelmValues(
      installedConfig({
        CLICKHOUSE_HOST: "ch.example.com",
        CLICKHOUSE_IS_HOST_HTTPS: "true",
        CLICKHOUSE_TLS_ENABLED: "true",
        CLICKHOUSE_TLS_CA: "clickhouse-ca",
        CLICKHOUSE_TLS_CERT: "clickhouse-cert",
        CLICKHOUSE_TLS_KEY: "clickhouse-key",
        VALKEY_HOST: "cache.example.com",
        VALKEY_TLS_CA: "valkey-ca",
        VALKEY_TLS_CERT: "valkey-cert",
        VALKEY_TLS_KEY: "valkey-key",
      }),
      TEMPLATE,
    );

    expect(result.values.externalClickhouse.isHostHttps).toBe(true);
    expect(result.values.externalClickhouse.tls).toEqual({
      enabled: true,
      ca: "clickhouse-ca",
      cert: "clickhouse-cert",
      key: "clickhouse-key",
    });
    expect(result.values.externalValkey.tls).toEqual({
      ca: "valkey-ca",
      cert: "valkey-cert",
      key: "valkey-key",
      enabled: true,
    });
    expect(carriedKeys(result)).toEqual(
      expect.arrayContaining(CLICKHOUSE_AND_VALKEY_TLS),
    );

    for (const key of CLICKHOUSE_AND_VALKEY_TLS) {
      expect({ key, reason: reasonFor(result, key) }).toEqual({
        key,
        reason: undefined,
      });
    }

    expect(result.values.extraEnv).toBeUndefined();
  });

  // The chart gives the pods a CA, certificate or key only while tls.enabled is on.
  test("a ClickHouse CA, certificate or key turns the chart's ClickHouse TLS on by itself, and HTTPS alone stays HTTPS alone", () => {
    for (const [key, at] of [
      ["CLICKHOUSE_TLS_CA", "ca"],
      ["CLICKHOUSE_TLS_CERT", "cert"],
      ["CLICKHOUSE_TLS_KEY", "key"],
    ]) {
      const result = exportHelmValues(
        installedConfig({ CLICKHOUSE_HOST: "ch.example.com", [key]: "pem" }),
        TEMPLATE,
      );

      expect({ key, tls: result.values.externalClickhouse.tls }).toEqual({
        key,
        tls: { [at]: "pem", enabled: true },
      });
    }

    const https = exportHelmValues(
      installedConfig({
        CLICKHOUSE_HOST: "ch.example.com",
        CLICKHOUSE_IS_HOST_HTTPS: "true",
      }),
      TEMPLATE,
    );

    expect(https.values.externalClickhouse.isHostHttps).toBe(true);
    expect(https.values.externalClickhouse.tls).toBeUndefined();
  });

  /*
   * OneUptime turns a datastore's TLS on for a CA, or a certificate and its
   * key, whatever *_TLS_ENABLED says, so a false beside one, before or after
   * it in config.env, never turns the chart's TLS off: the chart would then
   * give the pods neither the CA nor TLS.
   */
  test("*_TLS_ENABLED=false beside a CA or a client certificate leaves the chart's TLS on, wherever config.env lists it", () => {
    const result = exportHelmValues(
      installedConfig({
        DATABASE_HOST: "db.example.com",
        DATABASE_SSL_CA: "postgres-ca",
        DATABASE_SSL_ENABLED: "false",
        CLICKHOUSE_HOST: "ch.example.com",
        CLICKHOUSE_TLS_CA: "clickhouse-ca",
        CLICKHOUSE_TLS_ENABLED: "false",
        VALKEY_HOST: "cache.example.com",
        VALKEY_TLS_CA: "valkey-ca",
        VALKEY_TLS_ENABLED: "false",
      }),
      TEMPLATE,
    );

    // And config.example.env's certificate check, which the export always carries (#13107).
    expect(result.values.externalPostgres.ssl).toEqual({
      ca: "postgres-ca",
      enabled: true,
      verify: true,
    });
    expect(result.values.externalClickhouse.tls).toEqual({
      ca: "clickhouse-ca",
      enabled: true,
    });
    expect(result.values.externalValkey.tls).toEqual({
      ca: "valkey-ca",
      enabled: true,
    });

    // False with nothing beside it is carried as false.
    const off = exportHelmValues(
      installedConfig({
        CLICKHOUSE_HOST: "ch.example.com",
        CLICKHOUSE_TLS_ENABLED: "false",
        CLICKHOUSE_IS_HOST_HTTPS: "false",
      }),
      TEMPLATE,
    );

    expect(off.values.externalClickhouse.tls).toEqual({ enabled: false });
    expect(off.values.externalClickhouse.isHostHttps).toBe(false);
  });

  test("Valkey's client certificate under its older names, REDIS_TLS_CERT and REDIS_TLS_KEY, goes across too, and is never named as unknown", () => {
    const older = exportHelmValues(
      installedConfig({
        VALKEY_HOST: "cache.example.com",
        REDIS_TLS_CERT: "older-cert",
        REDIS_TLS_KEY: "older-key",
      }),
      TEMPLATE,
    );

    expect(older.values.externalValkey.tls).toEqual({
      cert: "older-cert",
      key: "older-key",
      enabled: true,
    });
    expect(carriedKeys(older)).toEqual(
      expect.arrayContaining(["VALKEY_TLS_CERT", "VALKEY_TLS_KEY"]),
    );
    expect(
      older.notCarried.filter((entry) => {
        return /^(REDIS|VALKEY)_TLS_/.test(entry.key);
      }),
    ).toEqual([]);

    // Where both are set, the new name, as OneUptime reads them.
    const both = exportHelmValues(
      installedConfig({
        VALKEY_HOST: "cache.example.com",
        REDIS_TLS_CERT: "older-cert",
        VALKEY_TLS_CERT: "new-cert",
      }),
      TEMPLATE,
    );

    expect(both.values.externalValkey.tls).toEqual({
      cert: "new-cert",
      enabled: true,
    });
    expect(
      carriedKeys(both).filter((key) => {
        return key === "VALKEY_TLS_CERT";
      }),
    ).toEqual(["VALKEY_TLS_CERT"]);
  });

  test("with the chart's own ClickHouse and Valkey, their TLS settings stay behind, each with why", () => {
    const result = exportHelmValues(
      installedConfig({
        CLICKHOUSE_IS_HOST_HTTPS: "true",
        CLICKHOUSE_TLS_ENABLED: "true",
        CLICKHOUSE_TLS_CA: "clickhouse-ca",
        CLICKHOUSE_TLS_CERT: "clickhouse-cert",
        CLICKHOUSE_TLS_KEY: "clickhouse-key",
        VALKEY_TLS_CERT: "valkey-cert",
        REDIS_TLS_KEY: "older-key",
      }),
      TEMPLATE,
    );

    for (const key of CLICKHOUSE_AND_VALKEY_TLS) {
      expect({ key, reason: reasonFor(result, key) }).toEqual({
        key,
        reason: key.startsWith("CLICKHOUSE_")
          ? "the chart's ClickHouse has its own"
          : "the chart's Valkey has its own",
      });
    }

    expect(result.values.externalClickhouse).toBeUndefined();
    expect(result.values.externalValkey).toBeUndefined();
  });

  test("POSTGRES_VERSION goes to postgresql.image.tag for the bundled PostgreSQL, and POSTGRES_VOLUME stays behind (#13257)", () => {
    const bundled = exportHelmValues(
      installedConfig({
        POSTGRES_VERSION: "17",
        POSTGRES_VOLUME: "postgres-17",
      }),
      TEMPLATE,
    );

    expect(bundled.values.postgresql.image).toEqual({ tag: "17" });
    expect(carriedKeys(bundled)).toContain("POSTGRES_VERSION");
    expect(reasonFor(bundled, "POSTGRES_VOLUME")).toContain(
      "postgresql.primary.persistence",
    );

    const external = exportHelmValues(
      installedConfig({
        DATABASE_HOST: "db.example.com",
        POSTGRES_VERSION: "17",
        POSTGRES_VOLUME: "postgres-17",
      }),
      TEMPLATE,
    );

    expect(external.values.postgresql).toEqual({ enabled: false });
    expect(reasonFor(external, "POSTGRES_VERSION")).toContain(
      "postgresql.primary.configuration",
    );
    expect(reasonFor(external, "POSTGRES_VOLUME")).toContain(
      "postgresql.primary.persistence",
    );
  });

  // The size of PostgreSQL's disk, for OneUptime Health (#12766).
  test("a PostgreSQL disk's size goes to externalPostgres.volumeSize as written; the chart tells its own PostgreSQL's", () => {
    const yours = exportHelmValues(
      installedConfig({
        DATABASE_HOST: "db.example.com",
        POSTGRES_VOLUME_SIZE_BYTES: "500Gi",
      }),
      TEMPLATE,
    );

    expect(valueAt(yours.values, "externalPostgres.volumeSize")).toBe("500Gi");

    const own = exportHelmValues(
      installedConfig({ POSTGRES_VOLUME_SIZE_BYTES: "500G" }),
      TEMPLATE,
    );

    expect(valueAt(own.values, "externalPostgres.volumeSize")).toBeUndefined();
    expect(reasonFor(own, "POSTGRES_VOLUME_SIZE_BYTES")).toContain(
      "postgresql.primary.persistence.size",
    );

    const unread = exportHelmValues(
      installedConfig({
        DATABASE_HOST: "db.example.com",
        POSTGRES_VOLUME_SIZE_BYTES: "500 GB",
      }),
      TEMPLATE,
    );

    expect(
      valueAt(unread.values, "externalPostgres.volumeSize"),
    ).toBeUndefined();
    expect(reasonFor(unread, "POSTGRES_VOLUME_SIZE_BYTES")).toContain(
      "is not a size the chart reads",
    );
  });

  test("the scale overlay's PgBouncer turns on the chart's, in front of the database behind it", () => {
    const own = exportHelmValues(
      installedConfig({ DATABASE_HOST: "pgbouncer", DATABASE_PORT: "6432" }),
      TEMPLATE,
    );

    expect(own.values.pgbouncer).toEqual({ enabled: true });
    expect(own.values.postgresql).toEqual({
      auth: { postgresPassword: "generated-database_password-0123456789" },
    });
    expect(own.values.externalPostgres).toBeUndefined();

    const yours = exportHelmValues(
      installedConfig({
        DATABASE_HOST: "pgbouncer",
        DATABASE_PORT: "6432",
        PGBOUNCER_BACKEND_HOST: "db.example.com",
        PGBOUNCER_POOL_MODE: "session",
      }),
      TEMPLATE,
    );

    expect(yours.values.pgbouncer).toEqual({
      enabled: true,
      poolMode: "session",
    });
    expect(yours.values.postgresql).toEqual({ enabled: false });
    expect(valueAt(yours.values, "externalPostgres.host")).toBe(
      "db.example.com",
    );
    expect(valueAt(yours.values, "externalPostgres.port")).toBe(5432);
  });

  test("ClamAV: Docker Compose's own becomes the chart's own, a clamd of yours stays yours", () => {
    expect(
      exportHelmValues(
        installedConfig({
          CLAMAV_HOST: "clamav",
          CLAMAV_PRIVATE_MIRROR: "https://clamav-mirror.internal.gov",
          CLAMAV_DISABLE_FRESHCLAM: "true",
        }),
        TEMPLATE,
      ).values.clamav,
    ).toEqual({
      enabled: true,
      privateMirror: "https://clamav-mirror.internal.gov",
      disableFreshclam: true,
    });
    expect(
      exportHelmValues(
        installedConfig({ CLAMAV_HOST: "clamd.internal", CLAMAV_PORT: "3311" }),
        TEMPLATE,
      ).values.clamav,
    ).toEqual({ host: "clamd.internal", port: 3311 });
  });

  test("the probe's proxy: GLOBAL_PROBE_1_PROXY_URL fills what the HTTP and HTTPS settings leave empty, as Docker Compose reads them", () => {
    const both = exportHelmValues(
      installedConfig({ GLOBAL_PROBE_1_PROXY_URL: "http://proxy:3128" }),
      TEMPLATE,
    );

    expect(valueAt(both.values, "probes.one.proxy")).toEqual({
      httpProxyUrl: "http://proxy:3128",
      httpsProxyUrl: "http://proxy:3128",
    });

    const one = exportHelmValues(
      installedConfig({
        GLOBAL_PROBE_1_HTTP_PROXY_URL: "http://web-proxy:3128",
        GLOBAL_PROBE_1_PROXY_URL: "http://proxy:3128",
      }),
      TEMPLATE,
    );

    expect(valueAt(one.values, "probes.one.proxy")).toEqual({
      httpProxyUrl: "http://web-proxy:3128",
      httpsProxyUrl: "http://proxy:3128",
    });
  });

  test("Valkey's older names are read where the new ones are empty, and never named as unknown", () => {
    const settings = installedConfig({
      VALKEY_HOST: "",
      VALKEY_PASSWORD: "",
      REDIS_HOST: "cache.example.com",
      REDIS_PASSWORD: "cache-password",
    });
    const result = exportHelmValues(settings, TEMPLATE);

    expect(valueAt(result.values, "externalValkey.host")).toBe(
      "cache.example.com",
    );
    expect(valueAt(result.values, "externalValkey.password")).toBe(
      "cache-password",
    );
    expect(
      result.notCarried.filter((entry) => {
        return entry.key.startsWith("REDIS_");
      }),
    ).toEqual([]);
  });

  test("the edition goes across, the release does not: the chart's version picks the images", () => {
    expect(
      exportHelmValues(
        installedConfig({ APP_TAG: "enterprise-release" }),
        TEMPLATE,
      ).values.image,
    ).toEqual({ type: "enterprise-edition" });

    const pinned = exportHelmValues(
      installedConfig({ APP_TAG: "18.4.0" }),
      TEMPLATE,
    );

    expect(pinned.values.image).toBeUndefined();
    expect(reasonFor(pinned, "APP_TAG")).toMatch(/chart's version/);
  });

  test("each value becomes what the chart reads, and one it cannot read is named", () => {
    const result = exportHelmValues(
      installedConfig({
        NGINX_HTTP2: "off",
        VALKEY_APPEND_ONLY: "yes",
        GLOBAL_PROBE_1_SHM_SIZE: "1g",
        POSTGRES_SHM_SIZE: "256m",
        WORKER_CONCURRENCY: "lots",
        DISABLE_SIGNUP: "yes please",
        WATCHED_TABLE_PRICE_IN_USD: "1.5",
      }),
      TEMPLATE,
    );

    expect(valueAt(result.values, "nginx.http2")).toBe(false);
    expect(valueAt(result.values, "valkey.master.persistence.enabled")).toBe(
      true,
    );
    expect(
      valueAt(
        result.values,
        "probes.one.syntheticMonitorSharedMemorySizeLimit",
      ),
    ).toBe("1Gi");
    expect(
      valueAt(result.values, "postgresql.primary.shmVolume.sizeLimit"),
    ).toBe("256Mi");
    expect(
      valueAt(result.values, "billing.watchedTables.pricePerTableInUSD"),
    ).toBe(1.5);
    expect(reasonFor(result, "WORKER_CONCURRENCY")).toBe(
      '"lots" is not a whole number',
    );
    expect(reasonFor(result, "DISABLE_SIGNUP")).toBe(
      '"yes please" is neither true nor false',
    );
  });

  test("fan-in byte caps go to app, worker and telemetryWriter values (#13037)", () => {
    const result = exportHelmValues(
      installedConfig({
        TELEMETRY_FANIN_MAX_BATCH_BYTES: "16777216",
        TELEMETRY_FANIN_MAX_PENDING_BYTES: "67108864",
      }),
      TEMPLATE,
    );

    for (const tier of ["app", "worker", "telemetryWriter"]) {
      expect(
        valueAt(result.values, `${tier}.telemetryFanInMaxBatchBytes`),
      ).toBe(16777216);
      expect(
        valueAt(result.values, `${tier}.telemetryFanInMaxPendingBytes`),
      ).toBe(67108864);
    }

    expect(result.values.extraEnv).toBeUndefined();
    expect(carriedKeys(result)).toEqual(
      expect.arrayContaining([
        "TELEMETRY_FANIN_MAX_BATCH_BYTES",
        "TELEMETRY_FANIN_MAX_PENDING_BYTES",
      ]),
    );
  });

  // Scripts/Settings/Config/NoLongerRead.ts, through SettingRegistry.json's notRead (#14400).
  test("a setting nothing reads any more is not carried, and the export says why", () => {
    const registry = readSettingRegistry();
    const result = exportHelmValues(
      installedConfig({
        TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY: "500",
        INBOUND_EMAIL_PROVIDER: "SendGrid",
        FLUENT_LOGS_CONCURRENCY: "100",
      }),
      TEMPLATE,
    );

    for (const key of [
      "TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY",
      "INBOUND_EMAIL_PROVIDER",
      "FLUENT_LOGS_CONCURRENCY",
    ]) {
      const why = registry.notReadByName.get(key).why;

      expect(TEMPLATE.has(key)).toBe(false);
      expect(reasonFor(result, key)).toBe(
        `nothing in OneUptime reads it any more: ${why}`,
      );
      expect(carriedKeys(result)).not.toContain(key);
    }

    for (const tier of ["app", "worker", "telemetryWriter"]) {
      expect(
        hasPath(
          result.values,
          `${tier}.telemetryFanInMaxBatchRowsSessionReplay`,
        ),
      ).toBe(false);
    }
    expect(hasPath(result.values, "inboundEmail.provider")).toBe(false);
    expect(result.values.extraEnv).toBeUndefined();
  });
});

describe("the file the export writes", () => {
  let workDir;
  let written;

  beforeEach(() => {
    workDir = fs.mkdtempSync(path.join(os.tmpdir(), "export-helm-values-"));
    written = "";
    jest.spyOn(process.stdout, "write").mockImplementation((text) => {
      written += text;
      return true;
    });
    jest.spyOn(process.stderr, "write").mockImplementation((text) => {
      written += text;
      return true;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
    delete process.env.ONEUPTIME_CONFIG_FILE;
    fs.rmSync(workDir, { recursive: true, force: true });
  });

  function writeConfig(settings) {
    const file = path.join(workDir, "config.env");
    const lines = [];

    for (const [key, value] of settings) {
      lines.push(`${key}=${value}`);
    }

    fs.writeFileSync(file, lines.join("\n") + "\n");
    process.env.ONEUPTIME_CONFIG_FILE = file;
  }

  test("is the chart's values exactly, YAML's own syntax in them too, readable by its owner only", () => {
    const tricky = 'a: b #c "d" \\e\u00e9';
    writeConfig(installedConfig({ HELP_AND_SUPPORT_INVITE_MESSAGE: tricky }));
    const output = path.join(workDir, "values.yaml");

    expect(main(["--output", output])).toBe(0);

    const values = yaml.load(fs.readFileSync(output, "utf8"));

    expect(values.helpAndSupport).toEqual({ inviteMessage: tricky });
    expect(values.encryptionSecret).toBe(
      "generated-encryption_secret-0123456789",
    );
    expect(fs.statSync(output).mode & 0o777).toBe(0o600);
    expect(written).toMatch(/Carried over, to the chart value named:/);
    expect(written).toMatch(/ENCRYPTION_SECRET +encryptionSecret/);
    expect(written).toMatch(/Not carried over:\n {2}GLOBAL_PROBE_2_KEY +/);
  });

  test("reads config.env's comments: an old default npm run update changed before, set back since, is carried (#13082)", () => {
    const file = path.join(workDir, "config.env");
    const output = path.join(workDir, "values.yaml");
    const lines = [];

    for (const [key, value] of installedConfig({
      VAPID_SUBJECT: "mailto:support@oneuptime.com",
      LOG_LEVEL: "ERROR",
    })) {
      if (key === "VAPID_SUBJECT") {
        lines.push(
          "# npm run update to 18.4.0 changed VAPID_SUBJECT from mailto:support@oneuptime.com:",
        );
      }

      lines.push(`${key}=${value}`);
    }

    fs.writeFileSync(file, lines.join("\n") + "\n");
    process.env.ONEUPTIME_CONFIG_FILE = file;

    expect(main(["--output", output])).toBe(0);

    const values = yaml.load(fs.readFileSync(output, "utf8"));

    expect(values.vapid).toEqual({ subject: "mailto:support@oneuptime.com" });
    expect(values.logLevel).toBeUndefined();
    expect(written).toMatch(
      / {2}LOG_LEVEL +ERROR, the default up to OneUptime 18\.4\.0, which npm run update changes on its own/,
    );
  });

  test("is not replaced without --force", () => {
    writeConfig(installedConfig());
    const output = path.join(workDir, "values.yaml");
    fs.writeFileSync(output, "mine: true\n");

    expect(main(["--output", output])).toBe(1);
    expect(fs.readFileSync(output, "utf8")).toBe("mine: true\n");
    expect(written).toMatch(/is already there, and is not replaced/);

    expect(main(["--output", output, "--force"])).toBe(0);
    expect(yaml.load(fs.readFileSync(output, "utf8")).host).toBe("localhost");
    expect(fs.statSync(output).mode & 0o777).toBe(0o600);
  });

  test("toYaml writes a list of env entries as Helm reads it", () => {
    expect(
      yaml.load(
        toYaml(
          {
            extraEnv: [
              { name: "A", value: "1" },
              { name: "B", value: "x: y" },
            ],
          },
          0,
        ),
      ),
    ).toEqual({
      extraEnv: [
        { name: "A", value: "1" },
        { name: "B", value: "x: y" },
      ],
    });
  });
});

/*
 * A value of its own for each setting the export carries, different from
 * config.example.env's and one the chart's schema takes.
 */
const OWN_VALUES = {
  HOST: "status.example.com",
  HTTP_PROTOCOL: "https",
  LETS_ENCRYPT_NOTIFICATION_EMAIL: "ops@example.com",
  APP_TAG: "enterprise-release",
  IMAGE_REGISTRY: "registry.example.com:5000/mirror",
  STATUS_PAGE_CNAME_RECORD: "status-cname.example.com",
  DASHBOARD_CNAME_RECORD: "dashboard-cname.example.com",
  // The chart writes letsencrypt for letsEncrypt.enabled, and "true" unless false.
  CUSTOM_DOMAIN_CERTIFICATES: "letsencrypt",
  CUSTOM_DOMAIN_CERTIFICATE_EMAILS: "false",
  LATEST_RELEASE_CHECK_URL: "https://updates.example.com/latest",
  SECURITY_ADVISORIES_CHECK_URL: "https://updates.example.com/advisories",
  SELF_HEARTBEAT_URL: "https://heartbeat.example.com/ping",
  SELF_HEARTBEAT_SECRET: "heartbeat-secret",
  SERVER_PRODUCTS: "monitoring",
  LOG_LEVEL: "WARN",
  APP_LOG_LEVEL: "DEBUG",
  GLOBAL_PROBE_1_LOG_LEVEL: "ERROR",
  GLOBAL_RUNNER_LOG_LEVEL: "DEBUG",
  WORKER_LOG_LEVEL: "ERROR",
  CRITICAL_WORKER_LOG_LEVEL: "ERROR",
  TELEMETRY_WRITER_LOG_LEVEL: "ERROR",
  LOG_FORMAT: "json",
  GLOBAL_EMAIL_SERVER_TYPE: "mailgun",
  GLOBAL_EMAIL_SMTP_TRANSPORT: "microsoft-graph",
  GLOBAL_EMAIL_SMTP_AUTH_TYPE: "oauth",
  GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE: "jwt-bearer",
  GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE: "server-iam-role",
  GLOBAL_EMAIL_MAILGUN_REGION: "eu",
  GLOBAL_EMAIL_FROM_EMAIL: "from@example.com",
  GLOBAL_TWILIO_CALL_VOICE: "Polly.Amy-Neural",
  GLOBAL_TWILIO_USED_FOR: "sms-only",
  MICROSOFT_TEAMS_CLOUD: "gcc-high",
  PGBOUNCER_POOL_MODE: "session",
  // The chart takes "TLSv1.2 TLSv1.3" or "TLSv1.3" (#13473).
  NGINX_SSL_PROTOCOLS: "TLSv1.3",
  SOURCE_MAP_MAX_FILES_PER_REQUEST: "41",
  INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR: "33",
  INCOMING_REQUEST_MAX_REQUESTS_PER_JOB: "77",
  TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT: "70",
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: "134217728",
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_DISK_BYTES: "536870912",
  GLOBAL_PROBE_1_SHM_SIZE: "768m",
  GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE: "false",
  GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED: "false",
  GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED: "false",
  GLOBAL_PROBE_1_SEND_RECENT_LOGS: "false",
  POSTGRES_SHM_SIZE: "2g",
  VALKEY_MAX_MEMORY: "700mb",
  ACME_DIRECTORY_URL: "https://ca.example.com/acme/acme/directory",
  ACME_DNS_PROVIDER: "cloudflare",
  CLAMAV_HOST: "clamd.example.com",
  OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT: "https://otlp.example.com",
  OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY: "delta",
  PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT:
    "https://otlp-browser.example.com",
  VAPID_SUBJECT: "mailto:push@example.com",
  PUSH_NOTIFICATION_RELAY_URL: "https://relay.example.com/send",
  SUBSCRIPTION_PLAN_BASIC: "Basic,pm1,py1,0,0,1,0",
  SUBSCRIPTION_PLAN_GROWTH: "Growth,pm2,py2,0,0,2,14",
  SUBSCRIPTION_PLAN_SCALE: "Scale,pm3,py3,0,0,3,0",
  SUBSCRIPTION_PLAN_ENTERPRISE: "Enterprise,pm4,py4,-1,-1,4,14",
  ANALYTICS_HOST: "https://analytics.example.com",
  E2E_TEST_STATUS_PAGE_URL: "https://status-e2e.example.com",
  E2E_TESTS_FAILED_WEBHOOK_URL: "https://hooks.example.com/e2e",
  OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL: "https://hooks.example.com/deploy",
  MARKETING_WEBHOOK_URL: "https://hooks.example.com/marketing",
};

// A PostgreSQL, a ClickHouse and a Valkey of your own.
const EXTERNAL_DATASTORES = {
  DATABASE_HOST: "db.example.com",
  DATABASE_PORT: "6543",
  DATABASE_USERNAME: "dbuser",
  DATABASE_NAME: "dbname",
  CLICKHOUSE_HOST: "ch.example.com",
  CLICKHOUSE_PORT: "8443",
  CLICKHOUSE_USER: "chuser",
  CLICKHOUSE_DATABASE: "chdb",
  VALKEY_HOST: "cache.example.com",
  VALKEY_PORT: "6380",
  VALKEY_DB: "3",
  VALKEY_USERNAME: "cacheuser",
};

/*
 * Their settings config.example.env leaves out, which the export carries
 * (OTHER_SETTINGS): HTTPS and TLS to the ClickHouse, a client certificate
 * for each.
 */
const EXTERNAL_DATASTORES_BEYOND_TEMPLATE = {
  CLICKHOUSE_IS_HOST_HTTPS: "true",
  CLICKHOUSE_TLS_ENABLED: "true",
  CLICKHOUSE_TLS_CA: "own-clickhouse-tls-ca",
  CLICKHOUSE_TLS_CERT: "own-clickhouse-tls-cert",
  CLICKHOUSE_TLS_KEY: "own-clickhouse-tls-key",
  VALKEY_TLS_CERT: "own-valkey-tls-cert",
  VALKEY_TLS_KEY: "own-valkey-tls-key",
};

function sampleConfig(external) {
  const settings = installedConfig({
    LETS_ENCRYPT_ACCOUNT_KEY: generateLetsEncryptAccountKey(),
  });
  let count = 0;

  for (const [key, shipped] of TEMPLATE) {
    const spec = SETTINGS[key];
    count++;

    if (key in OWN_VALUES) {
      settings.set(key, OWN_VALUES[key]);
      continue;
    }

    if (external && key in EXTERNAL_DATASTORES) {
      settings.set(key, EXTERNAL_DATASTORES[key]);
      continue;
    }

    const side = spec.store ? spec[external ? "external" : "bundled"] : spec;

    if (side.reason || key === "LETS_ENCRYPT_ACCOUNT_KEY") {
      continue;
    }

    if (settings.get(key) !== shipped) {
      continue;
    }

    const as = side.as ? side.as.name : "asString";
    const own = {
      asBoolean: shipped === "true" ? "false" : "true",
      asInteger: String(1000 + count),
      /*
       * Never ending in 0: the chart writes 0.40 as 0.4, and a setting added
       * to config.example.env moves every count after it.
       */
      asNumber: `0.${10 + (count % 89)}1`,
      asOnOff: "off",
      asYesNo: "yes",
      asSize: "768m",
      // In bytes: the pods are told the size in bytes (#12766).
      asDiskSize: String(1000 + count),
      asEdition: "true",
    }[as];

    settings.set(key, own || `own-${key.toLowerCase().replace(/_/g, "-")}`);
  }

  if (external) {
    for (const key of Object.keys(EXTERNAL_DATASTORES_BEYOND_TEMPLATE)) {
      settings.set(key, EXTERNAL_DATASTORES_BEYOND_TEMPLATE[key]);
    }
  } else {
    settings.set("POSTGRES_VERSION", "17");
  }

  return settings;
}

/*
 * Where a value shows when it does not reach the pods as an env entry of its
 * own name: another name (in the named workload), or text the chart writes.
 */
const WHERE = {
  GLOBAL_PROBE_1_KEY: { env: "PROBE_KEY", workload: "probe-one" },
  APP_TAG: { env: "IS_ENTERPRISE_EDITION", value: "true" },
  // In front of every image, as the compose files put it (#12978).
  IMAGE_REGISTRY: { text: (value) => `image: ${value}/oneuptime/app:` },
  DISABLE_TELEMETRY_FOR_APP: { env: "DISABLE_TELEMETRY", workload: "app" },
  // The probe and the Runner are given DISABLE_TELEMETRY only when it is true.
  DISABLE_TELEMETRY_FOR_PROBE: {
    env: "DISABLE_TELEMETRY",
    workload: "probe-one",
    absentIs: "false",
  },
  DISABLE_TELEMETRY_FOR_INGRESS: {
    env: "DISABLE_TELEMETRY",
    workload: "nginx",
  },
  DISABLE_TELEMETRY_FOR_RUNNER: {
    env: "DISABLE_TELEMETRY",
    workload: "global-runner",
    absentIs: "false",
  },
  VALKEY_MAX_MEMORY: { text: () => "\n    maxmemory 700mb\n" },
  VALKEY_APPEND_ONLY: { text: () => "\n    appendonly yes\n" },
  POSTGRES_SHM_SIZE: { text: () => "sizeLimit: 2Gi\n" },
  POSTGRES_VERSION: { text: (value) => `postgres:${value}` },
  PGBOUNCER_POOL_MODE: { text: (value) => `pool_mode = ${value}\n` },
  PGBOUNCER_MAX_CLIENT_CONN: {
    text: (value) => `max_client_conn = ${value}\n`,
  },
  PGBOUNCER_DEFAULT_POOL_SIZE: {
    text: (value) => `default_pool_size = ${value}\n`,
  },
  PGBOUNCER_MAX_DB_CONNECTIONS: {
    text: (value) => `max_db_connections = ${value}\n`,
  },
  PGBOUNCER_SERVER_IDLE_TIMEOUT: {
    text: (value) => `server_idle_timeout = ${value}\n`,
  },
  PGBOUNCER_QUERY_WAIT_TIMEOUT: {
    text: (value) => `query_wait_timeout = ${value}\n`,
  },
  GLOBAL_PROBE_1_NAME: { env: "PROBE_NAME", workload: "probe-one" },
  GLOBAL_PROBE_1_DESCRIPTION: {
    env: "PROBE_DESCRIPTION",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_MONITORING_WORKERS: {
    env: "PROBE_MONITORING_WORKERS",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT: {
    env: "PROBE_MONITOR_FETCH_LIMIT",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY: {
    env: "PROBE_NETWORK_DEVICE_POLL_CONCURRENCY",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_SNMP_GET_CHUNK_SIZE: {
    env: "PROBE_SNMP_GET_CHUNK_SIZE",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS: {
    env: "PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY: {
    env: "PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: {
    env: "PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_DISK_BYTES: {
    env: "PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_SHM_SIZE: { text: () => 'sizeLimit: "768Mi"\n' },
  GLOBAL_PROBE_1_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS: {
    env: "PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_HTTP_PROXY_URL: {
    env: "HTTP_PROXY_URL",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_HTTPS_PROXY_URL: {
    env: "HTTPS_PROXY_URL",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_NO_PROXY: { env: "NO_PROXY", workload: "probe-one" },
  GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE: {
    env: "PROBE_HOLD_RESULTS_WHEN_OFFLINE",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED: {
    env: "PROBE_INTERNET_ACCESS_CHECK_ENABLED",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED: {
    env: "PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED",
    workload: "probe-one",
  },
  GLOBAL_PROBE_1_SEND_RECENT_LOGS: {
    env: "PROBE_SEND_RECENT_LOGS",
    workload: "probe-one",
  },
  GLOBAL_RUNNER_CONCURRENCY: {
    env: "ONEUPTIME_RUNNER_CONCURRENCY",
    workload: "global-runner",
  },
  LOG_LEVEL: { env: "LOG_LEVEL", workload: "nginx" },
  APP_LOG_LEVEL: { env: "LOG_LEVEL", workload: "app" },
  GLOBAL_PROBE_1_LOG_LEVEL: { env: "LOG_LEVEL", workload: "probe-one" },
  GLOBAL_RUNNER_LOG_LEVEL: { env: "LOG_LEVEL", workload: "global-runner" },
  WORKER_LOG_LEVEL: { env: "LOG_LEVEL", workload: "worker" },
  CRITICAL_WORKER_LOG_LEVEL: { env: "LOG_LEVEL", workload: "critical-worker" },
  TELEMETRY_WRITER_LOG_LEVEL: {
    env: "LOG_LEVEL",
    workload: "telemetry-writer",
  },
  OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY: {
    env: "OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE",
  },
  // The chart writes it only for a Valkey reached through Sentinel, which
  // config.env has no settings for: it is checked in the values.
  VALKEY_TLS_SENTINEL_MODE: { values: "externalValkey.tls.sentinelMode" },
  // The sample sets CLAMAV_HOST to an external clamd (clamav.enabled: false),
  // so bundled-ClamAV mirror/offline settings are checked in the exported values.
  CLAMAV_PRIVATE_MIRROR: { values: "clamav.privateMirror" },
  CLAMAV_DISABLE_FRESHCLAM: { values: "clamav.disableFreshclam" },
};

// The services whose values the sample sets, on, so that they render.
const RENDER_EVERY_SERVICE = {
  cronJobs: { e2e: { enabled: true } },
  pgbouncer: { enabled: true },
  testServer: { enabled: true },
  worker: { enabled: true },
  criticalWorker: { enabled: true },
  telemetryWriter: { enabled: true },
};

describeWithHelm("the chart rendered with what the export writes", () => {
  let workDir;

  beforeAll(() => {
    workDir = fs.mkdtempSync(path.join(os.tmpdir(), "export-helm-render-"));
  });

  afterAll(() => {
    fs.rmSync(workDir, { recursive: true, force: true });
  });

  function render(values, name) {
    const exported = path.join(workDir, `${name}.yaml`);
    const services = path.join(workDir, "services.json");
    fs.writeFileSync(exported, toYaml(values, 0) + "\n");
    fs.writeFileSync(services, JSON.stringify(RENDER_EVERY_SERVICE));

    const result = spawnSync(
      "helm",
      [
        "template",
        RELEASE,
        CHART,
        "--namespace",
        "oneuptime",
        "--values",
        exported,
        "--values",
        services,
      ],
      { encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
    );

    expect({
      status: result.status,
      error: result.status === 0 ? "" : result.stderr,
    }).toEqual({ status: 0, error: "" });

    return result.stdout;
  }

  // Each env entry of every container, by name: [{ workload, value }], read
  // through the chart's Secrets.
  function envOf(text) {
    const docs = yaml.loadAll(text).filter(Boolean);
    const secrets = {};
    const env = {};

    for (const doc of docs) {
      if (doc.kind === "Secret") {
        const data = {};

        for (const key of Object.keys(doc.data || {})) {
          data[key] = Buffer.from(doc.data[key], "base64").toString("utf8");
        }

        for (const key of Object.keys(doc.stringData || {})) {
          data[key] = String(doc.stringData[key]);
        }

        secrets[doc.metadata.name] = data;
      }
    }

    for (const doc of docs) {
      const spec =
        valueAt(doc, "spec.template.spec") ||
        valueAt(doc, "spec.jobTemplate.spec.template.spec");

      if (!spec) {
        continue;
      }

      for (const container of (spec.containers || []).concat(
        spec.initContainers || [],
      )) {
        for (const entry of container.env || []) {
          const ref = valueAt(entry, "valueFrom.secretKeyRef");
          const value = ref ? (secrets[ref.name] || {})[ref.key] : entry.value;
          env[entry.name] = (env[entry.name] || []).concat({
            workload: doc.metadata.name,
            value: value,
          });
        }
      }
    }

    return env;
  }

  function unreached(settings, result, text) {
    const env = envOf(text);
    const missed = [];

    for (const entry of result.carried) {
      const value = settings.get(entry.key);
      const where = WHERE[entry.key] || { env: entry.key };
      let reached;

      if (where.text) {
        reached = text.includes(where.text(value));
      } else if (where.values) {
        reached = String(valueAt(result.values, where.values)) === value;
      } else {
        const want = where.value || value;
        const entries = (env[where.env] || []).filter((item) => {
          return (
            !where.workload || item.workload === `${RELEASE}-${where.workload}`
          );
        });
        reached =
          entries.some((item) => {
            return item.value === want;
          }) ||
          (entries.length === 0 && where.absentIs === want);
      }

      if (!reached) {
        missed.push(`${entry.key} (${entry.to})`);
      }
    }

    return missed;
  }

  test("with the chart's own PostgreSQL, ClickHouse and Valkey: every value reaches the pods", () => {
    const settings = sampleConfig(false);
    const result = exportHelmValues(settings, TEMPLATE);
    const text = render(result.values, "bundled");

    expect(result.carried.length).toBeGreaterThan(280);
    expect(unreached(settings, result, text)).toEqual([]);
  });

  test("with a PostgreSQL, ClickHouse and Valkey of your own: every value reaches the pods", () => {
    const settings = sampleConfig(true);
    const result = exportHelmValues(settings, TEMPLATE);
    const text = render(result.values, "external");

    expect(carriedKeys(result)).toEqual(
      expect.arrayContaining(
        [
          "DATABASE_HOST",
          "DATABASE_PORT",
          "DATABASE_USERNAME",
          "DATABASE_NAME",
          "DATABASE_SSL_CA",
          "CLICKHOUSE_HOST",
          "CLICKHOUSE_USER",
          "VALKEY_HOST",
          "VALKEY_DB",
          "VALKEY_TLS_CA",
        ].concat(Object.keys(EXTERNAL_DATASTORES_BEYOND_TEMPLATE)),
      ),
    );
    expect(unreached(settings, result, text)).toEqual([]);
  });
});

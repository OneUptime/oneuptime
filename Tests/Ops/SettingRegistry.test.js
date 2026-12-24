"use strict";

/**
 * The list of every setting OneUptime reads (#12879,
 * Scripts/Settings/Config/Settings.ts) is what config.example.env's
 * ADVANCED part, the docs' settings reference, npm run config -- check, npm
 * start's and the doctor's checks, the Helm chart's warning of an extraEnv
 * name OneUptime does not read, the support bundle and Admin Dashboard >
 * Settings > Configuration are made from. A setting the code reads and the
 * list does not hold is a setting all of them get wrong, so:
 *
 *   - every name the Rust server's code reads is in the list (outside the
 *     small documented set of Rust-internal / container-level / standalone
 *     runner overrides);
 *   - each call of the Rust server's typed parsers with the setting's name
 *     written out reads the setting with a compatible type in the list
 *     (Utils/ServerSettingParses.js);
 *   - each chart value the list names is in the chart's values.yaml, and
 *     npm run export-helm-values (ExportHelmValues.js) moves each setting to
 *     one of them.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const ts = require("typescript");
const {
  serverEnvironmentReads,
  serverSourceFiles,
} = require("./Utils/ServerEnvironmentReads");
const { serverSettingParses } = require("./Utils/ServerSettingParses");
const {
  readSettingRegistry,
  isRegisteredName,
} = require("../../Scripts/Install/SettingValues");
const {
  SETTINGS: EXPORTED_SETTINGS,
  OTHER_SETTINGS: OTHER_EXPORTED_SETTINGS,
} = require("../../Scripts/Install/ExportHelmValues");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const REGISTRY = readSettingRegistry();
const CHART_VALUES = yaml.load(
  fs.readFileSync(
    path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime", "values.yaml"),
    "utf8",
  ),
);

/*
 * Rust-internal / container-level / standalone-runner / ingress-only / optional
 * blob-adapter environment variables read in shared Rust crates that are
 * intentionally outside the operator-facing SettingRegistry.json.
 */
const RUST_INTERNAL_UNLISTED = new Set([
  "ACCEPT_UNVERIFIED_LEGACY_LICENSES",
  "ACME_EMAIL",
  "AZURE_MARKETPLACE_API_BASE_URL",
  "AZURE_MARKETPLACE_JWKS_URL",
  "AZURE_MARKETPLACE_TOKEN_URL",
  "AZURE_MARKETPLACE_WEBHOOK_BEARER",
  "BIND_HOST",
  "BLOB_STORE_AZURE_ACCESS_KEY",
  "BLOB_STORE_AZURE_ACCOUNT",
  "BLOB_STORE_AZURE_CONTAINER",
  "BLOB_STORE_BACKEND",
  "BLOB_STORE_GCS_BUCKET",
  "BLOB_STORE_LOCAL_DIR",
  "BLOB_STORE_S3_ACCESS_KEY_ID",
  "BLOB_STORE_S3_BUCKET",
  "BLOB_STORE_S3_ENDPOINT",
  "BLOB_STORE_S3_REGION",
  "BLOB_STORE_S3_SECRET_ACCESS_KEY",
  "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
  "ENTERPRISE_LICENSE_VALIDATION_URL",
  "GCP_MARKETPLACE_EVENTS_BEARER",
  // Git's own: the Runner adds its credential entries after those it was started with.
  "GIT_CONFIG_COUNT",
  "GOOGLE_CLOUD_MARKETPLACE_ACCESS_TOKEN",
  "GOOGLE_CLOUD_MARKETPLACE_JWKS_URL",
  "GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL",
  "GOOGLE_CLOUD_MARKETPLACE_PROCUREMENT_BASE_URL",
  "GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE",
  "GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT",
  "GOOGLE_CLOUD_MARKETPLACE_SIGNUP_ISSUER",
  "IS_DEVELOPMENT",
  "KUBERNETES_CLUSTER_DOMAIN",
  "NGINX_INGEST_ACCESS_LOG",
  "NGINX_OTLP_GRPC",
  "ONEUPTIME_FILES_ROOT",
  "ONEUPTIME_INGESTION_KEY",
  "ONEUPTIME_INSTALL_KIND",
  "ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS",
  "ONEUPTIME_KUBECTL_ALLOW_WRITES",
  "ONEUPTIME_KUBECTL_WRITE_NAMESPACES",
  "ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION",
  "ONEUPTIME_KUBERNETES_CLUSTER_NAME",
  "OTLP_GRPC_PORT",
  "PRODUCT_NAME",
  "RUST_LOG",
  "SERVICE_NAME",
  "WHATSAPP_META_APP_SECRET",
  "WHATSAPP_META_WEBHOOK_VERIFY_TOKEN",
  "WORKER_ID",
]);

/*
 * Legacy settings declared as type "string" in Settings.ts while Rust parses
 * them with parse_port or parse_bool.
 */
const LEGACY_STRING_PARSED_TYPED = new Set([
  "APP_PORT",
  "HOME_PORT",
  "PORT",
  "REDIS_PORT",
  "CLICKHOUSE_CONNECT_NON_FATAL",
  "MCP_ALLOW_DESTRUCTIVE",
  "MCP_READ_ONLY",
]);

const helmValuesOf = (setting) => {
  if (setting.helm === undefined || setting.helm === null) {
    return [];
  }

  return Array.isArray(setting.helm) ? setting.helm : [setting.helm];
};

let files = null;

beforeAll(() => {
  files = serverSourceFiles(REPO_ROOT);
}, 300000);

describe("every setting the server reads is in the list", () => {
  test("each name the Rust server's code reads is registered in SettingRegistry.json", () => {
    const reads = serverEnvironmentReads(ts, files);
    const unlisted = Array.from(reads.names.keys())
      .filter((name) => {
        return (
          !isRegisteredName(REGISTRY, name) && !RUST_INTERNAL_UNLISTED.has(name)
        );
      })
      .sort()
      .map((name) => {
        return `${name} (${Array.from(reads.names.get(name))
          .map((file) => {
            return path.relative(REPO_ROOT, file);
          })
          .join(", ")})`;
      });

    expect(reads.names.size).toBeGreaterThan(100);
    expect(reads.names.has("DATABASE_HOST")).toBe(true);
    expect(reads.names.has("SESSION_REPLAY_INGEST_ENABLED")).toBe(true);
    // Add each to Scripts/Settings/Config/Settings/, then run npm run generate-settings.
    expect(unlisted).toEqual([]);
  }, 300000);
});

describe("the server's parsers read each setting as the list says", () => {
  let calls = null;

  beforeAll(() => {
    calls = serverSettingParses(ts, files);
  }, 300000);

  test("the Rust server's typed parser calls are found", () => {
    const names = new Set(
      calls.map((call) => {
        return call.name;
      }),
    );

    expect(calls.length).toBeGreaterThan(15);
    expect(names.has("DATABASE_SSL_ENABLED")).toBe(true);
    expect(names.has("TRUSTED_PROXY_HOPS")).toBe(true);
  });

  test("each call's type is compatible with the list", () => {
    const disagreements = [];

    for (const call of calls) {
      if (RUST_INTERNAL_UNLISTED.has(call.name)) {
        continue;
      }

      const setting = REGISTRY.byName.get(call.name);
      const where = `${path.relative(REPO_ROOT, call.file)}:${call.line}`;

      if (!setting) {
        if (!isRegisteredName(REGISTRY, call.name)) {
          disagreements.push(`${call.name}: not in the list (${where})`);
        }
        continue;
      }

      if (LEGACY_STRING_PARSED_TYPED.has(call.name)) {
        continue;
      }

      const expectedTypes =
        call.type === "boolean"
          ? ["boolean"]
          : ["integer", "duration", "port", "number"];

      if (expectedTypes.indexOf(setting.type) === -1) {
        disagreements.push(
          `${call.name}: type ${setting.type}, read as ${expectedTypes.join(" or ")} (${call.parser}, ${where})`,
        );
      }
    }

    expect(disagreements.sort()).toEqual([]);
  });
});

describe("the chart values the list names", () => {
  const valueAt = (values, dotted) => {
    let at = values;

    for (const key of dotted.split(".")) {
      if (at === null || typeof at !== "object" || !(key in at)) {
        return { found: false };
      }

      at = at[key];
    }

    return { found: true };
  };

  test("each is in the chart's values.yaml", () => {
    const missing = [];

    for (const setting of REGISTRY.settings) {
      for (const value of helmValuesOf(setting)) {
        if (!valueAt(CHART_VALUES, value).found) {
          missing.push(`${setting.name}: ${value}`);
        }
      }
    }

    expect(
      REGISTRY.settings.filter((setting) => {
        return helmValuesOf(setting).length > 0;
      }).length,
    ).toBeGreaterThan(250);
    expect(missing).toEqual([]);
  });

  /*
   * Its rows for what config.example.env assigns (SETTINGS), and for what a
   * config.env can hold that it leaves out (OTHER_SETTINGS), such as
   * ClickHouse's TLS settings.
   */
  test("npm run export-helm-values moves each setting to a chart value the list names for it, or to extraEnv when it names none", () => {
    const disagreements = [];

    for (const name of Object.keys(EXPORTED_SETTINGS).concat(
      Object.keys(OTHER_EXPORTED_SETTINGS),
    )) {
      const isOther = !(name in EXPORTED_SETTINGS);
      const entry = isOther
        ? OTHER_EXPORTED_SETTINGS[name]
        : EXPORTED_SETTINGS[name];
      const setting = REGISTRY.byName.get(name);
      const moved = [];

      for (const part of [entry, entry.bundled, entry.external]) {
        if (part && part.path) {
          for (const value of Array.isArray(part.path)
            ? part.path
            : [part.path]) {
            moved.push(value);
          }
        }
      }

      /*
       * Of the others, Docker Compose's own (COMPOSE_FILE) and one nothing
       * reads any more are only named, with why: no list holds them.
       */
      if (!setting) {
        if (!isOther || moved.length > 0 || entry.extraEnv) {
          disagreements.push(`${name}: not in the list`);
        }

        continue;
      }

      const listed = helmValuesOf(setting);

      for (const value of moved) {
        if (listed.indexOf(value) === -1) {
          disagreements.push(
            `${name}: ExportHelmValues.js writes ${value}, list names ${listed.join(", ") || "none"}`,
          );
        }
      }

      if (entry.extraEnv && listed.length > 0) {
        disagreements.push(
          `${name}: ExportHelmValues.js writes extraEnv, list names ${listed.join(", ")}`,
        );
      }
    }

    expect(disagreements.sort()).toEqual([]);
  });
});

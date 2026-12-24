"use strict";

/**
 * A setting written in config.env reaches OneUptime on Docker Compose
 * (#12878).
 *
 * Compose hands a container only the names a compose file lists, and has no
 * env_file, so a setting the server reads but docker-compose.base.yml did
 * not name did nothing in config.env. Now the app takes every setting the
 * server reads: by ${NAME} in its environment, or by name alone in the
 * x-settings-by-name block, which gives it config.env's value when
 * config.env sets the name and leaves the name out when it does not. A name
 * Compose keeps out on purpose (the system's own, such as PATH or a proxy,
 * or one only Compose itself or the scripts on the server read) is marked
 * so in the list of every setting (Scripts/Settings/Config/Settings.ts,
 * #12879), which Scripts/Install/ConfigSettings.js reads for npm start to
 * say so.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const ts = require("typescript");
const {
  serverEnvironmentReads,
  serverSourceFiles,
} = require("./Utils/ServerEnvironmentReads");
const {
  BY_NAME_BLOCK,
  byNameSettingsOf,
  notPassedKindOf,
} = require("../../Scripts/Install/ConfigSettings");
const {
  readSettingRegistry,
  isRegisteredName,
} = require("../../Scripts/Install/SettingValues");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const BASE_TEXT = fs.readFileSync(
  path.join(REPO_ROOT, "docker-compose.base.yml"),
  "utf8",
);
const BASE = yaml.load(BASE_TEXT);
const BY_NAME = byNameSettingsOf(BASE_TEXT);
const REGISTRY = readSettingRegistry();

/*
 * Kept out of the app on purpose: the system's names, those Compose sets
 * itself, and OneUptime's own that only Compose or the scripts on the
 * server read.
 */
const keptOutOfApp = (name) => {
  const kind = notPassedKindOf(name);

  return kind === "platform" || kind === "internal" || kind === "outside";
};

/*
 * Rust server files whose env reads belong to non-Compose-app roles/contexts
 * (standalone runner runtime, nginx/ingress helper crate, migrate one-off
 * job, or optional cloud blob-store adapters) rather than the default Compose
 * `app` container.
 */
const NOT_READ_IN_COMPOSE_APP_FILES = new Set([
  "code_agent.rs",
  "migrate.rs",
  "runner_runtime.rs",
]);

const NOT_READ_IN_COMPOSE_APP_PATH_PREFIXES = [
  "rust/crates/ou-runbook/src/code_agent/",
  "rust/crates/ou-runbook/src/runner_runtime/",
];

/*
 * Rust-internal / container-level overrides or non-app settings that are
 * intentionally not listed in docker-compose.base.yml's `app` service.
 */
const NOT_IN_COMPOSE_APP_NAMES = new Set([
  // Handed to the one-off migrate job via `docker compose run -e` (#13238).
  "ONEUPTIME_ALLOW_MAJOR_SKIP",
  // Set on probe pods by the Helm chart (#12962).
  "PROBE_AUTOSCALER",
  "PROBE_AUTOSCALER_MAX_REPLICAS",
  "PROBE_DEPLOYED_BY",
  "PROBE_HELM_VALUES_PATH",
  // Passed via `LOG_LEVEL: ${APP_LOG_LEVEL:-${LOG_LEVEL:-}}`.
  "APP_LOG_LEVEL",
  // Legacy Node.js telemetry/profiling toggles & TestServer/ClamAV/E2E-only vars.
  "DISABLE_TELEMETRY_FOR_APP",
  "ENABLE_PROFILING_FOR_APP",
  "OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY",
  "TEST_SERVER_PORT",
  "CLAMAV_PRIVATE_MIRROR",
  "CLAMAV_DISABLE_FRESHCLAM",
  "E2E_TEST_IS_USER_REGISTERED",
  "E2E_TEST_REGISTERED_USER_EMAIL",
  "E2E_TEST_REGISTERED_USER_PASSWORD",
  "E2E_TEST_STATUS_PAGE_URL",
  "E2E_TESTS_FAILED_WEBHOOK_URL",
  // Git's own, read by the Runner's git: the Runner adds its credential entries after
  // those it was started with.
  "GIT_CONFIG_COUNT",
  // Rust-only internal/debug overrides, runner keys, and ingress-only settings.
  "RUST_LOG",
  "ONEUPTIME_FILES_ROOT",
  "ONEUPTIME_INSTALL_KIND",
  "ONEUPTIME_OTLP_GRPC_PORT",
  "OTLP_GRPC_PORT",
  "ONEUPTIME_RUNNER_KEY",
  "IS_DEVELOPMENT",
  "BIND_HOST",
  "KUBERNETES_CLUSTER_DOMAIN",
  "PRODUCT_NAME",
  "WORKER_ID",
  "ACCEPT_UNVERIFIED_LEGACY_LICENSES",
  "AZURE_MARKETPLACE_API_BASE_URL",
  "AZURE_MARKETPLACE_JWKS_URL",
  "AZURE_MARKETPLACE_TOKEN_URL",
  "AZURE_MARKETPLACE_WEBHOOK_BEARER",
  "ENTERPRISE_LICENSE_USER_COUNT_REPORT_URL",
  "ENTERPRISE_LICENSE_VALIDATION_URL",
  "GCP_MARKETPLACE_EVENTS_BEARER",
  "GOOGLE_CLOUD_MARKETPLACE_ACCESS_TOKEN",
  "GOOGLE_CLOUD_MARKETPLACE_JWKS_URL",
  "GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL",
  "GOOGLE_CLOUD_MARKETPLACE_PROCUREMENT_BASE_URL",
  "GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE",
  "GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT",
  "GOOGLE_CLOUD_MARKETPLACE_SIGNUP_ISSUER",
  "WHATSAPP_META_APP_SECRET",
  "WHATSAPP_META_WEBHOOK_VERIFY_TOKEN",
  "ACME_EMAIL",
  "NGINX_EDGE_RATE_LIMIT",
  "NGINX_HTTP2",
  "NGINX_INGEST_ACCESS_LOG",
  "NGINX_LISTEN_ADDRESS",
  "NGINX_OTLP_GRPC",
  "NGINX_SSL_ECDH_CURVE",
  "NGINX_SSL_PROTOCOLS",
  "NGINX_STATUS_PAGE_PROXY_CACHE",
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
]);

const readOnlyOutsideComposeApp = (name) => {
  if (NOT_IN_COMPOSE_APP_NAMES.has(name)) {
    return true;
  }

  const files = Array.from(reads.names.get(name) || []);

  return (
    files.length > 0 &&
    files.every((file) => {
      const normalized = file.replace(/\\/g, "/");

      return (
        NOT_READ_IN_COMPOSE_APP_FILES.has(path.basename(file)) ||
        NOT_READ_IN_COMPOSE_APP_PATH_PREFIXES.some((prefix) => {
          return normalized.endsWith(prefix) || normalized.includes(prefix);
        })
      );
    })
  );
};

let reads = null;

beforeAll(() => {
  reads = serverEnvironmentReads(ts, serverSourceFiles(REPO_ROOT));
}, 300000);

// The keys of the app service's own environment, as written in the file.
const appOwnKeys = () => {
  const start = BASE_TEXT.indexOf("\n  app:\n");
  const rest = BASE_TEXT.slice(start + 1);
  const next = rest.slice(1).search(/\n {2}[a-z][\w-]*:\n/);
  const section = next === -1 ? rest : rest.slice(0, next + 1);
  const keys = [];
  const key = /^ {6}([A-Za-z_][A-Za-z0-9_]*):/gm;
  let match;

  while ((match = key.exec(section)) !== null) {
    keys.push(match[1]);
  }

  return keys;
};

describe("every setting the server reads reaches the app container on Docker Compose", () => {
  test("the Rust server's reads and app registry settings are found", () => {
    expect(reads.names.size).toBeGreaterThan(100);
    expect(reads.names.has("DATABASE_HOST")).toBe(true);
    expect(reads.names.has("SESSION_REPLAY_INGEST_ENABLED")).toBe(true);
    expect(reads.names.has("TRUSTED_PROXY_HOPS")).toBe(true);
  });

  test("each setting read by the Rust server reaches the app container, unless kept out on purpose", () => {
    const environment = BASE.services.app.environment;
    const unreached = Array.from(reads.names.keys())
      .filter((name) => {
        return (
          !(name in environment) &&
          !keptOutOfApp(name) &&
          !readOnlyOutsideComposeApp(name)
        );
      })
      .sort();

    expect(unreached).toEqual([]);
  });

  test("each app-read setting in SettingRegistry.json reaches the app container, unless kept out on purpose", () => {
    const environment = BASE.services.app.environment;
    const appSettings = REGISTRY.settings
      .filter((setting) => {
        return (setting.readBy || []).includes("app");
      })
      .map((setting) => {
        return setting.name;
      });

    expect(appSettings.length).toBeGreaterThan(500);

    const unreached = appSettings
      .filter((name) => {
        return (
          !(name in environment) &&
          !keptOutOfApp(name) &&
          !NOT_IN_COMPOSE_APP_NAMES.has(name)
        );
      })
      .sort();

    expect(unreached).toEqual([]);
  });

  /*
   * #13036: the server runs as development or test from ENVIRONMENT, not
   * NODE_ENV, and the ingress reads it too.
   */
  test("ENVIRONMENT in config.env reaches the app and the ingress, beside the NODE_ENV made from it (#13036)", () => {
    expect(isRegisteredName(REGISTRY, "ENVIRONMENT")).toBe(true);
    expect(
      fs.readFileSync(
        path.join(REPO_ROOT, "rust/crates/ou-ingress/src/lib.rs"),
        "utf8",
      ),
    ).toContain('env.get("ENVIRONMENT")');
    expect(keptOutOfApp("ENVIRONMENT")).toBe(false);

    for (const service of ["app", "ingress"]) {
      const environment = BASE.services[service].environment;

      expect({
        service,
        ENVIRONMENT: environment.ENVIRONMENT,
        NODE_ENV: environment.NODE_ENV,
      }).toEqual({
        service,
        ENVIRONMENT: "${ENVIRONMENT}",
        NODE_ENV: "${ENVIRONMENT}",
      });
    }
  });

  test("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW in config.env reaches the app, by name alone", () => {
    expect(BY_NAME).toContain("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW");
    expect(
      BASE.services.app.environment.IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW,
    ).toBeNull();
  });

  test("each of the ClickHouse page's settings reaches the app", () => {
    const environment = BASE.services.app.environment;

    for (const name of [
      "CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED",
      "CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT",
      "CLICKHOUSE_DATA_PRUNING_ENABLED",
      "CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT",
      "CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT",
    ]) {
      expect({ name, reaches: name in environment }).toEqual({
        name,
        reaches: true,
      });
    }
  });
});

describe(`the ${BY_NAME_BLOCK} block`, () => {
  test("is merged into the app's environment, and into no other service's", () => {
    expect(BY_NAME.length).toBeGreaterThan(250);
    expect(BASE_TEXT).toContain(
      "      <<: [*common-runtime-variables, *settings-by-name]\n",
    );
    expect(BASE_TEXT.match(/\*settings-by-name\b/g)).toHaveLength(1);

    for (const name of BY_NAME) {
      expect({ name, value: BASE.services.app.environment[name] }).toEqual({
        name,
        value: null,
      });
    }
  });

  test("lists each name once, in order, and only registered settings", () => {
    expect(BY_NAME).toEqual(Array.from(new Set(BY_NAME)).sort());
    expect(
      BY_NAME.filter((name) => {
        return !isRegisteredName(REGISTRY, name);
      }),
    ).toEqual([]);
  });

  test("lists no name the app's environment or the common variables already give it", () => {
    const given = new Set(
      appOwnKeys().concat(Object.keys(BASE["x-common-runtime-variables"])),
    );

    expect(appOwnKeys().length).toBeGreaterThan(20);
    expect(
      BY_NAME.filter((name) => {
        return given.has(name);
      }),
    ).toEqual([]);
  });

  test("lists no name Compose keeps out on purpose, and none the app image sets, which a name with no value would unset", () => {
    const dockerfile = fs.readFileSync(
      path.join(REPO_ROOT, "rust/Dockerfile.app"),
      "utf8",
    );
    const imageNames = new Set();
    const env = /^\s*ENV\s+([A-Za-z_][A-Za-z0-9_]*)/gm;
    let match;

    while ((match = env.exec(dockerfile)) !== null) {
      imageNames.add(match[1]);
    }

    expect(imageNames.has("APP_VERSION")).toBe(true);
    expect(
      BY_NAME.filter((name) => {
        return imageNames.has(name) || keptOutOfApp(name);
      }),
    ).toEqual([]);
  });
});

"use strict";

/**
 * A setting written in config.env reaches OneUptime on Docker Compose
 * (#12878).
 *
 * Compose hands a container only the names a compose file lists, and has no
 * env_file, so a setting the server reads but docker-compose.base.yml did
 * not name did nothing in config.env: 216 of them, the sign-in rate limits
 * among them. Now the app takes every setting the server reads: by
 * ${NAME} in its environment, or by name alone in the x-settings-by-name
 * block, which gives it config.env's value when config.env sets the name
 * and leaves the name out when it does not. A name Compose keeps out on
 * purpose (the system's own, such as PATH or a proxy, or one only Compose
 * itself or the scripts on the server read) is marked so in the list of
 * every setting (packages/Common/Server/Config/Settings.ts, #12879), which
 * Scripts/Install/ConfigSettings.js reads for npm start to say so.
 *
 * The server's reads are found with TypeScript's parser
 * (Utils/ServerEnvironmentReads.js), so a setting added to the code and not
 * to the compose file fails here.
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

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const BASE_TEXT = fs.readFileSync(
  path.join(REPO_ROOT, "docker-compose.base.yml"),
  "utf8",
);
const BASE = yaml.load(BASE_TEXT);
const BY_NAME = byNameSettingsOf(BASE_TEXT);

/*
 * Reads whose name is built at run time, so the parser cannot name them,
 * by file, with what they read.
 */
const BUILT_AT_RUN_TIME = {
  "EnvironmentConfig.ts":
    "every name, for OneUptime Cloud's SUBSCRIPTION_PLAN_... settings",
  "EgressGuard.ts": "the system's outbound proxy variables",
  "OutboundProxy.ts": "the system's outbound proxy variables",
  // What the support bundle says of them (#12973).
  "OutboundProxySummary.ts": "the system's outbound proxy variables",
  "AwsDefaultCredentialChain.ts": "the AWS SDK's own variables",
  "PostgresTools.ts": "the backup tools' PATH",
  "LogExportQueue.ts": "OpenTelemetry's OTEL_BLRP_... variables",
  "SpanExportQueue.ts": "OpenTelemetry's OTEL_BSP_... variables",
  "LicenseServerRateLimit.ts":
    "the license server's rate limits, which OneUptime Cloud runs",
  "HelpAndSupportSeed.ts":
    "the HELP_AND_SUPPORT_... settings, each in the app's environment",
  "ServerEmailEnvironment.ts":
    "the GLOBAL_EMAIL_... settings, each in the app's environment",
  "ServerCallAndSmsEnvironment.ts":
    "the GLOBAL_SMS_PROVIDER... and GLOBAL_CALL_PROVIDER... settings, each in the app's environment",
  // The ClickHouse page's settings, which a new server starts with (#12783).
  "ClickhouseCapacitySeed.ts":
    "the CLICKHOUSE_CAPACITY_NOTIFICATION_... and CLICKHOUSE_DATA_PRUNING_... settings, each in the app's environment",
  // What each process compares with the others (#12763).
  "ProcessRegistry.ts":
    "the settings every process must share (PROCESS_COMPARED_SETTINGS: the two secrets, the databases' names, HOST, HTTP_PROTOCOL and the session replay limit), each read by name elsewhere and in the app's environment",
  // What each setting of the list runs with, for the support bundle and the Configuration page (#12879).
  "SettingValues.ts":
    "every setting of the list (Common/Server/Config/Settings.ts), each read by name elsewhere: what it runs with, and where that comes from",
  // The value OneUptime could not read, as Settings > Configuration says it (#12880).
  "ConfigurationPage.ts":
    "every setting of the list (Common/Server/Config/Settings.ts), each read by name elsewhere: the value it was set to, when OneUptime cannot read it",
};

/*
 * Kept out of the app on purpose: the system's names, those Compose sets
 * itself, and OneUptime's own that only Compose or the scripts on the
 * server read (npm run generate-postgres-migration's
 * DATABASE_MIGRATIONS_HOST). The probe and runner kinds are other
 * programs' names; a name the server reads is never kept out for being
 * one of those.
 */
const keptOutOfApp = (name) => {
  const kind = notPassedKindOf(name);

  return kind === "platform" || kind === "internal" || kind === "outside";
};

/*
 * Files of the server's code whose reads no Docker Compose app container
 * makes with what the compose files hand it, by file, with what they read:
 * a name read in them alone need not reach the app. Any other read of the
 * same name still does.
 */
const NOT_READ_IN_COMPOSE_APP = {
  "ProbeDeployment.ts":
    "the probes' PROBE_DEPLOYED_BY, PROBE_HELM_VALUES_PATH, PROBE_AUTOSCALER and PROBE_AUTOSCALER_MAX_REPLICAS, which the Helm chart sets on each probe: the probe reads them (Probe/Config.ts) and reports them to the app (#12962)",
  "MigratedVersion.ts":
    "ONEUPTIME_ALLOW_MAJOR_SKIP, for the guard of the migrations (App/Migrate.ts), which the Helm chart's migrate Job runs, and on Docker Compose npm run upgrade's one-off app container, which npm run upgrade hands it from its own environment (docker compose run -e, Upgrade.js's MIGRATE_COMMAND, #13238), as npm run update reads it, from the shell it runs in (#12864): no app container that serves reads it",
};

const readOnlyOutsideComposeApp = (name) => {
  const files = Array.from(reads.names.get(name) || []);

  return (
    files.length > 0 &&
    files.every((file) => {
      return path.basename(file) in NOT_READ_IN_COMPOSE_APP;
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
  test("the server's reads are found: the parser names hundreds, the sign-in rate limits among them", () => {
    expect(reads.names.size).toBeGreaterThan(500);
    expect(reads.names.has("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW")).toBe(
      true,
    );
    expect(reads.names.has("SESSION_REPLAY_INGEST_ENABLED")).toBe(true);
  });

  test("each is in the app's environment, or one Compose keeps out on purpose (ConfigSettings.js)", () => {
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

  test("each file whose reads no Compose app container makes is one the server's code reads a setting in", () => {
    const readerFiles = new Set();

    for (const files of reads.names.values()) {
      for (const file of files) {
        readerFiles.add(path.basename(file));
      }
    }

    expect(
      Object.keys(NOT_READ_IN_COMPOSE_APP).filter((file) => {
        return !readerFiles.has(file);
      }),
    ).toEqual([]);
    expect(readOnlyOutsideComposeApp("ONEUPTIME_ALLOW_MAJOR_SKIP")).toBe(true);
    expect(readOnlyOutsideComposeApp("PROBE_DEPLOYED_BY")).toBe(true);
    // A name read anywhere else is not one of theirs.
    expect(
      readOnlyOutsideComposeApp("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW"),
    ).toBe(false);
  });

  /*
   * #13036: the server runs as development or test from ENVIRONMENT, not
   * NODE_ENV (Common/Server/EnvironmentConfig.ts), and the ingress reads it
   * too. Compose handed the containers NODE_ENV alone, and the list said
   * only Compose read ENVIRONMENT, so the test above counted it as kept
   * out on purpose.
   */
  test("ENVIRONMENT in config.env reaches the app and the ingress, beside the NODE_ENV made from it (#13036)", () => {
    expect(reads.names.has("ENVIRONMENT")).toBe(true);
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

  test("a read whose name is built at run time is one this test knows", () => {
    const unknown = reads.unresolved.filter((entry) => {
      const file = path.basename(entry.split(":")[0]);

      return !(file in BUILT_AT_RUN_TIME);
    });

    expect(unknown).toEqual([]);
  });

  /*
   * The parser cannot name the ClickHouse page's settings, so here they
   * are by name (#12783): each reaches the app, as BUILT_AT_RUN_TIME says.
   */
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
    expect(BY_NAME.length).toBeGreaterThan(300);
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

  test("lists each name once, in order, and only names the server reads", () => {
    expect(BY_NAME).toEqual(Array.from(new Set(BY_NAME)).sort());
    expect(
      BY_NAME.filter((name) => {
        return !reads.names.has(name);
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
      path.join(REPO_ROOT, "packages/App/Dockerfile.tpl"),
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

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
 * purpose (the system's own, such as PATH or a proxy) is listed in
 * Scripts/Install/ConfigSettings.js, which npm start reads to say so.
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
};

/*
 * Kept out of the app on purpose: the system's names and those Compose
 * sets itself. The probe and runner kinds are other programs' names; a
 * name the server reads is never kept out for being one of those.
 */
const keptOutOfApp = (name) => {
  const kind = notPassedKindOf(name);

  return kind === "platform" || kind === "internal";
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
        return !(name in environment) && !keptOutOfApp(name);
      })
      .sort();

    expect(unreached).toEqual([]);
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

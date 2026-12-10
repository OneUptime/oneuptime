/*
 * Jest for ee/, as two projects:
 *
 *   server  node environment. Common/... and App/... resolve to the core
 *           packages (the same files ee/node_modules/{Common,App} link to), so
 *           ee code and the core code it calls share one module instance.
 *   ui      jsdom, Common's environment and setup file, and Common's whole
 *           moduleNameMapper list - DERIVED from packages/Common/jest.config.json
 *           when this file loads, never hand-copied, so the React/router/i18n
 *           pins and the bullmq/uuid/... mocks cannot drift. Plus the
 *           @oneuptime/dashboard and @oneuptime/admin-dashboard specifiers ee UI
 *           code uses to reach frontend internals.
 *
 * Both projects run with Common's test timeout (60 s), set once at the top
 * level. With `projects`, Jest reads a global option such as testTimeout only
 * at the top level, and a project's options only in its entry: anything set
 * in the other place is dropped without a word. Each project here used to set
 * its own testTimeout, so neither applied and every ee test ran with Jest's
 * default of 5 seconds (#6382). Tests/Server/JestConfig.test.ts keeps every
 * option where Jest reads it.
 *
 * Run it with ee's own jest 29 (node_modules/.bin/jest), on the major
 * packages/Common runs (Tests/Server/ModuleShape.test.ts), never the repo
 * root's jest 30.
 *
 * This file is CommonJS: ee/package.json deliberately has no "type" field (the
 * repo root is "type": "module", which would make ee's files ESM).
 */
const fs = require("fs");
const path = require("path");

const EE_DIR = __dirname;
const PACKAGES_DIR = path.resolve(EE_DIR, "..", "packages");
const COMMON_DIR = path.join(PACKAGES_DIR, "Common");
const APP_DIR = path.join(PACKAGES_DIR, "App");
const DASHBOARD_SRC_DIR = path.join(APP_DIR, "FeatureSet", "Dashboard", "src");
const ADMIN_DASHBOARD_SRC_DIR = path.join(
  APP_DIR,
  "FeatureSet",
  "AdminDashboard",
  "src",
);

/*
 * ts-jest and its options, given with the transform as ts-jest 29 asks (its
 * options under `globals` are deprecated), as App's and Common's are. A
 * tsconfig of compiler options is laid over the tsconfig.json ts-jest finds
 * from the project's rootDir: ee/tsconfig.json, for both projects. With
 * isolatedModules jest only transpiles: ee's own `tsc -p tsconfig.json` is the
 * type check.
 */
const TS_JEST_TRANSFORM = [
  "ts-jest",
  {
    tsconfig: { isolatedModules: true },
    babelConfig: false,
  },
];

const MODULE_PATHS = [
  path.join(EE_DIR, "node_modules"),
  path.join(COMMON_DIR, "node_modules"),
  path.join(APP_DIR, "node_modules"),
];

const ANCHORED_CORE_MAPPERS = {
  "^Common/(.*)$": path.join(COMMON_DIR, "$1"),
  "^App/(.*)$": path.join(APP_DIR, "$1"),
};

// A bare-module key such as "Common/(.*)" matches anywhere in a path unless anchored.
const BARE_MODULE_KEY = /^[A-Za-z@]/;

// A file-extension mapper such as "\.(svg|png)$" (asset stubs).
const isFileExtensionKey = (key) => {
  return key.startsWith("\\.");
};

const withCommonRoot = (value) => {
  return value.split("<rootDir>").join(COMMON_DIR);
};

const anchor = (key) => {
  if (!BARE_MODULE_KEY.test(key)) {
    return key;
  }

  return `^${key}${key.endsWith("$") ? "" : "$"}`;
};

const readCommonJestConfig = () => {
  return JSON.parse(
    fs.readFileSync(path.join(COMMON_DIR, "jest.config.json"), "utf8"),
  );
};

/*
 * Common's mappers with <rootDir> pointing at packages/Common and every
 * bare-module key anchored. jest uses the FIRST mapper that matches, so the
 * order is:
 *
 *   1. Common's asset mappers (\.(css|svg|png...)$ and the like) - otherwise
 *      "Common/UI/Images/x.svg" is caught by ^Common/(.*)$ and parsed as JS;
 *   2. the ee-specific keys - "@oneuptime/dashboard/Components/Common/..."
 *      would otherwise be caught by a Common/ pattern;
 *   3. the rest of Common's (bare-module) mappers.
 */
const deriveUiModuleNameMapper = (commonJestConfig) => {
  const commonEntries = Object.entries(commonJestConfig.moduleNameMapper || {});
  const mapper = {};

  for (const [key, value] of commonEntries) {
    if (isFileExtensionKey(key)) {
      mapper[key] = withCommonRoot(value);
    }
  }

  Object.assign(mapper, {
    "^@oneuptime/dashboard/(.*)$": path.join(DASHBOARD_SRC_DIR, "$1"),
    "^@oneuptime/admin-dashboard/(.*)$": path.join(
      ADMIN_DASHBOARD_SRC_DIR,
      "$1",
    ),
    "^@oneuptime/ee-dashboard$": path.join(EE_DIR, "Dashboard", "Index.tsx"),
    "^@oneuptime/ee-admin-dashboard$": path.join(
      EE_DIR,
      "AdminDashboard",
      "Index.tsx",
    ),
    ...ANCHORED_CORE_MAPPERS,
  });

  for (const [key, value] of commonEntries) {
    if (isFileExtensionKey(key)) {
      continue;
    }

    const anchoredKey = anchor(key);

    if (anchoredKey in mapper) {
      continue;
    }

    mapper[anchoredKey] = withCommonRoot(value);
  }

  return mapper;
};

const commonJestConfig = readCommonJestConfig();

module.exports = {
  /*
   * For every test in both projects. Here, not in a project entry, where
   * Jest drops it. Common's value, as the ui project's other settings are,
   * so ee's tests get the time Common's own tests get. --testTimeout on the
   * command line still wins.
   */
  testTimeout: commonJestConfig.testTimeout,
  /*
   * Restart a worker after a test file once its heap is past 2 GiB, as App's
   * and Common's are (#13510). Here too, not in a project entry: jest reads
   * it at the top level only. A worker keeps what the files it ran leave
   * behind - jest's transform cache, finished files' contexts - and on jest
   * 28, run as test.ee.yaml runs them, each of ee's three workers grew to
   * 3600-3750 MB of its 4 GB heap, until one ran out of it and the run hung
   * (Tests/Ops/JestWorkerHeapLimit.test.js says why 2 GiB).
   */
  workerIdleMemoryLimit: "2GiB",
  projects: [
    {
      displayName: "server",
      rootDir: EE_DIR,
      preset: "ts-jest",
      testEnvironment: "node",
      testMatch: ["<rootDir>/Tests/Server/**/*.test.ts"],
      testPathIgnorePatterns: ["/node_modules/", "/build/"],
      modulePathIgnorePatterns: ["<rootDir>/build/"],
      moduleFileExtensions: ["ts", "tsx", "js", "json"],
      transform: { "^.+\\.(ts|tsx)$": TS_JEST_TRANSFORM },
      moduleNameMapper: { ...ANCHORED_CORE_MAPPERS },
      modulePaths: MODULE_PATHS,
    },
    {
      displayName: "ui",
      rootDir: EE_DIR,
      preset: "ts-jest",
      testEnvironment: withCommonRoot(commonJestConfig.testEnvironment),
      setupFilesAfterEnv: (commonJestConfig.setupFilesAfterEnv || []).map(
        withCommonRoot,
      ),
      testMatch: ["<rootDir>/Tests/UI/**/*.test.{ts,tsx}"],
      testPathIgnorePatterns: ["/node_modules/", "/build/"],
      modulePathIgnorePatterns: ["<rootDir>/build/"],
      moduleFileExtensions: ["ts", "tsx", "js", "json"],
      transform: { "^.+\\.(ts|tsx)$": TS_JEST_TRANSFORM },
      transformIgnorePatterns: commonJestConfig.transformIgnorePatterns || [],
      moduleNameMapper: deriveUiModuleNameMapper(commonJestConfig),
      modulePaths: MODULE_PATHS,
    },
  ],
};

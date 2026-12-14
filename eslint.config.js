import { fileURLToPath } from "url";
import { dirname } from "path";
import eslint from "@eslint/js";
import tseslint from "typescript-eslint";
import eslintPluginPrettierRecommended from "eslint-plugin-prettier/recommended";
import globals from "globals";
import unusedImports from "eslint-plugin-unused-imports";
import react from "eslint-plugin-react";
import ownRegExpEscape from "./Scripts/Lint/OwnRegExpEscape.js";
const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);

/*
 * The Enterprise Edition boundary (ee/LICENSE). Core never depends on ee/:
 * the Community image is built with ee/ absent, and core code is Apache-2.0.
 * The one door is each frontend's src/Enterprise/Plugins.ts, which imports a
 * bare plugin specifier that the build resolves (the Community stub, or the ee
 * plugin in the Enterprise image - see packages/Common/UI/esbuild-enterprise.js).
 *
 * packages/App/Tests/EnterpriseImportGuard.test.ts enforces the same rules for
 * what this rule cannot see: require(), dynamic import() and .js files.
 */
const ENTERPRISE_PLUGIN_ENTRY_FILES = [
  "packages/App/FeatureSet/Dashboard/src/Enterprise/Plugins.ts",
  "packages/App/FeatureSet/AdminDashboard/src/Enterprise/Plugins.ts",
];

const TYPESCRIPT_FILES = ["**/*.ts", "**/*.tsx", "**/*.mts", "**/*.cts"];

// A path segment that is exactly "ee": "../../ee/Dashboard", "/usr/src/ee".
const EE_PATH_SEGMENT_PATTERN = {
  regex: "(^|/)ee(/|$)",
  caseSensitive: true,
  message:
    "Core code must not import from ee/ (Enterprise Edition). Only src/Enterprise/Plugins.ts may reach it, through the bare plugin specifier.",
};

// "@oneuptime/ee" (the ee package) and "@oneuptime/ee-*" (the UI plugins).
const EE_PACKAGE_PATTERN = {
  regex: "^@oneuptime/ee($|[-/])",
  caseSensitive: true,
  message:
    "Core code must not import the Enterprise Edition. Only src/Enterprise/Plugins.ts may import its plugin specifier; everything else reads the plugins through getDashboardPlugins() / getAdminDashboardPlugins().",
};

export default tseslint.config(
  {
    ignores: [
      "**/node_modules/",
      "**/dist/",
      "**/build/",
      "**/assets/",
      "**/out/",
      "**/coverage/",
      "**/lib/",
      "**/esm/",
      "**/cjs/",
      "**/playwright-report/",
      "**/playwright-coverage/",
      "**/playwright-screenshots/",
      "**/playwright-videos",
      "**/service-worker.js", // TODO: Remove this ignore
      "**/Static/", // TODO: Remove this ignore
      "**/*.js", // TODO: Remove this ignore
      "packages/BrowserRunner/Tests/SyntheticRuntime/Fixtures/*.cjs", // CommonJS fork fixtures are intentionally outside the TypeScript project.
      "packages/Probe/Tests/Utils/Monitors/SyntheticRuntime/Fixtures/*.cjs", // CommonJS fork fixtures are intentionally outside the TypeScript project.
      "packages/Probe/Tests/TestingUtils/FakeTcpdump.cjs", // A stand-in for tcpdump the runner's tests start as a child process: plain CommonJS, outside the TypeScript project.
      "packages/Common/Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansionWorker.cjs", // The worker thread that reads external .ics calendars: a worker starts a fresh Node, which loads JavaScript, so plain CommonJS, outside the TypeScript project.
      "packages/Common/Server/Utils/DataSecurity/Model/NameAddressModelWorker.cjs", // The worker thread that runs Data Security's names-and-addresses model: a worker starts a fresh Node, which loads JavaScript, so plain CommonJS, outside the TypeScript project.
      "packages/Common/Server/Utils/DataSecurity/Model/NameAddressModelNetworkLockdown.cjs", // What that worker thread loads first, to shut every network API: plain CommonJS, as the worker is.
      "packages/Common/Tests/Server/Utils/DataSecurity/Model/Fixtures/*.cjs", // Worker threads the model's tests start in its place, and one that tries the network after the lockdown: plain CommonJS, outside the TypeScript project.
      "packages/App/FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationWorker.cjs", // The compatible endpoints' translation thread: a worker starts a fresh Node, which loads JavaScript, so plain CommonJS, outside the TypeScript project.
      "packages/App/Tests/Telemetry/Compatible/Fixtures/*.cjs", // Threads the translation pool's tests start in its place (one that never starts, one that stops mid-request): plain CommonJS, outside the TypeScript project.
      "packages/App/FeatureSet/Telemetry/Utils/Dsym/DsymUploadWorker.cjs", // The thread a dSYM upload is read in: a worker starts a fresh Node, which loads JavaScript, so plain CommonJS, outside the TypeScript project.
      "packages/App/Tests/Telemetry/Dsym/Fixtures/*.cjs", // Threads the dSYM upload thread's tests start in its place (one that cannot load, one that does what its upload is named): plain CommonJS, outside the TypeScript project.
      "packages/Common/Server/Utils/OpenAPISpecWorker.cjs", // The worker thread the App builds its OpenAPI spec in: a worker starts a fresh Node, which loads JavaScript, so plain CommonJS, outside the TypeScript project.
      "packages/App/Tests/Utils/Fixtures/*.cjs", // Worker threads the OpenAPI spec thread's tests start in its place: plain CommonJS, outside the TypeScript project.
      "Tests/Ops/openstack-e2e/whole-path-pages.cjs", // What the whole path's real pages look like, which whole-path.py runs with plain Node in Playwright's image: plain CommonJS, outside the TypeScript project.
      "packages/SDK/src/generated/", // What `oneuptime generate ts-sdk` writes from ou-schema-ir, never edited by hand: its generator's tests and tsc check it, and CI fails when it is stale.
      "packages/SDK/Tests/Fixtures/Uncompiled/", // Descriptors that must not compile, which the SDK's GeneratedTypes test compiles on purpose: outside every TypeScript project.
      "**/tmp/",
      "**/temp/",
      "**/.tmp/",
      "**/.temp/",
      "**/logs/",
      "**/*.log",
      "**/greenlock/",
      "**/Certs/",
      "**/Backups/",
      "**/.git/",
      "**/.claude/worktrees/", // Full repo copies; linting them re-lints every file once per worktree.
      "**/.vscode/",
      "**/.eslintcache",
      "**/views/",
    ],
  },
  eslint.configs.recommended,
  ...tseslint.configs.recommended, // TODO: make this strict and not recommended
  eslintPluginPrettierRecommended,
  {
    plugins: {
      "unused-imports": unusedImports,
      react: react,
    },

    rules: {
      "react/prop-types": "off", // TODO: Remove this rule
      "no-control-regex": "error", // TODO: Remove this rule
      "@typescript-eslint/no-explicit-any": "off", // TODO: Remove this rule
      "@typescript-eslint/no-var-requires": "error",
      "@typescript-eslint/no-duplicate-enum-values": "off", // TODO: Remove this rule
      "no-constant-binary-expression": "error",
      "@typescript-eslint/ban-ts-comment": "error",
      "multiline-comment-style": "error",
      "@typescript-eslint/no-floating-promises": "off", // TODO: Remove this rule
      "no-fallthrough": "error",
      "no-unreachable": "error",
      "no-cond-assign": "error",
      "valid-typeof": "error",
      "no-func-assign": "error",
      curly: "error",
      "no-extra-semi": "error",
      "no-else-return": "error",
      "no-div-regex": "error",
      "no-octal": "error",
      "no-extra-bind": "error",
      "unicode-bom": "error",
      "no-extra-boolean-cast": "error",
      "wrap-regex": "error",
      "wrap-iife": "error",
      "yield-star-spacing": "error",
      "no-implicit-coercion": "error",
      "no-extra-label": "error",

      "no-lonely-if": "error",
      "no-floating-decimal": "error",
      eqeqeq: "error",
      "dot-notation": "off", // Off because it messes up with typescript compiler.
      "@typescript-eslint/dot-notation": "off", //temp off.
      "linebreak-style": ["error", "unix"],
      "@typescript-eslint/no-empty-interface": [
        "error",
        {
          allowSingleExtends: true,
        },
      ],
      "@typescript-eslint/no-unused-vars": [
        "error",
        {
          argsIgnorePattern: "^_",
        },
      ],
      "@typescript-eslint/no-extra-non-null-assertion": "error",
      "@typescript-eslint/await-thenable": "error",
      "@typescript-eslint/no-non-null-asserted-optional-chain": "error",
      "unused-imports/no-unused-imports": "error",
      "unused-imports/no-unused-vars": [
        "error",
        {
          vars: "all",
          varsIgnorePattern: "^_",
          args: "after-used",
          argsIgnorePattern: "^_",
        },
      ],
      "@typescript-eslint/explicit-member-accessibility": ["error"],
      "no-console": "error",
      "no-undef": "error",
      "no-empty": "error",
      "prefer-arrow-callback": "error",
      "constructor-super": "error",
      "no-case-declarations": "error",
      "no-mixed-spaces-and-tabs": "error",
      "no-useless-escape": "error",
      "prettier/prettier": "error",
      "react/jsx-no-undef": "error",
      "react/jsx-no-bind": [
        "error",
        {
          allowArrowFunctions: true,
          allowBind: false,
          ignoreRefs: false,
        },
      ],
      "react/no-children-prop": "error",
      "react/no-deprecated": "error",
      "react/boolean-prop-naming": "error",
      "react/no-is-mounted": "error",
      "react/no-find-dom-node": "error",
      "one-var-declaration-per-line": "error",
      "arrow-parens": "error",
      "arrow-body-style": ["error", "always"],
      "@typescript-eslint/typedef": [
        "error",
        {
          arrowParameter: true,
          variableDeclaration: true,
        },
      ],
      "@typescript-eslint/strict-boolean-expressions": "off", //Need to enable this very soon
      "@typescript-eslint/explicit-function-return-type": [
        "error",
        {
          allowExpressions: true,
        },
      ],
      "react/no-did-update-set-state": "error",
      "react/no-unknown-property": "error",
      "react/no-unused-prop-types": "error",
      "react/jsx-no-duplicate-props": "error",
      "react/no-unused-state": "error",
      "react/jsx-uses-vars": "error",

      "react/react-in-jsx-scope": "error",

      "react/no-string-refs": "error",
      "jsx-a11y/href-no-hash": [0],
      "react/no-unescaped-entities": "error",
      "react/display-name": "error",
      "react/jsx-pascal-case": "error",
      "array-callback-return": "error",
      "no-loop-func": "error",
      "no-duplicate-imports": "error",
      "no-promise-executor-return": "error",
      "capitalized-comments": "off", // this is turned off because some commented code should not be capitalized.
      "for-direction": "error",
      "getter-return": "error",
      "no-async-promise-executor": "error",
      "prefer-const": [
        "error",
        {
          destructuring: "any",
          ignoreReadBeforeAssign: false,
        },
      ],
      "no-var": "error",
      "object-curly-spacing": ["error", "always"],
      "no-unneeded-ternary": "error",
      "@typescript-eslint/no-restricted-types": [
        "error",
        {
          types: {
            String: {
              message: "Use 'string' instead of 'String'",
              fixWith: "string",
            },
            Boolean: {
              message: "Use 'boolean' instead of 'Boolean'",
              fixWith: "boolean",
            },
            Number: {
              message: "Use 'number' instead of 'Number'",
              fixWith: "number",
            },
            "{}": {
              message: "Use 'Record<string, unknown>' instead of '{}'",
            },
            Object: {
              message: "Use 'Record<string, unknown>' instead of 'Object'",
            },
            object: {
              message: "Use 'Record<string, unknown>' instead of 'object'",
            },
            Function: {
              message: "Use a specific function type instead of 'Function'",
            },
          },
        },
      ],
    },
    settings: {
      react: {
        version: "18.1.0",
      },
    },
    languageOptions: {
      globals: {
        ...globals.browser,
        ...globals.node,
        ...globals.jest,
        JSX: true,
        require: true,
        process: true,
        module: true,
        __dirname: true,
        exports: true,
        NodeJS: true,
        PromiseSettledResult: true,
        // The two halves of a PromiseSettledResult, TypeScript's own types too.
        PromiseFulfilledResult: true,
        PromiseRejectedResult: true,
        AsyncIterable: true,
        AsyncIterator: true,
        /*
         * TypeScript's own types from its ES2015 lib. A package whose tsconfig
         * extends a base from its own node_modules (MobileApp's
         * expo/tsconfig.base) falls back to TypeScript's default lib in the
         * lint job, which installs only the root's dependencies, and that lib
         * has ReadonlyArray but not these.
         */
        ReadonlySet: true,
        ReadonlyMap: true,
      },
      parserOptions: {
        projectService: true,
        createDefaultProgram: false,
        tsconfigRootDir: __dirname,
      },
    },
    linterOptions: {
      reportUnusedDisableDirectives: false, // Disable for performance
    },
  },
  /*
   * Enterprise Edition boundary, three disjoint file sets (a later config
   * object REPLACES a rule's options for the files it matches, so they must
   * not overlap).
   */
  {
    // Core: no ee/ path and no ee package, at all.
    files: TYPESCRIPT_FILES,
    ignores: ["ee/**", ...ENTERPRISE_PLUGIN_ENTRY_FILES],
    rules: {
      "no-restricted-imports": [
        "error",
        { patterns: [EE_PATH_SEGMENT_PATTERN, EE_PACKAGE_PATTERN] },
      ],
    },
  },
  {
    /*
     * The two plugin entry files: the bare "@oneuptime/ee-<frontend>"
     * specifier only - never a path into ee/, never the ee package itself.
     */
    files: ENTERPRISE_PLUGIN_ENTRY_FILES,
    rules: {
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            EE_PATH_SEGMENT_PATTERN,
            {
              regex: "^@oneuptime/ee($|/)",
              caseSensitive: true,
              message:
                "Import the Enterprise UI through its bare plugin specifier (@oneuptime/ee-dashboard or @oneuptime/ee-admin-dashboard) only.",
            },
          ],
        },
      ],
    },
  },
  {
    /*
     * ee/ reaches core as Common/..., App/..., @oneuptime/dashboard/... and
     * @oneuptime/admin-dashboard/... - the specifiers its build, tsconfigs
     * and jest config map. A relative path into packages/ works on one
     * checkout layout only (the image puts ee/ at /usr/src/ee).
     */
    files: ["ee/**/*.ts", "ee/**/*.tsx", "ee/**/*.mts", "ee/**/*.cts"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            {
              regex: "^(\\./)?(\\.\\./)+packages(/|$)",
              caseSensitive: true,
              message:
                "ee/ must import core as Common/..., App/..., @oneuptime/dashboard/... or @oneuptime/admin-dashboard/..., never through a relative path into packages/.",
            },
          ],
        },
      ],
    },
  },
  /*
   * A file's own regular expression escape, where the shared escapeRegExp
   * (Common/Utils/RegExpEscape) can be imported, and a partial one anywhere:
   * caught here, before the code scanning guards catch it on main
   * (Scripts/Lint/OwnRegExpEscape.js says which files get which).
   */
  ...ownRegExpEscape.CONFIGS,
);

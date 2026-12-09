"use strict";

/**
 * The list of every setting OneUptime reads (#12879,
 * packages/Common/Server/Config/Settings.ts) is what config.example.env's
 * ADVANCED part, the docs' settings reference, npm run config -- check, npm
 * start's and the doctor's checks, the Helm chart's warning of an extraEnv
 * name OneUptime does not read, the support bundle and Admin Dashboard >
 * Settings > Configuration are made from. A setting the code reads and the
 * list does not hold is a setting all of them get wrong, so:
 *
 *   - every name the server's code reads is in the list (the reads are found
 *     with TypeScript's parser, Utils/ServerEnvironmentReads.js);
 *   - each call of the server's shared parsers with the name written out
 *     (parseBooleanEnvVar, parseEnumEnvVar, parseNumberEnvVar,
 *     parseIntEnvVar, and the functions that only hand them a name) reads
 *     the setting as the list says: its type, default, values and bounds
 *     (Utils/ServerSettingParses.js);
 *   - each chart value the list names is in the chart's values.yaml, and
 *     npm run export-helm-values (ExportHelmValues.js) moves each setting to
 *     one of them.
 *
 * SettingRegistry.json and files/setting-names.txt, which the install
 * scripts and the chart read, are generated from the list: the drift test is
 * packages/Common/Tests/Server/Config/SettingFiles.test.ts.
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
  test("each name the parser finds the server's code reading, the sign-in rate limits among them", () => {
    const reads = serverEnvironmentReads(ts, files);
    const unlisted = Array.from(reads.names.keys())
      .filter((name) => {
        return !isRegisteredName(REGISTRY, name);
      })
      .sort()
      .map((name) => {
        return `${name} (${Array.from(reads.names.get(name))
          .map((file) => {
            return path.relative(REPO_ROOT, file);
          })
          .join(", ")})`;
      });

    expect(reads.names.size).toBeGreaterThan(500);
    expect(reads.names.has("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW")).toBe(
      true,
    );
    // Add each to packages/Common/Server/Config/Settings/, then run npm run generate-settings.
    expect(unlisted).toEqual([]);
  }, 300000);
});

describe("the server's parsers read each setting as the list says", () => {
  let calls = null;

  beforeAll(() => {
    calls = serverSettingParses(ts, files);
  }, 300000);

  test("the calls are found: the sign-in switches, log level and pool sizes among them, and those through a function that only hands the name on", () => {
    const names = new Set(
      calls.map((call) => {
        return call.name;
      }),
    );

    expect(calls.length).toBeGreaterThan(80);
    expect(names.has("LOG_LEVEL") || names.has("DISABLE_INSTANCE_CHECK_IN")).toBe(
      true,
    );
    expect(
      calls.some((call) => {
        return call.via === "parsePositiveIntegerFromEnv";
      }),
    ).toBe(true);
  });

  test("each call's type, default, values and bounds are the list's", () => {
    const disagreements = [];

    for (const call of calls) {
      const setting = REGISTRY.byName.get(call.name);
      const where = `${path.relative(REPO_ROOT, call.file)}:${call.line}`;

      if (!setting) {
        disagreements.push(`${call.name}: not in the list (${where})`);
        continue;
      }

      const problems = [];
      const isWhole =
        call.type === "integer" ||
        (call.type === "number" && Boolean(call.options.isInteger));
      const types =
        call.type === "boolean"
          ? ["boolean"]
          : call.type === "enum"
            ? ["enum"]
            : isWhole
              ? ["integer", "duration"]
              : ["number"];

      if (types.indexOf(setting.type) === -1) {
        problems.push(`type ${setting.type}, read as ${types.join(" or ")}`);
      }

      // parseNumberEnvVar reads a whole number written any way a number is; parseIntEnvVar digits alone.
      if (
        isWhole &&
        Boolean(setting.isAnyNumberForm) !== (call.type === "number")
      ) {
        problems.push(
          `isAnyNumberForm ${Boolean(setting.isAnyNumberForm)}, read by ${call.parser}`,
        );
      }

      /*
       * A default the setting could not be set to (0 where it must be more
       * than 0) stands for none: unset, the setting does nothing
       * (DATABASE_MAX_QUEUE_JOB_CONNECTIONS), and the list gives no default.
       */
      const smallest =
        call.type === "integer" && call.options.min === undefined
          ? 1
          : call.options.min;
      const isNoDefault =
        typeof call.defaultValue === "number" &&
        smallest !== undefined &&
        (call.options.isMinExcluded
          ? call.defaultValue <= smallest
          : call.defaultValue < smallest);
      const listedDefault = isNoDefault ? undefined : call.defaultValue;

      if (
        call.defaultValue !== undefined &&
        typeof call.defaultValue !== "object" &&
        String(listedDefault) !== String(setting.default)
      ) {
        problems.push(`default ${setting.default}, read with ${call.defaultValue}`);
      }

      if (call.type === "enum" && Array.isArray(call.values)) {
        const read = call.values.slice().sort().join(", ");
        const listed = (setting.values || []).slice().sort().join(", ");

        if (read !== listed) {
          problems.push(`values ${listed}, read as ${read}`);
        }
      }

      if (
        (call.type === "boolean" || call.type === "enum") &&
        Boolean(call.options.isExact) !== Boolean(setting.isExact)
      ) {
        problems.push(`isExact ${Boolean(setting.isExact)}`);
      }

      if (call.type === "integer" || call.type === "number") {
        // parseIntEnvVar's smallest is 1 unless it says another.
        const min =
          call.type === "integer" && call.options.min === undefined
            ? 1
            : call.options.min;

        if (min !== setting.min) {
          problems.push(`min ${setting.min}, read with ${min}`);
        }

        if (call.options.max !== setting.max) {
          problems.push(`max ${setting.max}, read with ${call.options.max}`);
        }

        if (
          Boolean(call.options.isMinExcluded) !== Boolean(setting.isMinExcluded)
        ) {
          problems.push(`isMinExcluded ${Boolean(setting.isMinExcluded)}`);
        }
      }

      if (problems.length > 0) {
        disagreements.push(
          `${call.name}: ${problems.join("; ")} (${call.via || call.parser}, ${where})`,
        );
      }
    }

    // Change the list (packages/Common/Server/Config/Settings/) to what the code reads, then run npm run generate-settings.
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
            `${name}: moved to ${value}, the list names ${listed.join(", ") || "none"}`,
          );
        }
      }

      if (entry.extraEnv && listed.length > 0) {
        disagreements.push(
          `${name}: moved to extraEnv, the list names ${listed.join(", ")}`,
        );
      }
    }

    expect(disagreements).toEqual([]);
  });
});

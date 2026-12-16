"use strict";

/**
 * config.example.env opens on what a self-hoster needs, and keeps every
 * config.env that was made from it working (#6827).
 *
 * The file is copied to config.env on every install, so it is the first thing
 * a self-hoster reads. It used to open on HOST and then run on for 1,068
 * lines and 278 settings, with one line in the middle saying the rest could
 * be ignored. Now it opens on a part short enough to read:
 *
 *   - START HERE: HOST, the one setting that must change;
 *   - email, SMS and phone calls, which are set in the Admin Dashboard at
 *     /admin/setup (#6824) and not in this file;
 *   - HTTPS;
 *   - the secrets npm start fills in;
 *
 * then "Change these only if you need to" (ports, a proxy of your own, custom
 * domains, the version, backups, update checks, the AI provider), and
 * everything else under one ADVANCED banner, grouped. OneUptime Cloud's
 * settings and the tests' are not a self-hoster's: they are in
 * config.cloud.example.env (#12851), which Cloud's tooling and CI add.
 *
 * Regrouping moved settings and changed none: no name is renamed or removed
 * and no default changes, so a config.env made from an older copy keeps
 * working. Fixtures/config.env.14.0.108 holds every setting of the file as
 * 14.0.108 shipped it, before the regrouping; these tests hold the template
 * (with config.cloud.example.env, for the settings it took) to it and run
 * `npm run update`'s merge over it.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  RENAMED_FROM,
  REMOVED_SETTINGS,
  mergeEnvTemplate,
} = require("../../Scripts/Install/MergeEnvTemplate");
const {
  knownSettingNames,
  notReadSettingOf,
  settingNameFindings,
  settingsComposeReads,
} = require("../../Scripts/Install/ConfigSettings");
const {
  GENERATED_SECRETS,
  PLACEHOLDER_MARK,
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { CHANGED_DEFAULTS } = require("../../Scripts/Install/ChangedDefaults");
const { mergeConfig } = require("../../Scripts/Install/Update");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TEMPLATE_PATH = "config.example.env";
// OneUptime Cloud's settings and the tests', out of config.example.env (#12851).
const CLOUD_TEMPLATE_PATH = "config.cloud.example.env";
const FIXTURE_PATH = "Tests/Ops/Fixtures/config.env.14.0.108";
const GUIDE_URL = "https://oneuptime.com/docs/installation/self-hosting-guide";
const GUIDE_PAGE =
  "packages/App/FeatureSet/Docs/Content/en/installation/self-hosting-guide.md";
const ASSIGNMENT = /^([A-Z_][A-Z0-9_]*)=(.*)$/;

// The headings the file is read by, in the order it has them.
const START_HERE = "# START HERE: the one setting you must change";
const EMAIL_SECTION =
  "# Email, SMS and phone calls: set in the Admin Dashboard, not in this file";
const HTTPS_SECTION = "# HTTPS";
const SECRETS_SECTION = "# Secrets: npm start fills these in";
const SOMETIMES_SECTION = "# Change these only if you need to";
const ADVANCED_BANNER = "# ADVANCED: everything below works as it is.";
const CLOUD_GROUP =
  "# --- OneUptime Cloud only: billing, plans, analytics and marketplaces ---";
const TESTS_GROUP = "# --- Development and tests only ---";

// The opening part, up to "Change these only if you need to", stays this short.
const OPENING_LINE_BUDGET = 90;

// Where the settings of the opening and sometimes-changed parts are read.
const READERS = [
  "docker-compose.base.yml",
  "docker-compose.yml",
  "backup.sh",
  "restore.sh",
  // BACKUP_SCHEDULE and BACKUP_AT: the nightly backup npm start schedules (#12897).
  "Scripts/Install/BackupSchedule.js",
  // BACKUP_OFFSITE_*: where each backup is copied off the server (#12899).
  "Scripts/Install/BackupOffsite.sh",
];

// The compose files npm start runs, which hand settings to the containers.
const COMPOSE_READERS = [
  "docker-compose.base.yml",
  "docker-compose.yml",
  "docker-compose.scale.yml",
  "docker-compose.low-ram.yml",
];

// The scripts that read config.env themselves.
const SCRIPT_READERS = [
  "backup.sh",
  "restore.sh",
  // The nightly backup npm start schedules (#12897), and where each backup is copied off the server (#12899).
  "Scripts/Install/BackupSchedule.js",
  "Scripts/Install/BackupOffsite.sh",
  // DOCTOR_SCHEDULE: how often npm start has the doctor report to OneUptime Health (#12820).
  "Scripts/Install/DoctorSchedule.js",
];

/*
 * The settings of config.example.env and config.cloud.example.env no
 * compose file hands a container and no script of SCRIPT_READERS reads,
 * each with what reads it instead. Any other such setting fails the test
 * that reads the whole file (#12877).
 */
const READ_ELSEWHERE = {
  COMPOSE_PROJECT_NAME: "Docker Compose itself, as the name of the stack",
  DATABASE_MIGRATIONS_HOST:
    "npm run generate-postgres-migration and npm run check-postgres-schema-drift, on this machine",
  DATABASE_MIGRATIONS_PORT:
    "npm run generate-postgres-migration and npm run check-postgres-schema-drift, on this machine",
  /*
   * Merged with #12848 and #12842, which added these two to the template
   * beside this test: npm start and the npm scripts read them outside the
   * containers.
   */
  ONEUPTIME_COMPOSE_OVERLAY:
    "Scripts/Install/WithConfig.sh, which adds docker-compose.low-ram.yml to the files Compose reads when it is low-ram, and npm start and the installer, which write the low-RAM profile's answer to it (#12848)",
  ONEUPTIME_MEMORY_SIZED_FOR:
    "npm start (Scripts/Install/MemoryBudget.js), which writes the memory it sized the memory limits for and sizes them again when Docker's memory changes (#12842)",
  SERVER_APP_HOSTNAME:
    "no one from config.env: Docker Compose sets it to app, the app service's name, which the line shows",
};

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

// [{ key, value, line }] for every KEY=value line that is not a comment.
function assignmentsOf(text) {
  return text.split("\n").flatMap((line, index) => {
    const match = ASSIGNMENT.exec(line);

    return match ? [{ key: match[1], value: match[2], line: index }] : [];
  });
}

function keysOf(text) {
  return assignmentsOf(text).map((assignment) => {
    return assignment.key;
  });
}

const TEMPLATE = read(TEMPLATE_PATH);
const LINES = TEMPLATE.split("\n");
const FIXTURE = read(FIXTURE_PATH);
const CLOUD_TEMPLATE = read(CLOUD_TEMPLATE_PATH);

function lineOf(heading) {
  return LINES.indexOf(heading);
}

// The KEY=value lines between two headings.
function keysBetween(from, to) {
  return assignmentsOf(TEMPLATE)
    .filter((assignment) => {
      return assignment.line > lineOf(from) && assignment.line < lineOf(to);
    })
    .map((assignment) => {
      return assignment.key;
    });
}

describe("config.example.env opens on what a self-hoster needs", () => {
  test("the parts come in the order a self-hoster needs them", () => {
    const order = [
      START_HERE,
      EMAIL_SECTION,
      HTTPS_SECTION,
      SECRETS_SECTION,
      SOMETIMES_SECTION,
      ADVANCED_BANNER,
    ].map(lineOf);

    expect(
      order.every((line) => {
        return line > 0;
      }),
    ).toBe(true);
    expect(
      [...order].sort((a, b) => {
        return a - b;
      }),
    ).toEqual(order);
    // Each heading is there once.
    for (const heading of [START_HERE, SOMETIMES_SECTION, ADVANCED_BANNER]) {
      expect(
        LINES.filter((line) => {
          return line === heading;
        }),
      ).toHaveLength(1);
    }
  });

  test("it is still a file bash reads, and it opens by saying where the guide is", () => {
    expect(LINES[0]).toBe("#!/usr/bin/env bash");
    expect(TEMPLATE.slice(0, TEMPLATE.indexOf(START_HERE))).toContain(
      GUIDE_URL,
    );
    // The guide it names is a docs page.
    expect(fs.existsSync(path.join(REPO_ROOT, GUIDE_PAGE))).toBe(true);
    expect(read("packages/App/FeatureSet/Docs/Utils/Nav.ts")).toContain(
      'url: "/docs/installation/self-hosting-guide"',
    );
  });

  test("HOST is the first setting, alone under START HERE, and ships as localhost", () => {
    expect(assignmentsOf(TEMPLATE)[0]).toEqual(
      expect.objectContaining({ key: "HOST", value: "localhost" }),
    );
    expect(keysBetween(START_HERE, EMAIL_SECTION)).toEqual(["HOST"]);
  });

  test("email, SMS and calls are not settings of this file: the section sends people to /admin/setup and its tests", () => {
    const section = LINES.slice(
      lineOf(EMAIL_SECTION),
      lineOf(HTTPS_SECTION),
    ).join("\n");
    const routeMap = read(
      "packages/App/FeatureSet/AdminDashboard/src/Utils/RouteMap.ts",
    );
    const testSends = read(
      "packages/Common/Types/ServerSetup/ServerTestSend.ts",
    );

    expect(keysBetween(EMAIL_SECTION, HTTPS_SECTION)).toEqual([]);
    expect(section).toContain("<HOST>/admin/setup");
    expect(routeMap).toContain(
      "[PageMap.SERVER_SETUP]: new Route(`/admin/setup`),",
    );
    // The buttons it names are the ones the Admin Dashboard draws.
    for (const button of [
      "Send test email",
      "Send test SMS",
      "Make test call",
    ]) {
      expect(section).toContain(`"${button}"`);
      expect(testSends).toContain(`translationKey("${button}")`);
    }
  });

  test("HTTPS holds the two settings that turn it on, off by default", () => {
    const https = keysBetween(HTTPS_SECTION, SECRETS_SECTION);

    expect(https.slice(0, 2)).toEqual(["PROVISION_SSL", "HTTP_PROTOCOL"]);
    expect(https).toEqual(
      expect.arrayContaining([
        "HSTS_MAX_AGE_SECONDS",
        "LETS_ENCRYPT_NOTIFICATION_EMAIL",
      ]),
    );
    expect(TEMPLATE).toMatch(/^PROVISION_SSL=false$/m);
    expect(TEMPLATE).toMatch(/^HTTP_PROTOCOL=http$/m);
  });

  test("the secrets part holds only placeholders, each one npm start replaces", () => {
    const secrets = assignmentsOf(TEMPLATE).filter((assignment) => {
      return (
        assignment.line > lineOf(SECRETS_SECTION) &&
        assignment.line < lineOf(SOMETIMES_SECTION)
      );
    });

    expect(secrets.length).toBeGreaterThanOrEqual(8);
    for (const secret of secrets) {
      expect({
        key: secret.key,
        placeholder: secret.value.includes(PLACEHOLDER_MARK),
      }).toEqual({
        key: secret.key,
        placeholder: true,
      });
    }
    // npm start's generated secrets that live here are among them.
    expect(
      secrets.map((secret) => {
        return secret.key;
      }),
    ).toEqual(
      expect.arrayContaining(
        GENERATED_SECRETS.filter((key) => {
          return key !== "GLOBAL_RUNNER_KEY";
        }),
      ),
    );
  });

  test(`the opening part, up to "Change these only if you need to", is short enough to read: at most ${OPENING_LINE_BUDGET} lines`, () => {
    expect(lineOf(SOMETIMES_SECTION)).toBeLessThanOrEqual(OPENING_LINE_BUDGET);
    // ...and it is a small share of a file that keeps every setting.
    expect(LINES.length).toBeGreaterThan(OPENING_LINE_BUDGET * 10);
  });

  test("every setting above ADVANCED is one Docker Compose or the backup scripts read", () => {
    const readers = READERS.map(read).join("\n");
    const unread = keysBetween(LINES[0], ADVANCED_BANNER).filter((key) => {
      return !new RegExp(`\\b${key}\\b`).test(readers);
    });

    expect(keysBetween(LINES[0], ADVANCED_BANNER).length).toBeGreaterThan(40);
    expect(unread).toEqual([]);
  });

  test("OneUptime Cloud's settings and the tests' are not here: config.cloud.example.env holds them, in their own groups (#12851)", () => {
    const cloudLines = CLOUD_TEMPLATE.split("\n");
    const cloudKeys = keysOf(CLOUD_TEMPLATE);
    const between = (from, to) => {
      return assignmentsOf(CLOUD_TEMPLATE)
        .filter((assignment) => {
          return (
            assignment.line > cloudLines.indexOf(from) &&
            (to === null || assignment.line < cloudLines.indexOf(to))
          );
        })
        .map((assignment) => {
          return assignment.key;
        });
    };

    expect(lineOf(CLOUD_GROUP)).toBe(-1);
    expect(lineOf(TESTS_GROUP)).toBe(-1);
    expect(cloudLines.indexOf(CLOUD_GROUP)).toBeGreaterThan(0);
    expect(cloudLines.indexOf(TESTS_GROUP)).toBeGreaterThan(
      cloudLines.indexOf(CLOUD_GROUP),
    );

    for (const key of [
      "BILLING_ENABLED",
      "SUBSCRIPTION_PLAN_BASIC",
      "AWS_MARKETPLACE_ACCESS_KEY_ID",
      "GOOGLE_TAG_MANAGER_ENABLED",
      "MARKETING_WEBHOOK_URL",
    ]) {
      expect({
        key,
        cloud: between(CLOUD_GROUP, TESTS_GROUP).includes(key),
        here: keysOf(TEMPLATE).includes(key),
      }).toEqual({ key, cloud: true, here: false });
    }

    expect(between(TESTS_GROUP, null)).toEqual(
      expect.arrayContaining([
        "E2E_TEST_IS_USER_REGISTERED",
        "E2E_TESTS_FAILED_WEBHOOK_URL",
      ]),
    );
    // No setting is in both.
    expect(
      cloudKeys.filter((key) => {
        return keysOf(TEMPLATE).includes(key);
      }),
    ).toEqual([]);
  });

  test("every setting is set once", () => {
    const keys = keysOf(TEMPLATE);
    const twice = keys.filter((key, index) => {
      return keys.indexOf(key) !== index;
    });

    expect(twice).toEqual([]);
  });
});

describe("every setting of config.example.env is read by something (#12877)", () => {
  /*
   * A setting nothing reads does nothing in config.env, without a word:
   * SESSION_REPLAY_INGEST_ENABLED, the kill switch the template documents,
   * was one until the app took it by name. Each setting of the whole file is
   * handed to a container by a compose file npm start runs, read by a backup
   * script, or named here with what reads it instead.
   */
  const unreadSettings = (templateText) => {
    const composeReads = new Set();

    for (const file of COMPOSE_READERS) {
      for (const name of settingsComposeReads(read(file))) {
        composeReads.add(name);
      }
    }
    const scripts = SCRIPT_READERS.map(read).join("\n");

    return keysOf(templateText).filter((key) => {
      return (
        !composeReads.has(key) &&
        !new RegExp(`\\b${key}\\b`).test(scripts) &&
        !(key in READ_ELSEWHERE)
      );
    });
  };

  test("by a compose file, by a backup script, or by what READ_ELSEWHERE names", () => {
    expect(keysOf(TEMPLATE).length).toBeGreaterThan(300);
    expect(unreadSettings(TEMPLATE)).toEqual([]);
    // And config.cloud.example.env's, which Cloud's tooling adds to config.env (#12851).
    expect(keysOf(CLOUD_TEMPLATE).length).toBeGreaterThan(30);
    expect(unreadSettings(CLOUD_TEMPLATE)).toEqual([]);
  });

  test("a setting none of them names fails it", () => {
    const withMadeUp = `${TEMPLATE}\n# Read by nothing.\nMADE_UP_SETTING=1\n`;

    expect(unreadSettings(withMadeUp)).toEqual(["MADE_UP_SETTING"]);
  });

  test("each name READ_ELSEWHERE lists is in a template, and no compose file hands it on", () => {
    const keys = keysOf(TEMPLATE).concat(keysOf(CLOUD_TEMPLATE));
    const composeText = COMPOSE_READERS.map(read).join("\n");

    for (const name of Object.keys(READ_ELSEWHERE)) {
      expect({ name, inTemplate: keys.includes(name) }).toEqual({
        name,
        inTemplate: true,
      });
      expect({
        name,
        interpolated: composeText.includes(`\${${name}`),
      }).toEqual({ name, interpolated: false });
    }
  });

  test("the session replay settings are among them: the app container takes each one", () => {
    const replay = keysOf(TEMPLATE).filter((key) => {
      return /SESSION_REPLAY/.test(key);
    });
    const appEnvironment = yaml.load(read("docker-compose.base.yml")).services
      .app.environment;

    expect(replay).toEqual(
      expect.arrayContaining([
        "SESSION_REPLAY_INGEST_ENABLED",
        "SESSION_REPLAY_ENABLED_BY_DEFAULT",
      ]),
    );
    expect(replay.length).toBeGreaterThanOrEqual(6);

    for (const key of replay) {
      expect({ key, inApp: key in appEnvironment }).toEqual({
        key,
        inApp: true,
      });
    }
  });
});

describe("a config.env made from an older copy keeps working", () => {
  const before = assignmentsOf(FIXTURE);
  // config.example.env, and config.cloud.example.env for the settings it took (#12851).
  const now = new Map(
    assignmentsOf(TEMPLATE)
      .concat(assignmentsOf(CLOUD_TEMPLATE))
      .map((assignment) => {
        return [assignment.key, assignment.value];
      }),
  );

  test("the fixture is the file as 14.0.108 shipped it: 278 settings, HOST first", () => {
    expect(before).toHaveLength(278);
    expect(before[0]).toEqual(
      expect.objectContaining({ key: "HOST", value: "localhost" }),
    );
  });

  test("every name it holds is still in a template, renamed with its old name kept, or removed with a reason npm run update says", () => {
    const renamedFrom = new Set(Object.values(RENAMED_FROM));
    const removed = new Set(
      REMOVED_SETTINGS.map((entry) => {
        return entry.name;
      }),
    );
    const gone = before
      .map((assignment) => {
        return assignment.key;
      })
      .filter((key) => {
        return !now.has(key) && !renamedFrom.has(key) && !removed.has(key);
      });

    expect(gone).toEqual([]);

    // A removed setting is gone from the template, and the merge names it.
    for (const entry of REMOVED_SETTINGS) {
      expect({ name: entry.name, inTemplate: now.has(entry.name) }).toEqual({
        name: entry.name,
        inTemplate: false,
      });
    }
    // Scripts/Settings/Config/NoLongerRead.ts: the fixture's settings nothing reads any more (#14400).
    expect(
      mergeEnvTemplate(TEMPLATE, FIXTURE).noLongerRead.map((entry) => {
        return entry.name;
      }),
    ).toEqual([
      "AVERAGE_EXCEPTION_ROW_SIZE_IN_BYTES",
      "AVERAGE_LOG_ROW_SIZE_IN_BYTES",
      "AVERAGE_METRIC_ROW_SIZE_IN_BYTES",
      "AVERAGE_SPAN_ROW_SIZE_IN_BYTES",
      "DISABLE_TELEMETRY_FOR_TEST_SERVER",
      "ENABLE_PROFILING_FOR_TEST_SERVER",
      "FLUENT_LOGS_CONCURRENCY",
      "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_DISK_BYTES",
      "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
      "GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET",
      "GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY",
      "GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME",
      "GOOGLE_CLOUD_MARKETPLACE_USAGE_METRIC",
      "INBOUND_EMAIL_PROVIDER",
      "NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK",
      "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT",
      "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER",
      "NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT",
      "OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL",
      "SESSION_REPLAY_INLINE_STAGING_MAX_BYTES",
      "SESSION_REPLAY_WORKER_CONCURRENCY",
      "TELEMETRY_FANIN_MAX_BATCH_ROWS_SESSION_REPLAY",
      "TELEMETRY_FANIN_MAX_PENDING_ROWS",
      "TELEMETRY_FANIN_RETRY_MAX_ATTEMPTS",
      "VALKEY_IP_FAMILY",
      "WATCHED_TABLES_INCLUDED_PER_PROJECT",
      "WATCHED_TABLE_PRICE_IN_USD",
      "WATCHED_TABLE_VOLUME_PRICE_IN_USD",
      "WATCHED_TABLE_VOLUME_THRESHOLD",
    ]);
  });

  test("over the fixture and the template itself, npm start and npm run doctor find no name OneUptime does not read", () => {
    const known = knownSettingNames(REPO_ROOT, new Map());

    expect(known).not.toBeNull();
    /*
     * The older copy sets settings nothing reads any more (#14400): those
     * are named as such, and nothing else is.
     */
    expect(
      settingNameFindings(readSettings(FIXTURE), known).filter((entry) => {
        return entry.id !== "setting-no-longer-read";
      }),
    ).toEqual([]);
    expect(
      settingNameFindings(readSettings(FIXTURE), known)
        .map((entry) => {
          return entry.name;
        })
        .every((name) => {
          return notReadSettingOf(name) !== null;
        }),
    ).toBe(true);
    // The template ships each setting nothing reads empty or at its shipped value: nobody set it.
    expect(settingNameFindings(readSettings(TEMPLATE), known)).toEqual([]);
  });

  test("npm run update's merge keeps every line of it, in its order, and adds only names the template gained", () => {
    const merged = mergeEnvTemplate(TEMPLATE, FIXTURE);
    const mergedLines = merged.contents.split("\n");
    const fixtureLines = FIXTURE.replace(/\n$/, "").split("\n");

    expect(mergedLines.slice(0, fixtureLines.length)).toEqual(fixtureLines);

    const added = keysOf(mergedLines.slice(fixtureLines.length).join("\n"));
    const known = new Set(keysOf(FIXTURE));

    for (const key of added) {
      expect({ key, new: !known.has(key) }).toEqual({ key, new: true });
    }
    // npm run update names each one (#12878).
    expect(merged.added).toEqual(added);
    expect(added.length).toBeGreaterThan(0);
    expect(merged.carriedOver).toEqual([]);
    expect(merged.imageTagChanges).toEqual([]);
  });

  test("each setting the merge adds sits under the comment the template explains it by, below one header naming the release", () => {
    const merged = mergeEnvTemplate(TEMPLATE, FIXTURE, { release: "18.4.0" });
    const fixtureLines = FIXTURE.replace(/\n$/, "").split("\n");
    const appended = merged.contents.split("\n").slice(fixtureLines.length);
    const isComment = (line) => {
      return line.startsWith("#");
    };
    // The comment lines above `index`, past the settings of its group.
    const commentAbove = (lines, index) => {
      let at = index - 1;

      while (at >= 0 && ASSIGNMENT.test(lines[at])) {
        at--;
      }

      const end = at + 1;

      while (at >= 0 && isComment(lines[at])) {
        at--;
      }

      return lines.slice(at + 1, end);
    };

    expect(appended.slice(0, 2)).toEqual([
      "",
      "# --- Added by npm run update to 18.4.0 ---",
    ]);
    expect(
      appended.filter((line) => {
        return line.startsWith("# --- Added by");
      }),
    ).toHaveLength(1);

    let withComment = 0;

    for (const key of merged.added) {
      const inTemplate = LINES.findIndex((line) => {
        return line.startsWith(`${key}=`);
      });
      const inMerged = appended.findIndex((line) => {
        return line.startsWith(`${key}=`);
      });
      const comment = commentAbove(LINES, inTemplate);

      expect({ key, line: appended[inMerged] }).toEqual({
        key,
        line: LINES[inTemplate],
      });
      expect({ key, comment: commentAbove(appended, inMerged) }).toEqual({
        key,
        comment: comment.length > 0 ? comment : expect.any(Array),
      });
      withComment += comment.length > 0 ? 1 : 0;
    }

    expect(withComment).toBeGreaterThan(0);
  });

  test("regrouping changed no default: what the template held then, it holds now", () => {
    /*
     * A default that changes on purpose later is a change of its own:
     * Scripts/Install/ChangedDefaults.js lists it, with the release that
     * last shipped the old value and why, and npm run update moves an
     * install still at the old value, or says so (#12836).
     */
    const changedOnPurpose = CHANGED_DEFAULTS.map((entry) => {
      return entry.key;
    });
    const changed = before.filter((assignment) => {
      return (
        now.has(assignment.key) &&
        now.get(assignment.key) !== assignment.value &&
        changedOnPurpose.indexOf(assignment.key) === -1
      );
    });

    expect(changed).toEqual([]);
  });

  /*
   * #12836: this config.env held TELEMETRY_WAIT_FOR_ASYNC_INSERT=false, as
   * every one made from July to November 2026 did, and npm run update kept
   * it after 18.1.0 shipped true - acknowledging telemetry ClickHouse had
   * not stored - and said nothing.
   */
  test("npm run update moves its defaults changed on purpose, and says each with its old and new value and why", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-config-update-"),
    );
    const lines = [];

    try {
      fs.writeFileSync(path.join(directory, "config.example.env"), TEMPLATE);
      fs.writeFileSync(path.join(directory, "config.env"), FIXTURE);

      expect(
        mergeConfig({
          cwd: directory,
          release: "18.4.0",
          log: (line) => {
            lines.push(line);
          },
        }),
      ).toBe(true);

      const merged = fs.readFileSync(
        path.join(directory, "config.env"),
        "utf8",
      );

      expect(readSettings(merged).get("TELEMETRY_WAIT_FOR_ASYNC_INSERT")).toBe(
        "true",
      );
      expect(lines).toContain(
        "  ✓ Changed TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env from false, the default up to OneUptime 18.0.0, to true: ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost.",
      );
      expect(merged).toContain(
        [
          "# npm run update to 18.4.0 changed TELEMETRY_WAIT_FOR_ASYNC_INSERT from false:",
          "# ClickHouse acknowledges telemetry, audit log entries and metrics once it has",
          "# stored them, so a write it refuses is retried, not lost.",
          "TELEMETRY_WAIT_FOR_ASYNC_INSERT=true",
        ].join("\n"),
      );

      // Every change config.example.env ships is moved or said; nothing else changes.
      const shipped = readSettings(TEMPLATE);
      const result = readSettings(merged);

      for (const entry of CHANGED_DEFAULTS) {
        const ships = shipped.get(entry.key) === entry.newDefault;
        const said = lines.some((line) => {
          return line.indexOf(entry.key) !== -1;
        });

        expect({
          key: entry.key,
          value: result.get(entry.key),
          said: said,
        }).toEqual({
          key: entry.key,
          value:
            ships && entry.migrate === "auto"
              ? entry.newDefault
              : entry.oldShipped[0],
          said: ships,
        });
      }

      const original = readSettings(FIXTURE);

      for (const assignment of before) {
        const isChange = CHANGED_DEFAULTS.some((entry) => {
          return entry.key === assignment.key;
        });

        if (!isChange) {
          expect({
            key: assignment.key,
            value: result.get(assignment.key),
          }).toEqual({
            key: assignment.key,
            value: original.get(assignment.key),
          });
        }
      }
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("bash reads the template as it reads config.env without errors", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-config-"),
    );

    try {
      fs.copyFileSync(
        path.join(REPO_ROOT, TEMPLATE_PATH),
        path.join(directory, "config.env"),
      );
      const run = spawnSync(
        "bash",
        [
          "--norc",
          "-c",
          'set -a; . ./config.env; printf "%s|%s|%s" "$HOST" "$DATABASE_BACKUP_PASSWORD" "$DATABASE_PASSWORD"',
        ],
        { cwd: directory, encoding: "utf8" },
      );

      expect(run.stderr).toBe("");
      expect(run.status).toBe(0);

      const [host, backupPassword, password] = run.stdout.split("|");

      expect(host).toBe("localhost");
      expect(password).toContain(PLACEHOLDER_MARK);
      expect(backupPassword).toBe("");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

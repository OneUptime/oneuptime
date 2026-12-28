"use strict";

/**
 * Scripts/Install/ChangedDefaults.js: the defaults a release changed on
 * purpose, and what npm run update and npm run doctor do about a config.env
 * that still holds an old one (#12836).
 *
 * config.env is a full copy of config.example.env, and npm run update used
 * to add only the settings it lacked. So every config.env made between July
 * and November 2026 kept TELEMETRY_WAIT_FOR_ASYNC_INSERT=false after 18.1.0
 * shipped true, and went on acknowledging telemetry ClickHouse had not
 * stored, with nothing to say so.
 */

const fs = require("fs");
const path = require("path");
const {
  KEEP_SETTING,
  CHANGED_DEFAULTS,
  keptOf,
  readTemplateSettings,
  oldDefaultsIn,
  applyChangedDefaults,
  changedDefaultFindings,
  withoutFindingsSaid,
} = require("../../Scripts/Install/ChangedDefaults");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const fixtureOf = (release) => {
  return fs.readFileSync(
    path.join(REPO_ROOT, "Tests", "Ops", "Fixtures", `config.env.${release}`),
    "utf8",
  );
};
const FIXTURE = fixtureOf("14.0.108");

const TELEMETRY = "TELEMETRY_WAIT_FOR_ASYNC_INSERT";
const TELEMETRY_WHY =
  "ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost";

const DATABASE_TLS_CHECK = "DATABASE_SSL_REJECT_UNAUTHORIZED";

const entryOf = (key) => {
  return CHANGED_DEFAULTS.find((entry) => {
    return entry.key === key;
  });
};

// A template that ships every new default, as a release does.
const SHIPPED = new Map(
  CHANGED_DEFAULTS.map((entry) => {
    return [entry.key, entry.newDefault];
  }),
);

// npm run update's step over `contents`, with the defaults SHIPPED.
const update = (contents, options) => {
  return applyChangedDefaults(
    Object.assign(
      { contents: contents, templateSettings: SHIPPED, release: "18.4.0" },
      options || {},
    ),
  );
};

describe("the list of defaults changed on purpose", () => {
  test("names each setting once, with every field npm run update, npm run doctor and the guide read", () => {
    const keys = CHANGED_DEFAULTS.map((entry) => {
      return entry.key;
    });

    expect(new Set(keys).size).toBe(keys.length);

    for (const entry of CHANGED_DEFAULTS) {
      expect({
        key: entry.key,
        oldShipped:
          Array.isArray(entry.oldShipped) && entry.oldShipped.length > 0,
        newIsNoOld: entry.oldShipped.indexOf(entry.newDefault) === -1,
        newDefault: typeof entry.newDefault,
        lastShippedIn: /^\d+\.\d+\.\d+$/.test(entry.lastShippedIn),
        why: /^\S.*[^.]$/.test(entry.why),
        migrate: ["auto", "tell"].indexOf(entry.migrate) !== -1,
      }).toEqual({
        key: entry.key,
        oldShipped: true,
        newIsNoOld: true,
        newDefault: "string",
        lastShippedIn: true,
        why: true,
        migrate: true,
      });
    }
  });

  test("config.example.env ships each new default, or still an old one until its change lands, and nothing moves meanwhile", () => {
    const template = readSettings(TEMPLATE);

    for (const entry of CHANGED_DEFAULTS) {
      const shipped = template.get(entry.renamedTo || entry.key);

      expect({
        key: entry.key,
        ships:
          shipped === entry.newDefault ||
          entry.oldShipped.indexOf(shipped) !== -1,
      }).toEqual({ key: entry.key, ships: true });
    }
  });

  test("the 14.0.108 config.env holds an old default of every one, and 12.0.0's that of a setting's older name", () => {
    const settings = readSettings(FIXTURE);
    const older = readSettings(fixtureOf("12.0.0"));

    for (const entry of CHANGED_DEFAULTS) {
      const fixture = entry.renamedTo ? older : settings;

      expect({ key: entry.key, value: fixture.get(entry.key) }).toEqual({
        key: entry.key,
        value: entry.oldShipped[0],
      });
    }
  });

  test("the telemetry one names the OneUptime Health finding that says the same while OneUptime runs", () => {
    const source = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages",
        "Common",
        "Types",
        "InstallationHealth",
        "InstallationHealth.ts",
      ),
      "utf8",
    );

    expect(entryOf(TELEMETRY).healthFinding).toBe("telemetry-fire-and-forget");
    expect(source).toContain(
      'TelemetryFireAndForget = "telemetry-fire-and-forget",',
    );
    // As AnalyticsDatabaseService.shouldWaitForAsyncInsert reads it.
    expect(entryOf(TELEMETRY).readsAsOld).toEqual(["false", "0"]);
  });
});

describe("npm run update", () => {
  test("moves a setting still at an old default to the new one, under a comment that says when and why, and says so", () => {
    const result = update(
      [
        "# Ack mode for telemetry ClickHouse inserts.",
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false",
        "HOST=oneuptime.example.com",
        "",
      ].join("\n"),
    );

    expect(result.contents).toBe(
      [
        "# Ack mode for telemetry ClickHouse inserts.",
        "# npm run update to 18.4.0 changed TELEMETRY_WAIT_FOR_ASYNC_INSERT from false:",
        "# ClickHouse acknowledges telemetry, audit log entries and metrics once it has",
        "# stored them, so a write it refuses is retried, not lost.",
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT=true",
        "HOST=oneuptime.example.com",
        "",
      ].join("\n"),
    );
    expect(result.said).toEqual([
      {
        level: "ok",
        text: `Changed TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env from false, the default up to OneUptime 18.0.0, to true: ${TELEMETRY_WHY}.`,
      },
    ]);
  });

  test("changes the line that sets it last, and keeps its quotes, its export and its line ending", () => {
    const result = update(
      [
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT=true",
        'export TELEMETRY_WAIT_FOR_ASYNC_INSERT = "false"\r',
        "",
      ].join("\n"),
    );
    const lines = result.contents.split("\n");

    expect(lines[0]).toBe("TELEMETRY_WAIT_FOR_ASYNC_INSERT=true");
    expect(lines[lines.length - 2]).toBe(
      'export TELEMETRY_WAIT_FOR_ASYNC_INSERT = "true"\r',
    );
    expect(lines[1]).toMatch(/^# npm run update to 18\.4\.0 changed .*\r$/);
    expect(readSettings(result.contents).get(TELEMETRY)).toBe("true");
  });

  test("says the settings of one change together, each old value once", () => {
    const result = update(
      [
        "DATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}",
        "DATABASE_RESTORE_PASSWORD=${DATABASE_PASSWORD}",
        "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4",
      ].join("\n"),
    );
    const settings = readSettings(result.contents);

    expect(settings.get("DATABASE_BACKUP_PASSWORD")).toBe("");
    expect(settings.get("DATABASE_RESTORE_PASSWORD")).toBe("");
    expect(
      settings.get("GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY"),
    ).toBe("");
    expect(
      result.said.map((said) => {
        return said.text.slice(0, said.text.indexOf(":"));
      }),
    ).toEqual([
      "Changed DATABASE_BACKUP_PASSWORD and DATABASE_RESTORE_PASSWORD in config.env from ${DATABASE_PASSWORD}, the defaults up to OneUptime 18.0.0, to empty",
      "Changed GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY in config.env from 4, the default up to OneUptime 18.4.0, to empty",
    ]);
  });

  test("a setting the new default changes what OneUptime does for its people is said, with how to take it or keep it, and left", () => {
    const contents = "SESSION_REPLAY_ENABLED_BY_DEFAULT=true\n";
    const result = update(contents);

    expect(result.contents).toBe(contents);
    expect(result.said).toEqual([
      {
        level: "warn",
        text: `SESSION_REPLAY_ENABLED_BY_DEFAULT in config.env is true, the default up to OneUptime 18.0.0. OneUptime ships false now: ${entryOf("SESSION_REPLAY_ENABLED_BY_DEFAULT").why}. To take the new default, set SESSION_REPLAY_ENABLED_BY_DEFAULT=false in config.env. To keep true, add ONEUPTIME_KEEP_OLD_DEFAULTS=SESSION_REPLAY_ENABLED_BY_DEFAULT to config.env.`,
      },
    ]);
  });

  /*
   * #13107: a new config.env checks PostgreSQL's certificate. Moving one
   * that reaches PostgreSQL over TLS could cut OneUptime off from its
   * database, where the certificate does not pass: that one is said, and
   * left. Without TLS the setting changes nothing yet, and is moved.
   */
  test("checks PostgreSQL's certificate from now on where config.env reaches PostgreSQL without TLS", () => {
    const result = update(
      [
        "DATABASE_SSL_REJECT_UNAUTHORIZED=false",
        "DATABASE_SSL_CA=",
        "DATABASE_SSL_KEY=",
        "DATABASE_SSL_CERT=",
        "DATABASE_SSL_ENABLED=",
        "",
      ].join("\n"),
    );

    expect(readSettings(result.contents).get(DATABASE_TLS_CHECK)).toBe("true");
    expect(result.said).toEqual([
      {
        level: "ok",
        text: `Changed DATABASE_SSL_REJECT_UNAUTHORIZED in config.env from false, the default up to OneUptime 18.4.0, to true: ${entryOf(DATABASE_TLS_CHECK).why}.`,
      },
    ]);
  });

  test.each([
    ["a CA", "DATABASE_SSL_CA=/etc/oneuptime/rds-ca.pem"],
    ["a client certificate", "DATABASE_SSL_CERT=/etc/oneuptime/client.crt"],
    ["a client key", "DATABASE_SSL_KEY=/etc/oneuptime/client.key"],
    ["DATABASE_SSL_ENABLED", "DATABASE_SSL_ENABLED=true"],
  ])(
    "leaves PostgreSQL's certificate unchecked where config.env reaches PostgreSQL over TLS, with %s, and says so",
    (_name, line) => {
      const contents = [
        "DATABASE_SSL_REJECT_UNAUTHORIZED=false",
        line,
        "",
      ].join("\n");
      const result = update(contents);

      expect(result.contents).toBe(contents);
      expect(result.said).toEqual([
        {
          level: "warn",
          text: `DATABASE_SSL_REJECT_UNAUTHORIZED in config.env is false, the default up to OneUptime 18.4.0. OneUptime ships true now: ${entryOf(DATABASE_TLS_CHECK).why}. It is left, as config.env reaches PostgreSQL over TLS, and OneUptime would not connect to a server whose certificate does not pass: check that yours does first. To take the new default, set DATABASE_SSL_REJECT_UNAUTHORIZED=true in config.env. To keep false, add ONEUPTIME_KEEP_OLD_DEFAULTS=DATABASE_SSL_REJECT_UNAUTHORIZED to config.env.`,
        },
      ]);
    },
  );

  test("npm run doctor names it while config.env reaches PostgreSQL over TLS unchecked, in place of OneUptime Health's own finding", () => {
    const findings = changedDefaultFindings(
      [
        "DATABASE_SSL_REJECT_UNAUTHORIZED=false",
        "DATABASE_SSL_CA=/etc/oneuptime/rds-ca.pem",
        "",
      ].join("\n"),
      SHIPPED,
    );

    expect(
      findings.map((finding) => {
        return [finding.component, finding.covers];
      }),
    ).toEqual([[DATABASE_TLS_CHECK, ["database-tls-unverified"]]]);
  });

  test("with ONEUPTIME_KEEP_OLD_DEFAULTS in config.env already, says to add the name to its list", () => {
    const result = update(
      "SESSION_REPLAY_ENABLED_BY_DEFAULT=true\nONEUPTIME_KEEP_OLD_DEFAULTS=LOG_LEVEL\n",
    );

    expect(result.said).toHaveLength(1);
    expect(result.said[0].text).toMatch(
      / To keep true, add SESSION_REPLAY_ENABLED_BY_DEFAULT to ONEUPTIME_KEEP_OLD_DEFAULTS in config\.env\.$/,
    );
  });

  test.each(["0", "FALSE", "no"])(
    "never writes a value no release shipped (%s), and names one OneUptime reads as the old default",
    (value) => {
      const contents = `TELEMETRY_WAIT_FOR_ASYNC_INSERT=${value}\n`;
      const result = update(contents);
      const readAsOld = value !== "no";

      expect(result.contents).toBe(contents);
      expect(result.said).toEqual(
        readAsOld
          ? [
              {
                level: "warn",
                text: `TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env is ${value}, which OneUptime reads as false, the default up to OneUptime 18.0.0. OneUptime ships true now: ${TELEMETRY_WHY}. To take the new default, set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env. To keep ${value}, add ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT to config.env.`,
              },
            ]
          : [],
      );
    },
  );

  test("changes a setting once: set back under its comment, it is the operator's, and is said", () => {
    const first = update("TELEMETRY_WAIT_FOR_ASYNC_INSERT=false\n");
    const setBack = first.contents.replace(
      "TELEMETRY_WAIT_FOR_ASYNC_INSERT=true",
      "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false",
    );
    const second = update(setBack, { release: "18.5.0" });

    expect(second.contents).toBe(setBack);
    expect(second.said).toHaveLength(1);
    expect(second.said[0].level).toBe("warn");
    expect(second.said[0].text).toContain(
      `To keep false, add ${KEEP_SETTING}=${TELEMETRY} to config.env.`,
    );
    // And a second update over the first's result has nothing to do.
    expect(update(first.contents)).toEqual({
      contents: first.contents,
      said: [],
    });
  });

  test("another setting's comment above does not count as this one's", () => {
    const result = update(
      [
        "# npm run update to 18.4.0 changed LOG_LEVEL from ERROR: ...",
        "LOG_LEVEL=INFO",
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false",
      ].join("\n"),
    );

    expect(readSettings(result.contents).get(TELEMETRY)).toBe("true");
  });

  test.each([
    ["true", true],
    [TELEMETRY, true],
    ["LOG_LEVEL, SESSION_REPLAY_ENABLED_BY_DEFAULT", false],
  ])(
    "ONEUPTIME_KEEP_OLD_DEFAULTS=%s for this update keeps what it names, and says so",
    (keep, keepsTelemetry) => {
      const contents = "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false\n";
      const result = update(contents, { keep: keep });

      expect(result.contents === contents).toBe(keepsTelemetry);
      expect(result.said[0].level).toBe(keepsTelemetry ? "warn" : "ok");

      if (keepsTelemetry) {
        expect(result.said[0].text).toBe(
          `Kept TELEMETRY_WAIT_FOR_ASYNC_INSERT at false in config.env for this update, as ONEUPTIME_KEEP_OLD_DEFAULTS asked. OneUptime ships true now: ${TELEMETRY_WHY}. To keep false from now on, add ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT to config.env.`,
        );
      }
    },
  );

  test.each([
    [`${KEEP_SETTING}=${TELEMETRY},SESSION_REPLAY_ENABLED_BY_DEFAULT`],
    [`${KEEP_SETTING}=true`],
  ])("what config.env's %s keeps is neither changed nor said again", (keep) => {
    const contents = [
      "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false",
      "SESSION_REPLAY_ENABLED_BY_DEFAULT=true",
      keep,
      "",
    ].join("\n");

    expect(update(contents)).toEqual({ contents: contents, said: [] });
  });

  test("a change config.example.env does not ship yet moves nothing and says nothing", () => {
    const contents = "LOG_LEVEL=ERROR\nTELEMETRY_WAIT_FOR_ASYNC_INSERT=false\n";
    const template = new Map(SHIPPED);

    template.set("LOG_LEVEL", "ERROR");

    const result = update(contents, { templateSettings: template });

    expect(readSettings(result.contents).get("LOG_LEVEL")).toBe("ERROR");
    expect(readSettings(result.contents).get(TELEMETRY)).toBe("true");
    expect(
      result.said.map((said) => {
        return said.text;
      }),
    ).not.toContainEqual(expect.stringContaining("LOG_LEVEL"));
  });

  test("without a release to name, the comment says npm run update", () => {
    const result = update("LOG_LEVEL=ERROR\n", { release: "" });

    expect(result.contents.split("\n")[0]).toBe(
      "# npm run update changed LOG_LEVEL from ERROR: OneUptime's warnings reach its",
    );
  });
});

describe("npm run doctor", () => {
  test("warns of each change still at an old default, its settings together, with the fix and how to keep it", () => {
    const findings = changedDefaultFindings(
      [
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false",
        "DATABASE_BACKUP_DIRECTORY=/Backups",
        "DATABASE_RESTORE_DIRECTORY=/Backups",
        "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4",
        "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES=1610612736",
      ].join("\n"),
      SHIPPED,
    );

    expect(findings[0]).toEqual({
      id: "setting-at-old-default",
      component: "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
      level: "warn",
      message: `TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env is false, the default up to OneUptime 18.0.0. OneUptime ships true now: ${TELEMETRY_WHY}.`,
      fix: "Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env, then run npm start. To keep false, add ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT to config.env.",
      covers: ["telemetry-fire-and-forget"],
    });
    expect(
      findings.slice(1).map((entry) => {
        return [entry.message.split(" in config.env ")[0], entry.covers];
      }),
    ).toEqual([
      ["DATABASE_BACKUP_DIRECTORY and DATABASE_RESTORE_DIRECTORY", []],
      [
        "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY and GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
        [],
      ],
    ]);
    expect(findings[2].fix).toBe(
      "Empty GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY and GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES in config.env, then run npm start. To keep 4 and 1610612736, add ONEUPTIME_KEEP_OLD_DEFAULTS=GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY,GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES to config.env.",
    );
  });

  test("names a value no release shipped that OneUptime reads as the old default", () => {
    expect(
      changedDefaultFindings("TELEMETRY_WAIT_FOR_ASYNC_INSERT=0\n", SHIPPED),
    ).toEqual([
      {
        id: "setting-at-old-default",
        component: "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
        level: "warn",
        message: `TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env is 0, which OneUptime reads as false, the default up to OneUptime 18.0.0. OneUptime ships true now: ${TELEMETRY_WHY}.`,
        fix: "Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env, then run npm start. npm run update changes only a value a release shipped. To keep 0, add ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT to config.env.",
        covers: ["telemetry-fire-and-forget"],
      },
    ]);
  });

  test("leaves the backup passwords to the check that names them already, and says nothing of new defaults", () => {
    expect(
      changedDefaultFindings(
        [
          "DATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}",
          "TELEMETRY_WAIT_FOR_ASYNC_INSERT=true",
          "LOG_LEVEL=INFO",
          "SESSION_REPLAY_ENABLED_BY_DEFAULT=false",
        ].join("\n"),
        SHIPPED,
      ),
    ).toEqual([]);
    expect(entryOf("DATABASE_BACKUP_PASSWORD").saidBy).toContain("Doctor.js");
  });

  test("keeps quiet about what ONEUPTIME_KEEP_OLD_DEFAULTS keeps, and names what it lists that is no such setting", () => {
    expect(
      changedDefaultFindings(
        [
          "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false",
          "SESSION_REPLAY_ENABLED_BY_DEFAULT=true",
          `${KEEP_SETTING}=TELEMETRY_WAIT_FOR_ASYNC_INSERT SESION_REPLAY_ENABLED_BY_DEFAULT`,
        ].join("\n"),
        SHIPPED,
      ).map((entry) => {
        return entry.message;
      }),
    ).toEqual([
      expect.stringMatching(
        /^SESSION_REPLAY_ENABLED_BY_DEFAULT in config\.env is true/,
      ),
      "ONEUPTIME_KEEP_OLD_DEFAULTS in config.env names SESION_REPLAY_ENABLED_BY_DEFAULT, which is no setting whose default OneUptime changed, so it keeps nothing there.",
    ]);
  });

  test("with no config.example.env to read, every change applies, as in a release", () => {
    expect(readTemplateSettings("/nonexistent-oneuptime-checkout")).toBe(null);
    expect(
      oldDefaultsIn("LOG_LEVEL=ERROR\n", null).map((item) => {
        return item.entry.key;
      }),
    ).toEqual(["LOG_LEVEL"]);
    expect(readTemplateSettings(REPO_ROOT).get("HOST")).toBe("localhost");
  });

  test("the server's own finding on the same setting is said once, by the doctor's line", () => {
    const answer = {
      status: 200,
      json: {
        findings: [
          { id: "telemetry-fire-and-forget", level: "warn" },
          { id: "setup-email", level: "fix" },
        ],
      },
    };

    expect(
      withoutFindingsSaid(answer, [{ covers: ["telemetry-fire-and-forget"] }])
        .json.findings,
    ).toEqual([{ id: "setup-email", level: "fix" }]);
    expect(withoutFindingsSaid(answer, [{ covers: [] }])).toBe(answer);
    expect(withoutFindingsSaid({ status: 404 }, [{ covers: ["x"] }])).toEqual({
      status: 404,
    });
    // The answer itself is left as it was.
    expect(answer.json.findings).toHaveLength(2);
  });
});

describe("ONEUPTIME_KEEP_OLD_DEFAULTS", () => {
  test.each([
    ["true", { all: true, keys: [] }],
    ["YES", { all: true, keys: [] }],
    ["", { all: false, keys: [] }],
    [
      " LOG_LEVEL,SESSION_REPLAY_ENABLED_BY_DEFAULT  TELEMETRY_WAIT_FOR_ASYNC_INSERT ",
      {
        all: false,
        keys: [
          "LOG_LEVEL",
          "SESSION_REPLAY_ENABLED_BY_DEFAULT",
          "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
        ],
      },
    ],
  ])("%j reads as %j", (text, kept) => {
    expect(keptOf(text)).toEqual(kept);
  });
});

/*
 * VALKEY_HOST=valkey, the default up to 18.7.6, points OneUptime at the
 * bundled Valkey, which Compose now starts only with the ha profile, or the
 * scale overlay with a profile. Empty, the app keeps its cache in its own
 * process, or, with the overlay and a profile, reaches the bundled Valkey
 * all the same, so npm run update moves it; but where the ha profile or a
 * tier's runs processes that share the Valkey, or a tier on another server
 * shares this one's, emptying it could leave the app apart from them: there
 * it is said, and left. It used to be left with the scale overlay and no
 * profile too, which pointed the app at a Valkey Compose did not start
 * (#14660). REDIS_HOST=redis, its name and value before 13.0.0, is treated
 * the same: npm run update kept it for good (#17210).
 */
describe.each([
  ["VALKEY_HOST", "valkey", "18.7.6"],
  ["REDIS_HOST", "redis", "12.0.34"],
])("%s", (VALKEY, OLD_VALUE, LAST_SHIPPED_IN) => {
  const SCALE_OVERLAY =
    "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml";

  const configWith = (lines) => {
    return [`${VALKEY}=${OLD_VALUE}`].concat(lines, [""]).join("\n");
  };

  test.each([
    ["the stock install", []],
    ["the scale overlay alone", [SCALE_OVERLAY]],
    [
      "the scale overlay with its pgbouncer profile alone",
      [SCALE_OVERLAY, "COMPOSE_PROFILES=pgbouncer"],
    ],
    ["ClamAV's profile", ["COMPOSE_PROFILES=clamav"]],
    [
      "PgBouncer on another server",
      ["ONEUPTIME_TIERS_ON_OTHER_HOSTS=pgbouncer"],
    ],
  ])(
    "with %s, where emptying it leaves no process apart, moves to empty, and says so",
    (_name, lines) => {
      const result = update(configWith(lines));

      expect(readSettings(result.contents).get(VALKEY)).toBe("");
      expect(result.said).toEqual([
        {
          level: "ok",
          text: `Changed ${VALKEY} in config.env from ${OLD_VALUE}, the default up to OneUptime ${LAST_SHIPPED_IN}, to empty: ${entryOf(VALKEY).why}.`,
        },
      ]);
    },
  );

  // Before 18.8.0 the queues are in that Valkey, which npm start removes once nothing names it.
  test.each([
    ["18.7.6", OLD_VALUE],
    ["18.8.0", ""],
    [null, ""],
  ])(
    "an update of a server that runs %s ends with it at %j",
    (from, value) => {
      const contents = configWith([]);
      const result = update(contents, { from: from });

      expect(readSettings(result.contents).get(VALKEY)).toBe(value);

      if (value === "") {
        expect(result.said[0].text).toContain(`Changed ${VALKEY} in `);
        return;
      }

      expect(result.contents).toBe(contents);
      expect(result.said).toEqual([
        {
          level: "ok",
          text: `Left ${VALKEY} in config.env at ${OLD_VALUE} for this update: the release that runs keeps its queued jobs in that Valkey, and the new one goes on with them. The next npm run update changes it to empty.`,
        },
      ]);
    },
  );

  test.each([
    ["the ha profile", ["COMPOSE_PROFILES=ha"]],
    [
      "the scale overlay's worker profile",
      [SCALE_OVERLAY, "COMPOSE_PROFILES=worker"],
    ],
    [
      "the critical-worker profile beside ClamAV's",
      [SCALE_OVERLAY, "COMPOSE_PROFILES=clamav, critical-worker"],
    ],
    [
      "the telemetry-writer profile",
      [SCALE_OVERLAY, "COMPOSE_PROFILES=Telemetry-Writer"],
    ],
    [
      "workers on another server that share this one's Valkey",
      [SCALE_OVERLAY, "ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker"],
    ],
    [
      "telemetry writers on another server",
      ["ONEUPTIME_TIERS_ON_OTHER_HOSTS=pgbouncer,telemetry-writer"],
    ],
  ])("with %s, is said, and left", (_name, lines) => {
    const contents = configWith(lines);
    const result = update(contents);

    expect(result.contents).toBe(contents);
    expect(result.said).toEqual([
      {
        level: "warn",
        text: `${VALKEY} in config.env is ${OLD_VALUE}, the default up to OneUptime ${LAST_SHIPPED_IN}. OneUptime ships it empty now: ${entryOf(VALKEY).why}. It is left, as config.env runs a Compose HA or scale profile that starts Valkey, or names a tier on another server that shares it. To take the new default, empty ${VALKEY} in config.env. To keep ${OLD_VALUE}, add ONEUPTIME_KEEP_OLD_DEFAULTS=${VALKEY} to config.env.`,
      },
    ]);
  });
});

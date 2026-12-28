// The defaults a release changed on purpose, and what npm run update and
// npm run doctor do about a config.env that still holds an old one.

const fs = require("fs");
const path = require("path");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { lastAssignmentOf, withValue } = require("./EditConfig");
const { compareVersions } = require("./RunningVersion");
const { listed } = require("./StartOutput");
const { ELSEWHERE_SETTING } = require("./ScaleTiers");

/*
 * WHY
 *
 * config.env is a full copy of config.example.env, made when OneUptime was
 * installed, and npm run update adds only the settings it lacks
 * (MergeEnvTemplate.js). So when a release changes a default on purpose, an
 * install keeps the old one as if someone had chosen it. Every config.env
 * made between July and November 2026 holds
 * TELEMETRY_WAIT_FOR_ASYNC_INSERT=false, and went on acknowledging
 * telemetry ClickHouse had not stored after 18.1.0 shipped true to stop
 * just that (#12836). Nothing said so, and nobody could tell an old default
 * from a value they had set.
 *
 * CHANGED_DEFAULTS is the one list of those changes. A value an older
 * config.example.env shipped was never chosen, so npm run update either:
 *
 *   - moves it to the new default ("auto"), with a comment above it that
 *     says when and why - once: a setting under that comment is the
 *     operator's from then on, whatever it holds; or
 *   - says what changed and why, and leaves it ("tell"), where the new
 *     default changes what OneUptime does for the people who use it
 *     (session replay switched off, fewer synthetic checks at once) or
 *     where backups go.
 *
 * A value no release shipped (TELEMETRY_WAIT_FOR_ASYNC_INSERT=0) is the
 * operator's own: never written, and named by npm run doctor where OneUptime
 * reads it as the old default. npm run doctor lists every setting still at
 * an old default; npm start's own check does not, as these are choices to
 * make, not faults. ONEUPTIME_KEEP_OLD_DEFAULTS in config.env names the
 * settings kept on purpose (true: all of them), which neither touches nor
 * names again; ONEUPTIME_KEEP_OLD_DEFAULTS=true npm run update (or
 * `node Scripts/Install/Update.js --keep-old-defaults`, as npm hands the
 * arguments after -- to the last command of the chain) keeps them for that
 * one update.
 *
 * An entry applies while config.example.env ships its newDefault, so the
 * list may name a change before the template makes it (two changes that
 * land in either order) without moving anything to a default nobody ships.
 *
 * Tests/Ops/ConfigTemplateLayout.test.js reads this list as the defaults
 * changed on purpose, and the upgrade guide's "Settings whose default
 * changed" (installation/upgrading.md) lists every entry.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// Names the settings kept at an old default on purpose: "A,B", or "true".
const KEEP_SETTING = "ONEUPTIME_KEEP_OLD_DEFAULTS";
const TEMPLATE_FILE = "config.example.env";

// The width the comment npm run update writes above a setting it changed wraps at.
const COMMENT_WIDTH = 78;

const BACKUP_PASSWORD_WHY =
  "backup.sh and restore.sh use DATABASE_PASSWORD when it is empty, as config.env cannot refer to one setting from another";
const BACKUP_DIRECTORY_WHY =
  "./Backups is the Backups folder beside config.env, which /Backups also means unless a folder /Backups exists at the server's root";

const VALKEY_HOST_WHY =
  "empty runs single-node in-process cache and pub/sub without a Valkey container; set COMPOSE_PROFILES=ha and VALKEY_HOST=valkey for multi-replica HA";
const VALKEY_HOST_TELL_WHY =
  "config.env runs a Compose HA or scale profile that starts Valkey, or names a tier on another server that shares it";

// Emptied, npm start would remove that Valkey with the jobs in it (#16933).
const VALKEY_HOST_LEFT_ONCE = {
  until: "18.8.0",
  why: "the release that runs keeps its queued jobs in that Valkey, and the new one goes on with them",
};

// The scale tiers that run OneUptime's server beside the app, sharing its Valkey.
const TIERS_SHARING_VALKEY = ["worker", "critical-worker", "telemetry-writer"];

/*
 * config.env runs a Compose profile that starts the bundled Valkey for
 * OneUptime's processes to share - ha, or a scale tier's - or names a tier
 * on another server that shares this one's (ScaleTiers.js): emptying
 * VALKEY_HOST there could leave the app keeping its cache apart from theirs.
 * The scale overlay with no profile starts no Valkey, and its one app takes
 * the new default as the stock install's does: it used to keep valkey there,
 * which pointed the app at a Valkey Compose did not start (#14660).
 */
const usesValkeyComposeProfile = (settings) => {
  const namedIn = (key) => {
    return String(settings.get(key) || "")
      .split(/[\s,]+/)
      .map((entry) => {
        return entry.trim().toLowerCase();
      });
  };

  return (
    namedIn("COMPOSE_PROFILES").some((profile) => {
      return profile === "ha" || TIERS_SHARING_VALKEY.indexOf(profile) !== -1;
    }) ||
    namedIn(ELSEWHERE_SETTING).some((tier) => {
      return TIERS_SHARING_VALKEY.indexOf(tier) !== -1;
    })
  );
};

// config.env reaches PostgreSQL over TLS: DATABASE_SSL_ENABLED, or a CA, client certificate or key.
const reachesPostgresOverTls = (settings) => {
  const value = (key) => {
    return String(settings.get(key) || "").trim();
  };

  return (
    value("DATABASE_SSL_ENABLED").toLowerCase() === "true" ||
    value("DATABASE_SSL_CA") !== "" ||
    value("DATABASE_SSL_CERT") !== "" ||
    value("DATABASE_SSL_KEY") !== ""
  );
};

/*
 * Each default a release changed on purpose:
 *
 *   key            the setting
 *   renamedTo      the name config.example.env ships it under now, for a
 *                  setting's older name, which npm run update keeps
 *                  (MergeEnvTemplate.js)
 *   oldShipped     every value an older config.example.env shipped for it,
 *                  as config.env reads it
 *   newDefault     what config.example.env ships now
 *   lastShippedIn  the last release that shipped an old value
 *   why            what the new default does, said after a colon
 *   migrate        "auto": npm run update moves it, once; "tell": it says so
 *   readsAsOld     values no release shipped that OneUptime reads as the old
 *                  one, in lower case: npm run doctor names them
 *   saidBy         another check of npm run doctor that names the old value
 *                  already, which the doctor says in place of its own line
 *   healthFinding  the OneUptime Health finding that says what the old value
 *                  does while OneUptime runs with it: npm run doctor says
 *                  its own line in that one's place
 *   tellWhen       for an "auto" one: a test of config.env's settings under
 *                  which the new default could stop OneUptime, so npm run
 *                  update says it and leaves it instead, with tellWhy
 *   tellWhy        why it is left then, said after "as"
 *   leftOnce       for an "auto" one a release before `until` works with
 *                  while it runs: { until, why }. An update from such a
 *                  release leaves it and says why; the next one moves it
 */
const CHANGED_DEFAULTS = [
  {
    key: "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
    oldShipped: ["false"],
    newDefault: "true",
    lastShippedIn: "18.0.0",
    why: "ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost",
    migrate: "auto",
    readsAsOld: ["false", "0"],
    healthFinding: "telemetry-fire-and-forget",
  },
  {
    key: "LOG_LEVEL",
    oldShipped: ["ERROR"],
    // As the Helm chart logs (#12762).
    newDefault: "INFO",
    lastShippedIn: "18.4.0",
    why: "OneUptime's warnings reach its log too, such as telemetry it could not store or a setting it could not read",
    migrate: "auto",
    saidBy:
      "LogLevel.js logLevelFindings: LOG_LEVEL at ERROR, and what it keeps out of the logs",
  },
  // #12843: every server told push services OneUptime's support desk ran it.
  {
    key: "VAPID_SUBJECT",
    oldShipped: ["mailto:support@oneuptime.com"],
    newDefault: "",
    lastShippedIn: "18.4.0",
    why: "the push services that deliver browser notifications are given this server's own address, https:// and HOST, to reach you on, not OneUptime's support desk",
    migrate: "auto",
  },
  {
    key: "DATABASE_BACKUP_PASSWORD",
    oldShipped: ["${DATABASE_PASSWORD}"],
    newDefault: "",
    lastShippedIn: "18.0.0",
    why: BACKUP_PASSWORD_WHY,
    migrate: "auto",
    saidBy:
      "Doctor.js configFindings: an unexpanded password, which --fix empties",
  },
  {
    key: "DATABASE_RESTORE_PASSWORD",
    oldShipped: ["${DATABASE_PASSWORD}"],
    newDefault: "",
    lastShippedIn: "18.0.0",
    why: BACKUP_PASSWORD_WHY,
    migrate: "auto",
    saidBy:
      "Doctor.js configFindings: an unexpanded password, which --fix empties",
  },
  {
    key: "SESSION_REPLAY_ENABLED_BY_DEFAULT",
    oldShipped: ["true"],
    newDefault: "false",
    lastShippedIn: "18.0.0",
    why: "session replay is off for every project until you turn it on, so recordings cannot fill ClickHouse's disk before you have sized SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY for it",
    migrate: "tell",
  },
  {
    key: "DATABASE_BACKUP_DIRECTORY",
    oldShipped: ["/Backups"],
    newDefault: "./Backups",
    lastShippedIn: "18.0.0",
    why: BACKUP_DIRECTORY_WHY,
    migrate: "tell",
  },
  {
    key: "DATABASE_RESTORE_DIRECTORY",
    oldShipped: ["/Backups"],
    newDefault: "./Backups",
    lastShippedIn: "18.0.0",
    why: BACKUP_DIRECTORY_WHY,
    migrate: "tell",
  },
  // #12903: no backup.sh made db-31.backup until dumps were named by day.
  {
    key: "DATABASE_RESTORE_FILENAME",
    oldShipped: ["db-31.backup"],
    newDefault: "",
    lastShippedIn: "18.4.0",
    why: "npm run restore restores the newest backup when it is empty, and shows when that backup was made before it asks, where db-31.backup could be two months old",
    migrate: "auto",
  },
  /*
   * probe-1 gets a memory limit from npm start on a server under 16 GB only
   * while both are empty (MemoryBudget.js), and then runs fewer checks at
   * once: a change in what the probe does, so said and left. probe-2 has a
   * limit in no stack OneUptime ships, so empty means what 4 and
   * 1610612736 did.
   */
  {
    key: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
    oldShipped: ["4"],
    newDefault: "",
    lastShippedIn: "18.4.0",
    why: "probe-1 fits its synthetic checks to its memory limit, which npm start gives it on a server with less than 16 GB only while both settings are empty; with no limit it runs 4 at once of up to 1.5 GiB, as these values say",
    migrate: "tell",
  },
  {
    key: "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
    oldShipped: ["1610612736"],
    newDefault: "",
    lastShippedIn: "18.4.0",
    why: "probe-1 fits its synthetic checks to its memory limit, which npm start gives it on a server with less than 16 GB only while both settings are empty; with no limit it runs 4 at once of up to 1.5 GiB, as these values say",
    migrate: "tell",
  },
  {
    key: "GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
    oldShipped: ["4"],
    newDefault: "",
    lastShippedIn: "18.4.0",
    why: "probe-2 fits its synthetic checks to a memory limit you give it, and with none runs 4 at once of up to 1.5 GiB, as before",
    migrate: "auto",
  },
  /*
   * #13107: a new config.env has PostgreSQL's certificate checked. Without
   * TLS to PostgreSQL the setting changes nothing yet, so it is moved; a
   * config.env that reaches PostgreSQL over TLS keeps what it connects
   * with, as a certificate that does not pass would cut OneUptime off from
   * its database.
   */
  {
    key: "DATABASE_SSL_REJECT_UNAUTHORIZED",
    oldShipped: ["false"],
    newDefault: "true",
    lastShippedIn: "18.4.0",
    why: "over TLS, OneUptime accepts only a certificate signed for DATABASE_HOST by the CA in DATABASE_SSL_CA, or by a public CA, so whoever can get between them cannot pose as the database",
    migrate: "auto",
    tellWhen: reachesPostgresOverTls,
    tellWhy:
      "config.env reaches PostgreSQL over TLS, and OneUptime would not connect to a server whose certificate does not pass: check that yours does first",
    healthFinding: "database-tls-unverified",
  },
  {
    key: "VALKEY_HOST",
    oldShipped: ["valkey"],
    newDefault: "",
    lastShippedIn: "18.7.6",
    why: VALKEY_HOST_WHY,
    migrate: "auto",
    tellWhen: usesValkeyComposeProfile,
    tellWhy: VALKEY_HOST_TELL_WHY,
    leftOnce: VALKEY_HOST_LEFT_ONCE,
  },
  // #17210: a config.env from before 13.0.0 has it under this name for good.
  {
    key: "REDIS_HOST",
    renamedTo: "VALKEY_HOST",
    oldShipped: ["redis"],
    newDefault: "",
    lastShippedIn: "12.0.34",
    why: VALKEY_HOST_WHY,
    migrate: "auto",
    tellWhen: usesValkeyComposeProfile,
    tellWhy: VALKEY_HOST_TELL_WHY,
    leftOnce: VALKEY_HOST_LEFT_ONCE,
  },
];

// A value as it is said: an empty one as "empty".
const shown = (value) => {
  return value === "" ? "empty" : value;
};

/*
 * What ONEUPTIME_KEEP_OLD_DEFAULTS says: true (or 1, yes) for every
 * setting, or the names it lists, separated by commas or spaces.
 */
const keptOf = (text) => {
  const value = String(text || "").trim();

  if (["true", "1", "yes"].indexOf(value.toLowerCase()) !== -1) {
    return { all: true, keys: [] };
  }

  return {
    all: false,
    keys: value.split(/[\s,]+/).filter((name) => {
      return name !== "";
    }),
  };
};

const isKept = (kept, key) => {
  return kept.all || kept.keys.indexOf(key) !== -1;
};

/*
 * Whether an entry applies: config.example.env ships its new default. With
 * no template to read (null), every entry applies, as in a release, where
 * the two agree.
 */
const appliesWith = (entry, templateSettings) => {
  return (
    !templateSettings ||
    templateSettings.get(entry.renamedTo || entry.key) === entry.newDefault
  );
};

// config.example.env's settings in `cwd`, or null when it cannot be read.
const readTemplateSettings = (cwd, fileSystem) => {
  try {
    return readSettings(
      (fileSystem || fs).readFileSync(path.join(cwd, TEMPLATE_FILE), "utf8"),
    );
  } catch (_error) {
    return null;
  }
};

const isComment = (line) => {
  return line.trim().indexOf("#") === 0;
};

// The comment npm run update writes above a setting it changed, as one line.
const changeNote = (key, from, release) => {
  return `npm run update${release ? ` to ${release}` : ""} changed ${key} from ${shown(from)}`;
};

/*
 * Whether the comment lines right above line `index` say npm run update
 * changed `key` before: it then belongs to the operator, whatever it holds.
 */
const isChangedBefore = (lines, index, key) => {
  const above = [];

  for (let at = index - 1; at >= 0 && isComment(lines[at]); at -= 1) {
    above.unshift(lines[at].replace(/\r$/, "").replace(/^\s*#\s?/, ""));
  }

  return new RegExp(`npm run update( to \\S+)? changed ${key} from `).test(
    above.join(" "),
  );
};

/*
 * Pure: config.env's text in, each setting it holds at an old default out,
 * with how it holds it:
 *
 *   state          "old": a value a release shipped; "readsAsOld": one no
 *                  release shipped, which OneUptime reads as the old one
 *   keptInConfig   config.env's ONEUPTIME_KEEP_OLD_DEFAULTS names it
 *   changedBefore  npm run update changed it before, and it holds an old
 *                  value again
 *
 * `templateSettings`: config.example.env's settings, or null (see
 * appliesWith).
 */
const oldDefaultsIn = (contents, templateSettings) => {
  const settings = readSettings(contents);
  const kept = keptOf(settings.get(KEEP_SETTING));
  const lines = contents.split("\n");
  const found = [];

  for (const entry of CHANGED_DEFAULTS) {
    if (!appliesWith(entry, templateSettings) || !settings.has(entry.key)) {
      continue;
    }

    const value = settings.get(entry.key);
    const state =
      entry.oldShipped.indexOf(value) !== -1
        ? "old"
        : (entry.readsAsOld || []).indexOf(value.trim().toLowerCase()) !== -1
          ? "readsAsOld"
          : null;

    if (state === null) {
      continue;
    }

    found.push({
      entry: entry,
      value: value,
      state: state,
      keptInConfig: isKept(kept, entry.key),
      changedBefore: isChangedBefore(
        lines,
        lastAssignmentOf(lines, entry.key),
        entry.key,
      ),
    });
  }

  return found;
};

/*
 * Settings said together: those of one change (the two backup folders, a
 * probe's two budgets), held the same way.
 */
const groupsOf = (found) => {
  const groups = [];
  const byName = {};

  for (const item of found) {
    const name = [
      item.entry.why,
      item.entry.newDefault,
      item.entry.lastShippedIn,
      item.state,
    ].join("\n");

    if (!byName[name]) {
      byName[name] = [];
      groups.push(byName[name]);
    }

    byName[name].push(item);
  }

  return groups;
};

const keysOf = (group) => {
  return group.map((item) => {
    return item.entry.key;
  });
};

// The values a group holds, each once: "4 and 1610612736", "/Backups".
const valuesOf = (group) => {
  const values = [];

  for (const item of group) {
    if (values.indexOf(shown(item.value)) === -1) {
      values.push(shown(item.value));
    }
  }

  return listed(values);
};

// "OneUptime ships true now", "OneUptime ships them empty now".
const shipsNow = (group) => {
  const entry = group[0].entry;

  return entry.newDefault === ""
    ? `OneUptime ships ${group.length === 1 ? "it" : "them"} empty now`
    : `OneUptime ships ${entry.newDefault} now`;
};

/*
 * What config.env holds, and what OneUptime ships now, and why:
 * "LOG_LEVEL in config.env is ERROR, the default up to OneUptime 18.4.0.
 * OneUptime ships WARN now: ...".
 */
const standsSentence = (group) => {
  const entry = group[0].entry;
  const keys = keysOf(group);
  const one = group.length === 1;
  const holds =
    group[0].state === "readsAsOld"
      ? `is ${group[0].value}, which OneUptime reads as ${entry.oldShipped[0]}, the default up to OneUptime ${entry.lastShippedIn}`
      : `${one ? "is" : "are"} ${valuesOf(group)}, the default${one ? "" : "s"} up to OneUptime ${entry.lastShippedIn}`;

  return `${listed(keys)} in config.env ${holds}. ${shipsNow(group)}: ${entry.why}.`;
};

// How to take the new default: "set X=true in config.env", "empty X and Y in config.env".
const takeIt = (group) => {
  const entry = group[0].entry;
  const keys = keysOf(group);

  return entry.newDefault === ""
    ? `empty ${listed(keys)} in config.env`
    : `set ${listed(
        keys.map((key) => {
          return `${key}=${entry.newDefault}`;
        }),
      )} in config.env`;
};

/*
 * How to keep what config.env holds: name it in ONEUPTIME_KEEP_OLD_DEFAULTS,
 * or add that setting, when config.env (`settings`) has none yet. `when`:
 * "" or " from now on".
 */
const keepIt = (group, settings, when) => {
  const how = settings.has(KEEP_SETTING)
    ? `add ${listed(keysOf(group))} to ${KEEP_SETTING} in config.env`
    : `add ${KEEP_SETTING}=${keysOf(group).join(",")} to config.env`;

  return `To keep ${valuesOf(group)}${when}, ${how}.`;
};

const capitalized = (text) => {
  return `${text.charAt(0).toUpperCase()}${text.slice(1)}`;
};

// `text` as comment lines of at most COMMENT_WIDTH characters.
const commentLines = (text) => {
  const lines = [];
  let line = "#";

  for (const word of text.split(" ")) {
    if (line !== "#" && line.length + 1 + word.length > COMMENT_WIDTH) {
      lines.push(line);
      line = "#";
    }

    line = `${line} ${word}`;
  }

  lines.push(line);

  return lines;
};

/*
 * Pure: npm run update's step. config.env's text after the template's
 * merge in; out, that text with every "auto" setting still at an old
 * default moved to the new one, under a comment that says so, and what to
 * say: [{ level: "ok" | "warn", text }].
 *
 *   templateSettings  config.example.env's settings (see appliesWith)
 *   release           the release being updated to, for the comment
 *   from              the release that runs here, or nothing
 *   keep              ONEUPTIME_KEEP_OLD_DEFAULTS of this update (the
 *                     environment's, or "true" for --keep-old-defaults)
 *
 * Nothing config.env's ONEUPTIME_KEEP_OLD_DEFAULTS names is changed or
 * said. A value no release shipped is never changed.
 */
const applyChangedDefaults = (options) => {
  const keptThisTime = keptOf(options.keep);
  const settings = readSettings(options.contents);
  const changed = [];
  const kept = [];
  const told = [];
  const leftOnce = [];

  for (const item of oldDefaultsIn(
    options.contents,
    options.templateSettings,
  )) {
    if (item.keptInConfig) {
      continue;
    }

    if (isKept(keptThisTime, item.entry.key)) {
      kept.push(item);
    } else if (
      item.state === "old" &&
      item.entry.migrate === "auto" &&
      !item.changedBefore
    ) {
      if (item.entry.tellWhen && item.entry.tellWhen(settings)) {
        told.push(Object.assign({}, item, { leftAs: item.entry.tellWhy }));
      } else if (
        item.entry.leftOnce &&
        options.from &&
        compareVersions(options.from, item.entry.leftOnce.until) < 0
      ) {
        leftOnce.push(item);
      } else {
        changed.push(item);
      }
    } else {
      told.push(item);
    }
  }

  const lines = options.contents.split("\n");
  // From the last line up, so the lines above keep their places.
  const places = changed
    .map((item) => {
      return { item: item, index: lastAssignmentOf(lines, item.entry.key) };
    })
    .sort((a, b) => {
      return b.index - a.index;
    });

  for (const place of places) {
    const line = lines[place.index];
    const ending = line.endsWith("\r") ? "\r" : "";
    const note = commentLines(
      `${changeNote(place.item.entry.key, place.item.value, options.release)}: ${place.item.entry.why}.`,
    ).map((comment) => {
      return `${comment}${ending}`;
    });

    lines.splice(
      place.index,
      1,
      ...note.concat([withValue(line, place.item.entry.newDefault)]),
    );
  }

  const said = [];

  for (const group of groupsOf(changed)) {
    const entry = group[0].entry;
    const one = group.length === 1;

    said.push({
      level: "ok",
      text: `Changed ${listed(keysOf(group))} in config.env from ${valuesOf(group)}, the default${one ? "" : "s"} up to OneUptime ${entry.lastShippedIn}, to ${shown(entry.newDefault)}: ${entry.why}.`,
    });
  }

  for (const group of groupsOf(leftOnce)) {
    said.push({
      level: "ok",
      text: `Left ${listed(keysOf(group))} in config.env at ${valuesOf(group)} for this update: ${group[0].entry.leftOnce.why}. The next npm run update changes it to ${shown(group[0].entry.newDefault)}.`,
    });
  }

  for (const group of groupsOf(kept)) {
    said.push({
      level: "warn",
      text: `Kept ${listed(keysOf(group))} at ${valuesOf(group)} in config.env for this update, as ${KEEP_SETTING} asked. ${shipsNow(group)}: ${group[0].entry.why}. ${keepIt(group, settings, " from now on")}`,
    });
  }

  for (const group of groupsOf(told)) {
    const left = group[0].leftAs ? ` It is left, as ${group[0].leftAs}.` : "";

    said.push({
      level: "warn",
      text: `${standsSentence(group)}${left} To take the new default, ${takeIt(group)}. ${keepIt(group, settings, "")}`,
    });
  }

  return { contents: lines.join("\n"), said: said };
};

/*
 * Pure: what npm run doctor says of config.env's text: a warning for each
 * change (its settings together) still at an old default and not kept on
 * purpose, and for a name in ONEUPTIME_KEEP_OLD_DEFAULTS that is no such
 * setting. A warning carries `covers`, the OneUptime Health findings it
 * says in place of (withoutFindingsSaid).
 */
const changedDefaultFindings = (contents, templateSettings) => {
  const findings = [];
  const settings = readSettings(contents);
  const found = oldDefaultsIn(contents, templateSettings).filter((item) => {
    return !item.keptInConfig && !item.entry.saidBy;
  });

  for (const group of groupsOf(found)) {
    const covers = [];

    for (const item of group) {
      if (
        item.entry.healthFinding &&
        covers.indexOf(item.entry.healthFinding) === -1
      ) {
        covers.push(item.entry.healthFinding);
      }
    }

    findings.push({
      id: "setting-at-old-default",
      component: keysOf(group).join(", "),
      level: "warn",
      message: standsSentence(group),
      fix: `${capitalized(takeIt(group))}, then run npm start.${group[0].state === "readsAsOld" ? " npm run update changes only a value a release shipped." : ""} ${keepIt(group, settings, "")}`,
      covers: covers,
    });
  }

  const kept = keptOf(settings.get(KEEP_SETTING));
  const known = CHANGED_DEFAULTS.map((entry) => {
    return entry.key;
  });
  const unknown = kept.keys.filter((key) => {
    return known.indexOf(key) === -1;
  });

  if (unknown.length > 0) {
    findings.push({
      id: "keep-old-defaults-unknown",
      level: "warn",
      message: `${KEEP_SETTING} in config.env names ${listed(unknown)}, which ${unknown.length === 1 ? "is" : "are"} no setting whose default OneUptime changed, so it keeps nothing there.`,
      fix: `Name the settings npm run update or npm run doctor says are at an old default, separated by commas, or write ${KEEP_SETTING}=true to keep every one.`,
      covers: [],
    });
  }

  return findings;
};

/*
 * The server's answer to npm run doctor without the OneUptime Health
 * findings that the doctor's own findings already say (their `covers`), so
 * one thing is said once.
 */
const withoutFindingsSaid = (answer, findings) => {
  const said = [];

  for (const entry of findings || []) {
    for (const id of entry.covers || []) {
      said.push(id);
    }
  }

  if (
    said.length === 0 ||
    !answer ||
    !answer.json ||
    !Array.isArray(answer.json.findings)
  ) {
    return answer;
  }

  return Object.assign({}, answer, {
    json: Object.assign({}, answer.json, {
      findings: answer.json.findings.filter((entry) => {
        return !entry || said.indexOf(entry.id) === -1;
      }),
    }),
  });
};

module.exports = {
  KEEP_SETTING,
  CHANGED_DEFAULTS,
  usesValkeyComposeProfile,
  keptOf,
  isKept,
  readTemplateSettings,
  oldDefaultsIn,
  applyChangedDefaults,
  changedDefaultFindings,
  withoutFindingsSaid,
};

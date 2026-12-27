// `npm run upgrade`: upgrades a Docker Compose install of OneUptime with one
// command. It checks first and names what stops it, backs up, applies the
// new release's migrations while the release that runs still serves, starts
// the new release, checks it again, and says what changed.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { ok, warn, stop } = require("./StartOutput");
const Update = require("./Update");
const { durationOf } = require("./PreUpgradeBackup");
// The pull, and what a failed one leaves, in npm run update's words (#13109).
const { PULL_COMMAND, runOnTerminal, pullImages } = require("./PullImages");

/*
 * WHY
 *
 * Upgrading chained separate tools, each with its gaps (#12894): npm run
 * update was Update.js, then docker compose pull, then npm start, and the
 * first of them to fail ended it with no word of where things stood. The
 * new release's app applied its migrations as it started, and the ingress,
 * which serves status pages, waits for the app (docker-compose.yml): status
 * pages were down for as long as the migrations took, when customers may
 * be looking at them. Nothing said afterwards that an upgrade had happened.
 *
 * npm run upgrade is one plan, each step said as it starts:
 *
 *   1. Before anything changes (Update.js, then beforeChanges here): the
 *      release that runs and the one it goes to, the major-version guard,
 *      room on the disk for the new images, the breaking changes between
 *      them (#12885, at a terminal asked about), OneUptime Health as npm run
 *      doctor reads it - each finding to fix stops the upgrade, named,
 *      unless ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true (--accept-findings)
 *      accepts them - and how many schema migrations the new release has to
 *      apply. Whatever stops it says what, and nothing has changed.
 *   2. The backup (Update.js, #12908): the Enterprise Edition's, taken by
 *      the app that runs, when its backups are set up; else npm run backup.
 *      ONEUPTIME_SKIP_BACKUP=true leaves it out.
 *   3. The checkout and config.env move to the new release (Update.js), and
 *      its images are pulled - or, from a release bundle, were loaded by
 *      Update.js (#12978). The old release still runs, and a pull that
 *      fails says so, as npm run update says it (PullImages.js, #13109).
 *   4. npm start's checks, those before it starts anything, then the new
 *      release's migrations, applied by a one-off container of its app image
 *      (npm run migrate, as the Helm chart's migrate Job does) while the old
 *      release still runs and serves: status pages answer live meanwhile.
 *   5. The rest of npm start. Docker Compose recreates the app first; it
 *      finds nothing left to migrate and starts in a minute or so, while
 *      the ingress, which waits for it, still runs and answers status pages
 *      from what it keeps of them: their data, scripts and styles. Then the
 *      ingress is recreated, and npm start checks what started.
 *   6. npm run doctor again, against what it found before: what came and
 *      what went, and the way back (npm run rollback) when something to fix
 *      came with the new release. The images of the release left are
 *      removed (OldImages.js).
 *
 * The Workers then keep an upgrade report in OneUptime Health's Health log
 * and email it to master admins (RecordUpgradeReports), as they do
 * after any other way of upgrading. npm run update, docker compose pull &&
 * npm start, and helm upgrade work as before.
 *
 * Options are flags or environment variables: npm hands the arguments of
 * `npm run upgrade -- ...` to this script, which is all npm run upgrade
 * runs, and npm run update's (ONEUPTIME_UPDATE_TO, ONEUPTIME_ALLOW_MAJOR_SKIP,
 * ONEUPTIME_SKIP_BACKUP, ...) are read by Update.js.
 */

const UPGRADE_COMMAND = "npm run upgrade";

const isTruthy = (value) => {
  const text = String(value || "")
    .trim()
    .toLowerCase();
  return text === "true" || text === "1" || text === "yes";
};

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

const parseUpgradeFlags = (argv, env) => {
  const args = Array.isArray(argv) ? argv : [];
  const environment = env || {};

  return {
    acceptFindings:
      args.indexOf("--accept-findings") !== -1 ||
      isTruthy(environment.ONEUPTIME_UPGRADE_ACCEPT_FINDINGS),
  };
};

/*
 * The new release's migrations, by a one-off container of its app image,
 * beside the containers that run. Their first step (App/Migrate.ts) refuses
 * a major-version skip, unless ONEUPTIME_ALLOW_MAJOR_SKIP says to let it
 * through, as it let Update.js through: Compose hands the container only
 * the names its service lists, so -e hands it this one, from the
 * environment npm run upgrade runs in (#13238).
 */
const MIGRATE_COMMAND = [
  "./Scripts/Install/WithConfig.sh",
  "docker",
  "compose",
  "run",
  "--rm",
  "--no-deps",
  "-T",
  "-e",
  "ONEUPTIME_ALLOW_MAJOR_SKIP",
  "app",
  "migrate",
];

/*
 * npm start's steps, as the checkout's package.json has them, split where
 * the containers start: { before, from }. null when no step starts them.
 */
const startStepsOf = (cwd, fileSystem) => {
  let script = "";

  try {
    const parsed = JSON.parse(
      fileSystem.readFileSync(path.join(cwd, "package.json"), "utf8"),
    );
    script = (parsed && parsed.scripts && parsed.scripts.start) || "";
  } catch (_error) {
    return null;
  }

  const steps = String(script)
    .split(" && ")
    .map((step) => {
      return step.trim();
    })
    .filter(Boolean);
  const up = steps.findIndex((step) => {
    return /\bdocker compose up\b/.test(step);
  });

  return up === -1
    ? null
    : { before: steps.slice(0, up), from: steps.slice(up) };
};

// A command whose output is read.
const runAndRead = (command, args, options) => {
  return spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    maxBuffer: 64 * 1024 * 1024,
  });
};

/*
 * What npm run doctor finds, read from its --json report (DoctorReport.js):
 * { findings: [{ key, id, level, title }] } of level fix or warn, or
 * { error } when it could not say.
 */
const doctorFindingsOf = (runCommand, options) => {
  const result = runCommand(
    "node",
    ["./Scripts/Install/Doctor.js", "--json"],
    options,
  );
  let report = null;

  try {
    report = JSON.parse(String((result && result.stdout) || ""));
  } catch (_error) {
    report = null;
  }

  if (!report || !Array.isArray(report.findings)) {
    return {
      error:
        (result && result.error && result.error.message) ||
        "npm run doctor -- --json printed no report",
    };
  }

  return {
    exitCode: report.exitCode,
    findings: report.findings
      .filter((found) => {
        return found && (found.level === "fix" || found.level === "warn");
      })
      .map((found) => {
        return {
          key: `${found.id}|${found.component || ""}|${found.title}`,
          id: String(found.id || ""),
          level: found.level,
          title: String(found.title || found.id || ""),
        };
      }),
  };
};

// The findings of `list` that `others` does not have.
const withoutFindings = (list, others) => {
  const keys = new Set(
    others.map((found) => {
      return found.key;
    }),
  );

  return list.filter((found) => {
    return !keys.has(found.key);
  });
};

const titlesOf = (findings) => {
  return findings
    .map((found) => {
      return found.title.replace(/\.$/, "");
    })
    .join("; ");
};

/*
 * npm run upgrade's own checks, the last before anything changes: what npm
 * run doctor finds, and the migrations to apply. Resolves to whether the
 * upgrade goes on, once a ✗ line has said why it does not.
 */
const checkBeforeChanges = (options) => {
  const log = options.log;
  const state = options.state;
  const facts = options.facts;

  if (facts.runs && facts.from && facts.from === facts.targetVersion) {
    log(
      ok(
        `OneUptime ${facts.from} runs here already, the newest release this checkout follows: there is nothing to upgrade.`,
      ),
    );
    state.upToDate = true;
    return false;
  }

  state.from = facts.runs ? facts.from : null;
  state.to = facts.targetVersion;

  // Nothing runs: no OneUptime Health to read, and npm start migrates as it starts.
  if (!facts.runs) {
    log(
      warn(
        `No release of OneUptime runs here, so npm run doctor is not asked, and ${facts.targetVersion} applies its migrations as it starts.`,
      ),
    );
    return true;
  }

  const before = doctorFindingsOf(options.runCommand, {
    cwd: options.cwd,
    env: options.env,
  });

  if (before.error) {
    log(
      warn(
        `npm run doctor could not say what OneUptime Health finds (${before.error}), so the upgrade goes on without its findings to compare with afterwards.`,
      ),
    );
    state.findingsBefore = null;
  } else {
    state.findingsBefore = before.findings;
    const toFix = before.findings.filter((found) => {
      return found.level === "fix";
    });

    if (toFix.length > 0 && !options.flags.acceptFindings) {
      log(
        stop(
          `npm run upgrade did not start: npm run doctor finds ${toFix.length === 1 ? "1 thing" : `${toFix.length} things`} to fix first: ${titlesOf(toFix)}. Nothing was changed.`,
        ),
      );
      log(
        "    npm run doctor says how to fix each. To upgrade anyway, with these accepted: ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade",
      );
      return false;
    }

    log(
      toFix.length > 0
        ? warn(
            `npm run doctor finds ${toFix.length === 1 ? "1 thing" : `${toFix.length} things`} to fix, accepted for this upgrade: ${titlesOf(toFix)}.`,
          )
        : ok(
            before.findings.length === 0
              ? "npm run doctor finds nothing that needs attention."
              : `npm run doctor finds nothing to fix, and ${before.findings.length === 1 ? "1 warning" : `${before.findings.length} warnings`}: ${titlesOf(before.findings)}.`,
          ),
    );
  }

  const pending = facts.pendingMigrations();
  state.pendingMigrations = pending;

  if (pending === null) {
    log(
      warn(
        `How many schema migrations ${facts.targetVersion} has to apply could not be read: they are applied before it starts all the same.`,
      ),
    );
  } else {
    log(
      ok(
        pending === 0
          ? `${facts.targetVersion} has no schema migration to apply.`
          : `${facts.targetVersion} has ${pending === 1 ? "1 schema migration" : `${pending} schema migrations`} to apply, before it starts, while ${facts.from || "the release that runs"} still serves.`,
      ),
    );
  }

  return true;
};

/*
 * Runs the upgrade. Resolves to the exit code: 0 once the new release runs,
 * or when there was nothing to upgrade; 1 when a step stopped it, once a ✗
 * line has said which, what it left as it was, and what to do.
 *
 * Options, every effect passed in: cwd, env, argv, log, fileSystem, now,
 * runCommand(command, args, { cwd, env }) for the steps on the terminal,
 * readCommand(command, args, { cwd, env }) for npm run doctor's report, and
 * runUpdate(options), Update.js's run.
 */
const run = async (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const env = given.env !== undefined ? given.env : process.env;
  const log = given.log || console.log;
  const fileSystem = given.fileSystem || fs;
  const now = given.now || Date.now;
  const runCommand = given.runCommand || runOnTerminal;
  const readCommand = given.readCommand || runAndRead;
  const runUpdate = given.runUpdate || Update.run;
  const flags = parseUpgradeFlags(
    given.argv !== undefined ? given.argv : process.argv.slice(2),
    env,
  );
  const startedAt = now();
  const state = {
    upToDate: false,
    from: null,
    to: null,
    findingsBefore: null,
    pendingMigrations: null,
  };
  const inFolder = { cwd: cwd, env: env };

  log("Upgrading OneUptime:");
  log("1. Checking before anything changes:");

  /*
   * Update.js: the release, the guards, the disk, then these checks, the
   * backup, the checkout and config.env. A backup is taken unless
   * ONEUPTIME_SKIP_BACKUP says not to.
   */
  const updateEnv = Object.assign({}, env);

  if (!isTruthy(env.ONEUPTIME_SKIP_BACKUP)) {
    updateEnv.ONEUPTIME_RUN_BACKUP = "true";
  }

  const updated = await runUpdate({
    cwd: cwd,
    env: updateEnv,
    argv: [],
    log: log,
    fileSystem: given.fileSystem,
    // Its "Updating OneUptime:" heading, and the command it names: this is npm run upgrade.
    heading: false,
    /*
     * What it says to run again names npm run upgrade, not npm run update,
     * which would skip this command's own steps (#13098).
     */
    command: UPGRADE_COMMAND,
    // The pull is step 3, below: Update.js checks what it needs, and leaves it to this.
    pull: false,
    beforeChanges: async (facts) => {
      const goesOn = checkBeforeChanges({
        cwd: cwd,
        env: env,
        log: log,
        flags: flags,
        state: state,
        facts: facts,
        runCommand: readCommand,
      });

      if (goesOn) {
        log("2. Backing up, and moving this checkout and config.env:");
      }

      return goesOn;
    },
  });

  if (state.upToDate) {
    return 0;
  }

  if (updated !== 0) {
    return 1;
  }

  const from = state.from || "the release that runs";
  const to = state.to || "the new release";

  /*
   * From a release bundle (ONEUPTIME_UPDATE_BUNDLE, #12978), Update.js loaded
   * its images into Docker before the checkout moved: nothing is pulled, as
   * npm run update pulls nothing then.
   */
  const fromBundle = String(env.ONEUPTIME_UPDATE_BUNDLE || "") !== "";

  log(
    fromBundle
      ? `3. ${to}'s images came in the release bundle: nothing to pull.`
      : `3. Pulling ${to}'s images, while ${from} still runs:`,
  );

  // A pull that fails says where things stand, in npm run update's words (#13109).
  if (
    !fromBundle &&
    !pullImages({
      cwd: cwd,
      env: env,
      log: log,
      runOnTerminal: runCommand,
      runCommand: readCommand,
      from: state.from,
      runs: Boolean(state.from),
      to: state.to,
      command: UPGRADE_COMMAND,
    })
  ) {
    return 1;
  }

  const steps = startStepsOf(cwd, fileSystem) || {
    before: [],
    from: ["npm run start"],
  };

  log(`4. Applying ${to}'s migrations, while ${from} still serves:`);

  for (const step of steps.before) {
    if (!succeeded(runCommand("sh", ["-c", step], inFolder))) {
      log(
        stop(
          `npm start's checks stopped ${to} from starting, as they say above, so OneUptime ${from} still runs. Once what they name is fixed, run npm run upgrade again.`,
        ),
      );
      return 1;
    }
  }

  if (!state.from) {
    log(
      ok(
        `Nothing runs to keep serving, so ${to} applies its migrations as it starts.`,
      ),
    );
  } else if (!succeeded(runCommand("sh", MIGRATE_COMMAND, inFolder))) {
    log(
      stop(
        `${to}'s migrations did not finish, so ${to} was not started, and OneUptime ${from} still runs. What stopped them is above. Once it is fixed, run npm run upgrade again; or keep ${from}, with its own files: ONEUPTIME_ROLLBACK_TO=${from} npm run rollback`,
      ),
    );
    return 1;
  } else {
    log(ok(`Applied ${to}'s migrations.`));
  }

  log(`5. Starting ${to}:`);

  for (const step of steps.from) {
    if (!succeeded(runCommand("sh", ["-c", step], inFolder))) {
      log(
        stop(
          `${to} did not start as it should: npm start says why above. To go back to ${from}: npm run rollback`,
        ),
      );
      return 1;
    }
  }

  if (
    !succeeded(
      runCommand(
        "node",
        ["./Scripts/Install/OldImages.js", "--after-update"],
        inFolder,
      ),
    )
  ) {
    log(
      warn(
        "The images of the release left could not all be removed: npm run cleanup removes them.",
      ),
    );
  }

  log(`6. Checking ${to}:`);

  const after = doctorFindingsOf(readCommand, inFolder);
  const took = durationOf(now() - startedAt);

  log(
    ok(
      `Upgraded OneUptime ${state.from ? `${state.from} to ${to}` : `to ${to}`} in ${took}${
        state.pendingMigrations
          ? `, with ${state.pendingMigrations === 1 ? "1 schema migration" : `${state.pendingMigrations} schema migrations`}`
          : ""
      }.`,
    ),
  );

  if (after.error || !state.findingsBefore) {
    log(
      warn(
        `What npm run doctor finds now could not be compared with what it found before${after.error ? ` (${after.error})` : ""}: run npm run doctor to see.`,
      ),
    );
  } else {
    const appeared = withoutFindings(after.findings, state.findingsBefore);
    const cleared = withoutFindings(state.findingsBefore, after.findings);
    const newFix = appeared.filter((found) => {
      return found.level === "fix";
    });

    if (appeared.length === 0 && cleared.length === 0) {
      log(ok("npm run doctor finds what it found before the upgrade."));
    }

    if (cleared.length > 0) {
      log(ok(`Cleared since the upgrade: ${titlesOf(cleared)}.`));
    }

    if (appeared.length > 0) {
      log(
        (newFix.length > 0 ? stop : warn)(
          `New since the upgrade: ${titlesOf(appeared)}. npm run doctor says more.`,
        ),
      );
    }

    if (newFix.length > 0 && state.from) {
      log(`    To go back to ${state.from}: npm run rollback`);
    }
  }

  log(
    "    OneUptime Health > Health log in the Admin Dashboard keeps a report of this upgrade, written once the new release has run for 15 minutes, and emails it to master admins.",
  );

  return 0;
};

/*
 * Run as a script (`node ./Scripts/Install/Upgrade.js` from the repository
 * root) by `npm run upgrade`. Requiring it, as the tests do, only exports
 * the functions.
 */
if (require.main === module) {
  run().then(
    (code) => {
      process.exitCode = code;
    },
    (error) => {
      // eslint-disable-next-line no-console
      console.log(
        stop(
          `npm run upgrade stopped: ${(error && error.message) || error}. npm run doctor says how OneUptime is now.`,
        ),
      );
      process.exitCode = 1;
    },
  );
}

module.exports = {
  UPGRADE_COMMAND,
  MIGRATE_COMMAND,
  PULL_COMMAND,
  parseUpgradeFlags,
  startStepsOf,
  doctorFindingsOf,
  checkBeforeChanges,
  run,
};

// The first step of `npm run rollback`: takes OneUptime back to the release
// that ran here before this one - its files, its config.env template and its
// images, which npm run rollback's npm start then starts - on the database
// as this release left it, or on a backup that release made.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { ok, stop } = require("./StartOutput");
const {
  parseVersion,
  compareVersions,
  recordedVersion,
  previousVersion,
} = require("./RunningVersion");
const Update = require("./Update");
const {
  ROLLING_BACK_URL,
  ROLLBACK_COMMAND,
  versionOfBackup,
  backupsFolderOf,
} = require("./RollbackCheck");
const { unreadableFindingOf } = require("./ConfigFileAccess");
const { runGitCommand, succeeded } = require("./FetchRelease");

/*
 * WHY
 *
 * The upgrade guide's way back on Docker Compose was to set APP_TAG to the
 * release before and run npm run update (#12887). npm run update read that
 * as an upgrade from the release APP_TAG named to the checkout's ("Major
 * version upgrade detected (17.3.0 -> 18.3.0)"; one back to 13 was blocked
 * as a jump across five major versions), and the checkout stayed at the
 * newest release, so the older images ran with the newer compose files and
 * config template. Nor did anything say whether the older release could run
 * on the newer one's schema.
 *
 * npm run rollback goes back the way npm run update goes forward, through
 * Update.js, as ONEUPTIME_UPDATE_TO=<release> would: it checks out the
 * release's tag and pins APP_TAG to it, so its images run with its own
 * files, after checking that the schema migrations since that release leave
 * it working (RollbackCheck.js, #12888's rule). The release it goes back to:
 *
 *   - ONEUPTIME_ROLLBACK_TO=<version>, when set;
 *   - else the one that made the backup ONEUPTIME_ROLLBACK_RESTORE names;
 *   - else the one that ran here before this one, which npm start records
 *     in .oneuptime/previous-version (RunningVersion.js).
 *
 * An update whose release did not start is what it undoes first (#20827): the
 * files are that release's, and the one that ran until then runs still, or is
 * the last that npm start recorded.
 *
 * OneUptime runs no migration backwards, so without a backup it goes back on
 * the database as this release left it, with what was written since. When a
 * migration since breaks the older release, it changes nothing, and names
 * the newest backup that release made. With ONEUPTIME_ROLLBACK_RESTORE=<that
 * backup>, `restore.sh --rollback` puts the backup in the database's place
 * first - as npm run restore does, but without bringing it up to this
 * release or starting this release on it - and then the release that made
 * it starts on it.
 *
 * Options are environment variables, because npm hands the arguments of
 * `npm run rollback -- ...` to the last command of its chain, npm start.
 */

// restore.sh, on the terminal: it asks before it changes anything.
const runRestoreCommand = (args, options) => {
  return spawnSync("bash", ["./restore.sh"].concat(args), {
    cwd: options.cwd,
    stdio: "inherit",
  });
};

/*
 * The backup ONEUPTIME_ROLLBACK_RESTORE names, as restore.sh finds it: a
 * name in DATABASE_RESTORE_DIRECTORY (Backups by default), or a path.
 * { name, path, found }.
 */
const backupNamed = (cwd, named, fileSystem) => {
  const where =
    named.indexOf("/") === -1
      ? path.join(
          backupsFolderOf(
            cwd,
            Update.readConfigSetting(
              cwd,
              "DATABASE_RESTORE_DIRECTORY",
              fileSystem,
            ),
            fileSystem,
          ),
          named,
        )
      : path.resolve(cwd, named);
  let found = false;

  try {
    found = fileSystem.statSync(where).size > 0;
  } catch (_error) {
    found = false;
  }

  return { name: path.basename(where), path: where, found: found };
};

/*
 * What npm run rollback runs once every check has passed, before the
 * checkout moves: restore.sh --rollback with the backup. It first makes sure
 * git can check the release out afterwards, so a restore is never left
 * beside files that cannot follow it. Returns whether the backup took the
 * database's place.
 */
const restoreBackup = (options) => {
  const log = options.log;
  const changed = options.runGit(
    ["status", "--porcelain", "--untracked-files=no"],
    { cwd: options.cwd },
  );

  if (!succeeded(changed) || String(changed.stdout || "").trim() !== "") {
    log(
      stop(
        `Files changed in this folder by hand (git status shows them) could keep git from checking out ${options.target} once the backup is in place, so nothing was restored or changed. Put your changes in docker-compose.override.yml or config.env instead, then run npm run rollback again.`,
      ),
    );
    return false;
  }

  if (
    !succeeded(
      options.runRestore(["--rollback", options.backup], { cwd: options.cwd }),
    )
  ) {
    log(
      stop(
        `restore.sh did not restore ${options.name}, so nothing was rolled back: the database is as it was, and the checkout where it was. restore.sh says why above.`,
      ),
    );
    return false;
  }

  log(
    ok(
      `${options.name} is OneUptime's database. ${options.target}'s files and images follow.`,
    ),
  );
  return true;
};

/*
 * Works out the release to go back to, then hands over to Update.js, which
 * checks it, offers a backup, restores the one named, moves the checkout,
 * merges config.env and pulls the release's images. Resolves to 1 when
 * anything stops it, or the pull fails, so npm run rollback stops before
 * restarting anything. What a stop there says to run again is npm run
 * rollback (#13098): npm run update, run on its own, has no
 * ONEUPTIME_UPDATE_TO, so it would go to no older release, run no rollback
 * check and restore no backup. A pull that fails after restore.sh has
 * stopped OneUptime on the backup says to start it with npm start (#13109).
 */
const run = async (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const log = given.log || console.log;
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const runGit = given.runGit || runGitCommand;
  const named = String(env.ONEUPTIME_ROLLBACK_TO || "").trim();
  const restoreArgument = String(env.ONEUPTIME_ROLLBACK_RESTORE || "").trim();

  log("Rolling OneUptime back:");

  /*
   * A config.env this user cannot read (#13038), before the release that
   * runs is read with its settings: whose it is, and what to run.
   */
  const unreadable = unreadableFindingOf(
    path.join(cwd, "config.env"),
    ROLLBACK_COMMAND,
    {
      fileSystem: given.fileSystem,
      uid: given.uid,
      platform: given.platform,
    },
  );

  if (unreadable) {
    log(stop(`${unreadable.message} Nothing was changed.`));
    log(`    ${unreadable.fix}`);
    return 1;
  }

  const running = await Update.runningVersionOf(given, cwd, env);

  if (!running.version) {
    log(
      stop(
        `Could not tell which release of OneUptime runs here (${running.answered === false ? "Docker did not answer" : running.containers > 0 ? "its app container names no version" : "nothing runs, and npm start recorded none"}), so there is nothing to go back from, and nothing was changed. Start OneUptime with npm start and run npm run rollback again, or go to a release by its version: ONEUPTIME_UPDATE_TO=<version> npm run update`,
      ),
    );
    return 1;
  }

  /*
   * The release to go back from: the files' own where it is newer than what
   * runs, as it did not start. Its migrations may be in the database.
   */
  const files = parseVersion(Update.readPackageVersion(cwd, fileSystem));
  const serving =
    files && compareVersions(files, running.version) > 0
      ? running.version
      : null;
  const current = serving ? files : running.version;
  let target = null;

  if (named) {
    target = parseVersion(named);

    if (!target) {
      log(
        stop(
          `ONEUPTIME_ROLLBACK_TO is ${named}, which names no release, so nothing was changed. Write a release's version, such as 17.3.0.`,
        ),
      );
      return 1;
    }
  }

  let backup = null;

  if (restoreArgument) {
    backup = backupNamed(cwd, restoreArgument, fileSystem);

    if (!backup.found) {
      log(
        stop(
          `ONEUPTIME_ROLLBACK_RESTORE names ${restoreArgument}, and ${backup.path} is no backup (it is not there, or it is empty), so nothing was changed. npm run restore lists the backups there are.`,
        ),
      );
      return 1;
    }

    const madeBy = parseVersion(versionOfBackup(backup.name));

    if (!madeBy && !target) {
      log(
        stop(
          `${backup.name} does not say which release of OneUptime made it, so nothing was changed. Name that release as well: ONEUPTIME_ROLLBACK_TO=<version> ONEUPTIME_ROLLBACK_RESTORE=${restoreArgument} npm run rollback`,
        ),
      );
      return 1;
    }

    if (madeBy && target && compareVersions(madeBy, target) !== 0) {
      log(
        stop(
          `OneUptime ${madeBy} made ${backup.name}, not ${target}, so nothing was changed. A backup restores onto the release that made it: name a backup ${target} made, or leave ONEUPTIME_ROLLBACK_TO out to go back to ${madeBy}.`,
        ),
      );
      return 1;
    }

    target = target || madeBy;
  }

  if (!target) {
    const last = serving || recordedVersion(cwd, fileSystem);

    target =
      last && compareVersions(last, current) < 0
        ? last
        : previousVersion(cwd, fileSystem);

    if (!target) {
      log(
        stop(
          `Nothing here says which release ran before ${current}, so nothing was changed: npm start records it when the release that runs changes. Name the release to go back to: ONEUPTIME_ROLLBACK_TO=<version> npm run rollback`,
        ),
      );
      return 1;
    }
  }

  if (compareVersions(target, current) >= 0) {
    log(
      stop(
        compareVersions(target, current) === 0
          ? `${serving ? `${current}'s files are here already, and OneUptime ${serving} runs: npm start starts ${current}. Nothing was changed.` : `OneUptime ${current} runs here already, so nothing was changed.`}${backup ? ` To restore ${backup.name}, which it made, run npm run restore -- ${restoreArgument}` : ""}`
          : `${target} is newer than ${current}, ${serving ? "whose files are here" : "which runs here"}, and npm run rollback only goes back, so nothing was changed. To go to ${target}, run ONEUPTIME_UPDATE_TO=${target} npm run update.${named || backup ? "" : " To go back further, name the release: ONEUPTIME_ROLLBACK_TO=<version> npm run rollback"}`,
      ),
    );
    return 1;
  }

  // Without git, there are no files of that release to check out.
  if (!succeeded(runGit(["rev-parse", "--is-inside-work-tree"], { cwd }))) {
    log(
      stop(
        `This folder is not a git checkout, so npm run rollback cannot put ${target}'s files here, and nothing was changed. Put ${target}'s files in this folder, keeping config.env and the backups, set APP_TAG in config.env to ${target}, and run npm start. How to roll back: ${ROLLING_BACK_URL}`,
      ),
    );
    return 1;
  }

  log(
    ok(
      `Going back from ${current} to ${target}${backup ? `, on the backup ${backup.name}` : ""}.`,
    ),
  );

  const runRestore = given.runRestore || runRestoreCommand;
  const overrides = { ONEUPTIME_UPDATE_TO: target };

  if (backup) {
    // restore.sh saves the database it replaces first.
    overrides.ONEUPTIME_SKIP_BACKUP = "true";
  }

  return Update.run({
    cwd: cwd,
    log: log,
    command: ROLLBACK_COMMAND,
    fileSystem: given.fileSystem,
    uid: given.uid,
    platform: given.platform,
    runGit: runGit,
    env: Object.assign({}, env, overrides),
    argv: [],
    getRunningVersion: () => {
      return Object.assign({}, running, { version: current });
    },
    isInteractive: given.isInteractive,
    prompt: given.prompt,
    runBackup: given.runBackup,
    // The pull, and docker info for what it needs (PullImages.js, #13109).
    runOnTerminal: given.runOnTerminal,
    runCommand: given.runCommand,
    rollback: Object.assign(
      { serving: serving },
      backup && {
        backup: backup.name,
        restore: () => {
          return restoreBackup({
            cwd: cwd,
            log: log,
            runGit: runGit,
            runRestore: runRestore,
            backup: restoreArgument,
            name: backup.name,
            target: target,
          });
        },
      },
    ),
  });
};

/*
 * Run as a script (`node ./Scripts/Install/Rollback.js` from the repository
 * root) by `npm run rollback`. Requiring it, as the tests do, only exports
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
        stop(`npm run rollback stopped: ${(error && error.message) || error}`),
      );
      process.exitCode = 1;
    },
  );
}

module.exports = { run };

// The first step of `npm run update`: reads which release runs here, works
// out where the checkout goes without moving it, stops a jump across major
// versions, offers a backup, and only then moves the checkout, merges
// config.env and pulls the new images, for npm start to start them.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  mergeEnvTemplate,
  describeEnterpriseImageTagChanges,
  describeAddedSettings,
  describeNoLongerRead,
  ENTERPRISE_TAG_PREFIX,
} = require("./MergeEnvTemplate");
const { ok, warn, stop, listed } = require("./StartOutput");
const {
  parseVersion,
  compareVersions,
  readRunningVersion,
  previousVersion,
  writeRunningVersion,
  composeEnvOf,
} = require("./RunningVersion");
const { setSetting } = require("./EditConfig");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { applyChangedDefaults } = require("./ChangedDefaults");
const {
  ROLLING_BACK_URL,
  ROLLBACK_COMMAND,
  checkGoingBack,
  backupsFolderOf,
  backupsMadeBy,
  refusalLines,
} = require("./RollbackCheck");
const { areLeftBehind, sayWaitingRuns } = require("./WaitingRuns");
const { readLedgerAt, reviewBreakingChanges } = require("./BreakingChanges");
const { postgresGoingBackRefusal } = require("./PostgresDataVersion");
const { PRIVATE_MODE, unreadableFindingOf } = require("./ConfigFileAccess");
const {
  configWriter,
  writeFileAtomically,
  notWrittenReasonOf,
  notWrittenFixOf,
} = require("./WriteConfig");
const { checkBeforeUpdate } = require("./OldImages");
const { checkBeforePull, pullImages } = require("./PullImages");
const { scheduleBackups } = require("./BackupSchedule");
const { askTheApp } = require("./DoctorInContainers");
const PreUpgradeBackup = require("./PreUpgradeBackup");
const { releaseMigrationsOf, pendingCountOf } = require("./ReleaseMigrations");
const {
  runGitCommand,
  succeeded,
  gitText,
  isShallowClone,
  hasOwnCommits,
  branchFetch,
  remoteOf,
  fetchReleases,
} = require("./FetchRelease");
const {
  AIR_GAPPED_COMPOSE_URL,
  SAVE_COMMAND,
  bundleCommandOf,
  isNetworkFailure,
  remoteHostOf,
  placeOf,
  unreachableMessage,
  checkedBundle,
  loadBundleImages,
} = require("./ReleaseBundle");

/*
 * WHY
 *
 * `npm run update` used to start with `npm run prerun`, which runs
 * Scripts/Install/configure.sh: a developer's setup that asks for the sudo
 * password, installs gomplate and ts-node machine-wide and renders every
 * Dockerfile.tpl - none of which an install that pulls released images
 * needs. Of what it did, an update needs, in this order:
 *
 *   1. The release that runs here (RunningVersion.js): the app container's
 *      version, OneUptime's /version, or what npm start recorded - never the
 *      checkout's package.json, which a `git pull` run by hand may already
 *      have moved to the new release (#12882). With nothing running (a new
 *      install), the release a pinned APP_TAG names, or the checkout's.
 *   2. Where the checkout goes, found without moving it: `git fetch`, then
 *      the version in package.json at the upstream of the branch the install
 *      follows (release, as the Docker Compose guide clones it). A checkout
 *      at a fixed commit - a release tag an operator pinned - stays where it
 *      is, and says so. ONEUPTIME_UPDATE_TO=<version> picks a release
 *      instead: its tag. A clone of one commit, as the guide makes it,
 *      fetches the commit it moves to and nothing behind it
 *      (FetchRelease.js, #20761).
 *
 *      APP_TAG names the release channel too (#12895): release (and
 *      enterprise-release) follows the release branch, stable (and
 *      enterprise-stable) the stable branch, which moves only to a release
 *      that has been out a week with no fix release. A checkout on the
 *      other channel's branch moves to this one's: APP_TAG set to stable on
 *      a checkout of release moves it to the stable branch, and git fetches
 *      that branch from then on, also for a clone of one branch. When the
 *      newest release on the channel is older than the one that runs, the
 *      update stops with nothing changed: going back is a rollback, never a
 *      side effect of a new setting.
 *   3. A major-version jump guard: skipping a major version in one update
 *      (14.x -> 18.x) skips the database migrations and setting changes of
 *      the ones between. Update.js stops it with one command for each major
 *      version in turn, unless `--allow-major-skip` /
 *      `ONEUPTIME_ALLOW_MAJOR_SKIP=true` is set; going up one major version,
 *      it warns, with the link to that version's notes.
 *
 *      Going up, the breaking changes of the releases in between are
 *      printed, with the titles their notes give them, from the list the
 *      release updated to ships (BreakingChanges.js, #12885) - read from
 *      git before the checkout moves, so it needs no route to GitHub. At a
 *      terminal npm run update asks whether to go on; "n" stops it with
 *      nothing changed. A run with nobody at the terminal prints them and
 *      goes on.
 *
 *      Going back to an older release is a rollback, which no guard stops
 *      (#12887). It leaves the database as the newer release left it, so
 *      the schema migrations since the older release are read first
 *      (RollbackCheck.js): one that drops or changes what the older release
 *      uses stops the update, naming the backup that release made to go
 *      back with instead (npm run rollback). APP_TAG set back by hand to a
 *      release older than the one that runs - the upgrade guide's way back
 *      before npm run rollback - goes back to it as ONEUPTIME_UPDATE_TO
 *      would, with its files as well as its images.
 *
 *      Going forward, the disk where Docker keeps its images needs room for
 *      the new release's: with less than OneUptime's images that run now
 *      take, and 2 GB for the databases besides, the update stops here. The
 *      images that run are written down, for npm run update's last step to
 *      remove once the new release is up (OldImages.js, #12845).
 *
 *      Then what the pull will need, as npm start checks it (PullImages.js,
 *      #13109): the Docker daemon's proxy, when this server sends through
 *      one, and an IMAGE_REGISTRY Docker Compose would refuse, which stops
 *      the update here.
 *   4. A pre-update backup prompt/reminder, so operators do not pull new
 *      images and run their migrations without a PostgreSQL + config.env
 *      backup. With the Enterprise Edition's backups on, the backup is
 *      theirs, taken while the app still runs - when the release updated to
 *      has schema migrations to run - and the update stops if it fails
 *      (PreUpgradeBackup.js, #12908). With npm run backup scheduled every
 *      night (#12897), an update no one answers backs up first.
 *   5. Only then does the checkout move: `git merge --ff-only` to the
 *      upstream (what `git pull --ff-only` did), or `git checkout <tag>`
 *      with APP_TAG set to it. A guard or a backup that stops the update
 *      leaves the checkout at the commit it started from, next to the
 *      containers that still run it. A move git refuses (files changed by
 *      hand) stops the update before anything is pulled or restarted.
 *   6. Scripts/Install/MergeEnvTemplate.js: the settings config.example.env
 *      gained are added to config.env, with their defaults; the operator's
 *      own values stay. Then ChangedDefaults.js: a setting still at a
 *      default a release has since changed on purpose moves to the new
 *      default, or is named with what changed and why (#12836), unless
 *      ONEUPTIME_KEEP_OLD_DEFAULTS (config.env's, this update's, or
 *      `--keep-old-defaults`) keeps it.
 *   7. The new release's images: `docker compose pull`, run here rather than
 *      by npm run update's chain after this script, so that a pull that
 *      fails says where things stand (PullImages.js, #13109): the release
 *      before still runs, this checkout and config.env are the new
 *      release's, and the same command runs again once Docker can pull.
 *
 * npm run update then runs npm start, which checks the server and gives
 * every new placeholder secret its own value, and ends with OldImages.js,
 * which removes the images of the release it left.
 *
 * A server with no internet access reaches neither GitHub nor Docker Hub
 * (#12978). ONEUPTIME_UPDATE_BUNDLE=<folder> takes the release from a
 * bundle `bash air-gap.sh save --compose` wrote instead (ReleaseBundle.js):
 * checked against its checksums first, its tag fetched from the bundle as
 * ONEUPTIME_UPDATE_TO's is from GitHub, through the same guards and backup,
 * and its images loaded into Docker before the checkout moves; nothing is
 * pulled then. A git fetch that cannot reach GitHub says so, and names the
 * bundle, rather than leaving git's words to explain it.
 */

const UPGRADING_DOCS_URL = "https://oneuptime.com/docs/installation/upgrading";

// The branches of the release channels APP_TAG names (#12895).
const RELEASE_BRANCH = "release";
const STABLE_BRANCH = "stable";
const CHANNEL_BRANCHES = [RELEASE_BRANCH, STABLE_BRANCH];

/*
 * The branch of the channel APP_TAG names: stable for stable and
 * enterprise-stable, release for release, enterprise-release and nothing,
 * and null for a version or a tag of one's own, which follow the branch the
 * checkout is on.
 */
const channelBranchOf = (appTag) => {
  const tag = String(appTag || "")
    .trim()
    .toLowerCase()
    .replace(/^enterprise-/, "");

  if (tag === STABLE_BRANCH) {
    return STABLE_BRANCH;
  }

  return tag === "" || tag === RELEASE_BRANCH ? RELEASE_BRANCH : null;
};

// What every release of OneUptime has (Scripts/Install/WithConfig.sh came in 14.0.94).
const PIN_COMMAND = "node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG";
const OLDEST_FILE_NEEDED = "Scripts/Install/WithConfig.sh";

/*
 * THE COMMAND IT RUNS FOR (#13098)
 *
 * npm run update, or npm run upgrade or npm run rollback, which run this
 * with their own steps around it (Upgrade.js and Rollback.js pass
 * `command`). What it says to run again
 * - once a fetch reaches GitHub, the disk has room, the backup works, the
 * breaking changes are taken care of - names the command the person ran:
 * told to run npm run update instead, they skipped the upgrade's own
 * checks, its migrations while the old release serves, and its comparison
 * afterwards. Every release has npm run update; the step commands of the
 * major-version guard, each run with another release's files, name the
 * person's command where that release has it (upgradeSteps).
 */
const UPDATE_COMMAND = "npm run update";

// "upgrade" for npm run upgrade, which runs a script of that name; "update" for npm run update.
const scriptOf = (command) => {
  return String(command || UPDATE_COMMAND)
    .replace(/^npm run /, "")
    .trim();
};

const isTruthy = (value) => {
  const text = String(value || "")
    .trim()
    .toLowerCase();
  return text === "true" || text === "1" || text === "yes";
};

/*
 * Parses CLI flags and environment overrides. Because `npm run update -- ...`
 * forwards CLI args to the last command in package.json's `&&` chain, every
 * option also has an environment variable equivalent, and
 * ONEUPTIME_UPDATE_TO has nothing else.
 */
const parseUpdateFlags = (argv, env) => {
  const args = Array.isArray(argv) ? argv : [];
  const environment = env || {};

  return {
    allowMajorSkip:
      args.indexOf("--allow-major-skip") !== -1 ||
      isTruthy(environment.ONEUPTIME_ALLOW_MAJOR_SKIP),
    skipBackup:
      args.indexOf("--skip-backup") !== -1 ||
      isTruthy(environment.ONEUPTIME_SKIP_BACKUP),
    runBackup:
      args.indexOf("--run-backup") !== -1 ||
      isTruthy(environment.ONEUPTIME_RUN_BACKUP),
    // Not the Enterprise Edition's backup before the migrations (#12908); the app reads it too.
    skipPreUpgradeBackup: isTruthy(environment.SKIP_PRE_UPGRADE_BACKUP),
    /*
     * The settings to keep at an old default this time (ChangedDefaults.js):
     * "true" for all of them, or their names.
     */
    keepOldDefaults:
      args.indexOf("--keep-old-defaults") !== -1
        ? "true"
        : String(environment.ONEUPTIME_KEEP_OLD_DEFAULTS || "").trim(),
    // The release to move to, instead of the newest on the branch followed.
    updateTo: String(environment.ONEUPTIME_UPDATE_TO || "").trim(),
    /*
     * The folder of a release bundle to update from, with no network
     * (ReleaseBundle.js, #12978): null when ONEUPTIME_UPDATE_BUNDLE is not
     * set, as written when it is.
     */
    bundle:
      environment.ONEUPTIME_UPDATE_BUNDLE === undefined ||
      environment.ONEUPTIME_UPDATE_BUNDLE === ""
        ? null
        : String(environment.ONEUPTIME_UPDATE_BUNDLE),
  };
};

/*
 * Extracts the major version integer from a semver string or versioned Docker
 * tag (e.g. "18.1.0", "v14.0.108", "enterprise-15.2.0"). Returns null for
 * floating tags such as "release", "enterprise-release", or empty values.
 */
const parseMajorVersion = (version) => {
  const text = String(version || "").trim();

  if (!text) {
    return null;
  }

  const normalized = text.replace(/^enterprise-/, "").replace(/^v/i, "");
  const match = /^(\d+)\.\d+(?:\.\d+)?/.exec(normalized);

  if (!match) {
    return null;
  }

  const major = Number(match[1]);
  return Number.isFinite(major) && major > 0 ? major : null;
};

/*
 * Reads `version` from package.json in `cwd`, or null if missing/unreadable.
 * Deliberately uses readFileSync inside try/catch without calling existsSync.
 */
const readPackageVersion = (cwd, fileSystem) => {
  const fsImpl = fileSystem || fs;

  if (typeof fsImpl.readFileSync !== "function") {
    return null;
  }

  try {
    const parsed = JSON.parse(
      fsImpl.readFileSync(`${cwd}/package.json`, "utf8"),
    );
    return parsed && typeof parsed.version === "string"
      ? parsed.version.trim()
      : null;
  } catch (_error) {
    return null;
  }
};

/*
 * Minimal self-contained reader for a single setting in config.env, as
 * WithConfig.sh reads it: the last assignment wins.
 */
const readConfigSetting = (cwd, key, fileSystem) => {
  const fsImpl = fileSystem || fs;

  if (typeof fsImpl.readFileSync !== "function") {
    return "";
  }

  let contents;

  try {
    contents = fsImpl.readFileSync(`${cwd}/config.env`, "utf8");
  } catch (_error) {
    return "";
  }

  let value = "";

  for (const rawLine of String(contents || "").split("\n")) {
    const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
    const trimmed = line.trim();

    if (
      !trimmed ||
      trimmed.startsWith("#") ||
      trimmed.startsWith("//") ||
      line.indexOf("=") === -1
    ) {
      continue;
    }

    const assignedKey = line
      .split("=")[0]
      .trim()
      .replace(/^export[ \t]+/, "");

    if (assignedKey !== key) {
      continue;
    }

    let rawValue = line.slice(line.indexOf("=") + 1).trim();

    if (
      rawValue.length >= 2 &&
      (rawValue[0] === '"' || rawValue[0] === "'") &&
      rawValue[rawValue.length - 1] === rawValue[0]
    ) {
      rawValue = rawValue.slice(1, -1).trim();
    }

    value = rawValue;
  }

  return value;
};

// The upgrade guide's section on going from one major version to the next.
const upgradeNotesUrl = (fromMajor, toMajor) => {
  return `${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-${fromMajor}-${toMajor}`;
};

/*
 * Checks whether upgrading from `currentVersion` to `targetVersion` skips one
 * or more major versions (targetMajor - currentMajor > 1).
 *
 * Returns { blocked, warning, currentMajor, targetMajor, steps, skipped,
 * message }: steps the major versions to go through ("v15", ...), skipped
 * the ones a single update would skip (15, ...).
 */
const checkMajorVersionJump = (
  currentVersion,
  targetVersion,
  allowMajorSkip,
) => {
  const currentMajor = parseMajorVersion(currentVersion);
  const targetMajor = parseMajorVersion(targetVersion);
  const decision = {
    blocked: false,
    warning: null,
    currentMajor: currentMajor,
    targetMajor: targetMajor,
    steps: [],
    skipped: [],
    message: null,
  };

  if (
    currentMajor === null ||
    targetMajor === null ||
    targetMajor <= currentMajor
  ) {
    return decision;
  }

  for (let major = currentMajor + 1; major <= targetMajor; major += 1) {
    decision.steps.push(`v${major}`);

    if (major < targetMajor) {
      decision.skipped.push(major);
    }
  }

  if (targetMajor - currentMajor === 1) {
    decision.warning = `Major version upgrade: this update moves OneUptime from ${currentVersion} to ${targetVersion}. Read what ${targetMajor} asks of you before it starts: ${upgradeNotesUrl(currentMajor, targetMajor)}`;

    return decision;
  }

  const skipped = listed(decision.skipped.map(String));

  if (allowMajorSkip) {
    decision.warning = `Skipping major version${decision.skipped.length === 1 ? "" : "s"} ${skipped} (${currentVersion} -> ${targetVersion}), as --allow-major-skip / ONEUPTIME_ALLOW_MAJOR_SKIP=true asks: their database migrations and setting changes all run at once. Have a backup you have checked, and read every version's notes: ${UPGRADING_DOCS_URL}`;

    return decision;
  }

  decision.blocked = true;
  decision.message = `This update would take OneUptime from ${currentVersion} to ${targetVersion}, skipping ${skipped}. Upgrade one major version at a time, so each one's database migrations and setting changes run in turn. Nothing was updated or restarted. To skip them anyway, run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run update (or pass --allow-major-skip to Update.js).`;

  return decision;
};

/*
 * The steps from `currentMajor` to the target, one major version at a time:
 * [{ major, version, notes, branch, command }]. A step checks out its
 * release's files and pins APP_TAG to it, then runs npm run update, so each
 * release's images run with that release's compose files and config.env
 * template. A step's command runs in the checkout the step before left, with
 * that release's npm run update: until every release along the way reads
 * ONEUPTIME_UPDATE_TO, each step is written with git checkout and
 * ReplaceValueInConfig.js, which every release has.
 *
 * options:
 *   currentMajor, targetMajor, targetVersion
 *   newestRelease(major): the newest release of that major version this
 *     checkout has a tag for, or null
 *   understandsUpdateTo(version): whether that release's npm run update
 *     reads ONEUPTIME_UPDATE_TO
 *   branch: the branch the last step goes back to, with APP_TAG back at
 *     its channel - release (enterprise-release) or stable
 *     (enterprise-stable) - when the install follows one; null pins the
 *     target release
 *   tagPrefix: "enterprise-" for the Enterprise Edition's images, else ""
 *   command: the one the person ran (npm run update by default), and
 *     hasCommand(version): whether that release has it. A step runs it
 *     where the files it runs with have it - this checkout's, which runs it
 *     now, or a release's that has it - and npm run update elsewhere
 *     (#13098).
 */
const upgradeSteps = (options) => {
  const steps = [];
  const command = options.command || UPDATE_COMMAND;
  const thisCheckout = {};
  // The command to run with a release's files (thisCheckout: the files that run it now).
  const commandWith = (files) => {
    if (scriptOf(command) === scriptOf(UPDATE_COMMAND)) {
      return UPDATE_COMMAND;
    }

    if (files === thisCheckout) {
      return command;
    }

    return files &&
      typeof options.hasCommand === "function" &&
      options.hasCommand(files)
      ? command
      : UPDATE_COMMAND;
  };

  for (
    let major = options.currentMajor + 1;
    major <= options.targetMajor;
    major += 1
  ) {
    const last = major === options.targetMajor;

    steps.push({
      major: major,
      version: last ? options.targetVersion : options.newestRelease(major),
      notes: upgradeNotesUrl(major - 1, major),
      branch: last ? options.branch || null : null,
    });
  }

  // Step 1 runs in this checkout, whose npm run update reads it.
  const short = steps.slice(0, -1).every((step) => {
    return step.version !== null && options.understandsUpdateTo(step.version);
  });
  const prefix = options.tagPrefix || "";

  return steps.map((step, index) => {
    let line = "";

    if (step.branch) {
      // APP_TAG back at the channel the branch is: stable, else release.
      const channel =
        step.branch === STABLE_BRANCH ? STABLE_BRANCH : RELEASE_BRANCH;

      line = `git checkout ${step.branch} && ${PIN_COMMAND} ${prefix}${channel} && ${commandWith(step.version)}`;
    } else if (short && step.version) {
      // With the files the step before left: this checkout's, for the first.
      line = `ONEUPTIME_UPDATE_TO=${step.version} ${commandWith(
        index === 0 ? thisCheckout : steps[index - 1].version,
      )}`;
    } else {
      const version = step.version || "<version>";

      line = `git checkout ${version} && ${PIN_COMMAND} ${prefix}${version} && ${commandWith(step.version)}`;
    }

    return Object.assign(step, { command: line });
  });
};

/*
 * What to run in releases this checkout cannot look into: the person's
 * command, and npm run update in a release that has none (#13098).
 */
const commandInEachRelease = (command) => {
  return scriptOf(command) === scriptOf(UPDATE_COMMAND)
    ? UPDATE_COMMAND
    : `${command} (${UPDATE_COMMAND} in a release that has no ${command})`;
};

/*
 * Where the upgrade guide says how to reach a release the command cannot
 * move to: for npm run rollback, its way back, which says how to go back
 * further than npm run rollback does (#13098).
 */
const guideFor = (command) => {
  return scriptOf(command) === scriptOf(ROLLBACK_COMMAND)
    ? ROLLING_BACK_URL
    : UPGRADING_DOCS_URL;
};

/*
 * Whether the release `version` has the command (`script`: package.json's
 * scripts), read with git from its tag: false when it cannot be read.
 */
const releaseHasScript = (runGit, cwd, version, script) => {
  try {
    const scripts = JSON.parse(
      gitText(runGit, cwd, ["show", `${version}:package.json`]),
    ).scripts;

    return Boolean(scripts && typeof scripts[script] === "string");
  } catch (_error) {
    return false;
  }
};

/*
 * Whether the checkout's own package.json has the command (`script`), once
 * it has moved: a release npm run rollback went back to may be older than
 * npm run rollback (#13109). true when its scripts cannot be read, as every
 * release has npm run update.
 */
const checkoutHasScript = (cwd, script, fileSystem) => {
  try {
    const scripts = JSON.parse(
      fileSystem.readFileSync(path.join(cwd, "package.json"), "utf8"),
    ).scripts;

    return (
      !scripts ||
      typeof scripts !== "object" ||
      typeof scripts[script] === "string"
    );
  } catch (_error) {
    return true;
  }
};

/*
 * The lines under a blocked update's ✗ line: what to run, step by step. A
 * folder that is not a git checkout has no release to check out: its files
 * are fetched by hand, and each release's are run with `command`, the one
 * the person ran, where they have it.
 */
const describeUpgradeSteps = (steps, isCheckout, command) => {
  if (!isCheckout) {
    return [
      `    This folder is not a git checkout, so for ${listed(
        steps.map((step) => {
          return String(step.major);
        }),
      )} in turn: put that release's files here, set APP_TAG in config.env to it, read its notes (${UPGRADING_DOCS_URL}) and run ${commandInEachRelease(command)}.`,
    ];
  }

  const lines = [
    "    Back up before each step and read its notes, then run each command from this folder in turn:",
  ];

  steps.forEach((step, index) => {
    const release = step.version
      ? `OneUptime ${step.version}${step.branch ? `, back on the ${step.branch} branch` : ""}`
      : `The newest OneUptime ${step.major} release, which git tag --list '${step.major}.*' lists`;

    lines.push(`    ${index + 1}. ${release}. Its notes: ${step.notes}`);
    lines.push(`       ${step.command}`);
  });

  return lines;
};

const runBackupCommand = (options) => {
  return spawnSync("bash", ["backup.sh"], {
    cwd: options.cwd,
    encoding: "utf8",
    stdio: "inherit",
  });
};

const readLineFromStdin = (promptText) => {
  process.stdout.write(promptText);
  const buffer = Buffer.alloc(1);
  let line = "";

  while (true) {
    let bytesRead = 0;

    try {
      bytesRead = fs.readSync(0, buffer, 0, 1, null);
    } catch (_error) {
      break;
    }

    if (bytesRead === 0) {
      break;
    }

    const ch = buffer.toString("utf8");

    if (ch === "\n") {
      break;
    }

    if (ch !== "\r") {
      line += ch;
    }
  }

  return line;
};

// The newest release of a major version this checkout has a tag for, or null.
const newestReleaseOf = (runGit, cwd, major) => {
  const releases = String(
    gitText(runGit, cwd, ["tag", "--list", `${major}.*`]) || "",
  )
    .split("\n")
    .map((tag) => {
      return tag.trim();
    })
    .filter((tag) => {
      return /^\d+\.\d+\.\d+$/.test(tag) && parseMajorVersion(tag) === major;
    })
    .sort(compareVersions);

  return releases.length > 0 ? releases[releases.length - 1] : null;
};

// The version in package.json at a commit, or null.
const versionAt = (runGit, cwd, commit) => {
  try {
    return parseVersion(
      JSON.parse(gitText(runGit, cwd, ["show", `${commit}:package.json`]))
        .version,
    );
  } catch (_error) {
    return null;
  }
};

/*
 * The host of the remote `remote` names (origin), or of the one the checked
 * out branch follows when it names none: github.com, for the line that says
 * it could not be reached. null when git cannot say.
 */
const remoteHostAt = (runGit, cwd, remote) => {
  return remoteHostOf(
    gitText(runGit, cwd, [
      "remote",
      "get-url",
      remote || remoteOf(runGit, cwd),
    ]),
  );
};

// Whether a release's npm run update reads ONEUPTIME_UPDATE_TO.
const understandsUpdateTo = (runGit, cwd, version) => {
  const source = gitText(runGit, cwd, [
    "show",
    `${version}:Scripts/Install/Update.js`,
  ]);

  return Boolean(source) && source.indexOf("ONEUPTIME_UPDATE_TO") !== -1;
};

const handEditedFilesMessage = (what, command) => {
  return `${what}, so nothing was updated or restarted. Files changed in this folder by hand are the usual reason (git status shows them): put them in docker-compose.override.yml or config.env instead, then run ${command || UPDATE_COMMAND} again.`;
};

/*
 * ONEUPTIME_UPDATE_TO's release: a version (18.3.0, v18.3.0,
 * enterprise-18.3.0) or a major version (18) for its newest release, once
 * git has it (fetchReleases). { kind: "release", tag, target, move } or
 * { stopped: true }.
 */
const planRelease = (options) => {
  const runGit = options.runGit;
  const log = options.log;
  const cwd = options.cwd;
  const command = options.command || UPDATE_COMMAND;
  const wanted = options.updateTo
    .replace(/^enterprise-/i, "")
    .replace(/^v/i, "");
  const isMajor = /^\d+$/.test(wanted) && Number(wanted) > 0;

  if (!isMajor && !/^\d+\.\d+\.\d+$/.test(wanted)) {
    log(
      stop(
        `ONEUPTIME_UPDATE_TO is ${options.updateTo}, which names no release, so nothing was updated or restarted. Write a release's version, such as 18.3.0, or a major version, such as 18, for its newest release.`,
      ),
    );
    return { stopped: true };
  }

  const {
    command: gitCommand,
    result: fetched,
    isShallow,
  } = fetchReleases(runGit, cwd, [wanted]);
  const unreachable =
    !succeeded(fetched) && isNetworkFailure(fetched && fetched.stderr);

  if (!succeeded(fetched)) {
    const host = unreachable ? remoteHostAt(runGit, cwd, null) : null;

    log(
      warn(
        unreachable
          ? `${gitCommand} could not reach ${placeOf(host)}, so only the releases this checkout already has can be picked.`
          : `${gitCommand} failed, so only the releases this checkout already has can be picked.`,
      ),
    );
  }

  const tag = isMajor ? newestReleaseOf(runGit, cwd, Number(wanted)) : wanted;
  const commit = tag
    ? gitText(runGit, cwd, [
        "rev-parse",
        "--verify",
        "--quiet",
        `refs/tags/${tag}^{commit}`,
      ])
    : null;

  if (!commit) {
    // A clone of one commit has only the tags it has taken: the list is the remote's.
    const whose =
      isShallow && succeeded(fetched)
        ? {
            name: "OneUptime",
            list: `git ls-remote --tags ${remoteOf(runGit, cwd)}`,
            major: "version",
          }
        : {
            name: "This checkout",
            list: "git tag --list",
            major: "OneUptime",
          };

    log(
      stop(
        isMajor
          ? `${whose.name} has no release of ${whose.major} ${wanted} (${whose.list} '${wanted}.*' lists them), so nothing was updated or restarted.`
          : `${whose.name} has no release ${wanted} (${whose.list} lists the ones it has), so nothing was updated or restarted.`,
      ),
    );

    // With no way to GitHub, the release comes across in a bundle (#12978).
    if (unreachable) {
      log(
        `    To update a server without internet access, bring ${isMajor ? `a release of ${wanted}` : wanted} across in a bundle: on a machine that reaches GitHub and Docker Hub, run ${SAVE_COMMAND.replace("<version>", isMajor ? "<version>" : wanted)}, carry the folder it writes here, then run ${bundleCommandOf(command)}. ${AIR_GAPPED_COMPOSE_URL}`,
      );
    }

    return { stopped: true };
  }

  if (
    !succeeded(
      runGit(["cat-file", "-e", `${commit}:${OLDEST_FILE_NEEDED}`], {
        cwd: cwd,
      }),
    )
  ) {
    log(
      stop(
        `${tag} is older than the releases ${command} can move to, so nothing was updated or restarted. Follow the upgrade guide for it instead: ${guideFor(command)}`,
      ),
    );
    return { stopped: true };
  }

  return {
    kind: "release",
    tag: tag,
    target: versionAt(runGit, cwd, commit) || tag,
    move: commit,
  };
};

// Whether a remote's fetch refspecs bring `branch`: all its branches, or that one.
const fetchesBranch = (refspecs, remote, branch) => {
  return String(refspecs || "")
    .split("\n")
    .map((line) => {
      return line.trim().replace(/^\+/, "");
    })
    .some((refspec) => {
      return (
        refspec === `refs/heads/*:refs/remotes/${remote}/*` ||
        refspec === `refs/heads/${branch}:refs/remotes/${remote}/${branch}`
      );
    });
};

/*
 * The plan that moves a checkout from one channel's branch to another's
 * (#12895), found without moving it: the channel's branch fetched, and the
 * version at its tip. A clone of one branch (the Docker Compose guide's)
 * fetches only that one, so once the fetch has found the branch, the remote
 * is told to fetch it too. Only then: a branch the remote does not have, as
 * stable before its first release, would fail every git fetch after it, on
 * any channel.
 */
const planChannelSwitch = (options) => {
  const runGit = options.runGit;
  const log = options.log;
  const cwd = options.cwd;
  const command = options.command || UPDATE_COMMAND;
  const tracked = `${options.remote}/${options.branch}`;
  const fetched = runGit(
    branchFetch({
      isShallow: isShallowClone(runGit, cwd),
      remote: options.remote,
      branch: options.branch,
    }),
    { cwd: cwd, inherit: true, keepErrors: true },
  );

  if (!succeeded(fetched)) {
    // No way to the remote: the network, not a channel with no release yet (#12978).
    log(
      isNetworkFailure(fetched && fetched.stderr)
        ? unreachableMessage({
            what: "git fetch",
            host: remoteHostAt(runGit, cwd, options.remote),
            command: command,
          })
        : stop(
            `git fetch could not get ${tracked}, the branch of the ${options.branch} channel APP_TAG names, so nothing was updated or restarted. git says why above. When it found no such branch, the ${options.branch} channel has no release yet: set APP_TAG back to what it was until it has one. Once git can get it, run ${command} again.`,
          ),
    );
    return { stopped: true };
  }

  if (
    !fetchesBranch(
      gitText(runGit, cwd, [
        "config",
        "--get-all",
        `remote.${options.remote}.fetch`,
      ]),
      options.remote,
      options.branch,
    )
  ) {
    runGit(
      ["remote", "set-branches", "--add", options.remote, options.branch],
      { cwd: cwd },
    );
  }

  const latest = gitText(runGit, cwd, ["rev-parse", `refs/remotes/${tracked}`]);

  if (!latest) {
    log(
      stop(
        `git fetch found no ${tracked}, the branch of the ${options.branch} channel APP_TAG names, so nothing was updated or restarted.`,
      ),
    );
    return { stopped: true };
  }

  return {
    kind: "branch",
    branch: options.branch,
    upstream: tracked,
    switchFrom: options.from,
    target: versionAt(runGit, cwd, latest),
    move: latest,
  };
};

/*
 * The branch to check out to follow the channel APP_TAG names, said to a
 * checkout on no branch or on a branch of its own (#12895): { branch, then }.
 * The stable branch once this clone has one. A clone of the release branch,
 * as the Docker Compose guide makes, has none until npm run update first
 * moves it there, which it does from the release branch.
 */
const branchToFollow = (runGit, cwd, channelBranch) => {
  if (channelBranch !== STABLE_BRANCH) {
    return { branch: RELEASE_BRANCH, then: "" };
  }

  return succeeded(
    runGit(
      ["rev-parse", "--verify", "--quiet", `refs/heads/${STABLE_BRANCH}`],
      { cwd: cwd },
    ),
  )
    ? { branch: STABLE_BRANCH, then: "" }
    : { branch: RELEASE_BRANCH, then: ", which moves it to the stable branch" };
};

/*
 * The release a bundle holds (ONEUPTIME_UPDATE_BUNDLE, #12978): its tag,
 * fetched from the bundle's own repository, with no network, as
 * ONEUPTIME_UPDATE_TO's is from GitHub. The bundle holds that one commit
 * without its history, so the checkout keeps it as a shallow one
 * (--update-shallow). { kind: "release", tag, target, move } or
 * { stopped: true }.
 */
const planBundle = (options) => {
  const runGit = options.runGit;
  const log = options.log;
  const cwd = options.cwd;
  const command = options.command || UPDATE_COMMAND;
  const bundle = options.bundle;
  const tag = bundle.version;

  if (
    !succeeded(
      runGit(
        [
          // A bundle carried across belongs to whoever copied it: git reads it all the same.
          "-c",
          `safe.directory=${bundle.repository}`,
          "fetch",
          "--quiet",
          "--no-tags",
          "--update-shallow",
          bundle.repository,
          `+refs/tags/${tag}:refs/tags/${tag}`,
        ],
        { cwd: cwd, inherit: true },
      ),
    )
  ) {
    log(
      stop(
        `git could not take release ${tag} from the bundle's files (${bundle.repository}), so nothing was updated or restarted. git says why above.`,
      ),
    );
    return { stopped: true };
  }

  const commit = gitText(runGit, cwd, [
    "rev-parse",
    "--verify",
    "--quiet",
    `refs/tags/${tag}^{commit}`,
  ]);

  if (
    !commit ||
    !succeeded(
      runGit(["cat-file", "-e", `${commit}:${OLDEST_FILE_NEEDED}`], {
        cwd: cwd,
      }),
    )
  ) {
    log(
      stop(
        `The bundle's files are not a release ${command} can move to, so nothing was updated or restarted. Follow the upgrade guide for ${tag} instead: ${guideFor(command)}`,
      ),
    );
    return { stopped: true };
  }

  return {
    kind: "release",
    tag: tag,
    target: versionAt(runGit, cwd, commit) || tag,
    move: commit,
  };
};

/*
 * Where the checkout goes, found without moving it: { kind, target, move,
 * branch, upstream, tag }, or { stopped: true } once a ✗ line has said why
 * the update cannot go on. kind is "not-a-checkout", "detached", "branch" or
 * "release" (ONEUPTIME_UPDATE_TO); target the version the update takes
 * OneUptime to; move the commit the checkout moves to once the guards pass,
 * or null when it stays. A checkout on the other channel's branch than
 * options.channelBranch (channelBranchOf) moves to the channel's: the plan
 * then has switchFrom, the branch it leaves (#12895).
 */
const planCheckout = (options) => {
  const runGit = options.runGit || runGitCommand;
  const log = options.log || console.log;
  const cwd = options.cwd;
  const command = options.command || UPDATE_COMMAND;
  const localVersion = options.localVersion || null;

  if (!succeeded(runGit(["rev-parse", "--is-inside-work-tree"], { cwd }))) {
    if (options.bundle) {
      log(
        stop(
          `This folder is not a git checkout, so the files of ${options.bundle.version} in the bundle cannot replace its own, and nothing was updated or restarted. Install ${options.bundle.version} into a new folder from the bundle (bash air-gap.sh load --bundle <folder> --install <new folder>), or put its files in this one by hand, keeping config.env. ${AIR_GAPPED_COMPOSE_URL}`,
        ),
      );
      return { stopped: true };
    }

    if (options.pinnedBack) {
      log(
        stop(
          `This folder is not a git checkout, so its files cannot go back to ${options.updateTo}'s with the images, and nothing was updated or restarted. Put ${options.updateTo}'s files in this folder, keeping config.env, then run ${command} again.`,
        ),
      );
      return { stopped: true };
    }

    if (options.updateTo) {
      log(
        stop(
          `ONEUPTIME_UPDATE_TO picks a release by its git tag, and this folder is not a git checkout, so nothing was updated or restarted. Set APP_TAG in config.env to the release instead, and run ${command} without ONEUPTIME_UPDATE_TO.`,
        ),
      );
      return { stopped: true };
    }

    log(
      warn(
        "This folder is not a git checkout, so its files were not updated: only config.env and the images are.",
      ),
    );
    return { kind: "not-a-checkout", target: localVersion, move: null };
  }

  if (options.bundle) {
    return planBundle({
      runGit: runGit,
      log: log,
      cwd: cwd,
      command: command,
      bundle: options.bundle,
    });
  }

  if (options.updateTo) {
    return planRelease({
      runGit: runGit,
      log: log,
      cwd: cwd,
      command: command,
      updateTo: options.updateTo,
    });
  }

  const branch = runGit(["symbolic-ref", "--quiet", "--short", "HEAD"], {
    cwd,
  });

  if (!succeeded(branch)) {
    const follow = branchToFollow(runGit, cwd, options.channelBranch);
    // After npm run rollback, APP_TAG names the release it went back to.
    const unpin = options.unpin ? `, run ${options.unpin}` : "";

    log(
      warn(
        `This checkout is at a fixed commit, not on a branch, so it was not pulled. To move it to another release, run ONEUPTIME_UPDATE_TO=<version> ${command}; to follow ${options.channelBranch === STABLE_BRANCH ? "the stable channel" : "the latest release"}, check out the ${follow.branch} branch (git checkout ${follow.branch})${unpin} and run ${command} again${follow.then}.`,
      ),
    );
    return { kind: "detached", target: localVersion, move: null };
  }

  const name = String(branch.stdout || "").trim();
  const upstream = gitText(runGit, cwd, [
    "rev-parse",
    "--abbrev-ref",
    "--symbolic-full-name",
    "@{u}",
  ]);

  if (!upstream) {
    const follow = branchToFollow(runGit, cwd, options.channelBranch);

    log(
      stop(
        `${name} follows no branch of a remote, so ${command} cannot tell which release to update to, and nothing was updated or restarted. Check out the ${follow.branch} branch (git checkout ${follow.branch}), then run ${command} again${follow.then}.`,
      ),
    );
    return { stopped: true };
  }

  if (
    options.channelBranch &&
    name !== options.channelBranch &&
    CHANNEL_BRANCHES.indexOf(name) !== -1
  ) {
    return planChannelSwitch({
      runGit: runGit,
      log: log,
      cwd: cwd,
      command: command,
      from: name,
      branch: options.channelBranch,
      remote: upstream.split("/")[0],
    });
  }

  const [remote, ...branchParts] = upstream.split("/");
  const isShallow = isShallowClone(runGit, cwd);
  // Asked before the fetch: a clone of one commit has no history to tell it by afterwards.
  const isAhead = isShallow && hasOwnCommits(runGit, cwd);
  const fetched = runGit(
    isShallow
      ? branchFetch({
          isShallow: isShallow,
          remote: remote,
          branch: branchParts.join("/"),
        })
      : ["fetch"],
    { cwd: cwd, inherit: true, keepErrors: true },
  );

  if (!succeeded(fetched)) {
    // No way to the remote: the network, not this folder's files (#12978).
    log(
      isNetworkFailure(fetched && fetched.stderr)
        ? unreachableMessage({
            what: "git fetch",
            host: remoteHostAt(runGit, cwd, remote),
            command: command,
          })
        : stop(
            `git fetch could not get ${upstream}, so nothing was updated or restarted. git says why above; once it can reach it, run ${command} again.`,
          ),
    );
    return { stopped: true };
  }

  const head = gitText(runGit, cwd, ["rev-parse", "HEAD"]);
  const latest = gitText(runGit, cwd, ["rev-parse", "@{u}"]);
  const plan = {
    kind: "branch",
    branch: name,
    upstream: upstream,
    target: localVersion,
    move: null,
  };

  // Up to date, or ahead with commits of its own and nothing new to pull.
  if (
    !head ||
    !latest ||
    head === latest ||
    succeeded(
      runGit(["merge-base", "--is-ancestor", latest, "HEAD"], { cwd: cwd }),
    )
  ) {
    return plan;
  }

  // Commits of its own beside new ones, which a fast-forward cannot keep.
  if (
    !succeeded(
      runGit(["merge-base", "--is-ancestor", "HEAD", latest], { cwd: cwd }),
    )
  ) {
    /*
     * Or a clone of one commit (the Docker Compose guide's), which holds no
     * history between the commit it is at and the one it fetched
     * (FetchRelease.js, #20761). With nothing committed here it moves as a
     * pull would have moved it, keeping what was changed in it by hand. A
     * branch that is at an older release now has nothing to pull.
     */
    if (isShallow && !isAhead) {
      const target = versionAt(runGit, cwd, latest);

      if (
        parseVersion(target) &&
        parseVersion(localVersion) &&
        compareVersions(target, localVersion) < 0
      ) {
        return plan;
      }

      plan.target = target;
      plan.move = latest;
      plan.byReset = true;

      return plan;
    }

    log(
      stop(
        handEditedFilesMessage(
          `git pull could not bring ${name} up to date`,
          command,
        ),
      ),
    );
    return { stopped: true };
  }

  plan.target = versionAt(runGit, cwd, latest);
  plan.move = latest;

  return plan;
};

/*
 * Moves the checkout where planCheckout said. Returns false, once a ✗ line
 * has said why, when git refuses: the checkout is then where it was.
 * options.command: the one the person ran, to run again. options.restored:
 * the backup npm run rollback has put in the database's place already, when
 * it has: running it again is then no way on, so the ✗ line names none,
 * and the caller says how to start the release on the backup (#13098).
 */
const moveCheckout = (plan, options) => {
  const runGit = options.runGit || runGitCommand;
  const log = options.log || console.log;
  const cwd = options.cwd;
  const command = options.command || UPDATE_COMMAND;

  if (plan.kind === "branch" && plan.switchFrom) {
    if (
      !succeeded(
        runGit(
          ["checkout", "--quiet", "-B", plan.branch, "--track", plan.upstream],
          { cwd: cwd, inherit: true },
        ),
      )
    ) {
      log(
        stop(
          handEditedFilesMessage(
            `git checkout could not move this checkout to the ${plan.branch} branch`,
            command,
          ),
        ),
      );
      return false;
    }

    log(
      ok(
        `Moved this checkout from the ${plan.switchFrom} branch to ${plan.branch}, which ${command} follows from now on.`,
      ),
    );
    return true;
  }

  if (plan.kind === "branch") {
    if (!plan.move) {
      log(ok(`This checkout already has the latest ${plan.branch}.`));
      return true;
    }

    if (plan.byReset) {
      // git reset --keep takes a file for changed that was only copied or touched, until git looks at it.
      runGit(["update-index", "-q", "--refresh"], { cwd: cwd });
    }

    if (
      !succeeded(
        runGit(
          plan.byReset
            ? ["reset", "--keep", "--quiet", plan.move]
            : ["merge", "--ff-only", "--quiet", plan.move],
          {
            cwd: cwd,
            inherit: true,
          },
        ),
      )
    ) {
      log(
        stop(
          handEditedFilesMessage(
            `git pull could not bring ${plan.branch} up to date`,
            command,
          ),
        ),
      );
      return false;
    }

    log(ok(`Pulled the latest ${plan.branch}.`));
    return true;
  }

  if (plan.kind === "release") {
    if (
      !succeeded(
        runGit(
          ["-c", "advice.detachedHead=false", "checkout", "--quiet", plan.tag],
          { cwd: cwd, inherit: true },
        ),
      )
    ) {
      log(
        stop(
          options.restored
            ? `git checkout ${plan.tag} could not move this checkout once the backup was in place, so ${plan.tag} was not started: git says why above.`
            : handEditedFilesMessage(
                `git checkout ${plan.tag} could not move this checkout`,
                command,
              ),
        ),
      );
      return false;
    }

    log(ok(`Checked out ${plan.tag}.`));
  }

  return true;
};

/*
 * How pinAppTag and mergeConfig write config.env: `options.writer`, the one
 * of the update they are steps of, which keeps one copy of config.env as
 * the update found it, or one of their own (WriteConfig.js, #13029).
 */
const writerOf = (options) => {
  return options.writer || configWriter({ fileSystem: options.fileSystem });
};

/*
 * Sets APP_TAG in config.env to the release ONEUPTIME_UPDATE_TO picked, so
 * npm start runs its images. Without config.env, makes it from the release's
 * config.example.env first, as npm start would: private, mode 600, as it
 * holds every password and key (ConfigFileAccess.js). Throws what a write
 * failed with: config.env is then as it was (WriteConfig.js).
 */
const pinAppTag = (options) => {
  const fileSystem = options.fileSystem || fs;
  const log = options.log || console.log;
  const configPath = path.join(options.cwd, "config.env");
  const templatePath = path.join(options.cwd, "config.example.env");

  if (!fileSystem.existsSync(configPath)) {
    if (!fileSystem.existsSync(templatePath)) {
      return false;
    }

    writeFileAtomically(
      configPath,
      setSetting(
        fileSystem.readFileSync(templatePath, "utf8"),
        "APP_TAG",
        options.tag,
      ),
      { fileSystem: options.fileSystem, mode: PRIVATE_MODE },
    );
    log(
      ok(
        "Created config.env from config.example.env. Your settings live there.",
      ),
    );
  } else {
    const before = fileSystem.readFileSync(configPath, "utf8");
    const after = setSetting(before, "APP_TAG", options.tag);

    if (after !== before) {
      writerOf(options).write(configPath, after);
    }
  }

  log(
    ok(
      `APP_TAG in config.env is ${options.tag}, so npm start runs its images.`,
    ),
  );

  return true;
};

/*
 * Whether `release` still reads a setting that a later one removed: it is of
 * the minor version that had it last, or of one before it. npm run rollback
 * may go back to such a release.
 */
const stillReads = (release, { lastShippedIn }) => {
  const minorOf = (version) => {
    return `${version.split(".").slice(0, 2).join(".")}.0`;
  };

  return Boolean(
    parseVersion(release) &&
      compareVersions(minorOf(parseVersion(release)), minorOf(lastShippedIn)) <=
        0,
  );
};

/*
 * Adds what config.example.env gained to config.env (MergeEnvTemplate.js),
 * and moves a setting still at a default a release changed on purpose to
 * the new one, or names it (ChangedDefaults.js). `release`: the release
 * being updated to, which the comment above a moved setting names; `from`:
 * the release that runs here, if one does; `keep`: this update's
 * ONEUPTIME_KEEP_OLD_DEFAULTS. Returns whether it wrote
 * config.env; throws what the write failed with, and config.env is then as
 * it was (WriteConfig.js).
 */
const mergeConfig = (options) => {
  const fileSystem = options.fileSystem || fs;
  const log = options.log || console.log;
  const configPath = `${options.cwd}/config.env`;
  const templatePath = `${options.cwd}/config.example.env`;

  // npm start makes config.env from the template when there is none.
  if (
    !fileSystem.existsSync(configPath) ||
    !fileSystem.existsSync(templatePath)
  ) {
    return false;
  }

  const before = fileSystem.readFileSync(configPath, "utf8");
  const template = fileSystem.readFileSync(templatePath, "utf8");
  const merged = mergeEnvTemplate(template, before, {
    release: options.release,
  });

  if (merged.carriedOver.length > 0) {
    log(
      ok(
        `Kept ${merged.carriedOver.length} renamed setting(s) at their existing values: ${merged.carriedOver.join(", ")}.`,
      ),
    );
  }

  if (merged.imageTagChanges.length > 0) {
    log(describeEnterpriseImageTagChanges(merged.imageTagChanges));
  }

  const moved = applyChangedDefaults({
    contents: merged.contents,
    templateSettings: readSettings(template),
    release: options.release,
    from: options.from,
    keep: options.keep,
  });

  if (moved.contents !== before) {
    writerOf(options).write(configPath, moved.contents);
  }

  // Each setting added, by name: it sits under the template's comment.
  if (merged.added.length > 0) {
    log(ok(describeAddedSettings(merged.added)));
  }

  // A setting a release removed: said, and its line left to the operator.
  for (const removed of merged.noLongerRead) {
    if (!stillReads(options.release, removed)) {
      log(ok(describeNoLongerRead(removed)));
    }
  }

  for (const said of moved.said) {
    log(said.level === "ok" ? ok(said.text) : warn(said.text));
  }

  return moved.contents !== before;
};

/*
 * Pre-update backup safeguard before pulling new images and running migrations.
 *   - `--skip-backup` / `ONEUPTIME_SKIP_BACKUP=true`: skips quietly.
 *   - `--run-backup` / `ONEUPTIME_RUN_BACKUP=true`: runs `bash backup.sh` and
 *     aborts the update if the backup fails.
 *   - Interactive TTY: prompts to run `npm run backup` now (`y`), continue
 *     without taking a backup (`n`), or abort (`q`).
 *   - Non-interactive (CI/cron), with npm run backup scheduled every night
 *     (`isNightlyOn`, #12897): runs it, as the operator backs up this server
 *     with it already - unless the release updated to has no schema
 *     migration to run (`pendingMigrations`, #12908).
 *   - Non-interactive otherwise: prints a clear backup reminder and continues.
 */
const handlePreUpdateBackup = (options) => {
  const given = options || {};
  const log = given.log || console.log;
  const cwd = given.cwd || process.cwd();
  const flags = given.flags || {};
  const runBackup = given.runBackup || runBackupCommand;
  const command = given.command || UPDATE_COMMAND;

  if (flags.skipBackup) {
    return { ok: true, action: "skipped" };
  }

  const executeBackup = () => {
    const result = runBackup({ cwd: cwd });

    if (!succeeded(result)) {
      log(
        stop(
          `Pre-update backup failed, so nothing new was pulled or started. Fix the backup error first, or re-run with ONEUPTIME_SKIP_BACKUP=true ${command}.`,
        ),
      );
      return { ok: false, action: "backup-failed" };
    }

    log(ok("Pre-update PostgreSQL backup completed."));
    return { ok: true, action: "backed-up" };
  };

  if (flags.runBackup) {
    return executeBackup();
  }

  const isInteractive =
    given.isInteractive !== undefined
      ? Boolean(given.isInteractive)
      : Boolean(
          process.stdin &&
            process.stdin.isTTY &&
            process.stdout &&
            process.stdout.isTTY,
        );

  if (isInteractive) {
    const promptFn = given.prompt || readLineFromStdin;
    const answer = String(
      promptFn(
        "Back up PostgreSQL before pulling new images? [Y=run backup / n=continue without backup / q=abort]: ",
      ) || "",
    )
      .trim()
      .toLowerCase();

    if (answer === "" || answer === "y" || answer === "yes") {
      return executeBackup();
    }

    if (answer === "n" || answer === "no") {
      log(
        warn(
          "Continuing without taking a backup. Ensure you have a recent backup of PostgreSQL and config.env (ENCRYPTION_SECRET) before upgrading.",
        ),
      );
      return { ok: true, action: "continued-without-backup" };
    }

    log(
      stop(
        `Update aborted before pulling new images. Run npm run backup first, then run ${command} again.`,
      ),
    );
    return { ok: false, action: "aborted" };
  }

  if (typeof given.isNightlyOn === "function" && given.isNightlyOn()) {
    const pending =
      typeof given.pendingMigrations === "function"
        ? given.pendingMigrations()
        : null;

    if (pending === 0) {
      log(
        ok(
          "The release updated to has no schema migration to run, so no backup is needed before this update: npm run backup runs every night here.",
        ),
      );
      return { ok: true, action: "not-needed" };
    }

    log(
      ok(
        "npm run backup runs every night here, so this update backs up first. ONEUPTIME_SKIP_BACKUP=true skips it.",
      ),
    );
    return executeBackup();
  }

  log(
    warn(
      "Reminder: back up PostgreSQL (npm run backup) and config.env (ENCRYPTION_SECRET) before upgrading. ONEUPTIME_RUN_BACKUP=true npm run update backs up first, and ONEUPTIME_SKIP_BACKUP=true npm run update updates without this reminder: both are read from the shell, not config.env.",
    ),
  );
  return { ok: true, action: "warned" };
};

// What npm run backup's schedule check finds while it runs every night (BackupSchedule.js, #12897).
const NIGHTLY_BACKUP_FINDINGS = [
  "backup-scheduled",
  "backup-schedule-out-of-date",
  "backup-schedule-not-running",
  "backup-schedule-own-cron",
];

/*
 * The backup before this update (#12908). With the Enterprise Edition's
 * backups on - the app that runs says so in its answer to the doctor
 * (areScheduledBackupsOn) - it is theirs, had taken while the app still runs
 * and only when the release updated to has schema migrations to run
 * (PreUpgradeBackup.js): the new app finds it as it starts and migrates at
 * once, and one that fails stops the update with its error. Otherwise, and
 * when theirs cannot be had, it is handlePreUpdateBackup's backup.sh.
 *
 * Options: handlePreUpdateBackup's, and isEnterprise, targetVersion,
 * timeoutMinutes, and effects (preUpgradeEffectsOf's): areScheduledBackupsOn(),
 * targetMigrations(), runSql(sql), backupSchedule(options), and for the
 * tests now, sleep, pollIntervalInMs and logIntervalInMs.
 */
const backUpBeforeUpdate = async (options) => {
  const given = options || {};
  const log = given.log || console.log;
  const flags = given.flags || {};
  const effects = given.effects || {};

  if (flags.skipBackup) {
    return { ok: true, action: "skipped" };
  }

  // Undefined when the app was not asked, or did not say.
  let areScheduledBackupsOn;

  if (given.isEnterprise && !flags.skipPreUpgradeBackup) {
    areScheduledBackupsOn = effects.areScheduledBackupsOn();
  }

  if (areScheduledBackupsOn === true) {
    const taken = await PreUpgradeBackup.takeBackupBeforeUpdate({
      log: log,
      command: given.command,
      runSql: effects.runSql,
      targetMigrations: effects.targetMigrations(),
      force: flags.runBackup,
      toVersion: given.targetVersion,
      timeoutMinutes: given.timeoutMinutes,
      now: effects.now,
      sleep: effects.sleep,
      pollIntervalInMs: effects.pollIntervalInMs,
      logIntervalInMs: effects.logIntervalInMs,
    });
    const id = taken.backupRunId;
    const took = PreUpgradeBackup.durationOf(taken.ms || 0);

    switch (taken.outcome) {
      case "not-needed":
        log(
          ok(
            "The release updated to has no schema migration to run, so no backup is needed before this update.",
          ),
        );
        return { ok: true, action: "not-needed" };
      case "already-taken":
        log(
          ok(
            `Backup ${id}, taken ${took} ago before an upgrade, covers the database: no other is needed before this update.`,
          ),
        );
        return { ok: true, action: "already-backed-up", backupRunId: id };
      case "taken":
        log(
          ok(
            `Backed up PostgreSQL before this update in ${took}: backup ${id}, in Settings > Backups in the Admin Dashboard, which the upgrade guide's way back restores. The new release finds it as it starts.`,
          ),
        );
        return { ok: true, action: "backed-up", backupRunId: id };
      case "failed":
        log(
          stop(
            `Pre-update backup failed, so nothing new was pulled or started. ${taken.error}`,
          ),
        );
        return { ok: false, action: "backup-failed", backupRunId: id };
      case "not-licensed":
        log(
          warn(
            "The Enterprise license does not include backups, so the Enterprise Edition's backup was not taken before this update.",
          ),
        );
        break;
      case "no-worker":
        log(
          warn(
            `No worker of the app that runs took the backup queued before this update in ${took}, so it was withdrawn, and the Enterprise Edition's backup was not taken.`,
          ),
        );
        break;
      case "unreachable":
        log(
          warn(
            `PostgreSQL could not be asked for the Enterprise Edition's backup before this update: ${taken.error}.`,
          ),
        );
        break;
      default:
        // Not set up, or off, since the app answered.
        break;
    }
  }

  return handlePreUpdateBackup({
    cwd: given.cwd,
    log: log,
    command: given.command,
    flags: flags,
    isInteractive: given.isInteractive,
    prompt: given.prompt,
    runBackup: given.runBackup,
    isNightlyOn: () => {
      const schedule = effects.backupSchedule
        ? effects.backupSchedule({
            apply: false,
            areScheduledBackupsOn: areScheduledBackupsOn,
          })
        : null;

      return ((schedule && schedule.findings) || []).some((found) => {
        return NIGHTLY_BACKUP_FINDINGS.indexOf(found.id) !== -1;
      });
    },
    pendingMigrations: () => {
      return pendingMigrationsOf(effects);
    },
  });
};

/*
 * How many of the release updated to's migrations the database has not run,
 * read with preUpgradeEffectsOf's effects: null when it could not be read.
 * The backup before an update asks it, and npm run upgrade says it (#12894).
 */
const pendingMigrationsOf = (effects) => {
  const read = effects.runSql
    ? effects.runSql(PreUpgradeBackup.READ_FACTS_SQL)
    : null;

  return read && read.ok
    ? pendingCountOf(
        effects.targetMigrations(),
        PreUpgradeBackup.factsOf(read.output),
      )
    : null;
};

// How long a docker command of the backup before an update may take.
const DOCKER_COMMAND_TIMEOUT_MS = 60 * 1000;

const runComposeCommand = (command, args, options) => {
  const input = options.input;

  return spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env,
    encoding: "utf8",
    input: input,
    stdio: [input === undefined ? "ignore" : "pipe", "pipe", "pipe"],
    timeout: options.timeout || DOCKER_COMMAND_TIMEOUT_MS,
    maxBuffer: 64 * 1024 * 1024,
  });
};

/*
 * What the backup before an update does to the server (#12908): asks the
 * app that runs, reads the release updated to, runs psql in the postgres
 * container and reads npm run backup's schedule, each with Compose's
 * settings as npm start has them. A test gives its own as preUpgradeBackup.
 */
const preUpgradeEffectsOf = (given, context) => {
  let settings;

  try {
    settings = readSettings(
      context.fileSystem.readFileSync(
        path.join(context.cwd, "config.env"),
        "utf8",
      ),
    );
  } catch (_error) {
    settings = new Map();
  }

  const composeEnv = composeEnvOf(
    context.env,
    settings,
    context.cwd,
    context.fileSystem,
  );
  const runInCompose = (command, args, extra) => {
    return (given.runCommand || runComposeCommand)(
      command,
      args,
      Object.assign({ cwd: context.cwd, env: composeEnv }, extra || {}),
    );
  };

  return Object.assign(
    {
      settings: settings,
      areScheduledBackupsOn: () => {
        const answer = askTheApp(runInCompose);
        const json = answer && answer.status === 200 ? answer.json : null;

        return json && typeof json.areScheduledBackupsOn === "boolean"
          ? json.areScheduledBackupsOn
          : undefined;
      },
      targetMigrations: () => {
        return releaseMigrationsOf({
          cwd: context.cwd,
          runGit: context.runGit,
          commit: context.plan.move,
          fileSystem: context.fileSystem,
        });
      },
      runSql: PreUpgradeBackup.runSqlWith(runInCompose, settings),
      backupSchedule: (extra) => {
        return scheduleBackups(
          Object.assign(
            { folder: context.cwd, settings: settings, env: composeEnv },
            extra,
          ),
        );
      },
    },
    given.preUpgradeBackup || {},
  );
};

/*
 * What `given.getRunningVersion` or RunningVersion.js answered, as
 * { version, source, answered, containers }: a test may answer with a
 * version alone, or null for nothing running.
 */
const runningVersionOf = async (given, cwd, env) => {
  const answer =
    typeof given.getRunningVersion === "function"
      ? await given.getRunningVersion()
      : await readRunningVersion({
          cwd: cwd,
          env: env,
          fileSystem: given.fileSystem,
        });

  if (answer && typeof answer === "object") {
    return answer;
  }

  return {
    version: parseVersion(answer),
    source: parseVersion(answer) ? "container" : null,
    answered: true,
    containers: parseVersion(answer) ? 1 : 0,
  };
};

/*
 * The version the update starts from: the one that runs here; with nothing
 * running, a release APP_TAG pins, or else the checkout's own, as it was
 * before anything moved it.
 */
const startingPointOf = (running, appTag, checkoutVersion) => {
  if (running.version) {
    return { version: running.version, runs: true };
  }

  return {
    version: parseVersion(appTag) || checkoutVersion,
    runs: false,
  };
};

/*
 * The release APP_TAG pins when it is older than the one that runs here and
 * the checkout is not at it: set back by hand to go back to it, as the
 * upgrade guide once said to (#12887). null otherwise.
 */
const pinnedBackTo = (running, appTag, checkoutVersion) => {
  const pinned = parseVersion(appTag);

  if (
    !pinned ||
    !running.version ||
    compareVersions(pinned, running.version) >= 0
  ) {
    return null;
  }

  return parseVersion(checkoutVersion) &&
    compareVersions(pinned, checkoutVersion) === 0
    ? null
    : pinned;
};

// A folder as the lines npm run update prints name it: relative to the checkout when inside it.
const shownFolder = (cwd, folder) => {
  const relative = path.relative(cwd, folder);

  return relative && !relative.startsWith("..") && !path.isAbsolute(relative)
    ? relative
    : folder;
};

/*
 * The newest backup `version` made, as ONEUPTIME_ROLLBACK_RESTORE takes it:
 * its name, in the folder restore.sh reads (DATABASE_RESTORE_DIRECTORY), or
 * its path, in the one backup.sh writes to; null when neither has one.
 * `folder` is the one to name when there is none.
 */
const newestBackupBy = (cwd, version, fileSystem) => {
  const restoreFolder = backupsFolderOf(
    cwd,
    readConfigSetting(cwd, "DATABASE_RESTORE_DIRECTORY", fileSystem),
    fileSystem,
  );
  const backupFolder = backupsFolderOf(
    cwd,
    readConfigSetting(cwd, "DATABASE_BACKUP_DIRECTORY", fileSystem),
    fileSystem,
  );
  const restorable = backupsMadeBy(restoreFolder, version, fileSystem);

  if (restorable.length > 0) {
    return { backup: restorable[0], folder: restoreFolder };
  }

  const written =
    backupFolder === restoreFolder
      ? []
      : backupsMadeBy(backupFolder, version, fileSystem);

  return {
    backup:
      written.length > 0
        ? shownFolder(cwd, path.join(backupFolder, written[0]))
        : null,
    folder: restoreFolder,
  };
};

/*
 * What going back from `from` to the older release `target` says, and
 * whether it may go on (#12887). The database stays as the newer release
 * left it, so the schema migrations since `target` are read: one that
 * breaks it, or that nobody can read, stops the update, with the backup to
 * go back with instead.
 * Going back on a backup `target` made (`restoring`, npm run rollback with
 * ONEUPTIME_ROLLBACK_RESTORE) needs no check: the backup has its schema.
 */
const goingBack = (options) => {
  const log = options.log;
  const from = options.from;
  const target = options.target;
  const plan = options.plan;

  // #12893: a release from before POSTGRES_VERSION runs PostgreSQL 15 on the postgres volume.
  let settings = new Map();

  try {
    settings = readSettings(
      (options.fileSystem || fs).readFileSync(
        `${options.cwd}/config.env`,
        "utf8",
      ),
    );
  } catch (_error) {
    settings = new Map();
  }

  const postgres = postgresGoingBackRefusal({
    runGit: options.runGit,
    cwd: options.cwd,
    ref: plan.kind !== "not-a-checkout" ? plan.move || "HEAD" : null,
    settings: settings,
    target: target,
  });

  if (postgres) {
    log(stop(postgres));
    log(
      `    Stay on ${from}, or go back to a release from after POSTGRES_VERSION came. How to roll back: ${ROLLING_BACK_URL}`,
    );
    return false;
  }

  if (options.restoring) {
    log(
      ok(
        `${target} is older than ${from}, ${options.which}. The backup ${options.restoring}, which ${target} made, takes the database's place before ${target} starts, so ${from}'s schema migrations go, with what was written since that backup.`,
      ),
    );
    return true;
  }

  /*
   * The newest release that ran on this database: an earlier rollback that
   * restored nothing left its schema migrations there too.
   */
  const before = previousVersion(options.cwd, options.fileSystem);
  const newest = before && compareVersions(before, from) > 0 ? before : from;
  const isCheckout = plan.kind !== "not-a-checkout";
  const check = checkGoingBack({
    runGit: options.runGit,
    cwd: options.cwd,
    from: {
      version: newest,
      ref: !isCheckout
        ? null
        : parseVersion(options.checkoutVersion) &&
            compareVersions(newest, options.checkoutVersion) === 0
          ? "HEAD"
          : newest,
    },
    to: { version: target, ref: isCheckout ? plan.move || "HEAD" : null },
    unreadable: "this folder is not a git checkout",
  });

  if (!check.checked) {
    log(
      warn(
        `${target} is older than ${from}, ${options.which}. Going back does not undo ${from}'s database migrations, and whether ${target} runs on them could not be checked (${check.reason}): if OneUptime does not start, restore the backup you took before upgrading to ${from}. How to roll back: ${ROLLING_BACK_URL}`,
      ),
    );
    return true;
  }

  if (check.breaking.length === 0 && check.unread.length === 0) {
    log(
      ok(
        check.since === 0
          ? `${target} is older than ${from}, ${options.which}, and no schema migration came after it: going back leaves the database as it is, with what was written since.`
          : `${target} is older than ${from}, ${options.which}. Going back leaves the database as ${newest} left it, with what was written since: none of the ${check.since} schema migrations since ${target} removes or changes what ${target} uses.`,
      ),
    );
    return true;
  }

  const found = newestBackupBy(options.cwd, target, options.fileSystem);

  log(
    stop(
      check.breaking.length > 0
        ? `Going back to ${target} would leave it on a database it cannot use, so nothing was updated or restarted, and the checkout is where it was.`
        : `Whether ${target} can use the database as ${newest} left it is not known, so nothing was updated or restarted, and the checkout is where it was.`,
    ),
  );

  for (const line of refusalLines({
    target: target,
    from: from,
    check: check,
    backup: found.backup,
    folder: shownFolder(options.cwd, found.folder),
  })) {
    log(line);
  }

  return false;
};

/*
 * Reads what runs, plans the checkout's move, runs the major-version guard
 * (or, going back, the rollback check), the checks of what the pull needs
 * and the pre-update backup, then moves the checkout, merges config.env and
 * pulls the new images. Resolves to 1 when any of them stops the update, or
 * the pull fails, so npm run update stops before restarting anything.
 *
 * `runOnTerminal(command, args, { cwd, env })`, spawnSync's signature, runs
 * the pull with Docker's output on the terminal; `runCommand`, the same
 * with its output read, asks docker info for the pull's checks
 * (PullImages.js, #13109). `pull: false`, from npm run upgrade, leaves the
 * pull to it: Upgrade.js pulls as a step of its own.
 *
 * `rollback`, from npm run rollback (Rollback.js), which says what it does
 * itself: { serving, backup, restore }. `serving` is the release that runs
 * where the one it goes back from did not start, else null. restore() puts
 * the backup that `backup` names in the database's place once every check
 * has passed, and returns false, having said why, when it did not. npm run
 * rollback passes its `command` too, as npm run upgrade does (#13098).
 *
 * `heading: false` and `beforeChanges(facts)`, from npm run upgrade
 * (Upgrade.js, #12894): it says its own heading, and runs its checks after
 * the disk check and before the backup. facts: { from, runs, targetVersion,
 * pendingMigrations() }. beforeChanges resolves to false to stop the update,
 * having said why.
 *
 * `command`: what the operator ran, which a line that says what to run
 * again names (#13098) - npm run update unless npm run upgrade or npm run
 * rollback says otherwise.
 */
const run = async (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const log = given.log || console.log;
  const command = given.command || UPDATE_COMMAND;
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const runGit = given.runGit || runGitCommand;
  const flags = parseUpdateFlags(
    given.argv !== undefined ? given.argv : process.argv.slice(2),
    env,
  );
  const rollback = given.rollback || null;
  const serving = rollback && rollback.serving;

  // npm run upgrade says its own (Upgrade.js, #12894).
  if (!rollback && given.heading !== false) {
    log("Updating OneUptime:");
  }

  /*
   * A config.env this user cannot read (#13038): someone else's, as in a
   * folder several people run the scripts in, private to its owner
   * (ConfigFileAccess.js). Every read of it below would find no setting at
   * all - no APP_TAG, so neither the channel nor the edition - and the merge
   * would stop on EACCES once the checkout had moved, leaving the checkout on
   * the new release and config.env on the old. So it stops here, before
   * anything moves, saying whose it is and what to run.
   */
  const unreadable = unreadableFindingOf(
    path.join(cwd, "config.env"),
    command,
    { fileSystem: given.fileSystem, uid: given.uid, platform: given.platform },
  );

  if (unreadable) {
    log(
      stop(
        `${unreadable.message} Nothing was updated or restarted, and the checkout is where it was.`,
      ),
    );
    log(`    ${unreadable.fix}`);
    return 1;
  }

  const checkoutVersion = readPackageVersion(cwd, fileSystem);
  const appTag = readConfigSetting(cwd, "APP_TAG", fileSystem);
  const tagPrefix =
    appTag.toLowerCase().startsWith(ENTERPRISE_TAG_PREFIX) ||
    readConfigSetting(cwd, "IS_ENTERPRISE_EDITION", fileSystem) === "true"
      ? ENTERPRISE_TAG_PREFIX
      : "";
  // The release APP_TAG names, where it is no channel, and what has it follow the newest again.
  const pinned = parseVersion(appTag);
  const unpin = pinned ? `${PIN_COMMAND} ${tagPrefix}${RELEASE_BRANCH}` : "";

  const restoring = rollback && rollback.restore ? rollback.backup : null;

  // A release bundle in place of GitHub and Docker Hub, checked before anything moves (#12978).
  const bundle =
    flags.bundle === null
      ? null
      : checkedBundle({
          cwd: cwd,
          log: log,
          fileSystem: given.fileSystem,
          given: flags.bundle,
          updateTo: flags.updateTo,
          enterprise: tagPrefix === ENTERPRISE_TAG_PREFIX,
          arch: given.arch,
        });

  if (flags.bundle !== null && !bundle) {
    return 1;
  }

  const running = await runningVersionOf(given, cwd, env);
  const pinnedBack =
    flags.updateTo || bundle
      ? null
      : pinnedBackTo(running, appTag, checkoutVersion);

  if (pinnedBack) {
    log(
      warn(
        `APP_TAG in config.env is ${appTag}, older than ${running.version}, which runs here, so this update goes back to ${pinnedBack}, with ${pinnedBack}'s files as well as its images.`,
      ),
    );
  }

  /*
   * Room on the disk for the new release, before git fetches it (#20761),
   * and the images that run now written down for npm run update's last step
   * to remove (OldImages.js, #12845). Not on the way back: the older
   * release's images may still be here, and a rollback is no time to stop
   * on an estimate.
   */
  if (
    !rollback &&
    !(given.checkBeforeUpdate || checkBeforeUpdate)({
      cwd: cwd,
      log: log,
      env: env,
      fileSystem: fileSystem,
      command: command,
    })
  ) {
    return 1;
  }

  const plan = planCheckout({
    cwd: cwd,
    log: log,
    runGit: runGit,
    command: command,
    updateTo: flags.updateTo || pinnedBack || "",
    pinnedBack: Boolean(pinnedBack),
    localVersion: checkoutVersion,
    bundle: bundle,
    channelBranch: channelBranchOf(appTag),
    unpin: unpin,
  });

  if (plan.stopped) {
    return 1;
  }

  const from = startingPointOf(running, appTag, checkoutVersion);
  const targetVersion = given.targetVersion || plan.target;

  if (
    !from.runs &&
    (running.answered === false || running.containers > 0) &&
    typeof fileSystem.existsSync === "function" &&
    fileSystem.existsSync(`${cwd}/config.env`)
  ) {
    log(
      warn(
        `Could not tell which release of OneUptime runs here (${running.answered === false ? "Docker did not answer" : "its app container names no version"}), so the major-version check starts from ${from.version || "nothing"}. If a git pull has already moved this checkout, check the upgrade guide yourself: ${UPGRADING_DOCS_URL}`,
      ),
    );
  }

  /*
   * A checkout that moves to another channel's branch (#12895) goes
   * forward, or nowhere: the newest release of the channel older than the
   * one that runs - or, with nothing running, than the checkout's - would
   * be a rollback, which a new APP_TAG never starts.
   */
  if (
    plan.switchFrom &&
    parseVersion(from.version) &&
    parseVersion(targetVersion) &&
    compareVersions(targetVersion, from.version) < 0
  ) {
    log(
      stop(
        `APP_TAG in config.env is ${appTag}, whose newest release, ${targetVersion} on the ${plan.branch} branch, is older than ${from.version}, ${from.runs ? "which runs here" : "this checkout's release"}. Going back to it would be a rollback, so nothing was updated or restarted, and the checkout is where it was. To stay on ${from.version} until the ${plan.branch} channel passes it, set APP_TAG to it (${PIN_COMMAND} ${tagPrefix}${from.version}), then back to ${appTag} once it has. To go back to ${targetVersion} anyway: ONEUPTIME_UPDATE_TO=${targetVersion} npm run update`,
      ),
    );
    return 1;
  }

  const jump = checkMajorVersionJump(
    from.version,
    targetVersion,
    flags.allowMajorSkip,
  );

  if (jump.blocked) {
    // The releases its steps check out, which a clone of one commit does not have yet.
    if (!bundle && isShallowClone(runGit, cwd)) {
      fetchReleases(runGit, cwd, jump.skipped.map(String));
    }

    const floating = parseMajorVersion(appTag) === null;
    const steps = upgradeSteps({
      currentMajor: jump.currentMajor,
      targetMajor: jump.targetMajor,
      targetVersion: parseVersion(targetVersion) || targetVersion,
      newestRelease: (major) => {
        return newestReleaseOf(runGit, cwd, major);
      },
      understandsUpdateTo: (version) => {
        return understandsUpdateTo(runGit, cwd, version);
      },
      branch: plan.kind === "branch" && floating ? plan.branch : null,
      tagPrefix: tagPrefix,
      command: command,
      hasCommand: (version) => {
        return releaseHasScript(runGit, cwd, version, scriptOf(command));
      },
    });

    log(
      stop(
        `${from.runs ? `OneUptime ${from.version} runs here, and this update would take it to ${targetVersion}` : `This update would take OneUptime from ${from.version} to ${targetVersion}`}, skipping ${listed(jump.skipped.map(String))}. Upgrade one major version at a time, so each one's database migrations and setting changes run in turn. Nothing was updated or restarted, and the checkout is where it was.`,
      ),
    );

    for (const line of describeUpgradeSteps(
      steps,
      plan.kind !== "not-a-checkout",
      command,
    )) {
      log(line);
    }

    // Each release across the gap in a bundle of its own (#12978).
    if (bundle) {
      log(
        `    Without internet access, bring each one across in a bundle of its own (${SAVE_COMMAND}) and update from each in turn: ${bundleCommandOf(commandInEachRelease(command))}`,
      );
    }

    // In this checkout, which runs the command now.
    log(
      `    To skip them anyway, with a backup you have checked: ONEUPTIME_ALLOW_MAJOR_SKIP=true ${command}`,
    );

    return 1;
  }

  /*
   * The images of the release APP_TAG names run with its own files. The
   * branch goes on without it, as after npm run rollback: which of the two
   * was meant is not for an update to guess.
   */
  if (
    pinned &&
    plan.kind === "branch" &&
    parseVersion(targetVersion) &&
    compareVersions(pinned, targetVersion) !== 0
  ) {
    log(
      stop(
        `APP_TAG in config.env is ${appTag}, so ${pinned}'s images run here, which this update would leave with ${targetVersion}'s files. Nothing was updated or restarted, and the checkout is where it was. To update to the newest release and follow it from then on: ${unpin}, then ${command}. To move to one release and stay on it: ONEUPTIME_UPDATE_TO=${targetVersion} ${command}`,
      ),
    );
    return 1;
  }

  if (jump.warning) {
    log(warn(jump.warning));
  } else if (
    from.runs &&
    parseVersion(targetVersion) &&
    compareVersions(targetVersion, from.version) < 0
  ) {
    if (
      !goingBack({
        cwd: cwd,
        log: log,
        runGit: runGit,
        fileSystem: given.fileSystem,
        from: from.version,
        target: parseVersion(targetVersion),
        checkoutVersion: checkoutVersion,
        plan: plan,
        restoring: restoring,
        which: serving ? "whose files are here" : "which runs here",
      })
    ) {
      return 1;
    }

    // What waits on the release that runs, and the older one cannot go on with (#17074).
    if (
      !restoring &&
      areLeftBehind(serving || from.version, parseVersion(targetVersion))
    ) {
      sayWaitingRuns({
        target: parseVersion(targetVersion),
        log: log,
        runSql: preUpgradeEffectsOf(given, {
          cwd: cwd,
          env: env,
          fileSystem: fileSystem,
          runGit: runGit,
          plan: plan,
        }).runSql,
      });
    }
  } else if (
    from.version &&
    parseVersion(targetVersion) &&
    compareVersions(targetVersion, from.version) !== 0
  ) {
    log(ok(`Updating OneUptime ${from.version} to ${targetVersion}.`));
  }

  /*
   * What the pull will need, checked as npm start checks it, before
   * anything changes (PullImages.js, #13109): the Docker daemon's proxy,
   * and an IMAGE_REGISTRY Docker Compose refuses, which stops the update
   * here. A release bundle pulls nothing.
   */
  if (
    flags.bundle === null &&
    !checkBeforePull({
      cwd: cwd,
      env: env,
      log: log,
      fileSystem: fileSystem,
      command: command,
      runCommand: given.runCommand || runComposeCommand,
    })
  ) {
    return 1;
  }

  /*
   * The breaking changes between the release that runs and the one this
   * update takes it to (#12885), from the list that release ships, and
   * whether to go on: before the backup, so an update stopped here has
   * changed nothing.
   */
  if (
    !rollback &&
    from.version &&
    parseVersion(targetVersion) &&
    compareVersions(targetVersion, from.version) > 0
  ) {
    const review = reviewBreakingChanges({
      log: log,
      command: command,
      from: from.version,
      to: parseVersion(targetVersion),
      ledger: readLedgerAt({
        runGit: runGit,
        cwd: cwd,
        commit: plan.move,
        fileSystem: fileSystem,
      }),
      isInteractive:
        given.isInteractive !== undefined
          ? Boolean(given.isInteractive)
          : Boolean(
              process.stdin &&
                process.stdin.isTTY &&
                process.stdout &&
                process.stdout.isTTY,
            ),
      prompt: given.prompt || readLineFromStdin,
    });

    if (!review.ok) {
      return 1;
    }
  }

  // What the backup before an update reads, and npm run upgrade's checks too.
  const effects = rollback
    ? null
    : preUpgradeEffectsOf(given, {
        cwd: cwd,
        env: env,
        fileSystem: fileSystem,
        runGit: runGit,
        plan: plan,
      });

  /*
   * npm run upgrade's own checks (Upgrade.js, #12894), the last before
   * anything changes: what npm run doctor finds, and how many migrations
   * the release updated to applies. false stops the update, once they have
   * said why.
   */
  if (
    effects &&
    typeof given.beforeChanges === "function" &&
    !(await given.beforeChanges({
      from: from.version,
      runs: from.runs,
      targetVersion: targetVersion,
      pendingMigrations: () => {
        return pendingMigrationsOf(effects);
      },
    }))
  ) {
    return 1;
  }

  /*
   * Going back runs no migration: the backup is the one it goes back on, or
   * the operator's (#12887). Going forward, the Enterprise Edition's backup
   * when it is on, else backup.sh's (#12908).
   */
  const backupOptions = {
    cwd: cwd,
    log: log,
    command: command,
    flags: flags,
    isInteractive: given.isInteractive,
    prompt: given.prompt,
    runBackup: given.runBackup,
  };
  let backupResult;

  if (rollback) {
    backupResult = handlePreUpdateBackup(backupOptions);
  } else {
    const settings = effects.settings || new Map();

    backupResult = await backUpBeforeUpdate(
      Object.assign(backupOptions, {
        flags: Object.assign({}, flags, {
          skipPreUpgradeBackup:
            flags.skipPreUpgradeBackup ||
            isTruthy(settings.get(PreUpgradeBackup.SKIP_SETTING)),
        }),
        isEnterprise: tagPrefix === ENTERPRISE_TAG_PREFIX,
        targetVersion: targetVersion,
        timeoutMinutes: PreUpgradeBackup.timeoutMinutesOf(settings, env),
        effects: effects,
      }),
    );
  }

  if (!backupResult.ok) {
    return 1;
  }

  /*
   * The bundle's images, into Docker before anything else changes: an image
   * Docker cannot load stops the update with the checkout where it was, and
   * nothing is pulled (#12978).
   */
  if (
    bundle &&
    !(given.loadBundleImages || loadBundleImages)({
      bundle: bundle,
      log: log,
      registry: readConfigSetting(cwd, "IMAGE_REGISTRY", fileSystem),
      command: command,
    })
  ) {
    return 1;
  }

  if (restoring && !rollback.restore()) {
    return 1;
  }

  if (
    !moveCheckout(plan, {
      cwd: cwd,
      log: log,
      runGit: runGit,
      command: command,
      restored: restoring,
    })
  ) {
    if (restoring) {
      log(
        `    The database is the backup ${restoring} now, and OneUptime is stopped. Once git can check out ${plan.tag} (git status shows what is in the way), start ${plan.tag} on it: git checkout ${plan.tag} && ${PIN_COMMAND} ${tagPrefix}${plan.tag} && npm start`,
      );
    }

    return 1;
  }

  /*
   * config.env, written whole or not at all, after one copy of it as this
   * update found it (WriteConfig.js, #13029). A write that fails - on a full
   * disk - leaves it whole, and the update stops before anything is pulled
   * or restarted; run again, it finds the checkout moved and writes the rest.
   */
  const writer = configWriter({ fileSystem: given.fileSystem });

  try {
    if (plan.kind === "release") {
      pinAppTag({
        cwd: cwd,
        log: log,
        fileSystem: given.fileSystem,
        writer: writer,
        tag: `${tagPrefix}${plan.tag}`,
      });
    }

    mergeConfig({
      cwd: cwd,
      log: log,
      fileSystem: given.fileSystem,
      writer: writer,
      // The checkout has moved: its package.json is the release updated to.
      release: readPackageVersion(cwd, fileSystem) || "",
      from: from.runs ? from.version : null,
      keep: flags.keepOldDefaults,
    });
  } catch (error) {
    // Only APP_TAG is written before the merge, and only for a release.
    const config = writer.backupPath
      ? `config.env has APP_TAG ${tagPrefix}${plan.tag} now, but could not take the rest of this update's changes, so it is otherwise as it was`
      : "config.env could not be changed, so it is as it was";
    const checkout =
      plan.kind === "release"
        ? `The checkout is at ${plan.tag} now, and nothing`
        : plan.move
          ? "The checkout has moved, and nothing"
          : "Nothing";

    log(
      stop(
        `${config}: ${notWrittenReasonOf(error)}. ${checkout} was pulled or restarted.`,
      ),
    );
    log(
      `    ${
        restoring
          ? `The database is the backup ${restoring} now, and OneUptime is stopped. Once config.env can be written, start ${plan.tag} on it: ${PIN_COMMAND} ${tagPrefix}${plan.tag} && npm start`
          : notWrittenFixOf(error, command)
      }`,
    );
    return 1;
  }

  if (writer.backupPath) {
    log(
      ok(
        `config.env as it was before this update: ${path.basename(writer.backupPath)}.`,
      ),
    );
  }

  /*
   * The release that ran until now, as read from it: npm start moves it to
   * .oneuptime/previous-version once it records the one it starts, for
   * npm run rollback to go back to - also when the release that ran was one
   * whose npm start recorded nothing (#12887).
   */
  if (running.version && running.source !== "recorded") {
    try {
      writeRunningVersion(cwd, running.version, fileSystem);
    } catch (_error) {
      // npm start still records the release it starts.
    }
  }

  /*
   * The new release's images, with Docker's output on the terminal: a pull
   * that fails says where things stand and what to run once Docker can
   * pull (PullImages.js, #13109). A release bundle's were loaded above, and
   * npm run upgrade pulls them as a step of its own (pull: false).
   */
  if (
    flags.bundle === null &&
    given.pull !== false &&
    !pullImages({
      cwd: cwd,
      env: env,
      log: log,
      runOnTerminal: given.runOnTerminal,
      hasRoomToPull: given.hasRoomToPull,
      isRollback: Boolean(rollback),
      from: serving || from.version,
      runs: from.runs,
      to: targetVersion,
      command: command,
      isCheckout: plan.kind !== "not-a-checkout",
      restored: restoring,
      canRunAgain: checkoutHasScript(cwd, scriptOf(command), fileSystem),
    })
  ) {
    return 1;
  }

  return 0;
};

/*
 * Run as a script (`node ./Scripts/Install/Update.js` from the repository
 * root) by `npm run update`. Requiring it, as the tests do, only exports the
 * functions.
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
          `npm run update stopped before pulling images or restarting anything: ${(error && error.message) || error}`,
        ),
      );
      process.exitCode = 1;
    },
  );
}

module.exports = {
  channelBranchOf,
  UPGRADING_DOCS_URL,
  parseUpdateFlags,
  parseMajorVersion,
  readPackageVersion,
  readConfigSetting,
  readLineFromStdin,
  upgradeNotesUrl,
  checkMajorVersionJump,
  upgradeSteps,
  describeUpgradeSteps,
  handlePreUpdateBackup,
  backUpBeforeUpdate,
  newestReleaseOf,
  runningVersionOf,
  planCheckout,
  moveCheckout,
  pinAppTag,
  mergeConfig,
  run,
};

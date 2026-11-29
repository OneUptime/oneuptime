// The first step of `npm run update`: brings a Docker Compose install's files
// up to date - the branch it follows, version-jump guard, config.env merge,
// and pre-update backup check - before the new images are pulled and npm start
// starts them.

const fs = require("fs");
const { spawnSync } = require("child_process");
const {
  mergeEnvTemplate,
  describeEnterpriseImageTagChanges,
} = require("./MergeEnvTemplate");
const { ok, warn, stop } = require("./StartOutput");

/*
 * WHY
 *
 * `npm run update` used to start with `npm run prerun`, which runs
 * Scripts/Install/configure.sh: a developer's setup that asks for the sudo
 * password, installs gomplate and ts-node machine-wide and renders every
 * Dockerfile.tpl - none of which an install that pulls released images
 * needs. Of what it did, an update needs:
 *
 *   - `git pull --ff-only` on the branch the install follows (release, as the
 *     Docker Compose guide clones it), so the compose files match the images
 *     about to be pulled. A checkout at a fixed commit - a release tag an
 *     operator pinned - is left where it is, and said so. A pull that cannot
 *     fast-forward (files changed by hand) stops the update before anything
 *     is pulled or restarted.
 *   - A major-version jump guard: skipping across multiple major versions in
 *     one jump (for example 14.x -> 18.x) can break database migrations and
 *     removed settings. When a multi-major jump is detected, Update.js stops
 *     with step-by-step upgrade guidance before pulling new images unless
 *     `--allow-major-skip` / `ONEUPTIME_ALLOW_MAJOR_SKIP=true` is set.
 *   - Scripts/Install/MergeEnvTemplate.js: the settings config.example.env
 *     gained are added to config.env, with their defaults; the operator's own
 *     values stay.
 *   - A pre-update backup prompt/reminder so operators do not pull new images
 *     and run destructive migrations without a PostgreSQL + config.env backup.
 *
 * npm run update then pulls the images and runs npm start, which checks the
 * server and gives every new placeholder secret its own value.
 */

const UPGRADING_DOCS_URL = "https://oneuptime.com/docs/installation/upgrading";

const isTruthy = (value) => {
  const text = String(value || "")
    .trim()
    .toLowerCase();
  return text === "true" || text === "1" || text === "yes";
};

/*
 * Parses CLI flags and environment overrides. Because `npm run update -- ...`
 * forwards CLI args to the last command in package.json's `&&` chain, every
 * option also has an environment variable equivalent.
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
 * Minimal self-contained reader for a single setting in config.env so
 * Update.js carries no extra module dependencies beyond StartOutput and
 * MergeEnvTemplate.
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

/*
 * Checks whether upgrading from `currentVersion` to `targetVersion` skips one
 * or more major versions (targetMajor - currentMajor > 1).
 *
 * Returns { blocked, warning, currentMajor, targetMajor, steps, message }.
 */
const checkMajorVersionJump = (
  currentVersion,
  targetVersion,
  allowMajorSkip,
) => {
  const currentMajor = parseMajorVersion(currentVersion);
  const targetMajor = parseMajorVersion(targetVersion);

  if (
    currentMajor === null ||
    targetMajor === null ||
    targetMajor <= currentMajor
  ) {
    return {
      blocked: false,
      warning: null,
      currentMajor: currentMajor,
      targetMajor: targetMajor,
      steps: [],
      message: null,
    };
  }

  const gap = targetMajor - currentMajor;

  if (gap === 1) {
    return {
      blocked: false,
      warning: `Major version upgrade detected (${currentVersion} -> ${targetVersion}). Review the release notes before continuing: ${UPGRADING_DOCS_URL}`,
      currentMajor: currentMajor,
      targetMajor: targetMajor,
      steps: [`v${targetMajor}`],
      message: null,
    };
  }

  const steps = [];

  for (let major = currentMajor + 1; major <= targetMajor; major += 1) {
    steps.push(`v${major}`);
  }

  const chain = [`v${currentMajor}`].concat(steps).join(" -> ");

  if (allowMajorSkip) {
    return {
      blocked: false,
      warning: `Skipping multiple major versions (${currentVersion} -> ${targetVersion}: ${chain}) because --allow-major-skip / ONEUPTIME_ALLOW_MAJOR_SKIP=true is set. Ensure you have a verified database backup first.`,
      currentMajor: currentMajor,
      targetMajor: targetMajor,
      steps: steps,
      message: null,
    };
  }

  const message =
    `Refusing to skip multiple major versions in one update (${currentVersion} -> ${targetVersion}). ` +
    `Upgrade one major version at a time (${chain}) so each release's database migrations and config renames run cleanly: ` +
    `pin APP_TAG in config.env to the latest release of each major version in order (${steps.join(", ")}) and run npm start between steps. ` +
    `See ${UPGRADING_DOCS_URL}. To override this safety check anyway, run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run update (or pass --allow-major-skip to Update.js).`;

  return {
    blocked: true,
    warning: null,
    currentMajor: currentMajor,
    targetMajor: targetMajor,
    steps: steps,
    message: message,
  };
};

const runGitCommand = (args, options) => {
  return spawnSync("git", args, {
    cwd: options.cwd,
    encoding: "utf8",
    stdio: options.inherit ? "inherit" : ["ignore", "pipe", "pipe"],
  });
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

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

/*
 * Pulls the branch the checkout follows. Returns "pulled", "not-a-checkout",
 * "detached" or "failed".
 */
const pullRepository = (options) => {
  const runGit = options.runGit || runGitCommand;
  const log = options.log || console.log;
  const cwd = options.cwd;

  if (!succeeded(runGit(["rev-parse", "--is-inside-work-tree"], { cwd }))) {
    log(
      warn(
        "This folder is not a git checkout, so its files were not updated: only config.env and the images are.",
      ),
    );
    return "not-a-checkout";
  }

  const branch = runGit(["symbolic-ref", "--quiet", "--short", "HEAD"], {
    cwd,
  });

  if (!succeeded(branch)) {
    log(
      warn(
        "This checkout is at a fixed commit, not on a branch, so it was not pulled. To update, check out the release branch (git checkout release) and run npm run update again; to keep this version, set APP_TAG in config.env to it.",
      ),
    );
    return "detached";
  }

  const name = String(branch.stdout || "").trim();

  if (!succeeded(runGit(["pull", "--ff-only"], { cwd, inherit: true }))) {
    log(
      stop(
        `git pull could not bring ${name} up to date, so nothing was updated or restarted. Files changed in this folder by hand are the usual reason (git status shows them): put them in docker-compose.override.yml or config.env instead, then run npm run update again.`,
      ),
    );
    return "failed";
  }

  log(ok(`Pulled the latest ${name}.`));
  return "pulled";
};

/*
 * Adds what config.example.env gained to config.env (MergeEnvTemplate.js).
 * Returns whether it wrote config.env.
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
  const merged = mergeEnvTemplate(
    fileSystem.readFileSync(templatePath, "utf8"),
    before,
  );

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

  if (merged.contents === before) {
    return false;
  }

  fileSystem.writeFileSync(configPath, merged.contents);
  log(
    ok(
      "Added the settings config.example.env gained to config.env, with their defaults. Your own values stay.",
    ),
  );

  return true;
};

/*
 * Pre-update backup safeguard before pulling new images and running migrations.
 *   - `--skip-backup` / `ONEUPTIME_SKIP_BACKUP=true`: skips quietly.
 *   - `--run-backup` / `ONEUPTIME_RUN_BACKUP=true`: runs `bash backup.sh` and
 *     aborts the update if the backup fails.
 *   - Interactive TTY: prompts to run `npm run backup` now (`y`), continue
 *     without taking a backup (`n`), or abort (`q`).
 *   - Non-interactive (CI/cron): prints a clear backup reminder and continues.
 */
const handlePreUpdateBackup = (options) => {
  const given = options || {};
  const log = given.log || console.log;
  const cwd = given.cwd || process.cwd();
  const flags = given.flags || {};
  const runBackup = given.runBackup || runBackupCommand;

  if (flags.skipBackup) {
    return { ok: true, action: "skipped" };
  }

  const executeBackup = () => {
    const result = runBackup({ cwd: cwd });

    if (!succeeded(result)) {
      log(
        stop(
          "Pre-update backup failed, so nothing new was pulled or started. Fix the backup error first, or re-run with ONEUPTIME_SKIP_BACKUP=true npm run update.",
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
        "Update aborted before pulling new images. Run npm run backup first, then run npm run update again.",
      ),
    );
    return { ok: false, action: "aborted" };
  }

  log(
    warn(
      "Reminder: back up PostgreSQL (npm run backup) and config.env (ENCRYPTION_SECRET) before upgrading. Set ONEUPTIME_RUN_BACKUP=true to back up automatically, or ONEUPTIME_SKIP_BACKUP=true to silence this reminder.",
    ),
  );
  return { ok: true, action: "warned" };
};

/*
 * Runs pull, major-version jump check, config merge, and pre-update backup
 * guard. Returns 1 when any guard stops the update, so npm run update stops
 * before pulling images or restarting anything.
 */
const run = (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const log = given.log || console.log;
  const fileSystem = given.fileSystem || fs;
  const flags = parseUpdateFlags(
    given.argv !== undefined ? given.argv : process.argv.slice(2),
    given.env !== undefined ? given.env : process.env,
  );

  const beforePackageVersion = readPackageVersion(cwd, fileSystem);
  const pinnedAppTag = readConfigSetting(cwd, "APP_TAG", fileSystem);

  log("Updating OneUptime:");

  const pulled = pullRepository({ cwd, log, runGit: given.runGit });

  if (pulled === "failed") {
    return 1;
  }

  const runningVersion =
    typeof given.getRunningVersion === "function"
      ? given.getRunningVersion()
      : null;
  const currentVersion =
    runningVersion ||
    (parseMajorVersion(pinnedAppTag) !== null ? pinnedAppTag : null) ||
    beforePackageVersion;
  const targetVersion =
    given.targetVersion || readPackageVersion(cwd, fileSystem);

  const jump = checkMajorVersionJump(
    currentVersion,
    targetVersion,
    flags.allowMajorSkip,
  );

  if (jump.blocked) {
    log(stop(jump.message));
    return 1;
  }

  if (jump.warning) {
    log(warn(jump.warning));
  }

  mergeConfig({ cwd, log, fileSystem: given.fileSystem });

  const backupResult = handlePreUpdateBackup({
    cwd: cwd,
    log: log,
    flags: flags,
    isInteractive: given.isInteractive,
    prompt: given.prompt,
    runBackup: given.runBackup,
  });

  if (!backupResult.ok) {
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
  process.exitCode = run();
}

module.exports = {
  UPGRADING_DOCS_URL,
  parseUpdateFlags,
  parseMajorVersion,
  readPackageVersion,
  readConfigSetting,
  checkMajorVersionJump,
  handlePreUpdateBackup,
  pullRepository,
  mergeConfig,
  run,
};

// Writes config.env whole or not at all, after keeping a copy of what it
// held.

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");

/*
 * WHY
 *
 * config.env holds DATABASE_PASSWORD and ENCRYPTION_SECRET, without which
 * OneUptime's data cannot be read. fs.writeFileSync over it empties it
 * first, then writes: a write that failed partway - on a full disk, a
 * common reason to run npm run doctor, or a process stopped halfway - left
 * config.env cut short, or empty (#12826).
 *
 * So the new text goes to a file of its own in the same folder, is made to
 * reach the disk (fsync), and only then is renamed over config.env. A rename
 * within one file system replaces the file whole: config.env holds all of
 * the old text or all of the new, never part of either. The new file keeps
 * config.env's permissions - it holds secrets, so 0600 stays 0600 - and,
 * when it can, its owner, so `sudo npm run doctor -- --fix` does not leave
 * it to root. A config.env that is a link to a file elsewhere is written
 * there, and stays a link. A config.env that cannot be written stays as it
 * is, as with fs.writeFileSync, even when its folder could take a new file.
 *
 * Before a change, rewriteConfig copies config.env, permissions and all, to
 * config.env.bak-<date>-<time> (in UTC), so a change can be undone by
 * copying it back. .gitignore keeps the copies, and a temporary file left by
 * a process killed halfway, out of git.
 *
 * EVERY SCRIPT WRITES IT SO (#13029)
 *
 * Every script of Scripts/Install that changes config.env writes it here,
 * and Tests/Ops/ConfigEnvWrites.test.js fails on one that writes it any
 * other way. Each copy holds every password and key config.env holds, so
 * a copy is kept only of a change OneUptime makes on its own to a value
 * that may have been relied on, and that someone may want back:
 *
 *   - npm run doctor -- --fix (Doctor.js, DoctorFixes.js);
 *   - npm run update, npm run upgrade and npm run rollback: APP_TAG, the
 *     settings config.example.env gained and the defaults moved, in one
 *     copy of config.env as the update found it (configWriter);
 *   - npm run upgrade-postgres: POSTGRES_VERSION and POSTGRES_VOLUME, which
 *     name the PostgreSQL that holds the data.
 *
 * The other writes keep none, so that copies do not pile up: npm start's
 * steps, which run at every start, make config.env from config.example.env
 * and fill in what it leaves as a placeholder or what follows from other
 * settings; a value the operator just gave (npm run
 * config -- set, ./oneuptime configure, the low-RAM answer, the command
 * that pins APP_TAG: ReplaceValueInConfig.js), which the command says; and
 * the merge configure.sh runs. npm run rotate-encryption-secret keeps a copy
 * of its own, which .gitignore keeps out of git too.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const pad = (number) => {
  return String(number).padStart(2, "0");
};

// config.env.bak-20261204-100000: the file, and the time in UTC.
const backupPathOf = (filePath, now) => {
  const at = now || new Date();

  return `${filePath}.bak-${at.getUTCFullYear()}${pad(at.getUTCMonth() + 1)}${pad(at.getUTCDate())}-${pad(at.getUTCHours())}${pad(at.getUTCMinutes())}${pad(at.getUTCSeconds())}`;
};

// Removes a file if it is there; what cannot be removed is left.
const removeQuietly = (fileSystem, filePath) => {
  try {
    fileSystem.unlinkSync(filePath);
  } catch (_error) {
    // Not there, or not ours to remove.
  }
};

/*
 * Copies `filePath` to its backup and returns the backup's path. The copy
 * has the file's permissions and, when it can, its owner. A copy made in
 * the same second is kept: this one is then named ...-2, -3. Throws what
 * the copy threw - a full disk - and leaves no partial copy.
 */
const backUpConfig = (filePath, options) => {
  const given = options || {};
  const fileSystem = given.fileSystem || fs;
  const base = backupPathOf(filePath, given.now);
  const original = fileSystem.statSync(filePath);

  for (let attempt = 1; attempt <= 100; attempt += 1) {
    const candidate = attempt === 1 ? base : `${base}-${attempt}`;

    if (fileSystem.existsSync(candidate)) {
      continue;
    }

    try {
      // Copied with the file's mode (libuv's copyfile sets it).
      fileSystem.copyFileSync(filePath, candidate, fs.constants.COPYFILE_EXCL);
    } catch (error) {
      if (error && error.code === "EEXIST") {
        // Made a moment ago by another process: that one is kept.
        continue;
      }

      removeQuietly(fileSystem, candidate);
      throw error;
    }

    try {
      fileSystem.chownSync(candidate, original.uid, original.gid);
    } catch (_error) {
      // Only root gives a file to another user: it is this user's already.
    }

    return candidate;
  }

  throw new Error(`${base} and 99 more backups of it exist already.`);
};

/*
 * Writes `contents` to `filePath` whole or not at all (see WHY). Throws
 * what failed; `filePath` is then as it was, and the temporary file is
 * gone. `options.mode`: a new file's, as fs.writeFileSync takes it (the
 * umask applies); a file that is there keeps its own.
 */
const writeFileAtomically = (filePath, contents, options) => {
  const given = options || {};
  const fileSystem = given.fileSystem || fs;
  let target = filePath;
  let existing = null;

  try {
    target = fileSystem.realpathSync(filePath);
    existing = fileSystem.statSync(target);
  } catch (_error) {
    // A new file: created as fs.writeFileSync creates one.
  }

  if (existing) {
    // A file this process may not write is not replaced either.
    fileSystem.accessSync(target, fs.constants.W_OK);
  }

  const mode = existing
    ? existing.mode & 0o7777
    : given.mode === undefined
      ? 0o600
      : given.mode;
  let temporary = null;
  let descriptor = null;

  for (let attempt = 0; attempt < 100; attempt += 1) {
    const candidate = path.join(
      path.dirname(target),
      `${path.basename(target)}.tmp-${process.pid}-${crypto.randomBytes(6).toString("hex")}`,
    );

    try {
      descriptor = fileSystem.openSync(candidate, "wx", mode);
      temporary = candidate;
      break;
    } catch (error) {
      if (error && error.code === "EEXIST") {
        continue;
      }

      throw error;
    }
  }

  if (descriptor === null || temporary === null) {
    const error = new Error(
      `Could not create a temporary file beside ${target} after 100 attempts.`,
    );
    error.code = "EEXIST";
    throw error;
  }

  try {
    // The mode exactly, whatever the umask, and the owner where allowed.
    if (typeof fileSystem.fchmodSync === "function") {
      fileSystem.fchmodSync(descriptor, mode);
    }

    if (existing) {
      try {
        fileSystem.fchownSync(descriptor, existing.uid, existing.gid);
      } catch (_error) {
        // Only root gives a file to another user: it is this user's already.
      }
    }

    fileSystem.writeFileSync(descriptor, contents);
    fileSystem.fsyncSync(descriptor);
    fileSystem.closeSync(descriptor);
    descriptor = null;
    fileSystem.renameSync(temporary, target);
  } catch (error) {
    if (descriptor !== null) {
      try {
        fileSystem.closeSync(descriptor);
      } catch (_closeError) {
        // Closed already.
      }
    }

    removeQuietly(fileSystem, temporary);
    throw error;
  }

  // The rename itself on the disk too, where a folder can be synced.
  try {
    const folder = fileSystem.openSync(path.dirname(target), "r");

    try {
      fileSystem.fsyncSync(folder);
    } finally {
      fileSystem.closeSync(folder);
    }
  } catch (_error) {
    // Windows opens no folder: the rename is done all the same.
  }
};

/*
 * config.env's new text, written as writeFileAtomically writes it, after a
 * backup of the old: returns { backupPath }. Throws what failed; config.env
 * is then as it was, and the backup of it is removed.
 */
const rewriteConfig = (filePath, contents, options) => {
  const given = options || {};
  const fileSystem = given.fileSystem || fs;
  const backupPath = backUpConfig(filePath, given);

  try {
    writeFileAtomically(filePath, contents, given);
  } catch (error) {
    removeQuietly(fileSystem, backupPath);
    throw error;
  }

  return { backupPath: backupPath };
};

/*
 * The writes of one command that may change config.env more than once, as
 * npm run update does (APP_TAG, then the settings of the template): the
 * first keeps a copy of config.env as the command found it (rewriteConfig),
 * the ones after it write alone (writeFileAtomically). `backupPath` is that
 * copy, once there is one.
 */
const configWriter = (options) => {
  const writer = {
    backupPath: null,
    write: (filePath, contents) => {
      if (writer.backupPath === null) {
        writer.backupPath = rewriteConfig(
          filePath,
          contents,
          options,
        ).backupPath;
      } else {
        writeFileAtomically(filePath, contents, options);
      }
    },
  };

  return writer;
};

// Why config.env could not be written, by what the write failed with.
const NOT_WRITTEN_BECAUSE = {
  ENOSPC: "the disk it is on is full",
  EDQUOT: "the disk quota of this user is used up",
  EACCES: "this user may not write it",
  EPERM: "this user may not write it",
  EROFS: "it is on a file system that is read-only",
};

const codeOf = (error) => {
  return String((error && error.code) || "");
};

/*
 * Why a write of config.env failed, in words: "the disk it is on is full
 * (ENOSPC)", or what the error says.
 */
const notWrittenReasonOf = (error) => {
  const why = NOT_WRITTEN_BECAUSE[codeOf(error)];

  return why
    ? `${why} (${codeOf(error)})`
    : String((error && error.message) || error);
};

// What to do about it, then run `command` again.
const notWrittenFixOf = (error, command) => {
  const code = codeOf(error);

  if (code === "ENOSPC" || code === "EDQUOT") {
    return `Free up space on that disk, then run ${command} again.`;
  }

  if (code === "EACCES" || code === "EPERM") {
    return `Run ${command} again as the user that owns config.env and its folder.`;
  }

  return `Make config.env writable, then run ${command} again.`;
};

module.exports = {
  backupPathOf,
  backUpConfig,
  writeFileAtomically,
  rewriteConfig,
  configWriter,
  notWrittenReasonOf,
  notWrittenFixOf,
};

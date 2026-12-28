// Who can read config.env, which holds every password and key of a Docker
// Compose install: said, and made its owner's alone.

const fs = require("fs");

/*
 * WHY (#12881)
 *
 * config.env holds every password and key a Docker Compose install has:
 * ENCRYPTION_SECRET, ONEUPTIME_SECRET, the database's, ClickHouse's and
 * Valkey's passwords, the probes' and the runner's keys. npm start made it
 * with fs.copyFileSync from config.example.env, which git checks out
 * readable by every user of the server (mode 644 or 664), and every write
 * since kept that mode.
 *
 * npm start, npm run update and the install script now make it private
 * (mode 600) when they create it: its owner reads and changes it, and nobody
 * else but root. So does npm start with one no start has given its secrets
 * yet, as the README's `cp config.example.env config.env` makes. npm start
 * and npm run doctor warn about an older one that other users of the server
 * can read or change, and npm run doctor -- --fix makes it private.
 *
 * WHO STILL READS IT
 *
 * npm start, npm run update, npm run doctor, backup.sh, restore.sh and
 * WithConfig.sh read it as the user who runs them. Docker Compose gets its
 * settings from WithConfig.sh, in the environment: no container reads the
 * file. So making it private takes nothing from its owner, or from root. A
 * user who is not its owner - someone else who runs npm start in the same
 * folder, or a backup job that runs as a user of its own - cannot read it
 * then, and npm start, npm run doctor and WithConfig.sh say whose it is and
 * what to run, rather than fail with EACCES. A config.env that has run
 * OneUptime is made private only by npm run doctor -- --fix, which only its
 * owner or root can run on it: npm start just warns, so a folder that
 * several people run npm start in keeps working until they decide.
 *
 * Nothing is said or changed on Windows, whose files have no such mode.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";

// Read and write for its owner, nothing for anyone else.
const PRIVATE_MODE = 0o600;

// Read or write for its group, or for everybody else.
const SHARED_BITS = 0o066;
const SHARED_READ_BITS = 0o044;
const SHARED_WRITE_BITS = 0o022;

// The file system, the platform and the id of the user running this.
const contextOf = (options) => {
  const given = options || {};
  let uid = null;

  if (given.uid !== undefined) {
    uid = given.uid;
  } else if (typeof process.getuid === "function") {
    uid = process.getuid();
  }

  return {
    fileSystem: given.fileSystem || fs,
    platform: given.platform || process.platform,
    uid: uid,
  };
};

// The name of the user with id `uid`, from /etc/passwd, or null.
const userNameOf = (uid, fileSystem) => {
  if (uid === null || uid === undefined) {
    return null;
  }

  let passwd;

  try {
    passwd = fileSystem.readFileSync("/etc/passwd", "utf8");
  } catch (_error) {
    return null;
  }

  for (const line of passwd.split("\n")) {
    const fields = line.split(":");

    if (fields.length > 2 && fields[2] === String(uid)) {
      return fields[0];
    }
  }

  return null;
};

// A user as a command names them: their name, or their id, which chown takes too.
const userArgumentOf = (uid, fileSystem) => {
  return userNameOf(uid, fileSystem) || String(uid);
};

// A user as a sentence names them.
const userLabelOf = (uid, fileSystem) => {
  return userNameOf(uid, fileSystem) || `the user with id ${uid}`;
};

const modeText = (mode) => {
  return (mode & 0o777).toString(8).padStart(3, "0");
};

/*
 * config.env as the user running this sees it: { mode, ownerUid, readable },
 * or null when it is not a file there, or on Windows.
 */
const accessOf = (filePath, options) => {
  const context = contextOf(options);

  if (context.platform === "win32") {
    return null;
  }

  let stats;

  try {
    stats = context.fileSystem.statSync(filePath);
  } catch (_error) {
    return null;
  }

  if (!stats.isFile()) {
    return null;
  }

  let readable = true;

  try {
    context.fileSystem.accessSync(filePath, fs.constants.R_OK);
  } catch (_error) {
    readable = false;
  }

  return {
    mode: stats.mode & 0o777,
    ownerUid: stats.uid,
    readable: readable,
  };
};

/*
 * { level: "stop", message, fix } when config.env is there but the user
 * running this cannot read it, or null. `command` is what its owner runs:
 * npm start, npm run doctor.
 */
const unreadableFindingOf = (filePath, command, options) => {
  const context = contextOf(options);
  const access = accessOf(filePath, options);

  if (!access || access.readable) {
    return null;
  }

  if (context.uid === access.ownerUid) {
    return {
      level: "stop",
      message: `${CONFIG_FILE} is here, but its mode, ${modeText(access.mode)}, lets nobody read it.`,
      fix: `Run chmod 600 ${CONFIG_FILE}: then only you can.`,
    };
  }

  const owner = userLabelOf(access.ownerUid, context.fileSystem);
  const user =
    context.uid === null
      ? null
      : userArgumentOf(context.uid, context.fileSystem);

  return {
    level: "stop",
    message: `${CONFIG_FILE} is here, but ${user || "you"} cannot read it: it belongs to ${owner}, with mode ${modeText(access.mode)}. It holds OneUptime's passwords and keys, so only its owner reads it.`,
    fix: `Run ${command} as ${owner}, or make ${CONFIG_FILE} yours: sudo chown ${user || "$(id -un)"} ${CONFIG_FILE}`,
  };
};

/*
 * config.env's text, for a command that reads it (#13237): { contents },
 * or { said }, the lines that say why it could not be read. Whose it is
 * when it is there but the user running this may not read it
 * (unreadableFindingOf: `command` is what its owner runs), `missing` when
 * there is none, and the error's code otherwise. npm run config and
 * ./oneuptime configure had called every error a missing config.env, and
 * sent a user who may not read someone else's to look for it elsewhere.
 */
const readConfigFile = (filePath, command, missing, options) => {
  const unreadable = unreadableFindingOf(filePath, command, options);

  if (unreadable) {
    return { said: [unreadable.message, `    ${unreadable.fix}`] };
  }

  try {
    return {
      contents: contextOf(options).fileSystem.readFileSync(filePath, "utf8"),
    };
  } catch (error) {
    const code = (error && error.code) || "";

    return {
      said: [
        code === "ENOENT"
          ? missing
          : `${CONFIG_FILE} could not be read (${code || (error && error.message) || error}).`,
      ],
    };
  }
};

/*
 * { level: "warn", message, fix } when users of this server other than its
 * owner can read or change config.env, or null.
 */
const sharedFindingOf = (filePath, options) => {
  const context = contextOf(options);
  const access = accessOf(filePath, options);

  if (!access || !access.readable || (access.mode & SHARED_BITS) === 0) {
    return null;
  }

  const owner = userLabelOf(access.ownerUid, context.fileSystem);
  const canRead = (access.mode & SHARED_READ_BITS) !== 0;
  const canChange = (access.mode & SHARED_WRITE_BITS) !== 0;
  let can = "change";

  if (canRead && canChange) {
    can = "read and change";
  } else if (canRead) {
    can = "read";
  }

  const isOwner = context.uid === access.ownerUid;
  const others = isOwner
    ? "Other users of this server"
    : `Users of this server other than ${owner}`;
  let fix;

  if (isOwner) {
    fix = `Run chmod 600 ${CONFIG_FILE}, or npm run doctor -- --fix, so only you can.`;
  } else if (context.uid === 0) {
    fix = `Run chmod 600 ${CONFIG_FILE}, or npm run doctor -- --fix, so only ${owner} and root can, then run npm start as ${owner} or root.`;
  } else {
    fix = `Only ${owner} or root can change that: as ${owner}, run chmod 600 ${CONFIG_FILE}. Then only ${owner} and root can run npm start here.`;
  }

  return {
    level: "warn",
    message: `${others} can ${can} ${CONFIG_FILE} (mode ${modeText(access.mode)}), and it holds OneUptime's passwords and keys.`,
    fix: fix,
  };
};

/*
 * Makes config.env private (mode 600) when others can read or change it and
 * the user running this may: its owner, or root. Returns what to say, or
 * null when nothing was to do, or nothing could be done by this user (the
 * warning above says who can).
 */
const makePrivate = (filePath, options) => {
  const context = contextOf(options);
  const access = accessOf(filePath, options);

  if (
    !access ||
    (access.mode & SHARED_BITS) === 0 ||
    (context.uid !== access.ownerUid && context.uid !== 0)
  ) {
    return null;
  }

  try {
    context.fileSystem.chmodSync(filePath, PRIVATE_MODE);
  } catch (error) {
    return {
      changed: false,
      line: `${CONFIG_FILE} could not be made private (${error && error.message ? error.message : error}).`,
    };
  }

  const after = accessOf(filePath, options);

  if (after && (after.mode & SHARED_BITS) !== 0) {
    return {
      changed: false,
      line: `chmod 600 ${CONFIG_FILE} changed nothing: the file system it is on keeps no permissions, as a Windows drive under WSL does. Keep the oneuptime folder on a Linux file system.`,
    };
  }

  return {
    changed: true,
    line: `Made ${CONFIG_FILE} private: only ${userLabelOf(access.ownerUid, context.fileSystem)} can read and change it now (mode 600).`,
  };
};

module.exports = {
  CONFIG_FILE,
  PRIVATE_MODE,
  SHARED_BITS,
  userNameOf,
  accessOf,
  unreadableFindingOf,
  readConfigFile,
  sharedFindingOf,
  makePrivate,
};

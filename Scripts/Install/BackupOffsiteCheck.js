// What `npm run doctor` says of BACKUP_OFFSITE_DESTINATION (#12899): whether `npm run backup` can copy backups off this server.

const path = require("path");
const { spawnSync } = require("child_process");

/*
 * WHY
 *
 * With BACKUP_OFFSITE_DESTINATION set in config.env, each `npm run backup`
 * copies its dump off the server (Scripts/Install/BackupOffsite.sh). A
 * destination that does not take the copy - a key without the right to
 * write, a bucket in another region, a host whose key is not known - would
 * show only the night it fails, in backup.log and Server Setup. The doctor
 * tries it first: it writes, reads, lists and deletes a test file there, the
 * four things a copy does, as the Enterprise Edition's "Test the
 * destination" does (ee/Server/Backup/BackupDestinationTest.ts).
 *
 * HOW
 *
 * It runs `bash Scripts/Install/BackupOffsite.sh --test`, the copy's own
 * code, in rclone's container: it exits 0 when all four worked, 1 when one
 * did not, 2 when it could not try. Doctor.js runs it only while Docker
 * works, and never after `npm start`: it reaches the destination, and the
 * first time pulls rclone's image. What the test says is shown with every
 * key and the passphrase taken out, as the script itself takes them out.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect is passed in, so the tests run it
 * without Docker or a destination.
 */

const SCRIPT = path.join("Scripts", "Install", "BackupOffsite.sh");

// Long enough to pull rclone's image the first time, and for a slow destination to answer four requests.
const TEST_TIMEOUT_MS = 3 * 60 * 1000;

// The settings whose values are never shown: the keys and the passphrase.
const SECRET_SETTINGS = [
  "BACKUP_OFFSITE_ACCESS_KEY_ID",
  "BACKUP_OFFSITE_SECRET_ACCESS_KEY",
  "BACKUP_OFFSITE_PASSPHRASE",
];

// The most lines of what the test said that a finding shows: the last ones.
const DETAIL_LINES = 12;

// A finding, as Doctor.js prints them: { level: "fix" | "warn" | "note" | "ok", message, fix, details }.
const finding = (level, message, fix, details) => {
  return {
    level: level,
    message: message,
    fix: fix || null,
    details: details || [],
  };
};

// <text>, with the value of each of SECRET_SETTINGS in <env> taken out.
const hidden = (text, env) => {
  let result = String(text || "");

  for (const name of SECRET_SETTINGS) {
    const value = String((env && env[name]) || "");

    if (value) {
      result = result.split(value).join("[hidden]");
    }
  }

  return result;
};

// The lines of <text> that say something, without their spaces at the ends.
const linesOf = (text) => {
  return String(text || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter((line) => {
      return line !== "";
    });
};

const defaultRun = (folder, env) => {
  return spawnSync("bash", [SCRIPT, "--test"], {
    cwd: folder,
    env: env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: TEST_TIMEOUT_MS,
    maxBuffer: 16 * 1024 * 1024,
  });
};

/*
 * What the doctor says of BACKUP_OFFSITE_DESTINATION: { findings }, none
 * while it is empty. Options: folder (the OneUptime folder), settings
 * (config.env's, a Map), env (the environment the test runs in, with
 * config.env's settings), and run(folder, env), which runs the test and
 * answers as spawnSync does.
 */
const checkOffsite = (options) => {
  const settings = options.settings;
  const destination = String(
    settings.get("BACKUP_OFFSITE_DESTINATION") || "",
  ).trim();

  if (!destination) {
    return { findings: [] };
  }

  const env = options.env || process.env;
  let result;

  try {
    result = (options.run || defaultRun)(options.folder, env);
  } catch (error) {
    result = { error: error, status: null, stdout: "", stderr: "" };
  }

  // What rclone said (standard error) comes before what the test made of it.
  const said = linesOf(
    hidden(`${result.stderr || ""}\n${result.stdout || ""}`, env),
  );
  const details = said.slice(-DETAIL_LINES);

  if (result.status === 0) {
    return {
      findings: [
        finding(
          "ok",
          `Backups are copied off this server: ${said.length ? said[said.length - 1] : "npm run backup wrote, read, listed and deleted a test file at BACKUP_OFFSITE_DESTINATION."}`,
        ),
      ],
    };
  }

  if (result.status === 1) {
    return {
      findings: [
        finding(
          "warn",
          "npm run backup cannot copy backups off this server, to BACKUP_OFFSITE_DESTINATION: each backup stays on this server only, and each run ends with an error.",
          "Check BACKUP_OFFSITE_DESTINATION and the BACKUP_OFFSITE_* settings beside it in config.env, as the test says above, then run npm run doctor again.",
          details,
        ),
      ],
    };
  }

  const why =
    result.error && result.error.code === "ETIMEDOUT"
      ? "the test took more than three minutes"
      : result.error
        ? `the test could not run: ${result.error.code || result.error.message || "error"}`
        : result.signal
          ? `the test was stopped (${result.signal})`
          : result.status === 2
            ? "Docker could not run the test"
            : `the test ended with exit status ${result.status}`;

  return {
    findings: [
      finding(
        "note",
        `Whether npm run backup can copy backups off this server, to BACKUP_OFFSITE_DESTINATION, could not be checked: ${hidden(why, env)}.`,
        null,
        details,
      ),
    ],
  };
};

module.exports = {
  SECRET_SETTINGS,
  TEST_TIMEOUT_MS,
  checkOffsite,
  hidden,
};

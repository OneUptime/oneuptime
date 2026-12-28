// Before npm start replaces a release that was written in Node.js, it waits
// for the jobs that release has queued, and asks before it leaves any behind.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./RunningVersion");
const { renderedComposeConfig } = require("./Preflight");
const { markedAnswerOf } = require("./AppDoctorAnswer");
const { readLineFromStdin } = require("./Update");
const { ok, warn, stop, listed } = require("./StartOutput");

/*
 * WHY
 *
 * The releases written in Node.js keep their jobs in Valkey: what follows a
 * new incident or alert, workflow runs, telemetry they have answered 200 to,
 * emails and messages. This release keeps its jobs in PostgreSQL. As it
 * starts it goes on with three of the old queues, while it reaches the same
 * Valkey, and reads no other. So whatever was queued when npm run update
 * stopped the old release was lost (#16933).
 *
 * npm start is what replaces the old release, in npm run update as in npm
 * run upgrade, so it looks here first: it asks the old release, in its own
 * container and with its own settings, how many jobs its queues hold
 * (NodeQueuesInAppContainer.js), and waits up to two minutes for it to do
 * them, while it goes on working. Of what is left then it says which queues
 * this release goes on with and which it does not, and at a terminal asks
 * before it leaves any behind. With nobody at the terminal it goes on.
 *
 * A container without Node.js runs this release or a later one, and no
 * container at all is a new or a stopped install: there is nothing to wait
 * for then, and nothing is said.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";
const APP_SERVICE = "app";
const QUEUES_SCRIPT_FILE = path.join(__dirname, "NodeQueuesInAppContainer.js");
const QUEUES_ANSWER_MARK = "oneuptime-queues-answer:";

const WAIT_SECONDS = 2 * 60;
// Beyond the wait: the time the script takes to start and to answer.
const ANSWERS_WITHIN_MS = 60 * 1000;

// The queues the new release goes on with (bullmq_cutover.rs in ou-workers).
const QUEUES_TAKEN_OVER = [
  "AuditLogWrite",
  "RecordCreatedFollowUp",
  "Telemetry",
  "Workflow",
];

const defaultRunCommand = (command, args, options) => {
  return spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: options.timeout,
    maxBuffer: 64 * 1024 * 1024,
  });
};

const configSettingsOf = (cwd, fileSystem) => {
  try {
    return readSettings(
      fileSystem.readFileSync(path.join(cwd, CONFIG_FILE), "utf8"),
    );
  } catch (_error) {
    return new Map();
  }
};

/*
 * What the old release's queues hold, `waitSeconds` later at most: { queues,
 * isSeparate } or { error }, as NodeQueuesInAppContainer.js says it. Null
 * when no container of the app runs, or the one that does has no Node.js.
 */
const askForQueues = (run, waitSeconds) => {
  const result = run(
    "docker",
    [
      "compose",
      "exec",
      "-T",
      APP_SERVICE,
      "node",
      "-e",
      fs.readFileSync(QUEUES_SCRIPT_FILE, "utf8"),
      String(waitSeconds),
    ],
    { timeout: waitSeconds * 1000 + ANSWERS_WITHIN_MS },
  );
  const answered = markedAnswerOf(result && result.stdout, QUEUES_ANSWER_MARK);

  if (!answered) {
    return null;
  }

  try {
    return JSON.parse(answered.word);
  } catch (_error) {
    return { error: "its answer could not be read" };
  }
};

// The jobs of the queues `names`, or of all of them.
const countOf = (queues, names) => {
  return (names || Object.keys(queues)).reduce((sum, name) => {
    return sum + (queues[name] || 0);
  }, 0);
};

// "12 queued jobs (Telemetry 10 and Worker 2)".
const described = (queues, names) => {
  const count = countOf(queues, names);

  return `${count} queued ${count === 1 ? "job" : "jobs"} (${listed(
    names.map((name) => {
      return `${name} ${queues[name]}`;
    }),
  )})`;
};

/*
 * Pure: whether the app of `config` (docker compose config --format json)
 * reaches a Valkey: its VALKEY_HOST, or REDIS_HOST when that is empty.
 */
const reachesValkey = (config) => {
  const app = ((config && config.services) || {})[APP_SERVICE] || {};
  const environment = app.environment || {};

  return ["VALKEY_HOST", "REDIS_HOST"].some((setting) => {
    return String(environment[setting] || "").trim() !== "";
  });
};

/*
 * Pure: the queues of `left` the new release goes on with, and those it
 * leaves behind: { takenOver, lost }, each in order of name. All are lost
 * when it does not reach the Valkey they lie in.
 */
const splitQueues = (left, config) => {
  const names = Object.keys(left.queues).sort();
  const isRead = !left.isSeparate && reachesValkey(config);
  const isTakenOver = (name) => {
    return isRead && QUEUES_TAKEN_OVER.indexOf(name) !== -1;
  };

  return {
    takenOver: names.filter(isTakenOver),
    lost: names.filter((name) => {
      return !isTakenOver(name);
    }),
    isRead: isRead,
  };
};

/*
 * Waits for the old release's queues (see WHY). `options` replaces the
 * folder, the environment, the file system, the output, the commands and the
 * terminal, for the tests. Returns { ok, action }: ok is false when whoever
 * runs it chose not to go on.
 */
const waitForNodeQueues = (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const log = given.log || console.log;
  const runCommand = given.runCommand || defaultRunCommand;
  const isInteractive =
    given.isInteractive !== undefined
      ? given.isInteractive
      : Boolean(process.stdin.isTTY && process.stdout.isTTY);
  // Compose run as WithConfig.sh runs it: config.env's settings, and its files.
  const composeEnv = composeEnvOf(
    env,
    configSettingsOf(cwd, fileSystem),
    cwd,
    fileSystem,
  );
  const run = (command, args, extra) => {
    return runCommand(
      command,
      args,
      Object.assign({ cwd: cwd, env: composeEnv }, extra || {}),
    );
  };

  let left = askForQueues(run, 0);

  if (!left) {
    return { ok: true, action: "nothing-to-wait-for" };
  }

  if (!left.error && countOf(left.queues) > 0) {
    log(
      warn(
        `OneUptime still has ${described(left.queues, Object.keys(left.queues).sort())}. Waiting up to 2 minutes for it to do them before the new release replaces it.`,
      ),
    );
    left = askForQueues(run, WAIT_SECONDS) || { error: "it stopped" };
  }

  if (left.error) {
    log(
      warn(
        `Could not see whether OneUptime has queued jobs left to do: ${left.error}. Going on: the new release does not do every one of them.`,
      ),
    );
    return { ok: true, action: "unknown" };
  }

  if (countOf(left.queues) === 0) {
    log(ok("OneUptime has no queued jobs left to do."));
    return { ok: true, action: "empty" };
  }

  const split = splitQueues(left, renderedComposeConfig(run, composeEnv));

  if (split.takenOver.length > 0) {
    log(
      ok(
        `The new release goes on with ${described(left.queues, split.takenOver)}.`,
      ),
    );
  }

  if (split.lost.length === 0) {
    return { ok: true, action: "taken-over" };
  }

  const whyNotRead = left.isSeparate
    ? " It does not read the Valkey VALKEY_QUEUE_HOST names."
    : " With VALKEY_HOST empty in config.env it does not read the old queues: set it to the Valkey OneUptime uses now for this update, and the new release goes on with telemetry, workflow runs and what follows a new incident or alert.";

  log(
    warn(
      `The new release does not do ${described(left.queues, split.lost)}: messages they were to send are not sent, and data they were to save is not saved.${split.isRead ? "" : whyNotRead}`,
    ),
  );

  if (!isInteractive) {
    return { ok: true, action: "left-behind" };
  }

  const answer = String(
    (given.prompt || readLineFromStdin)("Go on with the update? [Y/n]: ") || "",
  )
    .trim()
    .toLowerCase();

  if (["", "y", "yes"].indexOf(answer) !== -1) {
    return { ok: true, action: "confirmed" };
  }

  log(
    stop(
      "Stopped before the new release was started: the release that runs goes on with its jobs. Run npm start to look again and go on with the update.",
    ),
  );
  return { ok: false, action: "stopped" };
};

/*
 * Run as a script (`node ./Scripts/Install/WaitForNodeQueues.js` from the
 * repository root) by npm start, before it stops or starts anything.
 * Requiring it, as the tests do, only exports the functions.
 */
if (require.main === module) {
  try {
    process.exitCode = waitForNodeQueues().ok ? 0 : 1;
  } catch (error) {
    // eslint-disable-next-line no-console
    console.log(
      warn(
        `Could not see whether OneUptime has queued jobs left to do: ${(error && error.message) || error}.`,
      ),
    );
    process.exitCode = 0;
  }
}

module.exports = {
  QUEUES_ANSWER_MARK,
  QUEUES_SCRIPT_FILE,
  QUEUES_TAKEN_OVER,
  WAIT_SECONDS,
  reachesValkey,
  splitQueues,
  waitForNodeQueues,
};

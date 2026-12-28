// The low-RAM profile: docker-compose.low-ram.yml and the products it runs,
// offered by npm start (Preflight.js) on a server with less than 8 GB, and
// what npm start and the doctor say to turn it on.

const fs = require("fs");
const readline = require("readline");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { setSetting } = require("./EditConfig");
const { listed } = require("./StartOutput");
const { writeFileAtomically } = require("./WriteConfig");
const { NO_OVERLAY, OVERLAY_SETTING } = require("./ComposeFiles");
const { LOW_RAM_OVERRIDE, usesLowRamOverride } = require("./MemoryBudget");

/*
 * WHY
 *
 * On a 4 to 6 GB server, a common trial VPS, npm start said the server had
 * less than 8 GB and then started the full stack: telemetry ingestion, the
 * Runner and MQTT. A busy minute then had the kernel kill ClickHouse or the
 * app, and a newcomer met "it keeps restarting" before the dashboard.
 * docker-compose.low-ram.yml runs monitoring, status pages, incidents and
 * on-call in 4 to 8 GB, but it was turned on by hand, and in two ways: npm
 * start said to add COMPOSE_FILE to config.env, the guide and the doctor to
 * type it before npm start, which the next npm start or npm run update
 * forgot (#12848).
 *
 * So it is one setting in config.env, ONEUPTIME_COMPOSE_OVERLAY=low-ram,
 * which WithConfig.sh adds to COMPOSE_FILE for every npm script
 * (ComposeFiles.js), with SERVER_PRODUCTS=monitoring-and-status-pages: the
 * overlay's app defaults to those products, but config.example.env's
 * SERVER_PRODUCTS=everything wins over that. On a server where Docker has
 * less than 8 GB, the installer (packages/Home/Scripts/Install.sh) and npm
 * start, on a terminal, ask whether to turn it on, and write the answer:
 * none records a no, so neither asks again. Without a terminal, npm start
 * says how and starts as it did. Nothing is asked once config.env has an
 * answer, or names the overlay in COMPOSE_FILE, as the guide used to say.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const LOW_RAM = "low-ram";
const PRODUCTS_SETTING = "SERVER_PRODUCTS";
const LOW_RAM_PRODUCTS = "monitoring-and-status-pages";
// SERVER_PRODUCTS values that keep on more than the profile runs, as config.example.env ships them.
const EVERY_PRODUCT = ["", "everything"];

// The settings that turn it on, as config.env writes them.
const TURN_ON = `${OVERLAY_SETTING}=${LOW_RAM} and ${PRODUCTS_SETTING}=${LOW_RAM_PRODUCTS}`;
const WHAT_IT_RUNS =
  "monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry";

const QUESTION = `    Run the low-RAM profile? It runs ${WHAT_IT_RUNS}. [Y/n] `;

// How long npm start waits for an answer before it starts as it would without one.
const ANSWER_TIMEOUT_MS = 2 * 60 * 1000;

const textOf = (value) => {
  return value === undefined || value === null ? "" : String(value).trim();
};

/*
 * Pure: whether config.env, over the environment (`values`), has yet to say
 * whether the profile runs: ONEUPTIME_COMPOSE_OVERLAY empty, and COMPOSE_FILE
 * as Compose gets it (`composeFile`, `separator`) without the overlay.
 */
const isUndecided = (values, composeFile, separator) => {
  return (
    textOf((values || {})[OVERLAY_SETTING]) === "" &&
    !usesLowRamOverride(composeFile, separator)
  );
};

/*
 * Pure: whether config.env's `settings` (a Map) turn the profile on, by
 * ONEUPTIME_COMPOSE_OVERLAY or by naming the overlay in COMPOSE_FILE.
 */
const isOnIn = (settings) => {
  const get = (name) => {
    return settings ? settings.get(name) : undefined;
  };

  return (
    textOf(get(OVERLAY_SETTING)) === LOW_RAM ||
    usesLowRamOverride(get("COMPOSE_FILE"), get("COMPOSE_PATH_SEPARATOR"))
  );
};

/*
 * Pure: what npm start says after the memory of a server below the
 * minimum: that the profile runs, when `on`, or how to turn it on.
 */
const belowMinimumAdvice = (on) => {
  return on
    ? `The low-RAM profile (${LOW_RAM_OVERRIDE}) is on, so OneUptime runs monitoring, status pages, incidents and on-call within it, without telemetry.`
    : `To run ${WHAT_IT_RUNS}, set ${TURN_ON} in config.env, then run npm start again.`;
};

/*
 * Pure: what the doctor says to do for a container the kernel killed for
 * its memory, by config.env's `settings` (a Map).
 */
const outOfMemoryAdvice = (settings) => {
  return isOnIn(settings)
    ? "Give Docker more RAM. The low-RAM profile is on, and holds each container to a memory limit of its own: to raise this one's, set its mem_limit in docker-compose.override.yml, which npm start reads after the profile, then run npm start."
    : `Give Docker more RAM, or turn on the low-RAM profile, which runs ${WHAT_IT_RUNS}: set ${TURN_ON} in config.env, then run npm start.`;
};

/*
 * Pure: an answer to the question: "yes" for y, yes or just Enter (the
 * default), "no" for n or no, null for anything else or no answer.
 */
const answerOf = (text) => {
  if (text === null || text === undefined) {
    return null;
  }

  const answer = String(text).trim().toLowerCase();

  if (answer === "" || answer === "y" || answer === "yes") {
    return "yes";
  }

  return answer === "n" || answer === "no" ? "no" : null;
};

/*
 * Pure: config.env's `contents` with `answer` written, and what was
 * written, [{ setting, value }]. yes: the overlay, and SERVER_PRODUCTS where
 * it keeps every product on; a SERVER_PRODUCTS someone chose is theirs, and
 * stays. no: none, so nothing asks again.
 */
const answeredContents = (contents, answer) => {
  const written = [];
  let result = contents;
  const write = (setting, value) => {
    result = setSetting(result, setting, value);
    written.push({ setting: setting, value: value });
  };

  if (answer === "yes") {
    write(OVERLAY_SETTING, LOW_RAM);

    const products = textOf(readSettings(contents).get(PRODUCTS_SETTING));

    if (EVERY_PRODUCT.indexOf(products.toLowerCase()) !== -1) {
      write(PRODUCTS_SETTING, LOW_RAM_PRODUCTS);
    }
  } else if (answer === "no") {
    write(OVERLAY_SETTING, NO_OVERLAY);
  }

  return { contents: result, written: written };
};

const assignments = (written) => {
  return listed(
    written.map((entry) => {
      return `${entry.setting}=${entry.value}`;
    }),
  );
};

/*
 * Asks whether to turn the profile on and writes the answer to config.env
 * at `path`: { answer, written, settings, findings }, where settings are
 * config.env's after it, or null when it did not change. `ask(question)`
 * returns a promise of the line typed, or null when none was. Never throws:
 * a config.env it cannot read or write is said, with the settings to set by
 * hand. `fileSystem` replaces fs for the tests.
 */
const offerLowRamProfile = async (options) => {
  const fileSystem = options.fileSystem || fs;
  let typed = null;

  try {
    typed = await options.ask(QUESTION);
  } catch (_error) {
    typed = null;
  }

  const answer = answerOf(typed);

  if (answer === null) {
    return {
      answer: null,
      written: [],
      settings: null,
      findings: [
        {
          level: "warn",
          message: `${typed === null || typed === undefined ? "No answer" : `"${String(typed).trim()}" is not yes or no`}, so config.env did not change and the full stack starts. To run the low-RAM profile, set ${TURN_ON} there, then run npm start again.`,
        },
      ],
    };
  }

  let result;

  try {
    result = answeredContents(
      fileSystem.readFileSync(options.path, "utf8"),
      answer,
    );
    writeFileAtomically(options.path, result.contents, {
      fileSystem: fileSystem,
    });
  } catch (error) {
    return {
      answer: answer,
      written: [],
      settings: null,
      findings: [
        {
          level: "warn",
          message: `Could not write your answer to config.env (${error && error.message ? error.message : error}), so the full stack starts. To run the low-RAM profile, set ${TURN_ON} there, then run npm start again.`,
        },
      ],
    };
  }

  const settings = readSettings(result.contents);
  let message;

  if (answer === "yes") {
    const products = settings.get(PRODUCTS_SETTING);
    const kept = result.written.some((entry) => {
      return entry.setting === PRODUCTS_SETTING;
    })
      ? ""
      : ` ${PRODUCTS_SETTING}=${products} stays as you set it.`;

    message = `Turned on the low-RAM profile: ${assignments(result.written)} in config.env.${kept} npm start and npm run update keep it. To run the full stack again, set ${OVERLAY_SETTING}=${NO_OVERLAY} there.`;
  } else {
    message = `Kept the full stack: ${assignments(result.written)} in config.env, so npm start does not ask again. To run the low-RAM profile later, set ${TURN_ON} there.`;
  }

  return {
    answer: answer,
    written: result.written,
    settings: settings,
    findings: [{ level: "ok", message: message }],
  };
};

/*
 * Asks `question` on this terminal: a promise of the line typed, or null
 * when none comes within `timeoutMs` (ANSWER_TIMEOUT_MS) or the input ends,
 * so an npm start nobody watches still starts. The terminal keeps its own
 * line editing, so Ctrl-C stops npm start as it does anywhere else.
 */
const askOnTerminal = (question, timeoutMs) => {
  return new Promise((resolve) => {
    const terminal = readline.createInterface({
      input: process.stdin,
      output: process.stdout,
      terminal: false,
    });
    let done = false;
    let timer = null;
    const finish = (line) => {
      if (done) {
        return;
      }

      done = true;
      clearTimeout(timer);
      terminal.close();
      resolve(line);
    };

    timer = setTimeout(() => {
      process.stdout.write("\n");
      finish(null);
    }, timeoutMs || ANSWER_TIMEOUT_MS);
    terminal.on("close", () => {
      finish(null);
    });
    terminal.question(question, (line) => {
      finish(line);
    });
  });
};

// Whether someone at a terminal can answer: npm start's input and output both one.
const isTerminal = () => {
  return Boolean(
    process.stdin &&
      process.stdin.isTTY &&
      process.stdout &&
      process.stdout.isTTY,
  );
};

module.exports = {
  LOW_RAM,
  PRODUCTS_SETTING,
  LOW_RAM_PRODUCTS,
  TURN_ON,
  QUESTION,
  ANSWER_TIMEOUT_MS,
  isUndecided,
  isOnIn,
  belowMinimumAdvice,
  outOfMemoryAdvice,
  answerOf,
  answeredContents,
  offerLowRamProfile,
  askOnTerminal,
  isTerminal,
};

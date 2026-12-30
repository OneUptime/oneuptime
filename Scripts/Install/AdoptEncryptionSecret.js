// `npm run adopt-encryption-secret`: the ENCRYPTION_SECRET of a Docker Compose install made its database's, when the key the data was written with is lost for good.

const childProcess = require("child_process");
const fs = require("fs");
const readline = require("readline");
const { readSettings } = require("./ReplacePlaceholderSecrets");

/*
 * WHY
 *
 * The database keeps a known text encrypted with ENCRYPTION_SECRET, and
 * OneUptime stops at start when the key it has does not read it, unless
 * ALLOW_ENCRYPTION_SECRET_MISMATCH=true (#12874). When the key the data was
 * written with is lost for good - no copy of config.env, no backup of it -
 * the known text stays under that key: the setting had to stay on, the
 * warning on OneUptime Health never cleared, and a real mismatch later (a
 * typo in config.env) started OneUptime anyway, unnoticed (#13026).
 *
 * WHAT IT DOES
 *
 *   npm run adopt-encryption-secret                    a dry run: changes nothing
 *   npm run adopt-encryption-secret -- --apply         the key adopted
 *   npm run adopt-encryption-secret -- --apply --yes   without asking first
 *
 * The dry run says whether ENCRYPTION_SECRET is the key the database is
 * encrypted with, and lists the stored values that do not decrypt with it,
 * by table, column and row. --apply says what adopting the key does, asks
 * for adopt to be typed, then writes the known text with ENCRYPTION_SECRET
 * and lists those values again: enter each again, in the Dashboard or the
 * Admin Dashboard. Then ALLOW_ENCRYPTION_SECRET_MISMATCH comes out of
 * config.env, and OneUptime checks the key at every start again.
 *
 * Each runs `oneuptime adopt-encryption-secret --database-only` in the app
 * image, with config.env (docker compose run --rm app adopt-encryption-secret
 * --database-only): this never changes config.env. With
 * ENCRYPTION_SECRET_PREVIOUS set, a rotation is under way, and that refuses:
 * the rotation marks the database as the new key's itself.
 *
 * Run from the folder OneUptime was installed in, as npm start is. CommonJS
 * with no dependencies and no syntax newer than Node.js 12, as the other
 * install scripts. Every effect is passed in to run(), so the tests run it
 * without Docker.
 */

const SETTING = "ENCRYPTION_SECRET";
const ALLOW_SETTING = "ALLOW_ENCRYPTION_SECRET_MISMATCH";

// Types/InstallationHealth/EncryptionSecretAdoption's ENCRYPTION_SECRET_ADOPTION_CONFIRMATION_WORD.
const CONFIRMATION_WORD = "adopt";

const IN_APP_IMAGE = ["adopt-encryption-secret", "--database-only"];

const EXIT_OK = 0;
const EXIT_FAILED = 1;
const EXIT_USAGE = 2;

const USAGE = [
  "Usage: npm run adopt-encryption-secret [-- --apply [--yes]]",
  "",
  "Without --apply, a dry run: it says whether ENCRYPTION_SECRET is the key the database is",
  "encrypted with, and lists the stored values that do not decrypt with it, changing nothing.",
  "With --apply, ENCRYPTION_SECRET is made the database's key, after you type adopt: only when",
  "the key the data was written with is lost for good.",
].join("\n");

const WHAT_ADOPTING_DOES =
  "Adopting ENCRYPTION_SECRET makes it the key this database is encrypted with: OneUptime then starts with it without ALLOW_ENCRYPTION_SECRET_MISMATCH, and stops with any other. Do this only when the key the data was written with is lost for good: what that key encrypted stays unreadable, and is listed for you to enter again. If you can still find that key, in a backup of config.env or your secret store, set ENCRYPTION_SECRET back to it instead.";

const parseArgs = (args) => {
  const known = ["--apply", "--yes", "--help"];
  const unknown = args.filter((arg) => {
    return !known.includes(arg);
  });

  return {
    apply: args.includes("--apply"),
    yes: args.includes("--yes"),
    help: args.includes("--help"),
    unknown,
  };
};

// Pure: whether config.env starts OneUptime with a key the database does not have.
const allowsMismatch = (settings) => {
  return (
    String(settings.get(ALLOW_SETTING) || "")
      .trim()
      .toLowerCase() === "true"
  );
};

/*
 * The adoption, with every effect passed in:
 *   effects.readFile(path), effects.exists(path),
 *   effects.compose(args) -> exit status,
 *   effects.ask(question) -> Promise<answer>, effects.isInteractive,
 *   effects.log(line), effects.warn(line).
 * Resolves to the exit status.
 */
const run = async (args, effects) => {
  const options = parseArgs(args);
  const configPath = effects.configPath || "config.env";

  if (options.help || options.unknown.length > 0) {
    effects.warn(USAGE);
    return options.help ? EXIT_OK : EXIT_USAGE;
  }

  if (!effects.exists(configPath)) {
    effects.warn(
      `There is no ${configPath} here. Run npm run adopt-encryption-secret from the folder OneUptime was installed in.`,
    );
    return EXIT_FAILED;
  }

  if (!options.apply) {
    const status = effects.compose(["run", "--rm", "app"].concat(IN_APP_IMAGE));

    if (status !== EXIT_OK) {
      effects.warn(
        `The dry run did not finish (the app image exited ${status}): read what it said above. Nothing was changed. If it did not recognize adopt-encryption-secret, the app image is older than this command: run npm run update first.`,
      );
      return status;
    }

    effects.log("");
    effects.log(
      `To make ${SETTING} the database's key: npm run adopt-encryption-secret -- --apply`,
    );

    return status;
  }

  effects.log(WHAT_ADOPTING_DOES);

  if (!options.yes) {
    if (!effects.isInteractive) {
      effects.warn(
        "Nothing was changed. Run it in a terminal to answer, or add --yes: npm run adopt-encryption-secret -- --apply --yes",
      );
      return EXIT_FAILED;
    }

    const answer = await effects.ask(
      `Type ${CONFIRMATION_WORD} to make ${SETTING} the database's key: `,
    );

    if (
      String(answer || "")
        .trim()
        .toLowerCase() !== CONFIRMATION_WORD
    ) {
      effects.warn(`Nothing was changed: ${SETTING} was not adopted.`);
      return EXIT_FAILED;
    }
  }

  effects.log("");

  const status = effects.compose(
    ["run", "--rm", "app"].concat(IN_APP_IMAGE, ["--apply"]),
  );

  if (status !== EXIT_OK) {
    effects.warn(
      `${SETTING} was not adopted (the app image exited ${status}): read what it said above. If it did not recognize adopt-encryption-secret, the app image is older than this command: run npm run update first.`,
    );
    return status || EXIT_FAILED;
  }

  effects.log("");
  effects.log(
    allowsMismatch(readSettings(effects.readFile(configPath)))
      ? `Take ${ALLOW_SETTING} out of ${configPath} and run npm start: OneUptime then checks ${SETTING} at every start again, and OneUptime Health no longer warns about it.`
      : `OneUptime checks ${SETTING} at every start again, and OneUptime Health no longer warns about it.`,
  );

  return EXIT_OK;
};

const composeWithConfig = (args) => {
  const result = childProcess.spawnSync(
    "sh",
    ["./Scripts/Install/WithConfig.sh", "docker", "compose"].concat(args),
    { stdio: "inherit" },
  );

  if (result.error) {
    console.error(result.error.message);
    return EXIT_FAILED;
  }

  return typeof result.status === "number" ? result.status : EXIT_FAILED;
};

const askOnTerminal = (question) => {
  return new Promise((resolve) => {
    const terminal = readline.createInterface({
      input: process.stdin,
      output: process.stdout,
    });

    terminal.question(question, (answer) => {
      terminal.close();
      resolve(answer);
    });
  });
};

if (require.main === module) {
  run(process.argv.slice(2), {
    configPath: process.env.ONEUPTIME_CONFIG_FILE || "config.env",
    readFile: (path) => {
      return fs.readFileSync(path, "utf8");
    },
    exists: (path) => {
      return fs.existsSync(path);
    },
    compose: composeWithConfig,
    ask: askOnTerminal,
    isInteractive: Boolean(process.stdin.isTTY),
    log: (line) => {
      console.log(line);
    },
    warn: (line) => {
      console.error(line);
    },
  })
    .then((status) => {
      process.exitCode = status;
    })
    .catch((error) => {
      console.error(error && error.message ? error.message : String(error));
      process.exitCode = EXIT_FAILED;
    });
}

module.exports = {
  SETTING,
  ALLOW_SETTING,
  CONFIRMATION_WORD,
  WHAT_ADOPTING_DOES,
  USAGE,
  parseArgs,
  allowsMismatch,
  run,
};

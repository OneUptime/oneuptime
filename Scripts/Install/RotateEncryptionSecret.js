// `npm run rotate-encryption-secret`: a new ENCRYPTION_SECRET for a Docker Compose install that holds data.

const childProcess = require("child_process");
const crypto = require("crypto");
const fs = require("fs");
const readline = require("readline");
const { readSettings, assignedKeyOf } = require("./ReplacePlaceholderSecrets");
const {
  writeFileAtomically,
  notWrittenReasonOf,
  notWrittenFixOf,
} = require("./WriteConfig");

/*
 * WHY
 *
 * ENCRYPTION_SECRET encrypts every stored credential - SMTP and SSO
 * settings, integration tokens, probe, Runner, agent and ingestion keys - and
 * keys the hash of every password, API key and SCIM token (#12875). Changing
 * it in config.env alone makes all of that unreadable (#12874), so an install
 * that kept the placeholder config.example.env ships, or whose config.env
 * leaked, had no safe way to change it.
 *
 * WHAT IT DOES
 *
 *   npm run rotate-encryption-secret                    a dry run: changes nothing
 *   npm run rotate-encryption-secret -- --apply         the rotation
 *   npm run rotate-encryption-secret -- --apply --yes   without asking first
 *
 * The rotation:
 *   1. checks, with a dry run in the app image, that ENCRYPTION_SECRET is
 *      the key the database was encrypted with, and stops if it is not;
 *   2. says what rotating breaks - every user is signed out, every
 *      two-factor backup code voided - and asks before going on;
 *   3. copies config.env beside it (config.env.before-encryption-secret-
 *      rotation-<time>), then sets ENCRYPTION_SECRET to a new random key
 *      and ENCRYPTION_SECRET_PREVIOUS to the key it replaces, writing each
 *      file whole or not at all (WriteConfig.js, #13029): a full disk
 *      leaves config.env as it was, and stops the rotation there;
 *   4. restarts OneUptime with both (docker compose up -d): it reads what
 *      either key encrypted, and writes with the new one only;
 *   5. encrypts every stored value again with the new key
 *      (docker compose run --rm app rotate-encryption-secret --database-only
 *      --apply, implemented in rust/crates/ou-ops/src/encryption_secret.rs).
 *
 * Interrupted, it is run again the same way: config.env already holds both
 * keys, so it carries on from step 4, and step 5 leaves what it already
 * re-encrypted as it is.
 *
 * With ENCRYPTION_SECRET_FILE in config.env (#12881), the app reads the key
 * from that file, which this command does not write: --apply then changes
 * nothing, and says how to rotate it - the key it replaces in a second secret
 * file named by ENCRYPTION_SECRET_PREVIOUS_FILE (#13039) (or in config.env as
 * ENCRYPTION_SECRET_PREVIOUS), and the new one in the file
 * ENCRYPTION_SECRET_FILE names. Run again, it carries on from step 4.
 *
 * ENCRYPTION_SECRET_PREVIOUS stays set afterwards: passwords, API keys and
 * SCIM tokens are kept only as a hash of the key, and each is hashed again
 * with the new key the first time it is used. The dry run lists those not
 * used yet; once it lists none (or they are reissued), take
 * ENCRYPTION_SECRET_PREVIOUS out of config.env and run npm start.
 *
 * Run from the folder OneUptime was installed in, as npm start is. CommonJS
 * with no dependencies and no syntax newer than Node.js 12, as the other
 * install scripts. Every effect is passed in to run(), so the tests run it
 * without Docker.
 */

const SETTING = "ENCRYPTION_SECRET";
const PREVIOUS_SETTING = "ENCRYPTION_SECRET_PREVIOUS";
// The file the app reads ENCRYPTION_SECRET from instead, when config.env names one (#12881).
const FILE_SETTING = "ENCRYPTION_SECRET_FILE";
// The file the app reads ENCRYPTION_SECRET_PREVIOUS from instead, when config.env names one (#13039).
const PREVIOUS_FILE_SETTING = "ENCRYPTION_SECRET_PREVIOUS_FILE";

// What the app falls back to when ENCRYPTION_SECRET is unset or empty.
const UNSET_SECRET = "secret";

const CONFIRMATION_WORD = "rotate";

const WITH_CONFIG = "./Scripts/Install/WithConfig.sh";
const IN_APP_IMAGE = ["rotate-encryption-secret", "--database-only"];

const EXIT_OK = 0;
const EXIT_FAILED = 1;
const EXIT_USAGE = 2;

const USAGE = [
  "Usage: npm run rotate-encryption-secret [-- --apply [--yes]]",
  "",
  "Without --apply, a dry run: it counts what a rotation re-encrypts, and lists the passwords,",
  "API keys and SCIM tokens not hashed again yet, without changing anything.",
  "With --apply, a new ENCRYPTION_SECRET: config.env gets a new random key, OneUptime restarts",
  "with it, and every stored credential is encrypted again with it.",
].join("\n");

const WHAT_IT_BREAKS =
  "Rotating ENCRYPTION_SECRET signs every user out and voids every two-factor backup code: users sign in again and make new backup codes. Password reset and verification links already sent stop working. Passwords, API keys and SCIM tokens keep working while ENCRYPTION_SECRET_PREVIOUS is set, and each is hashed again with the new key the first time it is used. Backups made before the rotation restore only with the previous key: keep it with them.";

// 256 bits from the CSPRNG, as 64 lowercase hex characters.
const generateSecret = () => {
  return crypto.randomBytes(32).toString("hex");
};

/*
 * Pure: config.env with NAME set to VALUE - on the line that sets it (the
 * last one, the one that wins), or after the line `after` names, or at the
 * end. Every other line stays as written.
 */
const withSetting = (contents, name, value, after) => {
  const lines = contents.split("\n");
  let index = -1;
  let afterIndex = -1;

  for (let i = 0; i < lines.length; i++) {
    const key = assignedKeyOf(lines[i].replace(/\r$/, ""));

    if (key === name) {
      index = i;
    }

    if (after && key === after) {
      afterIndex = i;
    }
  }

  const line = `${name}=${value}`;

  if (index !== -1) {
    lines[index] = line;
    return lines.join("\n");
  }

  if (afterIndex !== -1) {
    lines.splice(afterIndex + 1, 0, line);
    return lines.join("\n");
  }

  const ending = contents === "" || contents.endsWith("\n") ? "" : "\n";
  return `${contents}${ending}${line}\n`;
};

/*
 * Pure: the file config.env has the app read ENCRYPTION_SECRET from
 * (ENCRYPTION_SECRET_FILE, #12881), or "". The file wins over an
 * ENCRYPTION_SECRET line, so a key this command wrote there would not be
 * used.
 */
const keyFileOf = (settings) => {
  return String(settings.get(FILE_SETTING) || "").trim();
};

/*
 * Pure: the file config.env has the app read ENCRYPTION_SECRET_PREVIOUS from
 * (ENCRYPTION_SECRET_PREVIOUS_FILE, #13039), or "". The file wins over an
 * ENCRYPTION_SECRET_PREVIOUS line.
 */
const previousKeyFileOf = (settings) => {
  return String(settings.get(PREVIOUS_FILE_SETTING) || "").trim();
};

/*
 * Pure: where a rotation stands, from config.env's settings - "start" (a
 * new rotation), "continue" (one begun: both keys set), or a problem.
 */
const stateOf = (settings) => {
  const current = settings.get(SETTING) || UNSET_SECRET;
  const previous = settings.get(PREVIOUS_SETTING) || "";
  const keyFile = keyFileOf(settings);
  const previousKeyFile = previousKeyFileOf(settings);

  if (!previous && !previousKeyFile) {
    return { state: "start", current };
  }

  /*
   * Both keys read from the same file: OneUptime would read the same key
   * twice, so there is no previous key (#13039).
   */
  if (keyFile && previousKeyFile && previousKeyFile === keyFile) {
    return {
      state: "problem",
      problem: `${PREVIOUS_FILE_SETTING} in config.env is the same file as ${FILE_SETTING} (${keyFile}). Point ${PREVIOUS_FILE_SETTING} at a file holding the previous key, or take ${PREVIOUS_FILE_SETTING} out.`,
    };
  }

  /*
   * With either key in a file, an ENCRYPTION_SECRET or
   * ENCRYPTION_SECRET_PREVIOUS line config.env still has is not used, so
   * they are not compared here: the app compares the two keys it reads, and
   * refuses when they are the same.
   */
  if (!keyFile && !previousKeyFile && previous === current) {
    return {
      state: "problem",
      problem: `${PREVIOUS_SETTING} in config.env is the same as ${SETTING}. Set ${SETTING} to the new key, or take ${PREVIOUS_SETTING} out.`,
    };
  }

  if (previousKeyFile) {
    return {
      state: "continue",
      current,
      previous,
      previousFile: previousKeyFile,
    };
  }

  return { state: "continue", current, previous };
};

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

/*
 * Pure: the raw right-hand side of the last assignment to `name` in `contents`
 * verbatim (preserving quotes, $, ` #`, and edge spaces) so copying the old
 * secret to ENCRYPTION_SECRET_PREVIOUS never alters how Compose reads it.
 */
const rawSettingValue = (contents, name) => {
  const lines = String(contents).split("\n");
  let found = null;

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i].replace(/\r$/, "");
    if (assignedKeyOf(line) === name) {
      const eq = line.indexOf("=");
      if (eq !== -1) {
        found = line.slice(eq + 1);
      }
    }
  }

  return found;
};

const backupPathOf = (configPath, now) => {
  const stamp = now.toISOString().replace(/[-:]/g, "").replace(/\..*$/, "");
  return `${configPath}.before-encryption-secret-rotation-${stamp}`;
};

/*
 * The rotation, with every effect passed in:
 *   effects.readFile(path), effects.writeFile(path, contents),
 *   effects.exists(path), effects.compose(args) -> exit status,
 *   effects.ask(question) -> Promise<answer>, effects.isInteractive,
 *   effects.log(line), effects.warn(line), effects.now(), effects.newSecret().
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
      `There is no ${configPath} here. Run npm run rotate-encryption-secret from the folder OneUptime was installed in.`,
    );
    return EXIT_FAILED;
  }

  const settings = readSettings(effects.readFile(configPath));
  const where = stateOf(settings);
  const keyFile = keyFileOf(settings);
  const previousKeyFile = previousKeyFileOf(settings);

  if (where.state === "problem") {
    effects.warn(where.problem);
    return EXIT_FAILED;
  }

  if (!options.apply) {
    return effects.compose(["run", "--rm", "app"].concat(IN_APP_IMAGE));
  }

  if (where.state === "start") {
    /*
     * A key the app reads from a file (#12881) is not in config.env, the
     * one file this command writes: a new key there would not be used, and
     * the rotation would only seem done. The person puts the old key in a
     * second secret file named by ENCRYPTION_SECRET_PREVIOUS_FILE (#13039)
     * (or in config.env as ENCRYPTION_SECRET_PREVIOUS) and the new key in
     * the file ENCRYPTION_SECRET_FILE names; run again, this then carries
     * on, as below.
     */
    if (keyFile) {
      effects.warn(
        `${SETTING} is read from ${keyFile}, the file ${FILE_SETTING} in ${configPath} names, and this command writes only ${configPath}: nothing was changed.`,
      );
      effects.warn("");
      effects.warn(WHAT_IT_BREAKS);
      effects.warn("");
      effects.warn(
        `To rotate it: copy the key that file holds now into a second secret file and set ${PREVIOUS_FILE_SETTING} in ${configPath} to its path (or set ${PREVIOUS_SETTING} in ${configPath} to the key), put a new key in the file ${FILE_SETTING} names (openssl rand -hex 32 makes one), then run npm run rotate-encryption-secret -- --apply again. It restarts OneUptime with both keys, and encrypts every stored value again with the new one.`,
      );
      return EXIT_FAILED;
    }

    effects.log(
      `Checking that ${SETTING} in ${configPath} is the key the database was encrypted with (a dry run, which changes nothing):`,
    );

    const checked = effects.compose(
      ["run", "--rm", "app"].concat(IN_APP_IMAGE),
    );

    if (checked !== EXIT_OK) {
      effects.warn(
        `The dry run did not pass, so ${SETTING} was not rotated and nothing was changed. If it did not recognize rotate-encryption-secret, the app image is older than this command: run npm run update first.`,
      );
      return checked || EXIT_FAILED;
    }

    effects.log("");
    effects.log(WHAT_IT_BREAKS);

    if (!options.yes) {
      if (!effects.isInteractive) {
        effects.warn(
          "Nothing was changed. Run it in a terminal to answer, or add --yes: npm run rotate-encryption-secret -- --apply --yes",
        );
        return EXIT_FAILED;
      }

      const answer = await effects.ask(
        `Type ${CONFIRMATION_WORD} to rotate ${SETTING}: `,
      );

      if (
        String(answer || "")
          .trim()
          .toLowerCase() !== CONFIRMATION_WORD
      ) {
        effects.warn(`Nothing was changed: ${SETTING} was not rotated.`);
        return EXIT_FAILED;
      }
    }

    const contents = effects.readFile(configPath);
    const backupPath = backupPathOf(configPath, effects.now());
    const newSecret = effects.newSecret();
    const rawCurrent = rawSettingValue(contents, SETTING);
    const previousValue =
      rawCurrent !== null && rawCurrent.trim() !== ""
        ? rawCurrent
        : where.current;
    const rotated = withSetting(
      withSetting(contents, SETTING, newSecret),
      PREVIOUS_SETTING,
      previousValue,
      SETTING,
    );

    try {
      effects.writeFile(backupPath, contents);
      effects.writeFile(configPath, rotated);
    } catch (error) {
      effects.warn(
        `${configPath} could not be changed, so it is as it was and ${SETTING} was not rotated: ${notWrittenReasonOf(error)}. ${notWrittenFixOf(error, "npm run rotate-encryption-secret -- --apply")}`,
      );
      return EXIT_FAILED;
    }

    effects.log("");
    effects.log(
      `${configPath} now holds a new ${SETTING}, and ${PREVIOUS_SETTING} holds the one it replaces. The config.env from before is ${backupPath}: keep it with your backups.`,
    );
  } else {
    let continuing;

    if (keyFile && previousKeyFile) {
      continuing = `${SETTING} is read from ${keyFile} and ${PREVIOUS_SETTING} from ${previousKeyFile}: carrying on with the rotation they began.`;
    } else if (keyFile) {
      continuing = `${configPath} holds ${PREVIOUS_SETTING}, and ${SETTING} is read from ${keyFile}: carrying on with the rotation they began.`;
    } else if (previousKeyFile) {
      continuing = `${configPath} holds ${SETTING}, and ${PREVIOUS_SETTING} is read from ${previousKeyFile}: carrying on with the rotation they began.`;
    } else {
      continuing = `${configPath} already holds ${SETTING} and ${PREVIOUS_SETTING}: carrying on with the rotation they began.`;
    }

    effects.log(continuing);
  }

  effects.log("");
  effects.log("Restarting OneUptime with both keys:");

  const restarted = effects.compose(["up", "--remove-orphans", "-d"]);

  if (restarted !== EXIT_OK) {
    effects.warn(
      `OneUptime did not restart (docker compose up -d exited ${restarted}). Fix what it says, then run npm run rotate-encryption-secret -- --apply again: it carries on from here.`,
    );
    return restarted || EXIT_FAILED;
  }

  effects.log("");
  effects.log("Encrypting every stored value again with the new key:");

  const status = effects.compose(
    ["run", "--rm", "app"].concat(IN_APP_IMAGE, ["--apply"]),
  );

  effects.log("");

  if (status === EXIT_OK) {
    effects.log(
      previousKeyFile
        ? `${SETTING} is rotated. Keep ${PREVIOUS_FILE_SETTING} in ${configPath} (and the file ${previousKeyFile}) until npm run rotate-encryption-secret lists nothing left to hash again (or you have reissued what it lists), then take ${PREVIOUS_FILE_SETTING} out of ${configPath}, remove the old key file, and run npm start.`
        : `${SETTING} is rotated. Keep ${PREVIOUS_SETTING} in ${configPath} until npm run rotate-encryption-secret lists nothing left to hash again (or you have reissued what it lists), then take it out and run npm start.`,
    );
  } else {
    effects.warn(
      `The rotation did not finish. OneUptime reads both keys meanwhile, so nothing is lost: run npm run rotate-encryption-secret -- --apply again to carry on.`,
    );
  }

  return status;
};

const composeWithConfig = (args) => {
  const result = childProcess.spawnSync(
    "sh",
    [WITH_CONFIG, "docker", "compose"].concat(args),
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
    // Whole or not at all; a new file, the copy, private (#13029).
    writeFile: (path, contents) => {
      writeFileAtomically(path, contents, { mode: 0o600 });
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
    now: () => {
      return new Date();
    },
    newSecret: generateSecret,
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
  PREVIOUS_SETTING,
  FILE_SETTING,
  PREVIOUS_FILE_SETTING,
  UNSET_SECRET,
  CONFIRMATION_WORD,
  WHAT_IT_BREAKS,
  USAGE,
  generateSecret,
  withSetting,
  stateOf,
  parseArgs,
  backupPathOf,
  run,
};

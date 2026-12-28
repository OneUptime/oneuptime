// Sets one setting of config.env, as `node ./Scripts/Install/ReplaceValueInConfig.js
// <NAME> <value>`: the command the upgrade guide and npm run update's
// messages pin APP_TAG with, and npm run config-to-dev and the other
// config-to-* scripts set ENVIRONMENT with.

const fs = require("fs");
const { setSetting } = require("./EditConfig");
const {
  writeFileAtomically,
  notWrittenReasonOf,
  notWrittenFixOf,
} = require("./WriteConfig");
const { PRIVATE_MODE } = require("./ConfigFileAccess");

/*
 * WHY
 *
 * It split config.env into lines and changed every line that started with
 * the name: APP_TAG_SUFFIX=... as well as APP_TAG=..., and a value with an
 * "=" in it kept what followed it. It wrote config.env over itself, so a
 * full disk left it cut short (#13029), and it ran as soon as it was
 * required.
 *
 * It now changes the line that sets the setting last, as everything that
 * reads config.env takes that one, or adds the setting at its end, as
 * npm run config -- set does (EditConfig.js), and writes config.env whole
 * or not at all (WriteConfig.js). Without config.env, it makes one holding
 * only that setting, private (mode 600), as before: npm start fills in the
 * rest from config.example.env.
 *
 * Older releases have it too, so the command stays as it was: the name,
 * then the value, from the folder OneUptime is installed in.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "./config.env";

/*
 * Sets `name` to `value` in config.env at `options.path`. Returns the exit
 * code: 2 without a name or a value, 1 when config.env could not be read or
 * written, which it says.
 */
const run = (argv, options) => {
  const given = options || {};
  const log = given.log || console.log;
  const configPath = given.path || CONFIG_FILE;
  const name = argv[0];
  const value = argv[1];

  if (!name || !value) {
    log(
      "Give the setting's name and its value: node ./Scripts/Install/ReplaceValueInConfig.js <NAME> <value>",
    );
    return 2;
  }

  let contents = "";

  try {
    contents = fs.readFileSync(configPath, "utf8");
  } catch (error) {
    if (!error || error.code !== "ENOENT") {
      log(
        `config.env could not be read, so ${name} is as it was: ${(error && error.message) || error}`,
      );
      return 1;
    }
  }

  try {
    writeFileAtomically(configPath, setSetting(contents, name, value), {
      mode: PRIVATE_MODE,
    });
  } catch (error) {
    log(
      `config.env could not be changed, so it is as it was: ${notWrittenReasonOf(error)}. ${notWrittenFixOf(error, "it")}`,
    );
    return 1;
  }

  return 0;
};

/*
 * Run as a script (`node ./Scripts/Install/ReplaceValueInConfig.js <NAME>
 * <value>` from the repository root). Requiring it, as the tests do, only
 * exports the function.
 */
if (require.main === module) {
  process.exitCode = run(process.argv.slice(2));
}

module.exports = { run };

/*
 * No script a browser is sent spells "PRIVATE KEY" (#21995).
 *
 * Many companies put a gateway between their servers and their browsers that
 * looks for private keys in what passes through it - a data loss prevention
 * proxy, a web application firewall, a proxy that inspects TLS - and puts
 * words of its own in place of one it finds. It reads text, not JavaScript.
 * OneUptime's scripts hold no key, but they hold the first line of one: what
 * a field that takes a key shows while it is empty, a sentence that says how
 * to paste one, a pattern that hides one. In 18.7.6 two such lines lay side
 * by side in the script the Hosts, Networks and Kubernetes pages load:
 *
 *   Qo="-----BEGIN CERTIFICATE-----",sy="-----BEGIN PRIVATE KEY-----",
 *
 * A gateway that takes everything from "-----BEGIN" to "PRIVATE KEY-----"
 * for a key took the end of one string, a comma, the name sy and the start
 * of the next. What was left was a valid script without sy, and each of those
 * pages stopped with "sy is not defined". Other gateways answer such a script
 * with an error of their own.
 *
 * So a production build writes the space between the two words as \x20,
 * which is the same space in a string, a template and a regular expression,
 * the only places JavaScript can hold two words like these: a page reads what
 * its source says, and no gateway reads a key. It is done here, to the
 * scripts the build wrote, because the words come from everywhere - a
 * component, a sentence of the server's and its translations, a package - and
 * so whoever writes the next placeholder writes it as it reads. A template
 * read raw (String.raw) is the one place that would show the escape: write
 * such words in a plain string.
 *
 * A development build is left as it is: no gateway sits in front of it, and
 * its source maps count its columns.
 *
 * Common/Scripts/first-load-budgets.js, which CI runs, reads the scripts of
 * every frontend's production build with scriptsWithPrivateKeyText and fails
 * where one still spells the words.
 */
const fs = require("fs");
const path = require("path");
const { listFiles } = require("./esbuild-precompress.js");

const PRIVATE_KEY_TEXT_PLUGIN_NAME = "oneuptime-private-key-text";

// What a gateway looks for: every kind of private key names itself with these words.
const PRIVATE_KEY_TEXT = "PRIVATE KEY";

// The same words, as a string, a template or a regular expression can spell them.
const ESCAPED_PRIVATE_KEY_TEXT = "PRIVATE\\x20KEY";

const SCRIPT_EXTENSIONS = [".js", ".mjs"];

function isScript(filePath) {
  return SCRIPT_EXTENSIONS.includes(path.extname(filePath).toLowerCase());
}

/*
 * A script's bytes with the words escaped, or null when it does not hold
 * them, as nearly none does: only those that do are decoded.
 */
function escapePrivateKeyText(bytes) {
  const script = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);

  if (!script.includes(PRIVATE_KEY_TEXT)) {
    return null;
  }

  return Buffer.from(
    script
      .toString("utf8")
      .split(PRIVATE_KEY_TEXT)
      .join(ESCAPED_PRIVATE_KEY_TEXT),
    "utf8",
  );
}

/*
 * The scripts under `directory`, a build's folder, that spell the words, by
 * their paths from it.
 */
function scriptsWithPrivateKeyText(directory) {
  return listFiles(directory)
    .filter((file) => {
      return isScript(file) && fs.readFileSync(file).includes(PRIVATE_KEY_TEXT);
    })
    .map((file) => {
      return path.relative(directory, file).split(path.sep).join("/");
    })
    .sort();
}

/*
 * Escapes the words in every script a build makes: in those it wrote into its
 * folder, or in those it hands back when it writes none (write: false).
 * options.enabled: whether it does, which createConfig says for a production
 * build.
 */
function createPrivateKeyTextPlugin(options = {}) {
  const enabled = options.enabled !== false;

  return {
    name: PRIVATE_KEY_TEXT_PLUGIN_NAME,
    setup(build) {
      if (!enabled) {
        return;
      }

      const { absWorkingDir, outdir } = build.initialOptions;

      build.onEnd((result) => {
        if (result.outputFiles) {
          for (const file of result.outputFiles) {
            const escaped = isScript(file.path)
              ? escapePrivateKeyText(file.contents)
              : null;

            if (escaped) {
              // esbuild reads the file's text from its contents.
              file.contents = escaped;
            }
          }

          return;
        }

        if (result.errors.length > 0 || !outdir) {
          return;
        }

        for (const file of listFiles(
          path.resolve(absWorkingDir || process.cwd(), outdir),
        )) {
          const escaped = isScript(file)
            ? escapePrivateKeyText(fs.readFileSync(file))
            : null;

          if (escaped) {
            fs.writeFileSync(file, escaped);
          }
        }
      });
    },
  };
}

module.exports = {
  PRIVATE_KEY_TEXT_PLUGIN_NAME,
  PRIVATE_KEY_TEXT,
  ESCAPED_PRIVATE_KEY_TEXT,
  escapePrivateKeyText,
  scriptsWithPrivateKeyText,
  createPrivateKeyTextPlugin,
};

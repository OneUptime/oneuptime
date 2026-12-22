/*
 * The question every doctor asks the app from inside its own container or
 * pod, and how it reads the answer (#12808, #12819): `npm run doctor` runs
 * it with `docker compose exec -T app node -e <script>` (DoctorInContainers.js),
 * `oneuptime doctor --kubernetes` with `kubectl exec <app pod> -- node -e
 * <script>` (KubernetesDoctor.js).
 *
 * The script is DoctorInAppContainer.js, as it is written: it asks the app
 * at 127.0.0.1, on the port it serves on, with the key the container runs
 * with, and prints one line - the mark, then JSON. The key never leaves
 * the container or pod: the command line holds the script, never the key,
 * and the script prints the answer, never the key. Common's ClusterKeyGuard
 * holds that file as one of the installation's own tools that present the
 * key.
 *
 * The CLI's bundle (packages/CLI/esbuild.config.js) has no file beside it
 * to read: it holds the script's text, as ONEUPTIME_APP_DOCTOR_SCRIPT, which
 * the bundle defines and plain Node.js does not.
 *
 * CommonJS with no dependencies, and no syntax newer than Node.js 12, as
 * the other install scripts.
 */

/* global ONEUPTIME_APP_DOCTOR_SCRIPT */

const fs = require("fs");
const path = require("path");

// The line the answer is printed on starts with it, as DoctorInAppContainer.js's ANSWER_MARK.
const APP_ANSWER_MARK = "oneuptime-doctor-answer:";

const APP_DOCTOR_SCRIPT_FILE = path.join(__dirname, "DoctorInAppContainer.js");

// The script's text: the bundle's own copy, else the file's, read when the app is asked.
const appDoctorScript = () => {
  if (typeof ONEUPTIME_APP_DOCTOR_SCRIPT === "string") {
    return ONEUPTIME_APP_DOCTOR_SCRIPT;
  }

  return fs.readFileSync(APP_DOCTOR_SCRIPT_FILE, "utf8");
};

// The lines of a command's output, trimmed, without the blank ones.
const outputLinesOf = (output) => {
  return String(output || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);
};

/*
 * What a check printed: the word after its mark ("accepted"), and the lines
 * after that line, the datastore's own words. Null when no line has the
 * mark: the check did not run.
 */
const markedAnswerOf = (output, mark) => {
  const lines = outputLinesOf(output);
  let at = -1;

  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (lines[index].indexOf(mark) === 0) {
      at = index;
      break;
    }
  }

  if (at === -1) {
    return null;
  }

  return { word: lines[at].slice(mark.length), said: lines.slice(at + 1) };
};

/*
 * The file the script read the key from (ONEUPTIME_SECRET_FILE, #13114),
 * and why it could not, when it said so: kept on the answer, so the doctor
 * names the file.
 */
const withKeyFileOf = (answer, said) => {
  if (typeof answer.keyFile === "string" && answer.keyFile.trim()) {
    said.keyFile = answer.keyFile.trim();

    if (typeof answer.keyFileError === "string" && answer.keyFileError) {
      said.keyFileError = answer.keyFileError;
    }
  }

  return said;
};

/*
 * Pure: what the app answered, from what appDoctorScript printed (a
 * command's result, as spawnSync returns it): { status, body, json },
 * { error } or { skipped: true }, each with the key's file (keyFile) when
 * the script read the key from one. Null when it printed no answer: the
 * container or pod could not run it.
 */
const appAnswerOf = (result) => {
  if (!result || result.error) {
    return null;
  }

  const answered = markedAnswerOf(result.stdout, APP_ANSWER_MARK);

  if (!answered) {
    return null;
  }

  let answer;

  try {
    answer = JSON.parse(answered.word);
  } catch (_error) {
    return null;
  }

  if (!answer || typeof answer !== "object") {
    return null;
  }

  if (answer.skipped === true) {
    return withKeyFileOf(answer, { skipped: true });
  }

  if (typeof answer.error === "string") {
    return withKeyFileOf(answer, { error: answer.error });
  }

  if (typeof answer.status !== "number") {
    return null;
  }

  const body = String(answer.body || "");
  let json = null;

  try {
    json = JSON.parse(body);
  } catch (_error) {
    json = null;
  }

  return withKeyFileOf(answer, {
    status: answer.status,
    body: body,
    json: json,
  });
};

module.exports = {
  APP_ANSWER_MARK,
  APP_DOCTOR_SCRIPT_FILE,
  appDoctorScript,
  outputLinesOf,
  markedAnswerOf,
  appAnswerOf,
};

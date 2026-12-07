// Changes config.env's text the way an operator would by hand: one
// setting's value, and nothing else in the file.

const { assignedKeyOf } = require("./ReplacePlaceholderSecrets");

/*
 * WHY
 *
 * npm run update sets APP_TAG when ONEUPTIME_UPDATE_TO picks a release, and
 * moves a setting still at a default an older release shipped to the new
 * default (ChangedDefaults.js). config.env is the operator's file: its
 * comments, its order, an "export " in front of a name and the quotes around
 * a value stay as they are, and only the line that sets the name last - the
 * one WithConfig.sh and every step of npm start go by - changes.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const withoutCarriageReturn = (line) => {
  return line.endsWith("\r") ? line.slice(0, -1) : line;
};

// The index of the line that sets `key` last, which wins, or -1.
const lastAssignmentOf = (lines, key) => {
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (assignedKeyOf(withoutCarriageReturn(lines[index])) === key) {
      return index;
    }
  }

  return -1;
};

/*
 * A KEY=value line with its value replaced: what comes before the value
 * (an "export ", the spaces around the "=") stays, and so does a pair of
 * quotes around the old value, and a Windows line ending.
 */
const withValue = (line, value) => {
  const ending = line.endsWith("\r") ? "\r" : "";
  const text = withoutCarriageReturn(line);
  const valueStart = text.indexOf("=") + 1;
  const raw = text.slice(valueStart);
  const leading = raw.length - raw.replace(/^\s+/, "").length;
  const trimmed = raw.trim();
  const quote =
    trimmed.length >= 2 &&
    (trimmed[0] === '"' || trimmed[0] === "'") &&
    trimmed[trimmed.length - 1] === trimmed[0]
      ? trimmed[0]
      : "";

  return `${text.slice(0, valueStart + leading)}${quote}${value}${quote}${ending}`;
};

/*
 * The line ending config.env's lines have: Windows' (CRLF) when it was saved
 * with them, as an editor on Windows saves it, else a bare LF (#13070).
 */
const lineEndingOf = (contents) => {
  return contents.indexOf("\r\n") !== -1 || contents.endsWith("\r")
    ? "\r\n"
    : "\n";
};

/*
 * config.env's text with `key` set to `value`: the line that sets it last
 * changes in place or, when no line sets it, one is added at the end, ending
 * as the file's other lines end.
 */
const setSetting = (contents, key, value) => {
  const lines = contents.split("\n");
  const index = lastAssignmentOf(lines, key);

  if (index === -1) {
    const ending = lineEndingOf(contents);
    let separator = "";

    if (contents.endsWith("\r")) {
      // The last line has the first half of its Windows line ending.
      separator = "\n";
    } else if (contents !== "" && !contents.endsWith("\n")) {
      separator = ending;
    }

    return `${contents}${separator}${key}=${value}${ending}`;
  }

  lines[index] = withValue(lines[index], value);

  return lines.join("\n");
};

module.exports = {
  lastAssignmentOf,
  withValue,
  setSetting,
};

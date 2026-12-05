// The Helm chart's scale profiles, read from where the chart defines them,
// for scripts that size an install.

const fs = require("fs");
const path = require("path");

/*
 * WHY
 *
 * `scale: small`, `medium`, `large` and `petabyte` size a Helm install: the
 * tiers it runs, each service's pods and resources, the databases' volumes.
 * The chart defines each profile once, in
 * HelmChart/Public/oneuptime/templates/_scale-profiles.tpl, a define per
 * profile holding YAML and nothing else (#12870). A script that sizes an
 * install, or says what a profile runs, reads them here rather than keep
 * numbers of its own that drift from the chart's.
 *
 * The defines hold block YAML of mappings and plain or quoted scalars, one
 * key a line, and comments on lines of their own, which readYaml reads
 * without a YAML library. Tests/Ops/HelmScaleProfiles.test.js holds every
 * define to what js-yaml reads of it, and the chart's render to what this
 * reads.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CHART_DIR = path.join(
  __dirname,
  "..",
  "..",
  "HelmChart",
  "Public",
  "oneuptime",
);
const PROFILES_FILE = path.join(CHART_DIR, "templates", "_scale-profiles.tpl");

// The profiles, smallest first, as the chart's scale value names them.
const PROFILE_NAMES = ["small", "medium", "large", "petabyte"];

// The define of each profile in PROFILES_FILE.
const profileDefine = (name) => {
  return "oneuptime.scale.profile." + name;
};

// Each define of a template file's text, by name: the text between its
// define and the first end after it.
const readDefines = (text) => {
  const defines = {};
  const pattern =
    /\{\{-?\s*define\s+"([^"]+)"\s*-?\}\}([\s\S]*?)\{\{-?\s*end\s*-?\}\}/g;
  let match = pattern.exec(text);

  while (match) {
    defines[match[1]] = match[2];
    match = pattern.exec(text);
  }

  return defines;
};

// A YAML scalar as YAML's core schema reads it, for the kinds the profiles
// hold: quoted strings, booleans, null, numbers, and plain text.
const readScalar = (text, where) => {
  if (/^"(?:[^"\\]|\\.)*"$/.test(text)) {
    return JSON.parse(text);
  }

  if (/^'(?:[^']|'')*'$/.test(text)) {
    return text.slice(1, -1).replace(/''/g, "'");
  }

  if (/^["'[{&*!|>%@`#]/.test(text) || / #/.test(text)) {
    throw new Error(
      where +
        ": " +
        text +
        " is not a value this reader reads: write a plain or double-quoted value, and a comment on a line of its own",
    );
  }

  if (text === "true" || text === "false") {
    return text === "true";
  }

  if (text === "null" || text === "~") {
    return null;
  }

  if (/^[-+]?(?:\d+|\d+\.\d*|\.\d+)(?:[eE][-+]?\d+)?$/.test(text)) {
    return Number(text);
  }

  return text;
};

/*
 * Block YAML of mappings and scalars, as the profiles' defines hold it: each
 * line `key: value`, or `key:` with its mapping indented below it, and
 * comments on lines of their own. Anything else - a list, a flow mapping, a
 * value on several lines - throws, naming the line, rather than read wrong.
 */
const readYaml = (text, name) => {
  const root = {};
  const open = [{ indent: -1, mapping: root }];

  // A key with nothing under it is null, as YAML reads it.
  const close = () => {
    const closed = open.pop();

    if (closed.childIndent === undefined) {
      closed.parent[closed.key] = null;
    }
  };

  text.split("\n").forEach((line, index) => {
    const where = (name || "YAML") + ", line " + (index + 1);
    const content = line.replace(/\s+$/, "");
    const trimmed = content.trim();

    if (trimmed === "" || trimmed.charAt(0) === "#") {
      return;
    }

    const indentation = content.slice(0, content.length - trimmed.length);

    if (/\t/.test(indentation)) {
      throw new Error(where + ": indented with a tab");
    }

    const indent = indentation.length;
    const entry = /^([A-Za-z0-9_.-]+):(?: +(.*))?$/.exec(trimmed);

    if (!entry) {
      throw new Error(where + ": " + trimmed + " is not a key: value line");
    }

    while (open.length > 1 && indent <= open[open.length - 1].indent) {
      close();
    }

    const parent = open[open.length - 1];

    if (parent.childIndent !== undefined && indent !== parent.childIndent) {
      throw new Error(where + ": indented unlike the keys beside it");
    }

    parent.childIndent = indent;

    if (Object.prototype.hasOwnProperty.call(parent.mapping, entry[1])) {
      throw new Error(where + ": " + entry[1] + " is there twice");
    }

    if (entry[2] === undefined || entry[2] === "") {
      const mapping = {};

      parent.mapping[entry[1]] = mapping;
      open.push({
        indent: indent,
        mapping: mapping,
        parent: parent.mapping,
        key: entry[1],
      });
      return;
    }

    parent.mapping[entry[1]] = readScalar(entry[2], where);
  });

  while (open.length > 1) {
    close();
  }

  return root;
};

/*
 * The chart's profiles: { profiles: { small: {...}, medium: {...}, ... } },
 * each as oneuptime.scale.config gives it to the templates. Throws, naming
 * the define, when the file does not define a profile.
 */
const readScaleProfiles = (file) => {
  const source = file || PROFILES_FILE;
  const defines = readDefines(fs.readFileSync(source, "utf8"));
  const profiles = {};

  PROFILE_NAMES.forEach((name) => {
    const body = defines[profileDefine(name)];

    if (body === undefined) {
      throw new Error(source + " does not define " + profileDefine(name) + ".");
    }

    profiles[name] = readYaml(body, profileDefine(name));
  });

  return { profiles: profiles };
};

module.exports = {
  CHART_DIR,
  PROFILES_FILE,
  PROFILE_NAMES,
  profileDefine,
  readDefines,
  readYaml,
  readScaleProfiles,
};

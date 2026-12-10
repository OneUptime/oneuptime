// The Helm chart's scale profiles, read from where the chart defines them,
// for scripts that size an install.

const fs = require("fs");
const path = require("path");

/*
 * WHY
 *
 * `scale: small`, `medium`, `large` and `petabyte` size a Helm install: the
 * tiers it runs, each service's pods and resources, the databases' volumes.
 * The chart defines each profile once, among its partials (a library
 * subchart of their own, #13471), in
 * HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_scale-profiles.tpl,
 * a define per profile holding YAML and nothing else (#12870), and beside
 * them what `scale: auto` needs of a cluster to choose one, and the numbers a
 * day of telemetry is turned into ClickHouse disk with (#12916). A script
 * that sizes an install, or says what a profile runs, reads them here rather
 * than keep numbers of its own that drift from the chart's.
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
const PROFILES_FILE = path.join(
  CHART_DIR,
  "charts",
  "oneuptime-partials",
  "templates",
  "_scale-profiles.tpl",
);

// The profiles, smallest first, as the chart's scale value names them.
const PROFILE_NAMES = ["small", "medium", "large", "petabyte"];

// The define of each profile in PROFILES_FILE.
const profileDefine = (name) => {
  return "oneuptime.scale.profile." + name;
};

// The defines beside the profiles (#12916): what `scale: auto` needs of a
// cluster to choose each profile above small, and the numbers a day of
// telemetry is turned into ClickHouse disk with.
const AUTO_THRESHOLDS_DEFINE = "oneuptime.scale.autoThresholds";
const TELEMETRY_STORAGE_DEFINE = "oneuptime.scale.telemetryStorage";

const BINARY_UNITS = { Ki: 1, Mi: 2, Gi: 3, Ti: 4, Pi: 5, Ei: 6 };
const DECIMAL_UNITS = { k: 1, M: 2, G: 3, T: 4, P: 5, E: 6 };

// A Kubernetes quantity of bytes ("512Mi", "1Ti", "2G", "1000"), in bytes.
const quantityBytes = (quantity) => {
  const match = /^([0-9]+(?:\.[0-9]+)?)(Ki|Mi|Gi|Ti|Pi|Ei|k|M|G|T|P|E)?$/.exec(
    String(quantity).trim(),
  );

  if (!match) {
    throw new Error(JSON.stringify(quantity) + " is not a quantity of bytes.");
  }

  if (!match[2]) {
    return Number(match[1]);
  }

  return BINARY_UNITS[match[2]]
    ? Number(match[1]) * Math.pow(1024, BINARY_UNITS[match[2]])
    : Number(match[1]) * Math.pow(1000, DECIMAL_UNITS[match[2]]);
};

// A Kubernetes quantity of CPU ("250m", "2", "0.5"), in millicores.
const quantityMillicores = (quantity) => {
  const text = String(quantity).trim();

  if (/^[0-9]+m$/.test(text)) {
    return Number(text.slice(0, -1));
  }

  if (/^[0-9]+(?:\.[0-9]+)?$/.test(text)) {
    return Number(text) * 1000;
  }

  throw new Error(JSON.stringify(quantity) + " is not a quantity of CPU.");
};

/*
 * The ClickHouse disk, in bytes, that this many GB of telemetry a day, before
 * compression, takes when kept for this many days, by the sizing pages'
 * formula and telemetryStorage's numbers:
 *
 *   GB a day / compression x (days kept + 1) x headroom
 *
 * The day more is on disk before each midnight's deletion.
 */
const clickhouseBytesFor = (gbPerDay, daysKept, telemetryStorage) => {
  return (
    ((gbPerDay * 1e9) / telemetryStorage.compression) *
    (daysKept + 1) *
    telemetryStorage.headroom
  );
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
 * The chart's profiles, and what goes with them:
 *
 *   profiles          { small: {...}, medium: {...}, ... }, each as
 *                     oneuptime.scale.config gives it to the templates
 *   autoThresholds    { medium: { cpu, memory } }: what the nodes OneUptime
 *                     can run on have to allocate, added up, for scale: auto
 *                     to choose each profile above small
 *   telemetryStorage  { compression, retentionDays, headroom }: the numbers
 *                     clickhouseBytesFor works a day of telemetry out with
 *
 * Throws, naming the define, when the file does not define one.
 */
const readScaleProfiles = (file) => {
  const source = file || PROFILES_FILE;
  const defines = readDefines(fs.readFileSync(source, "utf8"));
  const read = (name) => {
    const body = defines[name];

    if (body === undefined) {
      throw new Error(source + " does not define " + name + ".");
    }

    return readYaml(body, name);
  };
  const profiles = {};

  PROFILE_NAMES.forEach((name) => {
    profiles[name] = read(profileDefine(name));
  });

  return {
    profiles: profiles,
    autoThresholds: read(AUTO_THRESHOLDS_DEFINE),
    telemetryStorage: read(TELEMETRY_STORAGE_DEFINE),
  };
};

module.exports = {
  CHART_DIR,
  PROFILES_FILE,
  PROFILE_NAMES,
  AUTO_THRESHOLDS_DEFINE,
  TELEMETRY_STORAGE_DEFINE,
  profileDefine,
  readDefines,
  readYaml,
  readScaleProfiles,
  quantityBytes,
  quantityMillicores,
  clickhouseBytesFor,
};

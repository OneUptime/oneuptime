// Points the CNAME records custom domains are told to make at HOST, while
// config.env still holds the placeholder config.example.env ships for them.

const fs = require("fs");
const { assignedKeyOf, readSettings } = require("./ReplacePlaceholderSecrets");
const { isIpAddress, splitHost } = require("./Preflight");
const { ok, listed } = require("./StartOutput");
const { writeFileAtomically } = require("./WriteConfig");

/*
 * WHY
 *
 * A project that adds a custom domain - a status page at
 * status.example.com, a public dashboard, a form - is told to point a CNAME
 * record at STATUS_PAGE_CNAME_RECORD (DASHBOARD_CNAME_RECORD for a
 * dashboard), and the custom-domain readiness check looks that address up.
 * config.example.env ships both as oneuptime.yourcompany.com, a name no
 * installation answers at, so until someone changed them every project was
 * told to point there, and the readiness check failed on it (#12849).
 * `npm run doctor -- --fix` set them to HOST's name, but npm start and the
 * installer, which both know HOST, left them.
 *
 * So `npm start`, before Compose starts anything, sets each of the two that
 * still holds the placeholder to HOST's name, without its port, when HOST is
 * a domain name - the ingress that answers at HOST serves every custom
 * domain too - and says so. An IP address or localhost is no target for a
 * CNAME record: both then stay as they are. A value of the operator's own is
 * never changed, nor any other line, and a second run changes nothing.
 *
 * The installer (packages/Home/Scripts/Install.sh, set_host) and
 * `npm run doctor -- --fix` (Doctor.js) make the same change, and OneUptime
 * reads the placeholder as HOST's name too, the same way
 * (Common/Types/CustomDomain/CnameRecordTarget.ts), for a server started
 * without npm start, such as the quickstart.
 *
 * Never stops `npm start`: a config.env it cannot read or write is passed
 * over, and it always exits 0.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// What config.example.env ships in both settings.
const SHIPPED_CNAME_PLACEHOLDER = "oneuptime.yourcompany.com";

// The settings that name the address custom domains point their CNAME records at.
const CNAME_RECORD_SETTINGS = [
  "STATUS_PAGE_CNAME_RECORD",
  "DASHBOARD_CNAME_RECORD",
];

const unquotedValueOf = (line) => {
  const value = line.slice(line.indexOf("=") + 1).trim();

  if (
    value.length >= 2 &&
    (value[0] === '"' || value[0] === "'") &&
    value[value.length - 1] === value[0]
  ) {
    return value.slice(1, -1).trim();
  }

  return value;
};

// Whether a setting's value is the placeholder config.example.env ships.
const isShippedCnamePlaceholder = (value) => {
  return (
    String(value || "")
      .trim()
      .toLowerCase() === SHIPPED_CNAME_PLACEHOLDER
  );
};

/*
 * Pure: HOST's name, without its port, when it is a domain name a CNAME
 * record can point at; null for an IP address, localhost or nothing.
 */
const cnameTargetOfHost = (host) => {
  const hostname = splitHost(String(host || "").trim()).hostname;

  if (
    !hostname ||
    hostname.toLowerCase() === "localhost" ||
    isIpAddress(hostname)
  ) {
    return null;
  }

  return hostname;
};

/*
 * Pure: config.env's contents in; the contents with each CNAME record
 * setting that holds the placeholder set to HOST's name (cnameTargetOfHost),
 * the settings it set, and that name, out. Every other line, and each line's
 * ending, comes back exactly as it was.
 */
const pointCnameRecordsAtHost = (contents) => {
  const target = cnameTargetOfHost(readSettings(contents).get("HOST"));
  const pointed = [];

  if (!target) {
    return { contents: contents, pointed: pointed, target: null };
  }

  const lines = contents.split("\n").map((line) => {
    const key = assignedKeyOf(line);

    if (!key || CNAME_RECORD_SETTINGS.indexOf(key) === -1) {
      return line;
    }

    const lineEnding = line.endsWith("\r") ? "\r" : "";
    const body = lineEnding ? line.slice(0, -1) : line;

    if (!isShippedCnamePlaceholder(unquotedValueOf(body))) {
      return line;
    }

    if (pointed.indexOf(key) === -1) {
      pointed.push(key);
    }

    return `${body.slice(0, body.indexOf("=") + 1)}${target}${lineEnding}`;
  });

  return { contents: lines.join("\n"), pointed: pointed, target: target };
};

// The line printed when pointCnameRecordsAtHost set something.
const describePointed = (pointed, target) => {
  return ok(
    `Pointed custom domains' CNAME records at HOST: ${listed(pointed)} ${pointed.length === 1 ? "is" : "are"} now ${target} in config.env, in place of the placeholder ${SHIPPED_CNAME_PLACEHOLDER}.`,
  );
};

/*
 * Sets the settings in config.env. Never throws; `options` replaces the file
 * system and the output for the tests. Returns the settings it set.
 */
const init = (options) => {
  const given = options || {};
  const path = given.path || "./config.env";
  const fileSystem = given.fileSystem || fs;
  const log = given.log || console.log;

  try {
    if (!fileSystem.existsSync(path)) {
      return [];
    }

    const result = pointCnameRecordsAtHost(
      fileSystem.readFileSync(path, "utf8"),
    );

    if (result.pointed.length === 0) {
      return [];
    }

    writeFileAtomically(path, result.contents, { fileSystem: fileSystem });
    log(describePointed(result.pointed, result.target));

    return result.pointed;
  } catch (_error) {
    return [];
  }
};

/*
 * Run as a script (`node ./Scripts/Install/PointCnameRecordsAtHost.js` from
 * the repository root) by `npm start`, before Compose starts anything;
 * `npm run update` ends with `npm run start`. Requiring it, as the tests and
 * the doctor do, only exports the functions.
 */
if (require.main === module) {
  init();
}

module.exports = {
  SHIPPED_CNAME_PLACEHOLDER,
  CNAME_RECORD_SETTINGS,
  isShippedCnamePlaceholder,
  cnameTargetOfHost,
  pointCnameRecordsAtHost,
  describePointed,
  init,
};

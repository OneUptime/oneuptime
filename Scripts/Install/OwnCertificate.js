"use strict";

/*
 * YOUR OWN CERTIFICATE FOR HOST, ON DOCKER COMPOSE (#12971).
 *
 * SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE in config.env name a
 * certificate for HOST, followed by its chain, and its private key: files in
 * the certs folder beside config.env, which docker-compose.base.yml mounts
 * read-only in the ingress. The ingress serves HOST over HTTPS with them,
 * and reads them again every minute (packages/Nginx/HostCertificate.js).
 *
 * npm start checks them before Docker Compose starts, with the ingress's
 * own checks, and npm run doctor says the same:
 *
 *   - it stops when one is set without the other, when either names a file
 *     outside the certs folder (the ingress sees nothing else) or one that is
 *     not there, and when the ingress could not serve the pair: no
 *     certificate or no key in PEM form, a key with a passphrase, a key that
 *     is not the certificate's, a certificate that has expired or is not
 *     valid yet, or one whose names do not cover HOST. And when
 *     PROVISION_SSL=true would have OneUptime order a certificate for HOST
 *     besides;
 *   - it warns when the certificate expires within 14 days, when every user
 *     of this server can read the private key, when HTTP_PROTOCOL is not
 *     https, and when this user cannot read a file to check it;
 *   - it says which certificate HOST is served with, and when it expires.
 *
 * The ingress reads the files again every minute, so a renewed certificate
 * needs no restart: npm start is for a change to config.env.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const HostCertificate = require("../../packages/Nginx/HostCertificate");

const CONFIG_FILE = "config.env";
const CERTS_FOLDER = "certs";

const DOCS_URL =
  "https://oneuptime.com/docs/installation/docker-compose#use-your-own-certificate";

const CERTIFICATE_SETTING = HostCertificate.CERTIFICATE_SETTING;
const KEY_SETTING = HostCertificate.KEY_SETTING;

// Where each finding's fix is: the files config.env names.
const WHERE = {
  files: `the files ${CERTIFICATE_SETTING} and ${KEY_SETTING} name`,
};

/*
 * A finding, with the stable id npm run doctor --json names it by (#12821):
 * `identity` is the id, or { id, component }.
 */
const finding = (identity, level, message, fix) => {
  const made = {
    id: typeof identity === "object" ? identity.id : identity,
  };

  if (typeof identity === "object" && identity.component) {
    made.component = String(identity.component);
  }

  made.level = level;
  made.message = message;
  made.fix = fix || null;

  return made;
};

/*
 * The file a setting names, as Docker Compose finds it: from the OneUptime
 * folder, or from the home folder after ~/.
 */
const fileOf = (value, cwd) => {
  if (value === "~" || value.startsWith("~/")) {
    return path.join(os.homedir(), value.slice(1));
  }

  return path.resolve(cwd, value);
};

// A path with its links followed, or as it is when it cannot be.
const realPathOf = (fileSystem, file) => {
  try {
    return fileSystem.realpathSync(file);
  } catch (error) {
    return file;
  }
};

/*
 * The settings' files on this server: [] when config.env names neither.
 * Levels are npm start's: "stop", "warn" and "ok".
 */
const ownCertificateFindings = (given) => {
  const settings = given.settings;
  const env = {
    SSL_CERTIFICATE_FILE: settings.get(CERTIFICATE_SETTING),
    SSL_CERTIFICATE_KEY_FILE: settings.get(KEY_SETTING),
    HOST: settings.get("HOST"),
  };
  const configured = HostCertificate.settingsOf(env);

  if (!configured) {
    return [];
  }

  const fileSystem = given.fileSystem || fs;
  const cwd = given.cwd;
  const now = given.now || new Date();
  const findings = [];
  const then = " Then run npm start.";

  if (String(settings.get("PROVISION_SSL") || "").trim() === "true") {
    findings.push(
      finding(
        "own-certificate-with-provision-ssl",
        "stop",
        `${CERTIFICATE_SETTING} serves HOST with your own certificate, and PROVISION_SSL=true would have OneUptime order another for it from Let's Encrypt: ${CONFIG_FILE} sets both.`,
        `Set PROVISION_SSL=false in ${CONFIG_FILE} to serve your own, or empty ${CERTIFICATE_SETTING} and ${KEY_SETTING} to have Let's Encrypt's. Free certificates for custom domains need neither: CUSTOM_DOMAIN_CERTIFICATES=letsencrypt turns them on.${then} See ${DOCS_URL}`,
      ),
    );
  }

  if (!configured.certificateFile || !configured.keyFile) {
    findings.push(
      finding(
        "own-certificate-incomplete",
        "stop",
        `${configured.certificateFile ? CERTIFICATE_SETTING : KEY_SETTING} is set in ${CONFIG_FILE} and ${configured.certificateFile ? KEY_SETTING : CERTIFICATE_SETTING} is not: the ingress needs both the certificate and its private key.`,
        `Set both, each to a file in the certs folder (${CERTIFICATE_SETTING}=./certs/oneuptime.crt, ${KEY_SETTING}=./certs/oneuptime.key), or empty both.${then} See ${DOCS_URL}`,
      ),
    );
    return findings;
  }

  const hostname = HostCertificate.hostnameOf(settings.get("HOST"));

  if (!hostname) {
    findings.push(
      finding(
        "own-certificate-no-host",
        "stop",
        `${CERTIFICATE_SETTING} is set, but HOST in ${CONFIG_FILE} is empty, so there is no name to serve your own certificate for.`,
        `Set HOST to the name people open OneUptime at, which the certificate covers.${then}`,
      ),
    );
    return findings;
  }

  const certsFolder = path.join(cwd, CERTS_FOLDER);
  const realCertsFolder = realPathOf(fileSystem, certsFolder);
  const texts = [];
  let keyStats = null;

  for (const entry of [
    { setting: CERTIFICATE_SETTING, value: configured.certificateFile },
    { setting: KEY_SETTING, value: configured.keyFile },
  ]) {
    const file = fileOf(entry.value, cwd);
    const isRelative =
      !path.isAbsolute(entry.value) &&
      entry.value !== "~" &&
      !entry.value.startsWith("~/");

    /*
     * The ingress sees the certs folder alone, at a path of its own, and
     * reads a path that does not start with "/" from there: an absolute one
     * names a file it does not have, even in this folder.
     */
    if (!isRelative || !HostCertificate.isInside(certsFolder, file)) {
      const inFolder =
        HostCertificate.isInside(certsFolder, file) ||
        HostCertificate.isInside(realCertsFolder, realPathOf(fileSystem, file));
      const relative = path
        .relative(certsFolder, file)
        .split(path.sep)
        .join("/");

      findings.push(
        finding(
          "own-certificate-outside-certs-folder",
          "stop",
          inFolder
            ? `${entry.setting}=${entry.value} in ${CONFIG_FILE} names its file by a path that starts with /, which the ingress, where the certs folder has a path of its own, does not have.`
            : `${entry.setting}=${entry.value} in ${CONFIG_FILE} names a file outside the certs folder, ${certsFolder}, the only folder Docker Compose mounts in the ingress.`,
          inFolder
            ? `Set ${entry.setting}=./certs/${relative} in ${CONFIG_FILE}.${then} See ${DOCS_URL}`
            : `Copy it into the certs folder (cp ${file} ${certsFolder}/), and set ${entry.setting}=./certs/${path.basename(file)} in ${CONFIG_FILE}.${then} See ${DOCS_URL}`,
        ),
      );
      continue;
    }

    // A link out of the folder points at nothing in the ingress.
    if (
      fileSystem.existsSync(file) &&
      !HostCertificate.isInside(realCertsFolder, realPathOf(fileSystem, file))
    ) {
      findings.push(
        finding(
          "own-certificate-outside-certs-folder",
          "stop",
          `${entry.setting}=${entry.value} in ${CONFIG_FILE} is a link to ${realPathOf(fileSystem, file)}, outside the certs folder, which the ingress does not see.`,
          `Copy the file itself into the certs folder in place of the link (cp --remove-destination ${realPathOf(fileSystem, file)} ${file}). When it is renewed, copy it again.${then} See ${DOCS_URL}`,
        ),
      );
      continue;
    }

    const read = HostCertificate.readSettingFile({
      setting: entry.setting,
      file: file,
      shownAs: entry.value,
      fileSystem: fileSystem,
    });

    if (read.finding) {
      // Docker reads as root what this user may not: never a reason to stop.
      if (read.finding.id === "own-certificate-file-unreadable") {
        findings.push(
          finding(
            "own-certificate-file-unreadable",
            "warn",
            `${read.finding.message} This user cannot check it, so npm start did not.`,
            `Run npm start as the user that owns ${file}, or check it with sudo npm run doctor.`,
          ),
        );
      } else {
        findings.push(
          finding(
            read.finding.id,
            read.finding.level,
            read.finding.message,
            `${HostCertificate.fixOf(read.finding.id, WHERE)}${then} See ${DOCS_URL}`,
          ),
        );
      }
      continue;
    }

    texts.push(read.text);

    if (entry.setting === KEY_SETTING) {
      try {
        keyStats = fileSystem.statSync(file);
      } catch (error) {
        keyStats = null;
      }
    }
  }

  if (texts.length === 2) {
    for (const entry of HostCertificate.findingsOfPair({
      certificatePem: texts[0],
      keyPem: texts[1],
      hostname: hostname,
      now: now,
      files: {
        certificate: configured.certificateFile,
        key: configured.keyFile,
      },
    })) {
      const fix = HostCertificate.fixOf(entry.id, WHERE);

      findings.push(
        finding(
          entry.id,
          entry.level,
          entry.message,
          entry.level === "ok"
            ? null
            : entry.level === "stop"
              ? `${fix}${then} See ${DOCS_URL}`
              : fix,
        ),
      );
    }
  }

  if (keyStats && (keyStats.mode & 0o004) !== 0) {
    findings.push(
      finding(
        "own-certificate-key-permissions",
        "warn",
        `Every user of this server can read the private key in ${configured.keyFile}.`,
        `Keep it to its owner: chmod 600 ${fileOf(configured.keyFile, cwd)}. The ingress reads it as root.`,
      ),
    );
  }

  const protocol = String(settings.get("HTTP_PROTOCOL") || "")
    .trim()
    .toLowerCase();

  if (protocol !== "https") {
    findings.push(
      finding(
        "own-certificate-http-protocol",
        "warn",
        `${CERTIFICATE_SETTING} serves HOST over HTTPS, but HTTP_PROTOCOL in ${CONFIG_FILE} is ${protocol || "empty"}: OneUptime builds http:// links, and keeps sign-in cookies off HTTPS.`,
        `Set HTTP_PROTOCOL=https in ${CONFIG_FILE}.${then}`,
      ),
    );
  }

  return findings;
};

module.exports = {
  CERTS_FOLDER,
  DOCS_URL,
  fileOf,
  ownCertificateFindings,
};

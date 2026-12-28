"use strict";

/*
 * YOUR OWN CERTIFICATE AUTHORITY, ON DOCKER COMPOSE (#12974).
 *
 * An SMTP relay, an SSO provider, a webhook, a monitored site or a
 * TLS-inspecting proxy whose certificate an authority of your own signed:
 * TRUSTED_CA_CERTIFICATES_FILE in config.env names a PEM file of those
 * authorities, on this server, from the OneUptime folder unless it starts
 * with /. docker-compose.base.yml mounts it read-only in the app, the
 * ingress, both probes and the global Runner at CONTAINER_PATH, and points
 * NODE_EXTRA_CA_CERTS at it; the probes hand it to their browsers too.
 *
 * Before, OneUptime's own advice - npm run doctor's and Admin Health's - was
 * NODE_EXTRA_CA_CERTS=/path/to/ca.pem in config.env, which Docker Compose
 * passes to no container and which names a path on the host besides; and
 * NODE_TLS_REJECT_UNAUTHORIZED=0 in config.env, which it flagged, reached no
 * container either. Operators who followed it ended where they started.
 *
 * npm start checks the file before Docker Compose mounts it - Docker refuses
 * to start a container whose file is missing, in words that name no setting
 * - and npm run doctor says the same:
 *
 *   - it stops when the file is missing, is not a file, or holds no
 *     certificate in PEM form;
 *   - it warns when one of the certificates has expired or expires within
 *     EXPIRY_WARN_DAYS, when the file holds a private key, which every
 *     container would then get, and when not every user of this server can
 *     read it: the app, the global Runner and synthetic monitors' scripts
 *     run as users of their own in their containers;
 *   - it says how many certificate authorities OneUptime trusts, and when
 *     the first of them expires.
 *
 * And it says NODE_TLS_REJECT_UNAUTHORIZED and NODE_EXTRA_CA_CERTS have no
 * effect in config.env, naming TRUSTED_CA_CERTIFICATES_FILE instead.
 *
 * Node.js reads the file once, as it starts. npm start recreates a container
 * when its settings change, not when the file does: a file changed in place
 * takes npm stop, then npm start.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { X509Certificate } = require("crypto");

const CONFIG_FILE = "config.env";
const SETTING = "TRUSTED_CA_CERTIFICATES_FILE";

// Where docker-compose.base.yml mounts it, and where NODE_EXTRA_CA_CERTS points.
const CONTAINER_PATH = "/etc/oneuptime/trusted-ca-certificates.pem";

const DOCS_URL =
  "https://oneuptime.com/docs/installation/docker-compose#trust-your-own-certificate-authority";

const EXPIRY_WARN_DAYS = 30;

/*
 * The id of a certificate authority that expired or expires soon: the
 * server's for the same, in OneUptime Health (#12974, #12821).
 */
const EXPIRY_ID = "trusted-ca-certificate-expiry";
const MILLISECONDS_IN_A_DAY = 24 * 60 * 60 * 1000;

// Each certificate of a PEM file, as OpenSSL finds them.
const PEM_CERTIFICATE =
  /-----BEGIN CERTIFICATE-----[A-Za-z0-9+/=\s]+?-----END CERTIFICATE-----/g;
const PEM_PRIVATE_KEY = /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/;

/*
 * A finding, with the stable id npm run doctor --json names it by (#12821):
 * `identity` is the id, or { id, component } where a run can have more
 * than one, told apart by what each is about.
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

// "CN=Example Root CA\nO=Example" as "CN=Example Root CA, O=Example".
const nameOf = (certificate) => {
  return String(certificate.subject || "")
    .split("\n")
    .map((part) => {
      return part.trim();
    })
    .filter(Boolean)
    .join(", ");
};

const dayOf = (date) => {
  return date.toISOString().slice(0, 10);
};

/*
 * The file TRUSTED_CA_CERTIFICATES_FILE names, as Docker Compose finds it:
 * from the OneUptime folder, or from the home folder after ~/. null when it
 * names none.
 */
const trustedCaFileOf = (settings, cwd) => {
  const value = String(settings.get(SETTING) || "").trim();

  if (!value) {
    return null;
  }

  if (value === "~" || value.startsWith("~/")) {
    return path.join(os.homedir(), value.slice(1));
  }

  return path.resolve(cwd, value);
};

/*
 * The certificates of a PEM text, and how many blocks marked as one are not
 * a certificate.
 */
const certificatesOf = (pem) => {
  const certificates = [];
  let unreadable = 0;

  for (const block of String(pem).match(PEM_CERTIFICATE) || []) {
    try {
      certificates.push(new X509Certificate(block));
    } catch (error) {
      unreadable++;
    }
  }

  return { certificates: certificates, unreadable: unreadable };
};

/*
 * The file TRUSTED_CA_CERTIFICATES_FILE names: [] when config.env names
 * none. Levels are npm start's: "stop", "warn" and "ok".
 */
const trustedCaFileFindings = (given) => {
  const settings = given.settings;
  const value = String(settings.get(SETTING) || "").trim();

  if (!value) {
    return [];
  }

  const fileSystem = given.fileSystem || fs;
  const now = given.now || new Date();
  const file = trustedCaFileOf(settings, given.cwd);
  const named = `${SETTING}=${value} in ${CONFIG_FILE}`;
  let stats;

  try {
    stats = fileSystem.statSync(file);
  } catch (error) {
    return [
      finding(
        error && error.code === "ENOENT"
          ? "trusted-ca-file-missing"
          : "trusted-ca-file-inaccessible",
        "stop",
        `${named} names ${file}, which ${error && error.code === "ENOENT" ? "does not exist" : `cannot be read (${(error && error.code) || error})`}: Docker Compose would not start OneUptime's containers.`,
        `Put the PEM file of your certificate authorities at ${file}, or set ${SETTING} to where it is, or empty, in ${CONFIG_FILE}. Then run npm start. See ${DOCS_URL}`,
      ),
    ];
  }

  if (!stats.isFile()) {
    return [
      finding(
        "trusted-ca-file-not-a-file",
        "stop",
        `${named} names ${file}, which is not a file.`,
        `Set ${SETTING} to the PEM file of your certificate authorities itself, then run npm start. See ${DOCS_URL}`,
      ),
    ];
  }

  let pem;

  try {
    pem = fileSystem.readFileSync(file, "utf8");
  } catch (error) {
    // Docker, which mounts it, may still read it: never a reason to stop.
    return [
      finding(
        "trusted-ca-file-unreadable",
        "warn",
        `${named} names ${file}, which this user cannot read (${(error && error.code) || error}), so it was not checked.`,
        `Make it readable by everyone (chmod 644 ${file}): certificate authorities' certificates are public.`,
      ),
    ];
  }

  const parsed = certificatesOf(pem);

  if (parsed.certificates.length === 0) {
    return [
      finding(
        "trusted-ca-file-no-certificate",
        "stop",
        `${named} names ${file}, which holds no certificate in PEM form (-----BEGIN CERTIFICATE-----), so OneUptime would trust nothing more.`,
        `Put your certificate authorities' certificates in it as PEM. One in DER form converts with: openssl x509 -inform der -in ca.crt -out ca.pem. Then run npm start. See ${DOCS_URL}`,
      ),
    ];
  }

  const findings = [];

  if (parsed.unreadable > 0) {
    findings.push(
      finding(
        "trusted-ca-file-invalid-certificates",
        "warn",
        `${file} holds ${parsed.unreadable} block${parsed.unreadable === 1 ? "" : "s"} marked as a certificate that ${parsed.unreadable === 1 ? "is not one" : "are not certificates"}: OneUptime trusts the ${parsed.certificates.length} it can read.`,
        `Check what was copied into ${file}: openssl crl2pkcs7 -nocrl -certfile ${file} | openssl pkcs7 -print_certs -noout lists what it holds.`,
      ),
    );
  }

  for (const certificate of parsed.certificates) {
    const expiresAt = new Date(certificate.validTo);
    const days = Math.floor(
      (expiresAt.getTime() - now.getTime()) / MILLISECONDS_IN_A_DAY,
    );

    if (days < 0) {
      findings.push(
        finding(
          { id: EXPIRY_ID, component: nameOf(certificate) },
          "warn",
          `${nameOf(certificate)}, a certificate authority in ${file}, expired on ${dayOf(expiresAt)}: OneUptime refuses the servers it signed.`,
          `Put its renewed certificate in ${file}, then restart OneUptime: npm stop, then npm start.`,
        ),
      );
    } else if (days <= EXPIRY_WARN_DAYS) {
      findings.push(
        finding(
          { id: EXPIRY_ID, component: nameOf(certificate) },
          "warn",
          `${nameOf(certificate)}, a certificate authority in ${file}, expires on ${dayOf(expiresAt)}, in ${days} day${days === 1 ? "" : "s"}: OneUptime then refuses the servers it signed.`,
          `Put its renewed certificate in ${file} before then, and restart OneUptime: npm stop, then npm start.`,
        ),
      );
    }
  }

  if (PEM_PRIVATE_KEY.test(pem)) {
    findings.push(
      finding(
        "trusted-ca-file-private-key",
        "warn",
        `${file} holds a private key besides certificates, and every OneUptime container ${SETTING} reaches can read it.`,
        `Keep only the certificate authorities' certificates in ${file}, and the key elsewhere. Then restart OneUptime: npm stop, then npm start.`,
      ),
    );
  }

  if ((stats.mode & 0o004) === 0) {
    findings.push(
      finding(
        "trusted-ca-file-permissions",
        "warn",
        `${file} is not readable by every user of this server, and OneUptime's containers run as users of their own: the app, the global Runner and synthetic monitors' scripts would not trust its certificate authorities.`,
        `Make it readable by everyone: chmod 644 ${file}. Certificate authorities' certificates are public. Then restart OneUptime: npm stop, then npm start.`,
      ),
    );
  }

  const soonest = parsed.certificates
    .map((certificate) => {
      return new Date(certificate.validTo);
    })
    .sort((a, b) => {
      return a.getTime() - b.getTime();
    })[0];

  findings.push(
    finding(
      "trusted-ca-file-valid",
      "ok",
      `OneUptime trusts ${parsed.certificates.length} certificate authorit${parsed.certificates.length === 1 ? "y" : "ies"} of your own, from ${file} (${SETTING}); the first to expire does on ${dayOf(soonest)}.`,
    ),
  );

  return findings;
};

/*
 * Pure: NODE_TLS_REJECT_UNAUTHORIZED and NODE_EXTRA_CA_CERTS in config.env,
 * which Docker Compose passes to no container. Levels as npm run doctor's
 * day2ConfigFindings had them.
 */
const tlsSettingInConfigFindings = (settings) => {
  const findings = [];
  const rejectUnauthorized = String(
    settings.get("NODE_TLS_REJECT_UNAUTHORIZED") || "",
  ).trim();
  const extraCaCerts = String(settings.get("NODE_EXTRA_CA_CERTS") || "").trim();

  if (rejectUnauthorized === "0") {
    findings.push(
      finding(
        "insecure-tls-bypass",
        "warn",
        `NODE_TLS_REJECT_UNAUTHORIZED=0 in ${CONFIG_FILE} has no effect: Docker Compose passes it to no OneUptime container, so they still verify every certificate. Set anywhere else, it turns TLS certificate verification off for every outbound HTTPS request (webhooks, SSO, email, cloud APIs and monitors).`,
        `Delete NODE_TLS_REJECT_UNAUTHORIZED from ${CONFIG_FILE}. To trust your own certificate authority, put its PEM file on this server and name it in ${SETTING} in ${CONFIG_FILE}, then run npm start. See ${DOCS_URL}`,
      ),
    );
  }

  if (extraCaCerts) {
    findings.push(
      finding(
        "node-extra-ca-certs-in-config",
        "warn",
        `NODE_EXTRA_CA_CERTS=${extraCaCerts} in ${CONFIG_FILE} has no effect: Docker Compose passes it to no OneUptime container, and ${extraCaCerts} is a path on this server, which they do not have.`,
        `Rename NODE_EXTRA_CA_CERTS to ${SETTING} in ${CONFIG_FILE}, then run npm start: Docker Compose mounts the file in each OneUptime container and points NODE_EXTRA_CA_CERTS at it. See ${DOCS_URL}`,
      ),
    );
  }

  return findings;
};

module.exports = {
  CONTAINER_PATH,
  DOCS_URL,
  EXPIRY_WARN_DAYS,
  SETTING,
  certificatesOf,
  tlsSettingInConfigFindings,
  trustedCaFileFindings,
  trustedCaFileOf,
};

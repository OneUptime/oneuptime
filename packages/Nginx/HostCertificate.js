"use strict";

/*
 * YOUR OWN CERTIFICATE FOR HOST (#12971)
 *
 * A certificate you already have for the name people open OneUptime at -
 * from your own certificate authority, a wildcard, or one you bought - and
 * its private key: SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE. The
 * ingress serves HOST over HTTPS with them, where PROVISION_SSL=true serves
 * the certificate Let's Encrypt issues, and nothing orders one for HOST
 * from Let's Encrypt (the app's CoreSSL job skips while they are set).
 * Before, serving one PEM file took a second TLS-terminating proxy in
 * front, with every "behind a proxy" setting that has to agree with it.
 *
 * WHERE THE FILES ARE
 *
 *   - Docker Compose mounts the certs folder beside config.env, read-only,
 *     at CERTS_FOLDER (docker-compose.base.yml). A path in config.env that
 *     does not start with "/" is read from the folder config.env is in, as
 *     Docker Compose reads it, so ./certs/oneuptime.crt is
 *     /etc/oneuptime/certs/oneuptime.crt here. The folder is mounted rather
 *     than the files, so a certificate renewed by renaming a new file over
 *     the old one is seen too.
 *   - The Helm chart mounts ssl.certificate.existingSecret, a
 *     kubernetes.io/tls Secret, at /etc/oneuptime/host-certificate, and names
 *     its tls.crt and tls.key by paths that start with "/". The kubelet
 *     updates a mounted Secret when its contents change.
 *
 * WHAT IS CHECKED (findingsOf)
 *
 * As npm start checks the files before Docker Compose starts
 * (Scripts/Install/OwnCertificate.js, which requires this), and as an
 * uploaded certificate of a custom domain is checked (Common's
 * UploadedCertificate.assertServable, which this cannot import):
 *   - both are set, are files, can be read, and are no larger than 1 MB;
 *   - the first holds certificates in PEM form, HOST's first;
 *   - it is valid now, and one of its names covers HOST's name: a wildcard
 *     as browsers read it, an IP address only by an IP address name;
 *   - the second holds a private key in PEM form without a passphrase,
 *     which nginx cannot type, and it is the key of the first certificate.
 *     The key of a later one means the chain is in the wrong order.
 * Each finding that stops the pair from being served says so with "stop";
 * one that expires within EXPIRY_WARN_DAYS is a "warn"; a pair that passes,
 * "ok".
 *
 * WHAT THE INGRESS DOES WITH IT (install)
 *
 * A pair that passes is copied into ServerCerts as <HOST's name>.crt and
 * .key, where nginx's server for HOST reads them (envsubst-on-templates.sh),
 * whenever their bytes changed: the caller reloads nginx then. One that does
 * not pass is not copied, so nginx keeps serving what it has - the pair it
 * was given before, or the ingress's temporary certificate - and the caller
 * says why in the ingress's log. The ingress image does this with the Rust
 * port of this file (rust/crates/ou-ingress/src/host_certificate.rs): run.sh
 * copies the pair once before nginx starts (`oneuptime-ingress
 * host-certificate --install`), and the certificate sidecar every minute
 * after that. `--check` prints a line for each finding, LEVEL|ID|MESSAGE|FIX,
 * which diagnose.sh reports; in a gateway image from before the port, it
 * runs `node HostCertificate.js --check`, that image's copy of this file.
 *
 * This copy is what npm start requires (Scripts/Install/OwnCertificate.js):
 * plain Node.js with nothing of Common, and no syntax newer than Node.js 12,
 * as npm start's scripts. It never logs what either file holds.
 */

const crypto = require("crypto");
const fs = require("fs");
const net = require("net");
const path = require("path");

const CERTIFICATE_SETTING = "SSL_CERTIFICATE_FILE";
const KEY_SETTING = "SSL_CERTIFICATE_KEY_FILE";

/*
 * In the ingress: the folder a path config.env names without a leading "/"
 * is read from, and the certs folder Docker Compose mounts in it.
 */
const CONFIG_FOLDER = "/etc/oneuptime";
const CERTS_FOLDER = "/etc/oneuptime/certs";

// Where the Helm chart mounts ssl.certificate.existingSecret (templates/nginx.yaml).
const HELM_SECRET_FOLDER = "/etc/oneuptime/host-certificate";

// The folder of HOST's certificate under nginx's, as default.conf.template names it.
const SERVER_CERTS_FOLDER = "ServerCerts";

// A certificate, its chain and its key are a few kilobytes.
const MAXIMUM_FILE_BYTES = 1024 * 1024;

// As Admin Health warns of the certificate people get (SERVED_CERTIFICATE_WARNING_DAYS).
const EXPIRY_WARN_DAYS = 14;
const MILLISECONDS_IN_A_DAY = 24 * 60 * 60 * 1000;

const CERTIFICATE_FILE_MODE = 0o644;
const PRIVATE_KEY_FILE_MODE = 0o600;

// Each certificate of a PEM text, as OpenSSL finds them.
const PEM_CERTIFICATE =
  /-----BEGIN CERTIFICATE-----[A-Za-z0-9+/=\s]+?-----END CERTIFICATE-----/g;
const PEM_PRIVATE_KEY = /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/;

// A key in PEM that only a passphrase opens, as UploadedCertificate reads it.
const ENCRYPTED_KEY_MARKERS = [
  "-----BEGIN ENCRYPTED PRIVATE KEY-----",
  "Proc-Type: 4,ENCRYPTED",
];
const PASSPHRASE_ERROR_CODES = [
  "ERR_MISSING_PASSPHRASE",
  "ERR_OSSL_CRYPTO_INTERRUPTED_OR_CANCELLED",
  "ERR_OSSL_BAD_DECRYPT",
];

/*
 * A name HOST's certificate files can have: a domain name, or an IP
 * address, an IPv6 one with or without its brackets. Never a path.
 */
const HOST_FILE_NAME =
  /^(?:[a-z0-9_-]+(?:\.[a-z0-9_-]+)*|\[[0-9a-f:.]+\]|[0-9a-f:.]+)$/;

// The two settings as written, trimmed, or null when neither is set.
const settingsOf = (env) => {
  const certificateFile = String(
    (env && env[CERTIFICATE_SETTING]) || "",
  ).trim();
  const keyFile = String((env && env[KEY_SETTING]) || "").trim();

  if (!certificateFile && !keyFile) {
    return null;
  }

  return { certificateFile: certificateFile, keyFile: keyFile };
};

/*
 * HOST without its port, in lower case: the name run.sh's PRIMARY_DOMAIN
 * gives HOST's certificate files. An IPv6 address in brackets keeps them,
 * one without has no port, and a name or an IPv4 address loses what
 * follows its ":".
 */
const hostnameOf = (host) => {
  const value = String(host || "")
    .trim()
    .toLowerCase();

  if (!value) {
    return "";
  }

  if (value.charAt(0) === "[") {
    const end = value.indexOf("]");

    return end === -1 ? value : value.slice(0, end + 1);
  }

  if (value.split(":").length > 2) {
    return value;
  }

  const colon = value.lastIndexOf(":");

  return colon === -1 ? value : value.slice(0, colon);
};

// Where the ingress reads a path a setting names (see above).
const pathInIngress = (value) => {
  return path.posix.isAbsolute(value)
    ? path.posix.normalize(value)
    : path.posix.join(CONFIG_FOLDER, value);
};

// Whether `file` is inside `folder`, and not the folder itself.
const isInside = (folder, file, pathModule) => {
  const paths = pathModule || path;
  const relative = paths.relative(folder, file);

  return (
    relative !== "" &&
    relative !== ".." &&
    !relative.startsWith(`..${paths.sep}`) &&
    !paths.isAbsolute(relative)
  );
};

const dayOf = (date) => {
  return date.toISOString().slice(0, 10);
};

const plural = (count, singular, several) => {
  return `${count} ${count === 1 ? singular : several}`;
};

// The names a certificate covers: its subject alternative names, else its common name.
const namesOf = (certificate) => {
  const names = String(certificate.subjectAltName || "")
    .split(",")
    .map((part) => {
      return part.trim();
    })
    .filter((part) => {
      return /^(DNS|IP Address):/.test(part);
    })
    .map((part) => {
      return part.slice(part.indexOf(":") + 1).trim();
    });

  if (names.length > 0) {
    return names;
  }

  const commonName = /(?:^|\n)CN=([^\n]*)/.exec(
    String(certificate.subject || ""),
  );

  return commonName && commonName[1].trim() ? [commonName[1].trim()] : [];
};

// Who issued a certificate, as it names its issuer: its organization, else its common name.
const issuerOf = (certificate) => {
  const issuer = String(certificate.issuer || "");
  const organization = /(?:^|\n)O=([^\n]*)/.exec(issuer);
  const commonName = /(?:^|\n)CN=([^\n]*)/.exec(issuer);

  return (
    (organization && organization[1].trim()) ||
    (commonName && commonName[1].trim()) ||
    "an unnamed issuer"
  );
};

/*
 * Whether a certificate covers HOST's name, as a browser checks it: a name
 * against its DNS names, wildcards included (*.example.com covers
 * oneuptime.example.com, not example.com or a.oneuptime.example.com), and
 * an IP address against its IP address names.
 */
const covers = (certificate, hostname) => {
  const bare = hostname.replace(/^\[(.*)\]$/, "$1");

  try {
    return net.isIP(bare)
      ? certificate.checkIP(bare) !== undefined
      : certificate.checkHost(bare) !== undefined;
  } catch (error) {
    return false;
  }
};

const finding = (id, level, message) => {
  return { id: id, level: level, message: message };
};

/*
 * Pure: what the certificate and key files hold, for HOST's name. `files`
 * says each file as its reader knows it: { certificate, key }.
 */
const findingsOfPair = (given) => {
  const files = given.files;
  const hostname = given.hostname;
  const now = given.now || new Date();

  if (typeof crypto.X509Certificate !== "function") {
    return [
      finding(
        "own-certificate-unchecked",
        "warn",
        `This Node.js, ${process.version}, cannot read certificates, so ${files.certificate} and ${files.key} were not checked.`,
      ),
    ];
  }

  const findings = [];
  const blocks =
    String(given.certificatePem || "").match(PEM_CERTIFICATE) || [];
  const certificates = [];
  let unreadable = 0;

  for (const block of blocks) {
    try {
      certificates.push(new crypto.X509Certificate(block));
    } catch (error) {
      unreadable++;
    }
  }

  const certificate =
    blocks.length > 0 && unreadable === 0 ? certificates[0] : null;

  if (blocks.length === 0) {
    findings.push(
      finding(
        "own-certificate-no-certificate",
        "stop",
        `${files.certificate} (${CERTIFICATE_SETTING}) holds no certificate in PEM form (-----BEGIN CERTIFICATE-----).`,
      ),
    );
  } else if (unreadable > 0) {
    findings.push(
      finding(
        "own-certificate-unreadable",
        "stop",
        `${files.certificate} (${CERTIFICATE_SETTING}) holds ${plural(unreadable, "block", "blocks")} marked as a certificate that cannot be read as one.`,
      ),
    );
  }

  if (certificate) {
    const validFrom = new Date(certificate.validFrom);
    const validTo = new Date(certificate.validTo);

    if (!Number.isNaN(validTo.getTime()) && validTo <= now) {
      findings.push(
        finding(
          "own-certificate-expired",
          "stop",
          `The certificate in ${files.certificate} expired on ${dayOf(validTo)}, so browsers refuse it.`,
        ),
      );
    } else if (!Number.isNaN(validFrom.getTime()) && validFrom > now) {
      findings.push(
        finding(
          "own-certificate-not-yet-valid",
          "stop",
          `The certificate in ${files.certificate} is valid only from ${dayOf(validFrom)}, so browsers refuse it until then.`,
        ),
      );
    }

    if (hostname && !covers(certificate, hostname)) {
      const names = namesOf(certificate);

      findings.push(
        finding(
          "own-certificate-wrong-name",
          "stop",
          `The certificate in ${files.certificate} is for ${names.length > 0 ? names.join(", ") : "no name"}, which does not cover ${hostname}, HOST's name, so browsers refuse it.`,
        ),
      );
    }
  }

  const keyText = String(given.keyPem || "");
  let key = null;

  if (
    ENCRYPTED_KEY_MARKERS.some((marker) => {
      return keyText.indexOf(marker) !== -1;
    })
  ) {
    findings.push(
      finding(
        "own-certificate-key-passphrase",
        "stop",
        `The private key in ${files.key} (${KEY_SETTING}) needs a passphrase, which nginx cannot type.`,
      ),
    );
  } else if (!PEM_PRIVATE_KEY.test(keyText)) {
    findings.push(
      finding(
        "own-certificate-no-key",
        "stop",
        `${files.key} (${KEY_SETTING}) holds no private key in PEM form (-----BEGIN PRIVATE KEY-----).`,
      ),
    );
  } else {
    try {
      key = crypto.createPrivateKey({ key: keyText, format: "pem" });
    } catch (error) {
      const code = error && error.code;

      findings.push(
        typeof code === "string" && PASSPHRASE_ERROR_CODES.indexOf(code) !== -1
          ? finding(
              "own-certificate-key-passphrase",
              "stop",
              `The private key in ${files.key} (${KEY_SETTING}) needs a passphrase, which nginx cannot type.`,
            )
          : finding(
              "own-certificate-key-unreadable",
              "stop",
              `${files.key} (${KEY_SETTING}) cannot be read as a private key.`,
            ),
      );
    }
  }

  if (certificate && key) {
    const isPair = (candidate) => {
      try {
        return candidate.checkPrivateKey(key);
      } catch (error) {
        return false;
      }
    };

    if (!isPair(certificate)) {
      findings.push(
        certificates.slice(1).some(isPair)
          ? finding(
              "own-certificate-not-first",
              "stop",
              `The private key in ${files.key} belongs to a certificate after the first one in ${files.certificate}, and nginx serves the first: HOST's certificate has to come first, then its chain.`,
            )
          : finding(
              "own-certificate-key-mismatch",
              "stop",
              `The private key in ${files.key} is not the key of the certificate in ${files.certificate}, so nginx cannot serve them.`,
            ),
      );
    }
  }

  if (
    certificate &&
    !findings.some((entry) => {
      return entry.level === "stop";
    })
  ) {
    const expiresAt = new Date(certificate.validTo);
    const days = Math.floor(
      (expiresAt.getTime() - now.getTime()) / MILLISECONDS_IN_A_DAY,
    );

    if (days <= EXPIRY_WARN_DAYS) {
      findings.push(
        finding(
          "own-certificate-expiring",
          "warn",
          `The certificate in ${files.certificate} expires on ${dayOf(expiresAt)}, in ${plural(Math.max(days, 0), "day", "days")}.`,
        ),
      );
    }

    findings.push(
      finding(
        "own-certificate-valid",
        "ok",
        `HOST (${hostname}) is served with the certificate in ${files.certificate}, issued by ${issuerOf(certificate)} for ${namesOf(certificate).join(", ") || "no name"}; it expires on ${dayOf(expiresAt)}.`,
      ),
    );
  }

  return findings;
};

/*
 * A file a setting names, read: { text } or { finding } that says why it
 * could not be. `shownAs` is the file as its reader knows it.
 */
const readSettingFile = (given) => {
  const fileSystem = given.fileSystem || fs;
  const named = `${given.setting} names ${given.shownAs}`;
  let stats;

  try {
    stats = fileSystem.statSync(given.file);
  } catch (error) {
    const code = error && error.code;

    return {
      finding:
        code === "ENOENT" || code === "ENOTDIR"
          ? finding(
              "own-certificate-file-missing",
              "stop",
              `${named}, which does not exist.`,
            )
          : finding(
              "own-certificate-file-unreadable",
              "stop",
              `${named}, which cannot be read (${code || error}).`,
            ),
    };
  }

  if (!stats.isFile()) {
    return {
      finding: finding(
        "own-certificate-not-a-file",
        "stop",
        `${named}, which is not a file.`,
      ),
    };
  }

  if (stats.size > MAXIMUM_FILE_BYTES) {
    return {
      finding: finding(
        "own-certificate-file-too-large",
        "stop",
        `${named}, which is larger than 1 MB: no certificate or key is.`,
      ),
    };
  }

  try {
    return { text: fileSystem.readFileSync(given.file, "utf8") };
  } catch (error) {
    return {
      finding: finding(
        "own-certificate-file-unreadable",
        "stop",
        `${named}, which cannot be read (${(error && error.code) || error}).`,
      ),
    };
  }
};

/*
 * The pair the settings name, read and checked as the ingress finds it:
 * null when neither setting is set. Otherwise { hostname, certificateFile,
 * keyFile, findings, certificatePem, keyPem, expiresAt }, where the PEM
 * texts are there only when nothing stops the pair from being served.
 */
const readInIngress = (given) => {
  const env = given.env || process.env;
  const settings = settingsOf(env);

  if (!settings) {
    return null;
  }

  const hostname = hostnameOf(env.HOST);
  const result = {
    hostname: hostname,
    certificateFile: settings.certificateFile
      ? pathInIngress(settings.certificateFile)
      : "",
    keyFile: settings.keyFile ? pathInIngress(settings.keyFile) : "",
    findings: [],
    certificatePem: null,
    keyPem: null,
    expiresAt: null,
  };

  if (!settings.certificateFile || !settings.keyFile) {
    result.findings.push(
      finding(
        "own-certificate-incomplete",
        "stop",
        `${settings.certificateFile ? CERTIFICATE_SETTING : KEY_SETTING} is set and ${settings.certificateFile ? KEY_SETTING : CERTIFICATE_SETTING} is not: the ingress needs both the certificate and its private key.`,
      ),
    );
    return result;
  }

  if (!hostname || !HOST_FILE_NAME.test(hostname)) {
    result.findings.push(
      finding(
        "own-certificate-no-host",
        "stop",
        hostname
          ? `HOST's name, ${hostname}, cannot name the files nginx serves your own certificate from.`
          : "HOST is empty, so there is no name to serve your own certificate for.",
      ),
    );
    return result;
  }

  const files = [
    {
      setting: CERTIFICATE_SETTING,
      value: settings.certificateFile,
      file: result.certificateFile,
    },
    { setting: KEY_SETTING, value: settings.keyFile, file: result.keyFile },
  ];
  const texts = [];

  for (const entry of files) {
    if (
      !path.posix.isAbsolute(entry.value) &&
      !isInside(CERTS_FOLDER, entry.file, path.posix)
    ) {
      result.findings.push(
        finding(
          "own-certificate-outside-certs-folder",
          "stop",
          `${entry.setting}=${entry.value} names a file outside the certs folder beside config.env, the only folder Docker Compose mounts in the ingress.`,
        ),
      );
      continue;
    }

    const read = readSettingFile({
      setting: entry.setting,
      file: entry.file,
      shownAs: entry.file,
      fileSystem: given.fileSystem,
    });

    if (read.finding) {
      result.findings.push(read.finding);
    } else {
      texts.push(read.text);
    }
  }

  if (texts.length < files.length) {
    return result;
  }

  result.findings = findingsOfPair({
    certificatePem: texts[0],
    keyPem: texts[1],
    hostname: hostname,
    now: given.now,
    files: { certificate: result.certificateFile, key: result.keyFile },
  });

  if (
    !result.findings.some((entry) => {
      return entry.level === "stop" || entry.id === "own-certificate-unchecked";
    })
  ) {
    result.certificatePem = texts[0];
    result.keyPem = texts[1];

    try {
      result.expiresAt = new Date(new crypto.X509Certificate(texts[0]).validTo);
    } catch (error) {
      result.expiresAt = null;
    }
  }

  return result;
};

/*
 * What to do about each finding, for the reader of `where`: the files the
 * settings name, or the Secret the chart mounts.
 */
const fixOf = (id, where) => {
  const files = where.files;

  switch (id) {
    case "own-certificate-incomplete":
      return `Set both ${CERTIFICATE_SETTING} and ${KEY_SETTING}, or neither.`;
    case "own-certificate-no-host":
      return "Set HOST to the name people open OneUptime at, which the certificate covers.";
    case "own-certificate-outside-certs-folder":
      return "Copy the file into the certs folder beside config.env, and name it as ./certs/<file name>.";
    case "own-certificate-file-missing":
    case "own-certificate-not-a-file":
    case "own-certificate-file-unreadable":
    case "own-certificate-file-too-large":
      return `Put HOST's certificate, followed by its chain, and its private key in ${files}, each in PEM form.`;
    case "own-certificate-no-certificate":
    case "own-certificate-unreadable":
      return `Put HOST's certificate in PEM form, followed by its chain, in ${files}. One in DER form converts with openssl x509 -inform der -in cert.der -out cert.pem; a .pfx file with openssl pkcs12 -in cert.pfx -nokeys -out cert.pem.`;
    case "own-certificate-no-key":
    case "own-certificate-key-unreadable":
      return `Put the certificate's private key in PEM form in ${files}. A .pfx file gives it with openssl pkcs12 -in cert.pfx -nocerts -nodes -out key.pem.`;
    case "own-certificate-key-passphrase":
      return `Write the key without its passphrase, with openssl pkey -in key.pem -out key-without-passphrase.pem, and put that in ${files}.`;
    case "own-certificate-key-mismatch":
      return `Put the key the certificate was issued with in ${files}: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key.`;
    case "own-certificate-not-first":
      return `Put HOST's certificate first in ${files}, then the certificates of the authorities that issued it.`;
    case "own-certificate-wrong-name":
      return `Put a certificate whose names cover HOST in ${files}, or set HOST to one of its names. A wildcard covers one level: *.example.com covers oneuptime.example.com.`;
    case "own-certificate-expired":
    case "own-certificate-not-yet-valid":
    case "own-certificate-expiring":
      return `Put the renewed certificate and its key in ${files}: the ingress serves them within a minute or two, with no restart.`;
    default:
      return "";
  }
};

// Where a finding is fixed, said for the settings as they are given.
const whereOf = (env) => {
  const settings = settingsOf(env) || { certificateFile: "", keyFile: "" };

  return {
    files:
      settings.certificateFile.indexOf(`${HELM_SECRET_FOLDER}/`) === 0
        ? "the Secret ssl.certificate.existingSecret names (kubectl create secret tls <name> --cert=cert.pem --key=key.pem --dry-run=client -o yaml | kubectl apply -f -)"
        : `the files ${CERTIFICATE_SETTING} and ${KEY_SETTING} name`,
  };
};

// Writes a file whole or not at all: a temporary file beside it, renamed over it.
const writeAtomically = (file, content, mode, fileSystem) => {
  const temporary = path.join(
    path.dirname(file),
    `.${path.basename(file)}.${process.pid}.${crypto.randomBytes(6).toString("hex")}.tmp`,
  );

  try {
    fileSystem.writeFileSync(temporary, content, {
      encoding: "utf8",
      mode: mode,
    });
    fileSystem.chmodSync(temporary, mode);
    fileSystem.renameSync(temporary, file);
  } catch (error) {
    try {
      fileSystem.unlinkSync(temporary);
    } catch (ignored) {
      // Never written.
    }
    throw error;
  }
};

// Writes a file when its bytes changed: whether it did.
const writeIfChanged = (file, content, mode, fileSystem) => {
  let existing = null;

  try {
    existing = fileSystem.readFileSync(file, "utf8");
  } catch (error) {
    // Not there yet.
  }

  if (existing === content) {
    return false;
  }

  writeAtomically(file, content, mode, fileSystem);

  return true;
};

/*
 * `--install`: the pair copied into ServerCerts under nginx's certificates'
 * folder when it passes. { installed, changed, read }: installed false when
 * it is not set or does not pass.
 */
const install = (given) => {
  const fileSystem = given.fileSystem || fs;
  const read = readInIngress(given);

  if (!read || !read.certificatePem || !read.keyPem) {
    return { installed: false, changed: false, read: read };
  }

  const folder = path.join(given.certificatesDirectory, SERVER_CERTS_FOLDER);

  fileSystem.mkdirSync(folder, { recursive: true });

  const wroteCertificate = writeIfChanged(
    path.join(folder, `${read.hostname}.crt`),
    read.certificatePem,
    CERTIFICATE_FILE_MODE,
    fileSystem,
  );
  const wroteKey = writeIfChanged(
    path.join(folder, `${read.hostname}.key`),
    read.keyPem,
    PRIVATE_KEY_FILE_MODE,
    fileSystem,
  );

  return {
    installed: true,
    changed: wroteCertificate || wroteKey,
    read: read,
  };
};

// One line of `--check`: LEVEL|ID|MESSAGE|FIX, with no "|" inside.
const checkLine = (entry, where) => {
  const clean = (text) => {
    return String(text || "")
      .replace(/[|\s]+/g, " ")
      .trim();
  };

  return [
    entry.level,
    entry.id,
    clean(entry.message),
    clean(entry.level === "ok" ? "" : fixOf(entry.id, where)),
  ].join("|");
};

const main = (argv) => {
  const env = process.env;

  if (argv.indexOf("--check") !== -1) {
    const read = readInIngress({ env: env });

    if (!read) {
      process.stdout.write(
        `none|own-certificate-not-set|${CERTIFICATE_SETTING} and ${KEY_SETTING} are not set: HOST is served with no certificate of your own.|\n`,
      );
      return 0;
    }

    for (const entry of read.findings) {
      process.stdout.write(`${checkLine(entry, whereOf(env))}\n`);
    }

    return 0;
  }

  if (argv.indexOf("--install") !== -1) {
    const directory = argv[argv.indexOf("--install") + 1] || "/etc/nginx/certs";
    let installed;

    try {
      installed = install({ env: env, certificatesDirectory: directory });
    } catch (error) {
      process.stderr.write(
        `[ingress] Could not copy your own certificate for HOST to disk: ${error && error.message ? error.message : error}.\n`,
      );
      return 0;
    }

    if (!installed.read) {
      return 0;
    }

    if (installed.installed) {
      for (const entry of installed.read.findings) {
        process.stdout.write(`[ingress] ${entry.message}\n`);
      }
      return 0;
    }

    for (const entry of installed.read.findings) {
      process.stderr.write(
        `[ingress] Not serving your own certificate for HOST: ${entry.message} ${fixOf(entry.id, whereOf(env))}\n`,
      );
    }

    return 0;
  }

  process.stderr.write(
    "Usage: node HostCertificate.js --check | --install [certificates folder]\n",
  );

  return 2;
};

if (require.main === module) {
  process.exitCode = main(process.argv.slice(2));
}

module.exports = {
  CERTIFICATE_SETTING,
  CERTS_FOLDER,
  CONFIG_FOLDER,
  EXPIRY_WARN_DAYS,
  HELM_SECRET_FOLDER,
  KEY_SETTING,
  MAXIMUM_FILE_BYTES,
  SERVER_CERTS_FOLDER,
  checkLine,
  covers,
  findingsOfPair,
  fixOf,
  hostnameOf,
  install,
  isInside,
  namesOf,
  pathInIngress,
  readInIngress,
  readSettingFile,
  settingsOf,
  whereOf,
};

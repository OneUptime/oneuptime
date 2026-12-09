"use strict";

/*
 * THE INGRESS'S TLS CERTIFICATES, FROM THE APP (#12140)
 *
 * nginx serves every TLS certificate from files: the primary host's from
 * ServerCerts, and each custom domain's - a status page's, a dashboard's or
 * a form's - from StatusPageCerts, chosen by the TLS server name. This copies
 * them there, as the database sidecar (Index.ts) does. That one reads them
 * from PostgreSQL itself, through Common's data layer, which loads thousands
 * of modules and every database model, holds 400 MB and more, and takes
 * about 20 seconds to be ready. This asks the app for them instead: plain
 * Node.js, nothing of Common, no connection to PostgreSQL.
 *
 * It presents the installation's cluster key, ONEUPTIME_SECRET, as the app's
 * own services do: URI-encoded, in the header alone, to the app's address
 * the ingress proxies to, never HOST, and following no redirect, which would
 * hand the header to wherever it points. Common's ClusterKeyGuard holds it
 * to that (CLUSTER_KEY_ROUTE_TOOL_CALLERS).
 *
 * run.sh starts it first, and starts Index.ts instead, for as long as the
 * container runs, when this exits with FALL_BACK_EXIT_STATUS: when it cannot
 * ask the app.
 *   - At once when ONEUPTIME_SECRET is unset or a value this repository
 *     ships, which the app refuses from every caller. Such an installation's
 *     own services present a key derived from its token signing key, which
 *     only processes that connect to PostgreSQL can load.
 *   - When the app has no route for the certificates, being older than this
 *     ingress, or refuses the key, its ONEUPTIME_SECRET being another, and
 *     still does FIRST_COPY_GRACE_MS after the first copy began. An upgrade
 *     starts the new app and the new ingress at the same time, and the old
 *     app answers until the new one is ready. Once the app has answered,
 *     this never falls back: a refusal is then retried as any failure.
 *
 * WHAT IT COPIES, AND WHEN
 *
 * Two sets, at the times the database sidecar's three jobs copy them:
 *   - the primary host's certificate, every minute, when PROVISION_SSL is
 *     true. nginx is configured for it and reloaded when it changes, as
 *     NginxConfigurator does. When SSL_CERTIFICATE_FILE and
 *     SSL_CERTIFICATE_KEY_FILE are set, it is your own certificate for HOST,
 *     copied from those files instead, and the app is never asked for one
 *     (HostCertificate.js, #12971): a pair that cannot be served is said
 *     once, until it changes, and nginx keeps serving what it has;
 *   - the custom domains' certificates, every fifteen minutes (every minute
 *     in development): each domain's uploaded certificate where its owner
 *     uploaded one, and its Let's Encrypt certificate otherwise. nginx reads
 *     those files as each TLS handshake asks for them, so it needs no reload.
 *
 * The app answers with one JSON object a line, so neither side holds every
 * certificate at once: a certificate, its key and its domain on each line,
 * and on the last one the set's ETag. The next time, this sends the ETag,
 * and when nothing changed the app answers with the last line alone. An
 * answer that ends before its last line counts for nothing. A file is
 * written only when its bytes changed, atomically, and a private key is 0600
 * and owned by the user nginx's workers run as. A domain no longer served
 * keeps its files, as before.
 *
 * READY
 *
 * As the database sidecar's CertificateSync: once nginx runs and each set
 * has been copied once since this process started. Until then a failed copy
 * is tried again after FIRST_COPY_RETRY_MS, and readiness stops waiting
 * FIRST_COPY_GRACE_MS after the first copy began, and says so: an ingress
 * that serves its custom domains late is better than one that never comes
 * up. But not while the app refuses: the database sidecar takes over then.
 * Liveness asks nothing of the app.
 *
 * `node CertificateFetch.js --once` copies each set once and exits.
 */

const { execFile, spawn } = require("child_process");
const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const path = require("path");
const HostCertificate = require("./HostCertificate");

// run.sh starts the database sidecar instead when this exits with it.
const FALL_BACK_EXIT_STATUS = 78;

const PRIMARY_HOST = "primary-host";
const CUSTOM_DOMAINS = "custom-domains";
const SETS = [PRIMARY_HOST, CUSTOM_DOMAINS];

const DESCRIPTIONS = {
  [PRIMARY_HOST]: "the primary host's certificate",
  [CUSTOM_DOMAINS]: "the custom domains' certificates",
};

// The folder of each set under the certificates' folder, as default.conf.template names them.
const FOLDERS = {
  [PRIMARY_HOST]: "ServerCerts",
  [CUSTOM_DOMAINS]: "StatusPageCerts",
};

const FIRST_COPY_RETRY_MS = 15 * 1000;
const FIRST_COPY_GRACE_MS = 5 * 60 * 1000;

const INTERVALS_MS = {
  [PRIMARY_HOST]: 60 * 1000,
  [CUSTOM_DOMAINS]:
    (process.env.ENVIRONMENT === "development" ? 1 : 15) * 60 * 1000,
};

// The longest line the app sends: a certificate chain and its key are a few kilobytes.
const MAXIMUM_LINE_LENGTH = 1024 * 1024;

const CERTIFICATE_FILE_MODE = 0o644;
const PRIVATE_KEY_FILE_MODE = 0o600;
const NGINX_WORKER_USER = "nginx";

/*
 * A domain the files may be named for: lower-case labels of letters, digits,
 * hyphens and underscores, joined by dots. Never a path, nor a hidden file.
 */
const DOMAIN_FILE_NAME = /^[a-z0-9_-]+(?:\.[a-z0-9_-]+)*$/;
const MAXIMUM_DOMAIN_LENGTH = 253;

/*
 * The rule of EnvironmentConfig.isShippedSecretValue, which this script
 * cannot import: unset or blank, "secret", or a "please-change-this"
 * placeholder. The app refuses such a key from every caller. Common's
 * ClusterKeyGuard runs both over the same values, so they never drift apart.
 */
const isShippedSecretValue = (value) => {
  const trimmed = String(value || "").trim();
  return (
    trimmed === "" ||
    trimmed === "secret" ||
    trimmed.indexOf("please-change-this") !== -1
  );
};

/*
 * The cluster key: the contents of the file ONEUPTIME_SECRET_FILE names, when
 * it is set, without the spaces and line breaks around them, as everywhere
 * OneUptime reads it (#12881, Common/Server/Utils/SecretFiles.ts); and
 * ONEUPTIME_SECRET otherwise. A file this cannot read leaves the key unset, so
 * the database sidecar starts, and its own read of the file stops it, saying
 * why. Read in `secret`'s declaration, the one place ClusterKeyGuard lets
 * this script read the key.
 */
const keyFile = String(process.env.ONEUPTIME_SECRET_FILE || "").trim();
const readKey = (file) => {
  try {
    return fs.readFileSync(file, "utf8").trim();
  } catch (error) {
    logError(
      `Cannot read ONEUPTIME_SECRET_FILE, ${file}: ${messageOf(error)}.`,
    );
    return "";
  }
};
const secret = keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || "";
// The app, where nginx proxies to it.
const appHost = process.env.SERVER_APP_HOSTNAME || "app";
const appPort = process.env.APP_PORT || "3002";
const certificatesUrl =
  "http://" + appHost + ":" + appPort + "/api/ingress/certificates";

// The app will never answer this ingress: run.sh starts the database sidecar.
class FallBack extends Error {}

/*
 * The app answered, but not with the certificates: it has no route for them,
 * or refuses this ingress's key.
 */
class Refused extends Error {}

function log(message) {
  process.stdout.write(`[ingress] ${message}\n`);
}

function logError(message) {
  process.stderr.write(`[ingress] ${message}\n`);
}

function messageOf(error) {
  return error instanceof Error ? error.message : String(error);
}

/*
 * Asks the app for a set's certificates: its answer, whose body the caller
 * reads. `etag` is the set's last ETag, or "" for all of it.
 */
async function askTheApp(set, etag) {
  const requestBody = new Blob([JSON.stringify({ set: set, etag: etag })], {
    type: "application/json",
  });

  if (!isShippedSecretValue(secret)) {
    return await fetch(certificatesUrl, {
      method: "POST",
      redirect: "manual",
      headers: { clusterkey: encodeURIComponent(secret) },
      body: requestBody,
    });
  }

  throw new FallBack(
    "ONEUPTIME_SECRET is unset or still a value this repository ships, which the app refuses from every caller",
  );
}

/*
 * What the app says it refused, from an error's JSON answer: in `message`
 * when a check answers itself (Response.sendErrorResponse, as the cluster
 * key's does), in `error` when the route hands the error on to the app's
 * error handler (StartServer's expressErrorHandler).
 */
async function refusalOf(response) {
  try {
    const answer = JSON.parse(await response.text());

    for (const field of ["message", "error"]) {
      if (typeof answer[field] === "string" && answer[field]) {
        return answer[field];
      }
    }

    return "";
  } catch {
    return "";
  }
}

// Each line of an answer, parsed, handed to onLine in order.
async function readLines(response, onLine) {
  if (!response.body) {
    return;
  }

  const decoder = new TextDecoder();
  let pending = "";

  for await (const chunk of response.body) {
    pending += decoder.decode(chunk, { stream: true });

    let newline = pending.indexOf("\n");

    while (newline !== -1) {
      const line = pending.slice(0, newline);

      pending = pending.slice(newline + 1);

      if (line.trim()) {
        await onLine(JSON.parse(line));
      }

      newline = pending.indexOf("\n");
    }

    if (pending.length > MAXIMUM_LINE_LENGTH) {
      throw new Error(
        `a line of the app's answer is longer than ${MAXIMUM_LINE_LENGTH} bytes`,
      );
    }
  }

  pending += decoder.decode();

  if (pending.trim()) {
    await onLine(JSON.parse(pending));
  }
}

// The user and group IDs of a user, from /etc/passwd, or null.
async function idsOf(state, user) {
  if (state.userIds.has(user)) {
    return state.userIds.get(user);
  }

  let ids = null;

  try {
    for (const line of (await fs.promises.readFile(state.passwdPath, "utf8"))
      .split("\n")
      .map((text) => {
        return text.trim();
      })) {
      const parts = line.split(":");

      if (!line.startsWith("#") && parts[0] === user && parts.length >= 4) {
        const uid = Number.parseInt(parts[2], 10);
        const gid = Number.parseInt(parts[3], 10);

        if (Number.isInteger(uid) && Number.isInteger(gid)) {
          ids = { uid: uid, gid: gid };
          break;
        }
      }
    }
  } catch {
    // No /etc/passwd: nobody to give the file to.
  }

  state.userIds.set(user, ids);

  return ids;
}

// A private key belongs to nginx's workers, when this runs as root. Best effort.
async function giveToNginx(state, filePath) {
  if (typeof process.getuid !== "function" || process.getuid() !== 0) {
    return;
  }

  const ids = await idsOf(state, NGINX_WORKER_USER);

  if (!ids) {
    return;
  }

  try {
    await fs.promises.chown(filePath, ids.uid, ids.gid);
  } catch {
    // A container that may not chown keeps the file as it is.
  }
}

// Writes a file whole or not at all: a temporary file beside it, renamed over it.
async function writeAtomically(state, filePath, content, isPrivateKey) {
  const mode = isPrivateKey ? PRIVATE_KEY_FILE_MODE : CERTIFICATE_FILE_MODE;
  const temporaryPath = path.join(
    path.dirname(filePath),
    `.${path.basename(filePath)}.${process.pid}.${crypto.randomBytes(6).toString("hex")}.tmp`,
  );

  try {
    await fs.promises.writeFile(temporaryPath, content, {
      encoding: "utf8",
      mode: mode,
    });
    // Whatever the umask: a private key is exactly 0600.
    await fs.promises.chmod(temporaryPath, mode);

    if (isPrivateKey) {
      await giveToNginx(state, temporaryPath);
    }

    await fs.promises.rename(temporaryPath, filePath);
  } catch (error) {
    await fs.promises.unlink(temporaryPath).catch(() => {
      // Never written.
    });
    throw error;
  }
}

// Writes a file when its bytes changed: whether it did.
async function writeFileIfChanged(state, filePath, content, isPrivateKey) {
  let existing = null;

  try {
    existing = await fs.promises.readFile(filePath, "utf8");
  } catch {
    // Not there yet.
  }

  if (existing === content) {
    if (isPrivateKey) {
      try {
        const stats = await fs.promises.stat(filePath);

        if ((stats.mode & 0o777) !== PRIVATE_KEY_FILE_MODE) {
          await fs.promises.chmod(filePath, PRIVATE_KEY_FILE_MODE);
        }

        await giveToNginx(state, filePath);
      } catch {
        // Kept as it is.
      }
    }

    return false;
  }

  await writeAtomically(state, filePath, content, isPrivateKey);

  return true;
}

function run(command, args, environment) {
  return new Promise((resolve, reject) => {
    execFile(
      command,
      args,
      { encoding: "utf8", env: environment, timeout: 60 * 1000 },
      (error, stdout, stderr) => {
        if (error) {
          reject(
            new Error(
              `${command} ${args.join(" ")} failed: ${(stderr || "").trim() || error.message}`,
            ),
          );
          return;
        }

        resolve(stdout);
      },
    );
  });
}

/*
 * nginx itself, with this process's own stdout and stderr, as
 * NginxConfigurator runs it (Exec.executeCommandInheritStdio). nginx.conf
 * logs errors to /var/log/nginx/error.log, which the nginx image links to
 * /dev/stderr. nginx cannot open that when its stderr is the socket
 * execFile hands it ("No such device or address"), so `nginx -t` failed,
 * and nginx was never reloaded. What nginx says goes to the container's
 * log, beside this process's lines.
 */
function runNginx(state, args, environment) {
  return new Promise((resolve, reject) => {
    let settled = false;
    const settle = (error) => {
      if (settled) {
        return;
      }

      settled = true;

      if (error) {
        reject(error);
      } else {
        resolve();
      }
    };
    const child = spawn(state.nginx, args, {
      env: environment,
      stdio: ["ignore", "inherit", "inherit"],
      timeout: 60 * 1000,
    });

    child.on("error", (error) => {
      settle(new Error(`nginx ${args.join(" ")} failed: ${error.message}`));
    });
    child.on("exit", (code, signal) => {
      settle(
        code === 0
          ? null
          : new Error(
              `nginx ${args.join(" ")} failed: it exited with ${signal ? `signal ${signal}` : `status ${code}`}, and said why above`,
            ),
      );
    });
  });
}

/*
 * nginx serves the primary host's certificate, as NginxConfigurator has it:
 * the configuration is rendered again for it when it does not name it yet,
 * and nginx is checked and reloaded then, or whenever `reload` asks.
 */
async function configurePrimaryHost(state, hostname, reload) {
  const directive = `ssl_certificate ${path.join(state.certificatesDirectory, FOLDERS[PRIMARY_HOST], `${hostname}.crt`)};`;
  let configuration = "";

  try {
    configuration = await fs.promises.readFile(state.defaultConfPath, "utf8");
  } catch {
    // Rendered below.
  }

  const namesIt = configuration.includes(directive);

  if (namesIt && !reload) {
    return;
  }

  const environment = { ...process.env, PRIMARY_DOMAIN: hostname };

  if (!namesIt) {
    await run(state.envsubstScript, [], environment);
  }

  // nginx -t fails without the log files the configuration names.
  await fs.promises.mkdir(state.logDirectory, { recursive: true });

  for (const name of ["access.log", "error.log"]) {
    const logPath = path.join(state.logDirectory, name);

    if (!fs.existsSync(logPath)) {
      await fs.promises.writeFile(logPath, "");
    }
  }

  await runNginx(state, ["-t", "-c", state.nginxConfPath], environment);
  await runNginx(
    state,
    ["-c", state.nginxConfPath, "-s", "reload"],
    environment,
  );

  state.log(`Reloaded nginx for the certificate of ${hostname}.`);
}

// Writes one certificate the app sent: how many of its two files changed.
async function writeCertificate(state, set, line) {
  const domain = typeof line.domain === "string" ? line.domain : "";

  if (
    !DOMAIN_FILE_NAME.test(domain) ||
    domain.length > MAXIMUM_DOMAIN_LENGTH ||
    typeof line.certificate !== "string" ||
    !line.certificate ||
    typeof line.key !== "string" ||
    !line.key
  ) {
    state.logError(
      `Not writing a certificate the app sent for ${JSON.stringify(domain.slice(0, 80))}: its domain cannot name a file, or its certificate or key is missing.`,
    );
    return 0;
  }

  const directory = path.join(state.certificatesDirectory, FOLDERS[set]);

  await fs.promises.mkdir(directory, { recursive: true });

  const wroteCertificate = await writeFileIfChanged(
    state,
    path.join(directory, `${domain}.crt`),
    line.certificate,
    false,
  );
  const wroteKey = await writeFileIfChanged(
    state,
    path.join(directory, `${domain}.key`),
    line.key,
    true,
  );

  if (set === PRIMARY_HOST) {
    state.primaryHostname = domain;
  }

  return (wroteCertificate ? 1 : 0) + (wroteKey ? 1 : 0);
}

/*
 * One copy of a set from the app: what it wrote. Throws when it could not
 * read the set whole: Refused when the app answered without it, and
 * FallBack when this ingress cannot ask the app at all.
 */
async function copySet(state, set) {
  const response = await askTheApp(set, state.etags.get(set) || "");

  if (response.status === 404) {
    await response.text().catch(() => {
      // Nothing to read.
    });
    throw new Refused(
      `the app at ${certificatesUrl} has no route for the ingress's certificates: it is older than this ingress`,
    );
  }

  if (response.status === 400) {
    const refusal = await refusalOf(response);

    throw new Refused(
      `the app refused this ingress's ONEUPTIME_SECRET (${refusal || "HTTP 400"}): the app and the ingress need the same one`,
    );
  }

  if (response.status !== 200) {
    const refusal = await refusalOf(response);

    throw new Error(
      `the app answered HTTP ${response.status}${refusal ? `: ${refusal}` : ""}`,
    );
  }

  if (
    !String(response.headers.get("content-type") || "").startsWith(
      "application/x-ndjson",
    )
  ) {
    await response.text().catch(() => {
      // Nothing to read.
    });
    throw new Refused(
      `the app at ${certificatesUrl} answered with ${response.headers.get("content-type") || "no content type"}, not with the ingress's certificates`,
    );
  }

  let last = null;
  let certificates = 0;
  let filesWritten = 0;
  let primaryChanged = false;

  await readLines(response, async (line) => {
    if (last) {
      throw new Error("the app's answer goes on after its last line");
    }

    if (line && line.end === true) {
      last = line;
      return;
    }

    certificates++;

    // One domain whose files cannot be written must not keep the rest off disk.
    try {
      const written = await writeCertificate(state, set, line || {});

      filesWritten += written;
      primaryChanged = primaryChanged || (set === PRIMARY_HOST && written > 0);
    } catch (error) {
      if (set === PRIMARY_HOST) {
        throw error;
      }

      state.logError(
        `Could not write the certificate of ${String(line && line.domain)}: ${messageOf(error)}`,
      );
    }
  });

  if (!last) {
    throw new Error("the app's answer ended before its last line");
  }

  state.etags.set(set, typeof last.etag === "string" ? last.etag : "");

  if (set === PRIMARY_HOST && state.primaryHostname) {
    try {
      await configurePrimaryHost(
        state,
        state.primaryHostname,
        primaryChanged || state.primaryReloadPending,
      );
      state.primaryReloadPending = false;
    } catch (error) {
      /*
       * Tried again at the next copy, though the certificate will not have
       * changed: the configuration may already name it, and nginx not serve it.
       */
      state.primaryReloadPending = true;
      state.logError(
        `Could not configure nginx for the certificate of ${state.primaryHostname}: ${messageOf(error)}. Trying again at the next copy.`,
      );
    }
  }

  return {
    certificates: certificates,
    filesWritten: filesWritten,
    unchanged: last.unchanged === true,
  };
}

/*
 * Your own certificate for HOST (HostCertificate.js, #12971), copied into
 * ServerCerts from the files SSL_CERTIFICATE_FILE and
 * SSL_CERTIFICATE_KEY_FILE name, in place of the one the app has from
 * Let's Encrypt: nginx is configured for it and reloaded when it changes,
 * as for that one. A pair that cannot be served is not copied, and is said
 * once, until what is wrong with it changes: nginx keeps serving what it
 * has, the pair copied before or the ingress's temporary certificate.
 */
async function copyOwnCertificate(state) {
  const read = state.readOwnCertificate(new Date(state.now()));

  if (!read) {
    return { certificates: 0, filesWritten: 0 };
  }

  if (!read.certificatePem || !read.keyPem) {
    const where = HostCertificate.whereOf(state.env);
    const problem = read.findings
      .filter((entry) => {
        return entry.level !== "ok";
      })
      .map((entry) => {
        const fix = HostCertificate.fixOf(entry.id, where);

        return fix ? `${entry.message} ${fix}` : entry.message;
      })
      .join(" ");

    if (problem !== state.ownCertificateProblem) {
      state.ownCertificateProblem = problem;
      state.logError(
        `Not serving your own certificate for HOST: ${problem} Until it can be served, HOST keeps the certificate it has, and the files are read again every minute.`,
      );
    }

    return { certificates: 0, filesWritten: 0 };
  }

  state.ownCertificateProblem = null;

  const directory = path.join(
    state.certificatesDirectory,
    FOLDERS[PRIMARY_HOST],
  );

  await fs.promises.mkdir(directory, { recursive: true });

  const wroteCertificate = await writeFileIfChanged(
    state,
    path.join(directory, `${read.hostname}.crt`),
    read.certificatePem,
    false,
  );
  const wroteKey = await writeFileIfChanged(
    state,
    path.join(directory, `${read.hostname}.key`),
    read.keyPem,
    true,
  );
  const filesWritten = (wroteCertificate ? 1 : 0) + (wroteKey ? 1 : 0);

  state.primaryHostname = read.hostname;

  if (filesWritten > 0) {
    for (const entry of read.findings) {
      if (entry.level === "warn") {
        state.logError(
          `${entry.message} ${HostCertificate.fixOf(entry.id, HostCertificate.whereOf(state.env))}`,
        );
      } else {
        state.log(entry.message);
      }
    }
  }

  try {
    await configurePrimaryHost(
      state,
      read.hostname,
      filesWritten > 0 || state.primaryReloadPending,
    );
    state.primaryReloadPending = false;
  } catch (error) {
    state.primaryReloadPending = true;
    state.logError(
      `Could not configure nginx for your own certificate of ${read.hostname}: ${messageOf(error)}. Trying again in a minute.`,
    );
  }

  return { certificates: 1, filesWritten: filesWritten };
}

function describe(sets) {
  const descriptions = sets.map((set) => {
    return DESCRIPTIONS[set];
  });

  return descriptions.length <= 1
    ? descriptions.join("")
    : `${descriptions.slice(0, -1).join(", ")} and ${descriptions[descriptions.length - 1]}`;
}

function markCopied(state, set) {
  if (state.copied.has(set)) {
    return;
  }

  state.copied.add(set);

  if (state.copied.size === SETS.length) {
    state.log("Every TLS certificate has been copied from the app to disk.");
  }
}

/*
 * Whether nginx's master process runs, as NginxHealthCheck asks: a message
 * when it does not, or null. With no PID file this is not the ingress's
 * container, and nothing is asked.
 */
async function nginxProblem(state) {
  let rawPid;

  try {
    rawPid = await fs.promises.readFile(state.pidFile, "utf8");
  } catch (error) {
    return error && error.code === "ENOENT"
      ? null
      : `Unable to read nginx PID file at ${state.pidFile}: ${messageOf(error)}.`;
  }

  const trimmed = rawPid.trim();

  if (!/^\d+$/.test(trimmed)) {
    return `Invalid nginx PID file contents at ${state.pidFile}.`;
  }

  const pid = Number.parseInt(trimmed, 10);

  try {
    process.kill(pid, 0);
  } catch (error) {
    // EPERM: it runs, as another user.
    if (!error || error.code !== "EPERM") {
      return `Nginx master process (PID ${pid}) is not running.`;
    }
  }

  return null;
}

// Why this ingress is not ready yet, or null when it is.
async function readinessProblem(state) {
  const nginx = await nginxProblem(state);

  if (nginx) {
    return nginx;
  }

  const waitingFor = SETS.filter((set) => {
    return !state.copied.has(set);
  });

  if (waitingFor.length === 0) {
    return null;
  }

  if (
    state.firstCopyStartedAt !== null &&
    state.now() - state.firstCopyStartedAt >= FIRST_COPY_GRACE_MS
  ) {
    // The database sidecar takes over at the next try.
    if (state.refusal && !state.appAnswered) {
      return `Not ready: ${state.refusal}.`;
    }

    if (!state.hasLoggedGraceOver) {
      state.hasLoggedGraceOver = true;
      state.logError(
        `Ready without ${describe(waitingFor)}: they could not be copied from the app in ${FIRST_COPY_GRACE_MS / 60000} minutes. Until they are, TLS fails for the domains whose certificates are not on disk. The copies keep trying.`,
      );
    }

    return null;
  }

  return `Not ready: copying ${describe(waitingFor)} from the app to disk.`;
}

// /status, /status/live and /status/ready on PORT, as the database sidecar answers them.
function startStatusServer(state, port) {
  const server = http.createServer((request, response) => {
    const answer = (status, body) => {
      response.writeHead(status, { "Content-Type": "application/json" });
      response.end(JSON.stringify(body));
    };
    const route = (request.url || "").split("?")[0];

    if (request.method !== "GET" && request.method !== "HEAD") {
      answer(405, { message: "Method not allowed" });
      return;
    }

    if (route === "/status" || route === "/status/live") {
      answer(200, { status: "ok" });
      return;
    }

    if (route === "/status/ready") {
      readinessProblem(state).then(
        (problem) => {
          if (problem) {
            answer(503, { message: problem });
          } else {
            answer(200, { status: "ok" });
          }
        },
        (error) => {
          answer(503, { message: messageOf(error) });
        },
      );
      return;
    }

    answer(404, { message: "Not found" });
  });

  server.listen(port);

  return server;
}

function sleep(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

// The state of one run, with where it writes and what it runs.
function createState(overrides) {
  return {
    certificatesDirectory: "/etc/nginx/certs",
    defaultConfPath: "/etc/nginx/conf.d/default.conf",
    envsubstScript: "/etc/nginx/envsubst-on-templates.sh",
    logDirectory: "/var/log/nginx",
    nginx: "nginx",
    nginxConfPath: process.env.NGINX_CONF_PATH || "/etc/nginx/nginx.conf",
    pidFile: process.env.NGINX_PID_FILE || "/var/run/nginx.pid",
    passwdPath: "/etc/passwd",
    provisionSsl: process.env.PROVISION_SSL === "true",
    // SSL_CERTIFICATE_FILE or SSL_CERTIFICATE_KEY_FILE is set (HostCertificate.js).
    ownCertificate: HostCertificate.settingsOf(process.env) !== null,
    env: process.env,
    readOwnCertificate: (now) => {
      return HostCertificate.readInIngress({ env: process.env, now: now });
    },
    // What was last said about your own certificate, until it can be served.
    ownCertificateProblem: null,
    now: Date.now,
    log: log,
    logError: logError,
    sleep: sleep,
    etags: new Map(),
    copied: new Set(),
    userIds: new Map(),
    firstCopyStartedAt: null,
    hasLoggedGraceOver: false,
    primaryHostname: null,
    // Whether nginx still has to be checked and reloaded for the primary host.
    primaryReloadPending: false,
    // Whether the app has answered with certificates since this started.
    appAnswered: false,
    // Why the app last answered without them, until it answers with them.
    refusal: null,
    ...(overrides || {}),
  };
}

function counted(count, singular, plural) {
  return `${count} ${count === 1 ? singular : plural}`;
}

/*
 * Copies a set for as long as this runs: every INTERVALS_MS, and every
 * FIRST_COPY_RETRY_MS until its first copy is done. Returns only when there
 * is nothing to copy, or by throwing FallBack.
 */
async function keepCopying(state, set) {
  for (;;) {
    if (state.firstCopyStartedAt === null) {
      state.firstCopyStartedAt = state.now();
    }

    /*
     * Your own certificate for HOST, from its files: ready once they have
     * been read, whatever they hold, as a pair that cannot be served is
     * said in the log, and the ingress serves everything else meanwhile.
     */
    if (set === PRIMARY_HOST && state.ownCertificate) {
      try {
        await copyOwnCertificate(state);
      } catch (error) {
        state.logError(
          `Could not copy your own certificate for HOST to disk: ${messageOf(error)}. Trying again in a minute.`,
        );
      }

      markCopied(state, set);
      await state.sleep(INTERVALS_MS[set]);
      continue;
    }

    if (set === PRIMARY_HOST && !state.provisionSsl) {
      // Nothing to copy: SSL is not provisioned for the primary host.
      markCopied(state, set);
      return;
    }

    try {
      const copied = await copySet(state, set);

      state.appAnswered = true;
      state.refusal = null;

      // Once, and whenever something changed: not on every unchanged answer.
      if (!state.copied.has(set) || copied.filesWritten > 0) {
        state.log(
          `Copied ${DESCRIPTIONS[set]} from the app: ${counted(copied.certificates, "certificate", "certificates")}, ${counted(copied.filesWritten, "file", "files")} written.`,
        );
      }

      markCopied(state, set);
    } catch (error) {
      if (error instanceof FallBack) {
        throw error;
      }

      if (error instanceof Refused) {
        state.refusal = error.message;

        if (
          !state.appAnswered &&
          state.now() - state.firstCopyStartedAt >= FIRST_COPY_GRACE_MS
        ) {
          throw new FallBack(
            `${error.message}, and still did ${FIRST_COPY_GRACE_MS / 60000} minutes after the first copy began`,
          );
        }
      }

      const retryInSeconds =
        (state.copied.has(set) ? INTERVALS_MS[set] : FIRST_COPY_RETRY_MS) /
        1000;

      state.logError(
        `Could not copy ${DESCRIPTIONS[set]} from the app to disk: ${messageOf(error)}. Trying again in ${retryInSeconds} seconds.`,
      );
    }

    await state.sleep(
      state.copied.has(set) ? INTERVALS_MS[set] : FIRST_COPY_RETRY_MS,
    );
  }
}

/*
 * `--once`: each set copied once. 0 when both were, 1 when one was not; it
 * throws when the app refuses or cannot be asked.
 */
async function copyOnce(state) {
  let status = 0;

  for (const set of SETS) {
    if (set === PRIMARY_HOST && state.ownCertificate) {
      try {
        const copied = await copyOwnCertificate(state);

        if (copied.certificates === 0) {
          status = 1;
        }
      } catch (error) {
        state.logError(
          `Could not copy your own certificate for HOST: ${messageOf(error)}.`,
        );
        status = 1;
      }
      continue;
    }

    if (set === PRIMARY_HOST && !state.provisionSsl) {
      state.log(`Not copying ${DESCRIPTIONS[set]}: PROVISION_SSL is not true.`);
      continue;
    }

    try {
      const copied = await copySet(state, set);

      state.log(
        `Copied ${DESCRIPTIONS[set]} from the app: ${counted(copied.certificates, "certificate", "certificates")}, ${counted(copied.filesWritten, "file", "files")} written.`,
      );
    } catch (error) {
      if (error instanceof FallBack || error instanceof Refused) {
        throw error;
      }

      state.logError(
        `Could not copy ${DESCRIPTIONS[set]} from the app: ${messageOf(error)}.`,
      );
      status = 1;
    }
  }

  return status;
}

async function main(argv) {
  const state = createState();

  if (argv.includes("--once")) {
    try {
      process.exitCode = await copyOnce(state);
    } catch (error) {
      state.logError(
        `Cannot ask the app for the certificates: ${messageOf(error)}.`,
      );
      process.exitCode =
        error instanceof FallBack || error instanceof Refused
          ? FALL_BACK_EXIT_STATUS
          : 1;
    }
    return;
  }

  const server = startStatusServer(state, Number(process.env.PORT) || 7851);

  const stop = () => {
    server.close();
    process.exit(0);
  };

  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);

  state.log(`Copying the TLS certificates from the app at ${certificatesUrl}.`);

  try {
    await Promise.all(
      SETS.map((set) => {
        return keepCopying(state, set);
      }),
    );
  } catch (error) {
    if (!(error instanceof FallBack)) {
      throw error;
    }

    state.logError(
      `Cannot ask the app for the certificates: ${error.message}. The ingress copies them from the database instead.`,
    );
    server.close();
    process.exit(FALL_BACK_EXIT_STATUS);
  }
}

if (require.main === module) {
  main(process.argv.slice(2)).catch((error) => {
    logError(`Stopped: ${messageOf(error)}`);
    process.exit(1);
  });
}

module.exports = {
  CUSTOM_DOMAINS,
  FALL_BACK_EXIT_STATUS,
  FIRST_COPY_GRACE_MS,
  FIRST_COPY_RETRY_MS,
  INTERVALS_MS,
  PRIMARY_HOST,
  FallBack,
  Refused,
  certificatesUrl,
  copyOnce,
  copyOwnCertificate,
  copySet,
  createState,
  isShippedSecretValue,
  readKey,
  keepCopying,
  readinessProblem,
  startStatusServer,
};

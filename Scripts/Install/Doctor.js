// Says what is wrong with this OneUptime, and the fix for each: `npm run doctor`.

const fs = require("fs");
const http = require("http");
const https = require("https");
const os = require("os");
const path = require("path");
const tls = require("tls");
const { spawnSync } = require("child_process");
const {
  GENERATED_SECRETS,
  assignedKeyOf,
  datastorePasswordDecisions,
  isConfigValueUnused,
  isPlaceholderValue,
  isValidLetsEncryptAccountKey,
  readSettings,
  replacePlaceholderSecrets,
} = require("./ReplacePlaceholderSecrets");
const {
  PROXY_PROTOCOL_SETTING,
  ingressRequestOf,
  readsProxyProtocol,
} = require("./FollowIngressPort");
const { proxyProtocolFindings } = require("./ProxyProtocolCheck");
const {
  askOtlpGrpc: defaultAskOtlpGrpc,
  otlpGrpcFindings,
  otlpGrpcTargetOf,
} = require("./OtlpGrpcCheck");
const {
  SHIPPED_CNAME_PLACEHOLDER,
  pointCnameRecordsAtHost,
} = require("./PointCnameRecordsAtHost");
const {
  APP_SERVICE,
  FREE_DISK_FIX,
  askTheApp,
  datastoreFindings,
  diskOf,
  volumeDiskFindings,
  volumeDisksOf,
} = require("./DoctorInContainers");
const { keepWhatIsSaid, writeSupportBundle } = require("./SupportBundle");
const {
  DEFAULT_REFERENCE_SINCE,
  DEFAULT_SINCE,
  ERRORS_PER_SERVICE,
  LINES_BEFORE_REFERENCE,
  LOG_READ_TIMEOUT_MS,
  defaultStreamCommand,
  logSearchOf,
  referenceOf,
  shownLineOf,
  sinceOf,
  streamOverRunCommand,
  windowWordsOf,
} = require("./DoctorLogs");
const {
  NEVER_CHANGED_BY_FIX,
  changedSettingsOf,
  defaultAsk,
  fixesOf,
  makeFixes,
  probeUrlFindings,
  withLinesKept,
} = require("./DoctorFixes");
const { rewriteConfig } = require("./WriteConfig");
const {
  CONFIG_FILE,
  dockerFindings,
  HOST_SETTING_NAMES,
  hostFindings,
  isIpAddress,
  isValidLetsEncryptEmail,
  pickedPortFindings,
  provisionsSsl,
  resourceFindings,
  splitHost,
} = require("./Preflight");
const { imageRegistryFindings } = require("./ImageRegistry");
const { MARKS, listed } = require("./StartOutput");
const { NODE_HEAP_SETTINGS } = require("./MemoryBudget");
const { probeReceiverPortHint } = require("./ProbeReceiverPorts");
const { diskAt } = require("./DataDisk");
const {
  datastoreWaitFindingOf,
  linesSinceDatastoreWait,
} = require("./DatastoreWaitLine");
const { runningFindings } = require("./ScaleTiers");
const { composeEnvOf } = require("./ComposeFiles");
const { outOfMemoryAdvice } = require("./LowRamProfile");
const {
  changedDefaultFindings,
  readTemplateSettings,
  withoutFindingsSaid,
} = require("./ChangedDefaults");
const { knownSettingNames, settingNameFindings } = require("./ConfigSettings");
// What OneUptime makes of each value in config.env (#12879).
const {
  readSettingRegistry,
  settingValueFindings,
} = require("./SettingValues");
const {
  tlsSettingInConfigFindings,
  trustedCaFileFindings,
  trustedCaFileOf,
} = require("./TrustedCaCertificates");
const { ownCertificateFindings } = require("./OwnCertificate");
const {
  makePrivate,
  sharedFindingOf,
  unreadableFindingOf,
} = require("./ConfigFileAccess");
const { logLevelFindings } = require("./LogLevel");
const { readableLogLine } = require("./LogLineText");
const {
  migrationInProgressOf,
  migrationInProgressFinding,
} = require("./MigrationProgress");
const { containerRunFindings } = require("./ContainerRuns");
const {
  uncheckedCountOf,
  uncheckedNotesOf,
  uncheckedSummaryOf,
} = require("./UncheckedChecks");
const { scheduleBackups } = require("./BackupSchedule");
const { checkOffsite } = require("./BackupOffsiteCheck");
const { scheduleDoctor } = require("./DoctorSchedule");
const {
  awaitsHostReports,
  everyMinutesOf,
  hostChecksBodyOf,
  sendHostChecks,
  stoppedBodyOf,
} = require("./HostChecksReport");
const { finding } = require("./DoctorFinding");
const { doctorReportOf, quietLinesOf } = require("./DoctorReport");

/*
 * WHY
 *
 * When a self-hosted OneUptime does not behave, the person running it had to
 * work out which of its services is unhappy and why (#405: "so many
 * containers that I honestly don't know where to get the logs from"). This
 * command says it in one short list, worst first, each line with what is
 * wrong, why it matters and the exact fix, and ends with one line:
 * "Everything looks right." or "3 things to fix." (#6826).
 *
 * WHAT IT CHECKS
 *
 * What only this host can see:
 *
 *   - config.env: HOST, HTTP_PROTOCOL and PROVISION_SSL in shapes that
 *     break sign-in or certificates, and an ingress port left to Docker to
 *     pick (Preflight's own checks), a secret still at the placeholder
 *     config.example.env ships, and HTTP/2 turned off for HOST
 *     (NGINX_HTTP2=off), which is meant to last only until an upgrade.
 *   - Settings still at a default a release has since changed on purpose,
 *     or at a value OneUptime reads as one (ChangedDefaults.js), unless
 *     ONEUPTIME_KEEP_OLD_DEFAULTS keeps them: not after `npm start`, as they
 *     are choices to make, not faults. Its line is said in place of the
 *     server's finding on the same setting.
 *   - LOG_LEVEL in config.env at ERROR or OFF, which keeps warnings, or
 *     every line, out of the logs: a note (LogLevel.js, #12762).
 *   - Docker, and every service of this install: running and healthy, or
 *     which one is not, with the last lines of its log.
 *   - A service starting, or failing its health check, while it applies a
 *     database migration: which one, and to let it finish
 *     (MigrationProgress.js, #12884).
 *   - A running service that restarted in the last day and how its last
 *     run ended, one close to its memory limit, and OneUptime's services
 *     on different releases, or on another image than Compose would start
 *     them on now (ContainerRuns.js, #12815, #12822).
 *   - The scale overlay's tiers config.env hands work to (a worker for
 *     DISABLE_QUEUE_WORKERS=true, ...): in the Compose project COMPOSE_FILE
 *     and COMPOSE_PROFILES make, or at least running (ScaleTiers.js).
 *   - OneUptime answers at the ingress on this server.
 *   - HOST reaches this OneUptime from outside the containers: it asks HOST
 *     for a proof the server signed, so another server at that address is
 *     told apart.
 *   - A proxy in front passes on the host name and the scheme the browser
 *     used: the server says how that request reached it.
 *   - The certificate, when PROVISION_SSL is on: issued, for which name,
 *     expiring when; when not, the reason from the app's log.
 *   - Free disk where Docker keeps its images and volumes, and where each
 *     database's volume is, read inside its container: a volume on another
 *     disk, or Docker Desktop's virtual machine (DoctorInContainers.js).
 *
 * What the server sees of itself, asked of the ingress with the cluster key
 * from config.env (ONEUPTIME_SECRET), never of HOST, so the key does not
 * leave this server: PostgreSQL, ClickHouse and Valkey answer, migrations,
 * ClickHouse's disks, the queues, the version and the server setup
 * checklist - email, HTTPS, sign-ups, SMS and calls, probes, backups and
 * update checks (Common/Types/InstallationHealth). It asks with a POST to
 * /api/admin/health/doctor, the key in the clusterkey header, URI-encoded,
 * as every request that presents the cluster key does; the POST changes
 * nothing.
 * The Admin Dashboard's OneUptime Health page shows the same answer in
 * every edition, and on Kubernetes HelmChart/Public/diagnose.sh prints it.
 *
 * When OneUptime is not ready at the ingress, or the ingress does not
 * answer, the doctor asks the app inside its container instead, with the
 * key the container runs with, which never leaves it; and when the app
 * cannot answer, it checks each datastore from its own container: whether
 * PostgreSQL accepts config.env's DATABASE_PASSWORD, and whether Valkey and
 * ClickHouse answer (DoctorInContainers.js, #12808).
 *
 * The server's answer also says which products it switches off for every
 * project, and what SERVER_PRODUCTS held that it did not know (#7481).
 *
 * HOW IT ANSWERS
 *
 *   ✗  something required fails: OneUptime, or part of it, does not work
 *   !  worth a look; OneUptime works without it
 *   •  worth knowing, and no fault: products an admin switched off, or
 *      HTTP/2 turned off until an upgrade (a reminder)
 *
 * Exit codes, so scripts can use it: 0 when nothing is marked ✗, 1 when
 * something is, 2 when the doctor itself failed.
 *
 *   npm run doctor               the list
 *   npm run doctor -- --logs     and the errors every service logged in the
 *                                last hour, each with its time (--since 6h,
 *                                2d or a date: another window)
 *   npm run doctor -- --logs --reference 1a2b3c4d
 *                                and the lines that name the reference an
 *                                error message gave (DoctorLogs.js, #12824)
 *   npm run doctor -- --all      and what passed, marked ✓
 *   npm run doctor -- --fix      and fixes config.env's placeholders
 *                                (WriteConfig.js keeps a copy, and writes
 *                                it whole or not at all), then offers each
 *                                fix it can make, made on a yes: --yes says
 *                                yes to all (DoctorFixes.js, #12826)
 *   npm run doctor -- --bundle   and writes what it said, the containers,
 *                                their logs, config.env without its secrets,
 *                                the versions and OneUptime's own support
 *                                bundle into oneuptime-support-<host>-<UTC
 *                                time>.tar.gz, here, to attach to a support
 *                                request; it sends nothing anywhere, and
 *                                does not run with --json or --quiet
 *                                (SupportBundle.js, #12797)
 *   npm run --silent doctor -- --json
 *                                the run as one JSON document, each finding
 *                                with its stable id, for scripts and
 *                                monitoring (DoctorReport.js, #12821)
 *   npm run --silent doctor -- --quiet
 *                                nothing when all is well, else what needs
 *                                attention: for cron (--silent keeps npm's
 *                                own lines out of both)
 *   npm run doctor -- --report   and tells OneUptime Health what it found,
 *                                which lists it under "Seen from the host"
 *                                (HostChecksReport.js, #12820): npm start
 *                                schedules it as DOCTOR_SCHEDULE says, with
 *                                --every 15m, how often it runs
 *                                (DoctorSchedule.js)
 *
 * `npm start` ends with `--after-start`: the configuration checks and the
 * server's answer (its preflight checked Docker and the disk, and the
 * status check has just seen every service answer), said only when
 * something needs attention, and never a failed start. Of the notes it
 * says only the reminders: a setting that restarts and upgrades keep until
 * someone sets it back, said at the start that follows each upgrade.
 *
 * When a step of `npm start` fails - `docker compose up`, or the status
 * check - DoctorOnFailure.sh runs the doctor with `--after-failure`: every
 * check, as `npm run doctor` runs them, then what is wrong, worst first,
 * without the notes, and what to do next. npm start still fails (#12806).
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect is passed in to run(), so the tests
 * run it without Docker, a network or a terminal.
 */

const DOCS_URL = "https://oneuptime.com/docs/installation/docker-compose";
const GUIDES_ORIGIN = "https://oneuptime.com";

const DOCTOR_PATH = "/api/admin/health/doctor";
const READY_PATH = "/status/ready";

const REQUEST_TIMEOUT_MS = 10 * 1000;
const TLS_TIMEOUT_MS = 5 * 1000;
const COMMAND_TIMEOUT_MS = 30 * 1000;

// How many lines of a service's log a finding shows.
const LOG_LINES = 12;
// How far back a finding looks for the line that says what failed, and how many frames of a stack trace it shows.
const ERROR_SEARCH_LINES = 200;
const STACK_FRAMES_SHOWN = 3;
// A certificate that expires sooner than this is worth a look.
const CERTIFICATE_WARN_DAYS = 14;
const DAY_MS = 24 * 60 * 60 * 1000;

// Below this, the disk Docker keeps everything on is something to fix.
const MINIMUM_FREE_DISK_TO_RUN_BYTES = 2 * 1000 * 1000 * 1000;

// A line of a log that reports an error, for --logs.
const ERROR_LINE = /\b(error|fatal|exception|panic|failed|unhandled)\b/i;
// A line of a Node.js stack trace: "    at Object.<anonymous> (/usr/src/app/Index.js:10:5)".
const STACK_FRAME_LINE = /^\s+at\s/;

/*
 * Every entry of the Docker Compose guide's troubleshooting list, and what
 * the doctor says about it: detected, partly, or not, and why. A test reads
 * the guide's list against this, so a new entry needs an answer here.
 */
const TROUBLESHOOTING_COVERAGE = {
  "npm start stops before it starts OneUptime":
    "Not after the fact: npm start's own checks (Preflight.js) stop it and say why before anything runs. The doctor repeats their config.env and Docker checks.",
  'Docker says "permission denied" when you run npm start':
    "Detected: Docker is installed, but your user cannot use it.",
  "The ingress cannot start because port 80 or 443 is in use":
    "Detected: the ingress service has no container or stopped, with the last lines of its log, which name the port.",
  'npm start ends with "Maximum retries reached"':
    "Detected, and npm start runs the doctor itself when it ends this way (#12806): every service that is not running or healthy, with its log, and whether OneUptime answers at the ingress.",
  'The browser says "OneUptime is not set up for this address"':
    "Partly: HOST left at localhost or at a listening address, whether HOST reaches this OneUptime, and whether a proxy in front passes on the host name, from the doctor's own request through it. Not the address someone typed, which only their browser knows.",
  "Some pages load, but live updates or uploads fail":
    "Partly, as above: which address people open is known only to their browsers.",
  'Signing up or signing in fails with "Page not found"':
    "Detected: HOST without the ingress's port, whether HOST reaches this OneUptime, and whether a proxy in front passes on the host name the browser asked for, from the doctor's own request to HOST through it.",
  "The browser warns about the certificate after you set PROVISION_SSL":
    "Detected: the certificate HOST presents, and the app's CoreSSL lines when it is not issued.",
  "The bundled probe shows Disconnected after you moved the ingress port":
    "Detected: probe-1 not running, and the server's probe check (no global probe reporting).",
  "OneUptime Health says PostgreSQL queries wait for a lock":
    "Detected: OneUptime's own check of PostgreSQL's lock waits (#12780), which names the session holding the lock and whether it runs a migration.",
  "OneUptime Health says a PostgreSQL transaction has been open for hours":
    "Detected: OneUptime's own check of what holds PostgreSQL's vacuum back (#12771), which names the session, prepared transaction or replication slot, and a table vacuum has not cleaned.",
  "OneUptime Health says PostgreSQL, ClickHouse or Valkey does not answer":
    "Detected: OneUptime's own pings of each datastore (#12767), which say why one does not answer, with the settings to change, and whether OneUptime's PostgreSQL pool is full while PostgreSQL answers.",
  "PostgreSQL's disk is filling up":
    "Detected: the disk where Docker keeps the bundled PostgreSQL's volume, and OneUptime's own check of PostgreSQL's disk (#12766) where POSTGRES_VOLUME_SIZE_BYTES tells its size, with a replication slot nothing uses that keeps WAL, and a write PostgreSQL refused for its full disk.",
  "You need one service's DEBUG lines":
    "Not: there is nothing to detect. The Admin Dashboard raises one service's log level for a while, in OneUptime Health > Diagnostic Logs.",
  "An error message gives a reference":
    "Not a fault to detect, but a lookup the doctor makes: npm run doctor -- --logs --reference 1a2b3c4d shows every service's lines that name the reference (DoctorLogs.js, #12824), as the entry's search of the app's and the ingress's logs does by hand (#12828).",
};

/*
 * A finding: { id, level: "fix" | "warn" | "note" | "ok", message, fix,
 * details }, made by DoctorFinding.js's `finding`, with the stable id
 * --json names it by (#12821). `fix` is the exact fix, on the line under
 * it; `details` are lines shown under that (a service's log). A note is a
 * fact worth knowing that is no fault - a product an admin switched off:
 * always shown, after what needs attention, and never counted.
 */

/*
 * A note that `npm start` says too (isReminder): a setting meant to be set
 * back, which restarts and upgrades keep until someone does. npm start
 * says no other note, so it is said at the start after each upgrade, when
 * it is likeliest to be time to set it back.
 */
const reminder = (identity, message) => {
  return Object.assign(finding(identity, "note", message), {
    isReminder: true,
  });
};

/*
 * NGINX_HTTP2 as the ingress reads it (Nginx/envsubst-on-templates.sh):
 * without its whitespace, wherever it is, and in lower case. "off" for off,
 * false, no and 0; "on" for on, true, yes, 1 and nothing (Compose hands the
 * ingress "on" for an empty one: ${NGINX_HTTP2:-on}); "unknown" for
 * anything else, which the ingress reads as on, with a warning in its log.
 * The ingress's tr removes the ASCII spaces of [:space:], and so does this.
 */
const http2SettingOf = (value) => {
  const text = String(value === undefined || value === null ? "" : value)
    .replace(/[ \t\n\v\f\r]/g, "")
    .toLowerCase();

  if (["", "on", "true", "yes", "1"].indexOf(text) !== -1) {
    return "on";
  }

  if (["off", "false", "no", "0"].indexOf(text) !== -1) {
    return "off";
  }

  return "unknown";
};

/*
 * Pure: HTTP/2 for HOST, from config.env (#9973). NGINX_HTTP2=off turns it
 * off on the ingress, for when nginx fixes a vulnerability in HTTP/2 and
 * OneUptime cannot be upgraded yet (#9846, the hardening guide's "Turn
 * HTTP/2 off until you can upgrade"). It lasts through restarts and
 * upgrades until it is set back, and OTLP over gRPC to HOST is refused
 * meanwhile: exporters fail their TLS handshake with "no application
 * protocol". Easy to leave off after the upgrade that fixes the advisory,
 * so while it is off the doctor reminds of it, and so does npm start. No
 * fault: it is what the setting is for.
 *
 * Only with PROVISION_SSL, as the ingress reads it, and a HOST to name the
 * certificate by (run.sh's PRIMARY_DOMAIN, HOST without its port):
 * otherwise the ingress serves no HTTPS for HOST and speaks HTTP/1.1 alone,
 * so the setting changes nothing (its log says so). And a value it reads as
 * neither on nor off (NGINX_HTTP2=disabled) keeps HTTP/2 on, which whoever
 * wrote it did not mean, so it is worth a look.
 */
const http2Findings = (settings) => {
  const host = splitHost(String(settings.get("HOST") || "").trim()).hostname;

  if (!provisionsSsl(settings) || !host) {
    return [];
  }

  const value = String(settings.get("NGINX_HTTP2") || "").trim();
  const setting = http2SettingOf(value);

  if (setting === "off") {
    return [
      reminder(
        "http2-off",
        `HTTP/2 is off for ${host} (NGINX_HTTP2=${value} in ${CONFIG_FILE}), so OTLP over gRPC to it is refused. Restarts and upgrades keep it off: once OneUptime's ingress runs a fixed nginx, set NGINX_HTTP2=on and run npm start.`,
      ),
    ];
  }

  if (setting === "unknown") {
    return [
      finding(
        "http2-setting-unknown",
        "warn",
        `NGINX_HTTP2 in ${CONFIG_FILE} is ${value}, which the ingress reads as neither on nor off, so HTTP/2 stays on for ${host}.`,
        "To turn it off, set NGINX_HTTP2=off, then run npm start. To keep it on, set NGINX_HTTP2=on.",
      ),
    ];
  }

  return [];
};

const FROM_PREFLIGHT_LEVEL = {
  stop: "fix",
  warn: "warn",
  ok: "ok",
  note: "note",
};

// The id, and what it is about, of an entry another module made (#12821).
const identityOf = (entry) => {
  return { id: entry.id, component: entry.component };
};

const fromPreflight = (list) => {
  return list.map((entry) => {
    return finding(
      identityOf(entry),
      FROM_PREFLIGHT_LEVEL[entry.level] || "warn",
      entry.message,
    );
  });
};

// What node prints as it stops when its heap is full.
const HEAP_OUT_OF_MEMORY_PATTERN =
  /JavaScript heap out of memory|Reached heap limit|Ineffective mark-compacts near heap limit/i;

/*
 * Pure: what to change when a Node.js service's last lines say its heap ran
 * out, or "" when they do not: the setting of its heap ceiling (#12131),
 * with what config.env has in it.
 */
const heapOutOfMemoryHint = (service, serviceLogs, settings) => {
  const setting = NODE_HEAP_SETTINGS[service];

  if (!setting || !HEAP_OUT_OF_MEMORY_PATTERN.test(serviceLogs.join("\n"))) {
    return "";
  }

  const value = settings ? settings.get(setting) : "";
  const now = value ? `${setting}=${value} now` : "empty now: 8096 MB";

  return ` Its Node.js heap ran out of memory: raise ${setting} in ${CONFIG_FILE} (${now}), then run npm start. A container memory limit, such as docker-compose.low-ram.yml's, holds the heap to three quarters of it whatever ${setting} says.`;
};

/*
 * What OneUptime logs, whatever LOG_LEVEL is but OFF, when ENCRYPTION_SECRET
 * is not the key its database was encrypted with (#12874,
 * Common/Server/Utils/EncryptionKeyCheck.ts). It then stops at start, rather
 * than write anything with the wrong key, so the server cannot say it.
 */
const ENCRYPTION_SECRET_MISMATCH_LINE =
  "ENCRYPTION_SECRET is not the key this database was encrypted with";

/*
 * Pure: one finding when a service that is not running says, in its last
 * lines, that ENCRYPTION_SECRET is not the key the database was encrypted
 * with - the app and every service of its image stop at start - or none.
 * keyFile: the file config.env names for the key (ENCRYPTION_SECRET_FILE,
 * #12881), whose contents the app read instead; empty when none.
 */
const encryptionSecretMismatchFindings = (
  services,
  containers,
  logsOf,
  keyFile,
) => {
  const stopped = services.filter((service) => {
    const container = containers.find((entry) => {
      return entry.Service === service;
    });
    const state = String((container && container.State) || "").toLowerCase();

    // A container that was created and never started has no log to read.
    return (
      Boolean(container) &&
      state !== "running" &&
      state !== "created" &&
      logsOf(service).join("\n").indexOf(ENCRYPTION_SECRET_MISMATCH_LINE) !== -1
    );
  });

  if (stopped.length === 0) {
    return [];
  }

  if (keyFile) {
    return [
      finding(
        "encryption-secret-mismatch",
        "fix",
        `ENCRYPTION_SECRET, read from ${keyFile} (ENCRYPTION_SECRET_FILE in ${CONFIG_FILE}), is not the key this database was encrypted with, so ${stopped.join(", ")} stopped at start: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.`,
        `Put the value ENCRYPTION_SECRET had when the data was written (your config.env backup or your secret store) back in that file, then run npm start. ${GUIDES_ORIGIN}/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database`,
      ),
    ];
  }

  return [
    finding(
      "encryption-secret-mismatch",
      "fix",
      `ENCRYPTION_SECRET in ${CONFIG_FILE} is not the key this database was encrypted with, so ${stopped.join(", ")} stopped at start: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.`,
      `Set ENCRYPTION_SECRET in ${CONFIG_FILE} back to the value it had when the data was written (your config.env backup or your secret store), then run npm start. ${GUIDES_ORIGIN}/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database`,
    ),
  ];
};

const isUnexpandedDatabasePassword = (value) => {
  const trimmed = String(value || "").trim();
  return trimmed === "${DATABASE_PASSWORD}" || trimmed === "$DATABASE_PASSWORD";
};

/*
 * Pure: safe, idempotent fixes that `npm run doctor -- --fix` can apply to
 * config.env without risking data loss:
 *   - replaces placeholder GENERATED_SECRETS and bundled datastore passwords,
 *     and auto-generates LETS_ENCRYPT_ACCOUNT_KEY when PROVISION_SSL=true and
 *     the key is blank or placeholder (via ReplacePlaceholderSecrets);
 *   - clears literal `${DATABASE_PASSWORD}` / `$DATABASE_PASSWORD` in
 *     DATABASE_BACKUP_PASSWORD and DATABASE_RESTORE_PASSWORD so backup.sh and
 *     restore.sh inherit DATABASE_PASSWORD cleanly;
 *   - replaces the shipped placeholder `oneuptime.yourcompany.com` in
 *     STATUS_PAGE_CNAME_RECORD / DASHBOARD_CNAME_RECORD with HOST's hostname
 *     when HOST is a real non-loopback domain, as npm start does
 *     (PointCnameRecordsAtHost.js).
 *
 * Deliberately NEVER rotates DATABASE_PASSWORD or ENCRYPTION_SECRET, which
 * would break access to an existing database or existing encrypted rows,
 * nor ONEUPTIME_SECRET, which every service has to take together: npm start
 * gives it a value of its own and recreates them all with it. Nor any other
 * of NEVER_CHANGED_BY_FIX (DoctorFixes.js, #12826).
 */
const applySafeConfigFixes = (contents, options) => {
  const given = options || {};
  const secretResult = replacePlaceholderSecrets(
    contents,
    given.makeSecret,
    given.makeLetsEncryptKey,
  );
  let nextContents = withLinesKept(
    contents,
    secretResult.contents,
    NEVER_CHANGED_BY_FIX,
  );
  const replaced = secretResult.replaced.filter((name) => {
    return NEVER_CHANGED_BY_FIX.indexOf(name) === -1;
  });
  const fixes = [];

  if (replaced.length > 0) {
    fixes.push(
      `Generated values for ${replaced.join(", ")} in ${CONFIG_FILE}.`,
    );
  }

  const clearedBackupKeys = [];

  const updatedLines = nextContents.split("\n").map((line) => {
    const key = assignedKeyOf(line);

    if (!key) {
      return line;
    }

    const lineEnding = line.endsWith("\r") ? "\r" : "";
    const body = lineEnding ? line.slice(0, -1) : line;
    const eqIndex = body.indexOf("=");
    const rawValue = body.slice(eqIndex + 1).trim();
    const unquoted =
      rawValue.length >= 2 &&
      (rawValue[0] === '"' || rawValue[0] === "'") &&
      rawValue[rawValue.length - 1] === rawValue[0]
        ? rawValue.slice(1, -1).trim()
        : rawValue;

    if (
      (key === "DATABASE_BACKUP_PASSWORD" ||
        key === "DATABASE_RESTORE_PASSWORD") &&
      isUnexpandedDatabasePassword(unquoted)
    ) {
      if (clearedBackupKeys.indexOf(key) === -1) {
        clearedBackupKeys.push(key);
      }
      return `${body.slice(0, eqIndex + 1)}${lineEnding}`;
    }

    return line;
  });

  const cnameResult = pointCnameRecordsAtHost(updatedLines.join("\n"));

  nextContents = cnameResult.contents;

  if (clearedBackupKeys.length > 0) {
    fixes.push(
      `Cleared unexpanded \${DATABASE_PASSWORD} in ${clearedBackupKeys.join(", ")} so backup.sh and restore.sh inherit DATABASE_PASSWORD.`,
    );
  }

  if (cnameResult.pointed.length > 0) {
    fixes.push(
      `Updated ${cnameResult.pointed.join(", ")} from ${SHIPPED_CNAME_PLACEHOLDER} to ${cnameResult.target}.`,
    );
  }

  return {
    contents: nextContents,
    fixes: fixes,
  };
};

/*
 * What --fix says when it could not write config.env, which is then as it
 * was (WriteConfig.js, #12826): why, in words, and what to do.
 */
const configNotWrittenFinding = (error) => {
  const code = String((error && error.code) || "");
  const why = {
    ENOSPC: "the disk it is on is full",
    EDQUOT: "the disk quota of this user is used up",
    EACCES: "this user may not write it",
    EPERM: "this user may not write it",
    EROFS: "it is on a file system that is read-only",
  }[code];
  const fix =
    code === "ENOSPC" || code === "EDQUOT"
      ? "Free up space on that disk, then run npm run doctor -- --fix again."
      : code === "EACCES" || code === "EPERM"
        ? `Run npm run doctor -- --fix again as the user that owns ${CONFIG_FILE} and its folder.`
        : `Make ${CONFIG_FILE} writable, then run npm run doctor -- --fix again.`;

  return finding(
    "config-not-written",
    "fix",
    `${CONFIG_FILE} could not be changed, so it is as it was: ${why || String((error && error.message) || error)}${why ? ` (${code})` : ""}.`,
    fix,
  );
};

/*
 * Pure: Let's Encrypt settings when PROVISION_SSL=true. After `npm start`,
 * LETS_ENCRYPT_ACCOUNT_KEY should hold a valid base64-encoded PEM private key
 * (either supplied by the operator or auto-generated by `npm start` /
 * `npm run doctor -- --fix`), and LETS_ENCRYPT_NOTIFICATION_EMAIL should be a
 * real email address rather than blank or @example.com.
 */
const sslConfigFindings = (settings) => {
  if (!provisionsSsl(settings)) {
    return [];
  }

  const findings = [];
  const accountKey = String(
    settings.get("LETS_ENCRYPT_ACCOUNT_KEY") || "",
  ).trim();
  const email = String(
    settings.get("LETS_ENCRYPT_NOTIFICATION_EMAIL") || "",
  ).trim();
  // A key read from a file (LETS_ENCRYPT_ACCOUNT_KEY_FILE) is not in config.env.
  const keyInConfig = !isConfigValueUnused(
    settings,
    "LETS_ENCRYPT_ACCOUNT_KEY",
  );

  if (keyInConfig && !accountKey) {
    findings.push(
      finding(
        "lets-encrypt-account-key-missing",
        "fix",
        `PROVISION_SSL=true, but LETS_ENCRYPT_ACCOUNT_KEY in ${CONFIG_FILE} is empty, so Let's Encrypt certificate orders cannot reuse a pinned account key across restarts.`,
        "Run npm run doctor -- --fix (or npm start) to generate and save a valid ACME account key in config.env.",
      ),
    );
  } else if (keyInConfig && !isValidLetsEncryptAccountKey(accountKey)) {
    findings.push(
      finding(
        "lets-encrypt-account-key-invalid",
        "fix",
        `PROVISION_SSL=true, but LETS_ENCRYPT_ACCOUNT_KEY in ${CONFIG_FILE} is not a valid base64-encoded PEM private key.`,
        "Clear LETS_ENCRYPT_ACCOUNT_KEY= and run npm run doctor -- --fix (or npm start) to generate a valid key.",
      ),
    );
  }

  if (!email) {
    findings.push(
      finding(
        "lets-encrypt-email-missing",
        "warn",
        `PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in ${CONFIG_FILE} is empty.`,
        `Set LETS_ENCRYPT_NOTIFICATION_EMAIL in ${CONFIG_FILE} to an email address you monitor for renewal notices, then run npm start.`,
      ),
    );
  } else if (!isValidLetsEncryptEmail(email)) {
    findings.push(
      finding(
        "lets-encrypt-email-invalid",
        "warn",
        `PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in ${CONFIG_FILE} is ${email}, which Let's Encrypt rejects as an invalid contact address.`,
        `Set LETS_ENCRYPT_NOTIFICATION_EMAIL in ${CONFIG_FILE} to a real email address you monitor, then run npm start.`,
      ),
    );
  }

  return findings;
};

/*
 * Pure: config.env's settings in, what to say about them out. Preflight's
 * checks of HOST, HTTP_PROTOCOL and PROVISION_SSL, of the ingress's ports
 * and of the PROXY protocol (ProxyProtocolCheck.js), IMAGE_REGISTRY's, every
 * generated secret that still holds config.example.env's placeholder, Let's
 * Encrypt account/contact configuration, and HTTP/2 turned off for HOST.
 */
const configFindings = (settings, interfaces) => {
  const findings = fromPreflight(
    pickedPortFindings(settings).concat(
      hostFindings(settings, interfaces),
      proxyProtocolFindings(settings),
      imageRegistryFindings(settings),
    ),
  ).concat(sslConfigFindings(settings));

  // One OneUptime reads from a file instead (NAME_FILE) is the file's, whatever config.env holds.
  const isPlaceholder = (name) => {
    const value = settings.get(name);
    return (
      typeof value === "string" &&
      isPlaceholderValue(value.trim()) &&
      !isConfigValueUnused(settings, name)
    );
  };

  // What npm start gives a value of its own on any start.
  const placeholders = GENERATED_SECRETS.filter(isPlaceholder);
  const decisions = datastorePasswordDecisions(settings);

  for (const decision of decisions) {
    if (decision.decision === "generate") {
      for (const name of decision.entry.passwordSettings) {
        if (isPlaceholder(name) && placeholders.indexOf(name) === -1) {
          placeholders.push(name);
        }
      }
    }
  }

  /*
   * The OneUptime Health findings the server says of the same settings
   * (#12774), said here in place of them (withoutFindingsSaid): the
   * datastore passwords' only while every one the server names is said
   * here, which a password for a datastore OneUptime does not run is not.
   */
  const covers = [];
  /*
   * The server's finding of each of these secrets. A name here is a key
   * alone: the doctor reads ONEUPTIME_SECRET's value once, where it presents
   * it (ClusterKeyGuard).
   */
  const findingOfSecret = {
    REGISTER_PROBE_KEY: "shipped-probe-key",
    ONEUPTIME_SECRET: "shipped-cluster-key",
  };

  for (const name of Object.keys(findingOfSecret)) {
    if (placeholders.indexOf(name) !== -1) {
      covers.push(findingOfSecret[name]);
    }
  }

  if (
    (isPlaceholder("DATABASE_PASSWORD") ||
      decisions.some((decision) => {
        return decision.decision === "generate";
      })) &&
    !decisions.some((decision) => {
      return decision.decision === "external";
    })
  ) {
    covers.push("shipped-datastore-password");
  }

  if (placeholders.length > 0) {
    findings.push(
      Object.assign(
        finding(
          "secrets-placeholder",
          "fix",
          `${placeholders.join(", ")} in ${CONFIG_FILE} ${placeholders.length === 1 ? "is" : "are"} still the placeholder config.example.env ships, which everybody knows.`,
          "Run npm start: it gives each its own random value and restarts OneUptime with it.",
        ),
        { covers: covers },
      ),
    );
  }

  /*
   * PostgreSQL keeps the password it was created with, so npm start leaves
   * DATABASE_PASSWORD alone once the database exists: the guide changes it
   * in both places.
   */
  if (isPlaceholder("DATABASE_PASSWORD")) {
    findings.push(
      Object.assign(
        finding(
          "database-password-placeholder",
          "warn",
          `DATABASE_PASSWORD in ${CONFIG_FILE} is still the placeholder config.example.env ships, which everybody knows.`,
          `Change it in PostgreSQL and in ${CONFIG_FILE} together: ${DOCS_URL}#change-the-database-password`,
        ),
        { covers: covers },
      ),
    );
  }

  if (isPlaceholder("ENCRYPTION_SECRET")) {
    findings.push(
      finding(
        "shipped-encryption-secret",
        "warn",
        `ENCRYPTION_SECRET in ${CONFIG_FILE} is still the placeholder config.example.env ships, which everybody knows.`,
        `On a brand-new install before creating data, set ENCRYPTION_SECRET to a long random value (openssl rand -hex 32) and run npm start. On an install that already stores credentials, rotate it with npm run rotate-encryption-secret: changing the value alone makes stored credentials unreadable. ${GUIDES_ORIGIN}/docs/self-hosted/secrets#rotate-encryption_secret`,
      ),
    );
  }

  const host = String(settings.get("HOST") || "").trim();
  const hostname = splitHost(host).hostname;
  const hostIsRealDomain =
    Boolean(hostname) &&
    hostname.toLowerCase() !== "localhost" &&
    hostname !== "127.0.0.1" &&
    hostname !== "::1" &&
    !isIpAddress(hostname);

  if (hostIsRealDomain) {
    const placeholderCnames = [
      "STATUS_PAGE_CNAME_RECORD",
      "DASHBOARD_CNAME_RECORD",
    ].filter((name) => {
      return (
        String(settings.get(name) || "")
          .trim()
          .toLowerCase() === SHIPPED_CNAME_PLACEHOLDER
      );
    });

    if (placeholderCnames.length > 0) {
      findings.push(
        finding(
          "custom-domain-cname-placeholder",
          "warn",
          `${placeholderCnames.join(" and ")} in ${CONFIG_FILE} still ${placeholderCnames.length === 1 ? "points" : "point"} at the example placeholder ${SHIPPED_CNAME_PLACEHOLDER}, so custom domain verification will instruct users to point at the wrong target.`,
          `Run npm run doctor -- --fix (or set ${placeholderCnames.join(" and ")} to ${hostname} in ${CONFIG_FILE}) and run npm start.`,
        ),
      );
    }
  }

  const brokenBackupPasswords = [
    "DATABASE_BACKUP_PASSWORD",
    "DATABASE_RESTORE_PASSWORD",
  ].filter((name) => {
    const value = String(settings.get(name) || "").trim();
    return (
      isUnexpandedDatabasePassword(value) ||
      (value !== "" && isPlaceholderValue(value))
    );
  });

  if (brokenBackupPasswords.length > 0) {
    findings.push(
      finding(
        "backup-password-placeholder",
        "warn",
        `${brokenBackupPasswords.join(" and ")} in ${CONFIG_FILE} ${brokenBackupPasswords.length === 1 ? "holds" : "hold"} an unexpanded or placeholder password.`,
        `Run npm run doctor -- --fix (or leave ${brokenBackupPasswords.join(" and ")} empty in ${CONFIG_FILE} so backup.sh and restore.sh inherit DATABASE_PASSWORD automatically).`,
      ),
    );
  }

  return findings
    .concat(http2Findings(settings))
    .concat(day2ConfigFindings(settings))
    .concat(logLevelFindings(settings, finding))
    .concat(valueFindings(settings));
};

const LOOPBACK_HOSTNAMES = ["localhost", "127.0.0.1", "::1"];
const INTEGER_SETTING_NAMES = [
  "DATABASE_STATEMENT_TIMEOUT_MS",
  "DATABASE_LOCK_TIMEOUT_MS",
  "DATABASE_IDLE_IN_TRANSACTION_SESSION_TIMEOUT_MS",
  "DATABASE_CONNECTION_TIMEOUT_MS",
  "DATABASE_MIGRATION_WAIT_TIMEOUT_MS",
  "DATABASE_MAX_OPEN_CONNECTIONS",
  "WORKFLOW_TIMEOUT_IN_MS",
  "CLICKHOUSE_REQUEST_TIMEOUT_MS",
  "VALKEY_CONNECT_TIMEOUT_MS",
  "PROBE_MONITORING_WORKERS",
  "PROBE_MONITOR_FETCH_LIMIT",
  "PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS",
  "PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS",
];
const PROBE_INTEGER_KEY_PATTERN =
  /^GLOBAL_PROBE_\d+_(?:MONITORING_WORKERS|MONITOR_FETCH_LIMIT|SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS|CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS)$/;

/*
 * Pure: each value in config.env OneUptime cannot read, which leaves its
 * default, and each it reads but spells another way (SettingValues.js,
 * from the list of every setting, #12879), but for those said in their own
 * words already: the whole numbers day2ConfigFindings names together, HOST,
 * HTTP_PROTOCOL and PROVISION_SSL (Preflight's hostFindings) and
 * NGINX_HTTP2 (http2Findings).
 */
const valueFindings = (settings) => {
  return settingValueFindings(settings, readSettingRegistry())
    .filter((entry) => {
      return (
        INTEGER_SETTING_NAMES.indexOf(entry.name) === -1 &&
        !PROBE_INTEGER_KEY_PATTERN.test(entry.name) &&
        HOST_SETTING_NAMES.indexOf(entry.name) === -1 &&
        entry.name !== "NGINX_HTTP2"
      );
    })
    .map((entry) => {
      return finding(identityOf(entry), entry.level, entry.message, entry.fix);
    });
};

const isLoopbackHostname = (hostname) => {
  const normalized = String(hostname || "")
    .trim()
    .replace(/^\[|\]$/g, "")
    .toLowerCase();

  return (
    LOOPBACK_HOSTNAMES.indexOf(normalized) !== -1 ||
    /^127\./.test(normalized) ||
    /\.localhost$/.test(normalized)
  );
};

/*
 * Pure: Day 2 operational footguns in config.env:
 *   - inverted Probe classic-monitor batching (#11924: high workers + tiny
 *     fetch limit thrashes poll round-trips);
 *   - NODE_TLS_REJECT_UNAUTHORIZED=0 and NODE_EXTRA_CA_CERTS, which reach
 *     no container from config.env (#12974): TRUSTED_CA_CERTIFICATES_FILE
 *     trusts a certificate authority of your own (TrustedCaCertificates.js);
 *   - HTTP_PROTOCOL=https paired with localhost / loopback HOST (Secure cookie
 *     and HSTS sign-in loop trap);
 *   - non-integer numeric timeouts / pool limits (e.g. "30s" instead of 30000).
 */
const day2ConfigFindings = (settings) => {
  const findings = [];

  // 1. Inverted Probe classic-monitor batching (#11924).
  const probePrefixes = [];

  for (const key of settings.keys()) {
    const match = /^(GLOBAL_PROBE_\d+_|PROBE_)MONITORING_WORKERS$/.exec(key);

    if (match && probePrefixes.indexOf(match[1]) === -1) {
      probePrefixes.push(match[1]);
    }
  }

  for (const prefix of probePrefixes) {
    const workersKey = `${prefix}MONITORING_WORKERS`;
    const fetchKey = `${prefix}MONITOR_FETCH_LIMIT`;
    const workersRaw = String(settings.get(workersKey) || "").trim();
    const fetchRaw = String(settings.get(fetchKey) || "").trim();

    if (/^\d+$/.test(workersRaw) && /^\d+$/.test(fetchRaw)) {
      const workers = Number(workersRaw);
      const fetchLimit = Number(fetchRaw);

      if (workers > 10 && fetchLimit < 10) {
        findings.push(
          finding(
            "probe-workers-fetch-limit",
            "warn",
            `${workersKey}=${workers} is paired with ${fetchKey}=${fetchLimit} in ${CONFIG_FILE}: many probe workers with a tiny fetch batch size multiply poll round-trips and starve classic-monitor throughput.`,
            `Lower ${workersKey} (for example 5-10) and raise ${fetchKey} (for example 20-100) in ${CONFIG_FILE}, then run npm start.`,
          ),
        );
      }
    }
  }

  /*
   * 2. TLS settings config.env passes to no container (#12974): each with
   * its id (#12821), NODE_TLS_REJECT_UNAUTHORIZED=0 the server's for TLS
   * verification turned off, "insecure-tls-bypass".
   */
  for (const entry of tlsSettingInConfigFindings(settings)) {
    findings.push(
      finding(identityOf(entry), entry.level, entry.message, entry.fix),
    );
  }

  // 3. HTTP_PROTOCOL=https paired with localhost / loopback HOST.
  const protocol = String(settings.get("HTTP_PROTOCOL") || "")
    .trim()
    .toLowerCase();
  const rawHost = String(settings.get("HOST") || "").trim();
  const hostname = splitHost(rawHost).hostname;

  if (protocol === "https" && hostname && isLoopbackHostname(hostname)) {
    findings.push(
      finding(
        "https-with-loopback-host",
        "warn",
        `HTTP_PROTOCOL=https is paired with loopback HOST=${rawHost} in ${CONFIG_FILE}, which breaks Secure sign-in cookies over plain HTTP and can trap browsers in an HSTS redirect loop.`,
        `Set HTTP_PROTOCOL=http for local testing on ${rawHost}, or point HOST at a real domain served over HTTPS in ${CONFIG_FILE}, then run npm start.`,
      ),
    );
  }

  // 4. Non-integer numeric timeouts / connection-pool limits.
  const invalidNumeric = [];
  const checkedKeys = new Set();

  const checkNumericKey = (key) => {
    if (checkedKeys.has(key) || !settings.has(key)) {
      return;
    }

    checkedKeys.add(key);
    const value = String(settings.get(key) || "").trim();

    if (value !== "" && !/^\d+$/.test(value)) {
      invalidNumeric.push(`${key}=${value}`);
    }
  };

  for (const key of INTEGER_SETTING_NAMES) {
    checkNumericKey(key);
  }

  for (const key of settings.keys()) {
    if (PROBE_INTEGER_KEY_PATTERN.test(key)) {
      checkNumericKey(key);
    }
  }

  if (invalidNumeric.length > 0) {
    findings.push(
      finding(
        "setting-not-an-integer",
        "warn",
        `Non-integer numeric ${invalidNumeric.length === 1 ? "setting" : "settings"} in ${CONFIG_FILE}: ${invalidNumeric.join(", ")}. Timeouts and pool/worker limits must be plain integers without units.`,
        `Replace unit suffixes or invalid characters with plain integers (for example milliseconds like DATABASE_STATEMENT_TIMEOUT_MS=30000 or counts like DATABASE_MAX_OPEN_CONNECTIONS=25) in ${CONFIG_FILE}, then run npm start.`,
      ),
    );
  }

  return findings;
};

/*
 * The containers of this install, from `docker compose ps --all --format
 * json`: one JSON object a line (Compose 2.21 and later) or one array.
 */
const containersOf = (output) => {
  const text = String(output || "").trim();

  if (!text) {
    return [];
  }

  try {
    const parsed = JSON.parse(text);
    return Array.isArray(parsed) ? parsed : [parsed];
  } catch (_error) {
    return text
      .split("\n")
      .map((line) => {
        try {
          return JSON.parse(line);
        } catch (_lineError) {
          return null;
        }
      })
      .filter(Boolean);
  }
};

/*
 * A log's lines without Compose's "service-1  | " prefix and without the
 * blank ones: what a finding shows under it. A JSON line (LOG_FORMAT=json)
 * reads as the text format prints it (LogLineText.js, #12829).
 */
const logLinesOf = (output, limit) => {
  const lines = String(output || "")
    .split("\n")
    .map((line) => {
      const bar = line.indexOf(" | ");
      return readableLogLine(
        (bar !== -1 && bar < 60 ? line.slice(bar + 3) : line).trimEnd(),
      );
    })
    .filter((line) => {
      return line.trim().length > 0;
    });

  return lines.slice(-limit);
};

/*
 * Pure: a log's lines with each run of stack frames cut to its first
 * three, and a line that says how many more there were.
 */
const withFewerFramesOf = (lines) => {
  const shown = [];
  let frames = 0;
  let hidden = 0;
  const sayHidden = () => {
    if (hidden > 0) {
      shown.push(`    ... ${hidden} more ${hidden === 1 ? "frame" : "frames"}`);
      hidden = 0;
    }
  };

  for (const line of lines) {
    if (STACK_FRAME_LINE.test(line)) {
      frames += 1;

      if (frames <= STACK_FRAMES_SHOWN) {
        shown.push(line);
      } else {
        hidden += 1;
      }
    } else {
      sayHidden();
      frames = 0;
      shown.push(line);
    }
  }

  sayHidden();

  return shown;
};

/*
 * Pure: what a finding shows of a service's log, from its last lines (as
 * logLinesOf reads them): the last LOG_LINES, with runs of stack frames cut
 * short, and before them, when they do not show it, the last line that says
 * what failed and the two after it (#12823). A Node.js crash ends with a
 * stack trace that alone fills the lines a finding shows, and the error
 * above it is what says why.
 */
const logDetailsOf = (lines) => {
  const shown = withFewerFramesOf(lines);
  const tailStart = Math.max(0, shown.length - LOG_LINES);
  let errorAt = -1;

  for (let index = shown.length - 1; index >= 0; index -= 1) {
    if (ERROR_LINE.test(shown[index]) && !STACK_FRAME_LINE.test(shown[index])) {
      errorAt = index;
      break;
    }
  }

  if (errorAt === -1 || errorAt >= tailStart) {
    return shown.slice(tailStart);
  }

  if (errorAt + 3 >= tailStart) {
    return shown.slice(errorAt);
  }

  return shown
    .slice(errorAt, errorAt + 3)
    .concat(["..."], shown.slice(tailStart));
};

/*
 * Extracts CoreSSL lines from app container logs, preserving up to 2 immediate
 * continuation lines after each CoreSSL line so multi-line errors logged by
 * `logger.error(err)` right after `CoreSSL:EnsurePrimaryHostCertificate: failed`
 * are not stripped out.
 */
const coreSslLogLinesOf = (output, limit) => {
  const all = logLinesOf(output, limit || 2000);
  const collected = [];
  let followRemaining = 0;

  for (const line of all) {
    if (line.indexOf("CoreSSL") !== -1) {
      collected.push(line);
      followRemaining = 2;
    } else if (followRemaining > 0) {
      collected.push(line);
      followRemaining -= 1;
    }
  }

  return collected.slice(-6);
};

/*
 * Pure: the reason on the app's last CoreSSL failure line, or null. The
 * app writes Let's Encrypt's own reason and its next step there (#12969):
 * "CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for
 * <host>: <reason>".
 */
const coreSslReasonOf = (sslLog) => {
  const lines = sslLog || [];

  for (let index = lines.length - 1; index >= 0; index -= 1) {
    const line = String(lines[index]);
    const match =
      line.indexOf("CoreSSL") !== -1
        ? /failed to provision SSL for \S+?: (.+)$/.exec(line)
        : null;

    if (match && match[1].trim()) {
      return match[1].trim();
    }
  }

  return null;
};

/*
 * Pure: every service of the install (`docker compose config --services`)
 * against its container, and the last lines of the log of each that is not
 * running well (from `logsOf(service)`). `settings` are config.env's.
 */
const serviceFindings = (services, containers, logsOf, settings) => {
  const findings = [];
  const healthy = [];
  // Each service's log is read once, however many checks look at it.
  const readLogsOf = logsOf;
  const logsRead = new Map();
  logsOf = (service) => {
    if (!logsRead.has(service)) {
      logsRead.set(service, readLogsOf(service));
    }
    return logsRead.get(service);
  };

  for (const service of services) {
    const container = containers.find((entry) => {
      return entry.Service === service;
    });
    const logFix = `Read the lines above. For more, run npm run logs --services=${service}.`;

    if (!container) {
      findings.push(
        finding(
          { id: "service-no-container", component: service },
          "fix",
          `The ${service} service is not running: it has no container.`,
          "Run npm start to start every service.",
        ),
      );
      continue;
    }

    const state = String(container.State || "").toLowerCase();
    const health = String(container.Health || "").toLowerCase();
    const oomKilled =
      container.OOMKilled === true ||
      String(container.OOMKilled || "").toLowerCase() === "true";

    // A port of the probe's receivers another program holds (#12979).
    const probePortHint = (serviceLogs) => {
      return probeReceiverPortHint(service, serviceLogs, settings);
    };

    /*
     * A service that is up but not healthy yet, whose log says it waits for
     * PostgreSQL, Valkey or ClickHouse: which one, why, and what to check
     * (#12920).
     */
    const waitingFinding =
      state === "running" && (health === "unhealthy" || health === "starting")
        ? datastoreWaitFindingOf(
            service,
            logsOf(service),
            health === "unhealthy" ? "fix" : "warn",
            finding,
          )
        : null;

    if (oomKilled && (state === "restarting" || state !== "running")) {
      const serviceLogs = logsOf(service);
      findings.push(
        finding(
          { id: "service-oom-killed", component: service },
          "fix",
          `The ${service} service was killed by the out-of-memory killer (OOMKilled). Its last lines:`,
          outOfMemoryAdvice(settings),
          serviceLogs,
        ),
      );
    } else if (state === "restarting") {
      const serviceLogs = logsOf(service);
      findings.push(
        finding(
          { id: "service-restarting", component: service },
          "fix",
          `The ${service} service keeps restarting, so it never stays up. Its last lines:`,
          `${logFix}${probePortHint(serviceLogs)}${heapOutOfMemoryHint(service, serviceLogs, settings)}`,
          serviceLogs,
        ),
      );
    } else if (state !== "running") {
      const serviceLogs = logsOf(service);
      const exitCode = Number(container.ExitCode);
      const how =
        Number.isFinite(exitCode) && state === "exited"
          ? ` (exit code ${exitCode})`
          : state
            ? ` (${state})`
            : "";

      findings.push(
        finding(
          { id: "service-stopped", component: service },
          "fix",
          `The ${service} service stopped${how}. Its last lines:`,
          `${logFix} Then run npm start to start it again.${probePortHint(serviceLogs)}${heapOutOfMemoryHint(service, serviceLogs, settings)}`,
          serviceLogs,
        ),
      );
    } else if (
      (health === "starting" || health === "unhealthy") &&
      migrationInProgressOf(linesSinceDatastoreWait(logsOf(service)))
    ) {
      /*
       * Busy with a migration, not hung: restarting it would start it over.
       * Only one said since its last wait for a datastore, if any: one said
       * before it was cut short, and the wait is what it does now (#12920).
       */
      findings.push(
        migrationInProgressFinding(service, logsOf(service), finding),
      );
    } else if (waitingFinding) {
      findings.push(waitingFinding);
    } else if (health === "unhealthy") {
      const serviceLogs = logsOf(service);
      findings.push(
        finding(
          { id: "service-unhealthy", component: service },
          "fix",
          `The ${service} service runs, but fails its health check. Its last lines:`,
          `${logFix}${probePortHint(serviceLogs)}`,
          serviceLogs,
        ),
      );
    } else if (health === "starting") {
      findings.push(
        finding(
          { id: "service-starting", component: service },
          "warn",
          `The ${service} service is still starting.`,
          "Wait a minute, then run npm run doctor again.",
        ),
      );
    } else {
      healthy.push(service);
    }
  }

  if (healthy.length > 0 && healthy.length === services.length) {
    findings.push(
      finding(
        "services-running",
        "ok",
        `Every service is running: ${healthy.join(", ")}.`,
      ),
    );
  }

  return findings;
};

/*
 * What each service depends on (depends_on), from `docker compose config
 * --format json`: { service: [services] }, {} when it says nothing.
 */
const dependsOnOf = (output) => {
  let config;

  try {
    config = JSON.parse(String(output || ""));
  } catch (_error) {
    return {};
  }

  const rendered = (config && config.services) || {};
  const dependsOn = {};

  for (const service of Object.keys(rendered)) {
    const given = (rendered[service] && rendered[service].depends_on) || {};

    dependsOn[service] = Array.isArray(given)
      ? given.slice()
      : Object.keys(given);
  }

  return dependsOn;
};

/*
 * Pure: the services that wait for one that fails, by the one they wait
 * for: { app: ["ingress", "probe-1", "global-runner"] } (#12823). Compose
 * starts a service only once those it depends on are healthy: while app
 * keeps restarting, it never starts ingress, probe-1 and global-runner,
 * which are left created, or with no container when it gave up on them.
 * That is no fault of theirs, and npm start would only wait for app again.
 * A service waits through others that wait in turn (probe-1 for ingress,
 * which waits for app). `readDependsOn()` gives what each service depends
 * on, and is asked only when a service has not started while another
 * fails.
 */
const waitingServicesOf = (services, containers, readDependsOn) => {
  const conditionOf = (service) => {
    const container = containers.find((entry) => {
      return entry.Service === service;
    });

    if (!container) {
      return "waiting";
    }

    const state = String(container.State || "").toLowerCase();
    const health = String(container.Health || "").toLowerCase();

    if (state === "created") {
      return "waiting";
    }

    if (
      state === "running" &&
      health !== "unhealthy" &&
      health !== "starting"
    ) {
      return "up";
    }

    return "failing";
  };
  const conditions = {};

  for (const service of services) {
    conditions[service] = conditionOf(service);
  }

  const has = (condition) => {
    return services.some((service) => {
      return conditions[service] === condition;
    });
  };

  if (!has("waiting") || !has("failing")) {
    return {};
  }

  const dependsOn = readDependsOn() || {};
  // The first service that fails that `service` waits for, through those that wait in turn.
  const failingOf = (service, seen) => {
    for (const dependency of dependsOn[service] || []) {
      if (seen.indexOf(dependency) !== -1) {
        continue;
      }

      if (conditions[dependency] === "failing") {
        return dependency;
      }

      if (conditions[dependency] === "waiting") {
        const failing = failingOf(dependency, seen.concat([dependency]));

        if (failing) {
          return failing;
        }
      }
    }

    return null;
  };
  const waiting = {};

  for (const service of services) {
    const failing =
      conditions[service] === "waiting" ? failingOf(service, [service]) : null;

    if (failing) {
      waiting[failing] = (waiting[failing] || []).concat([service]);
    }
  }

  return waiting;
};

/*
 * Pure: the services check's findings, the finding of each service that
 * others wait for naming them (waitingServicesOf). Each finding of that
 * check starts "The <service> service".
 */
const withWaitingServices = (findings, waiting) => {
  const named = [];

  return findings.map((entry) => {
    const service = Object.keys(waiting).find((name) => {
      return (
        named.indexOf(name) === -1 &&
        entry.message.indexOf(`The ${name} service `) === 0
      );
    });

    if (!service) {
      return entry;
    }

    named.push(service);

    const others = waiting[service];
    const note =
      others.length === 1
        ? `The ${others[0]} service waits for it, so it has not started.`
        : `The ${listed(others)} services wait for it, so they have not started.`;
    const lastLines = " Its last lines:";
    const message = entry.message.endsWith(lastLines)
      ? `${entry.message.slice(0, -lastLines.length)} ${note}${lastLines}`
      : `${entry.message} ${note}`;

    return Object.assign({}, entry, { message: message });
  });
};

/*
 * What --logs reads of the logs (DoctorLogs.js): the errors of each
 * service, a line that reports one and is no stack frame; or, given a
 * reference, the places that name it.
 */
const logSearchFor = (reference) => {
  return logSearchOf({
    reference: reference,
    // A JSON line's level and message, never its keys (#12829).
    textOf: readableLogLine,
    isErrorLine: (text) => {
      return ERROR_LINE.test(text) && !STACK_FRAME_LINE.test(text);
    },
    isFrame: (text) => {
      return STACK_FRAME_LINE.test(text);
    },
  });
};

/*
 * Pure: the recent errors of every service, from `docker compose logs`
 * (each line "service-1  | ...", with its time first under --timestamps),
 * the last few of each, with the service named and each line's time. For
 * --logs.
 */
const recentErrorsOf = (output) => {
  const search = logSearchFor(null);

  for (const rawLine of String(output || "").split("\n")) {
    search.add(rawLine);
  }

  return search.errors().map((entry) => {
    return { service: entry.service, lines: entry.lines.map(shownLineOf) };
  });
};

/*
 * A place a reference is named (DoctorLogs.js's places()), as --reference
 * shows it: the last LINES_BEFORE_REFERENCE lines its container logged
 * before, then the lines from the first that names it. Each line with its
 * time; a stack frame without, its run cut to its first few.
 */
const referencePlaceLinesOf = (place) => {
  const lineOf = (entry) => {
    return STACK_FRAME_LINE.test(entry.text) ? entry.text : shownLineOf(entry);
  };

  return withFewerFramesOf(place.before.map(lineOf))
    .slice(-LINES_BEFORE_REFERENCE)
    .concat(withFewerFramesOf(place.lines.map(lineOf)));
};

/*
 * An option's value in argv, "--since 6h" or "--since=6h": undefined when
 * the option is not there, "" when it is with no value.
 */
const optionValueOf = (argv, name) => {
  for (let index = 0; index < argv.length; index += 1) {
    if (argv[index] === name) {
      const next = argv[index + 1];

      return next === undefined || next.startsWith("--") ? "" : next;
    }

    if (argv[index].startsWith(`${name}=`)) {
      return argv[index].slice(name.length + 1);
    }
  }

  return undefined;
};

/*
 * What --logs prints after the findings: the errors of every service in
 * the window, each with its time, or the places that name the reference.
 * Reads `docker compose logs --timestamps --since <window>` a line at a
 * time (streamInCwd), so a busy server's long window fills no buffer.
 */
const logsSectionOf = async (streamInCwd, since, reference) => {
  const search = logSearchFor(reference);
  const window = windowWordsOf(since);
  const result = await streamInCwd(
    "docker",
    ["compose", "logs", "--no-color", "--timestamps", "--since", since],
    search.add,
  );
  const lines = [""];
  const timedOut = Boolean(
    result && result.error && result.error.code === "ETIMEDOUT",
  );

  if (!timedOut && !succeeded(result)) {
    const said = String((result && result.stderr) || "")
      .split("\n")
      .filter((line) => {
        return line.trim().length > 0;
      })[0];
    const reason =
      said ||
      (result && result.error && (result.error.code || result.error.message)) ||
      `exit code ${result ? result.status : "unknown"}`;

    lines.push(`The services' logs could not be read (${reason}).`);
    return lines;
  }

  if (reference) {
    const places = search.places();

    if (places.length === 0) {
      lines.push(
        `No service logged a line that names reference ${reference} ${window}.`,
        `If the error is older, say how far back to look, such as npm run doctor -- --logs --reference ${reference} --since 7d.`,
      );
    } else {
      lines.push(`Lines that name reference ${reference}, ${window}:`);

      for (const place of places) {
        lines.push(`  ${place.service}`);

        for (const line of referencePlaceLinesOf(place)) {
          lines.push(`    ${line}`);
        }
      }

      const hidden = search.found() - search.shown();

      if (hidden > 0) {
        lines.push(
          `${hidden} more ${hidden === 1 ? "line names" : "lines name"} it after these.`,
        );
      }
    }
  } else {
    const errors = search.errors();

    if (errors.length === 0) {
      lines.push(`No service logged an error ${window}.`);
    } else {
      lines.push(
        `Errors ${window}, the last ${ERRORS_PER_SERVICE} of each service:`,
      );

      for (const entry of errors) {
        lines.push(`  ${entry.service}`);

        for (const line of entry.lines) {
          lines.push(`    ${shownLineOf(line)}`);
        }
      }
    }
  }

  if (timedOut) {
    lines.push(
      `Reading the logs took more than ${Math.round(LOG_READ_TIMEOUT_MS / 60000)} minutes, so only part of the window was read: a shorter --since reads less.`,
    );
  }

  return lines;
};

// The address the server is opened at, from HOST and HTTP_PROTOCOL.
const publicUrlOf = (settings) => {
  const host = String(settings.get("HOST") || "").trim();

  if (!host) {
    return null;
  }

  const protocol =
    String(settings.get("HTTP_PROTOCOL") || "").trim() === "https"
      ? "https"
      : "http";

  return `${protocol}://${host}`;
};

const isLoopbackOrEmpty = (host) => {
  const hostname = splitHost(host).hostname.toLowerCase();

  return (
    !hostname ||
    ["localhost", "127.0.0.1", "::1", "[::1]", "0.0.0.0", "::", "[::]"].indexOf(
      hostname,
    ) !== -1
  );
};

// What came back, in a few words: "HTTP 502", "connection refused".
const answerOf = (response) => {
  if (!response) {
    return "no answer";
  }

  if (response.error) {
    const words = {
      ECONNREFUSED: "connection refused",
      ENOTFOUND: "the name does not resolve",
      EAI_AGAIN: "the name does not resolve",
      ETIMEDOUT: "no answer in time",
      ECONNRESET: "the connection was closed",
      EHOSTUNREACH: "the host cannot be reached",
    };

    return words[response.error] || response.error;
  }

  return `HTTP ${response.status}`;
};

/*
 * What the app said is not ready, from /status/ready's JSON body, which
 * names the check that failed ("Postgres is not connected", "Valkey is not
 * connected", "OneUptime is starting..."). Null for any other answer: the
 * ingress's own error pages are not JSON.
 */
const notReadyReasonOf = (response) => {
  if (
    !response ||
    response.error ||
    response.status === 200 ||
    !response.json ||
    typeof response.json.message !== "string"
  ) {
    return null;
  }

  const message = response.json.message
    .replace(/\s+/g, " ")
    .trim()
    .replace(/\.$/, "");

  if (!message) {
    return null;
  }

  return message.length > 200 ? `${message.slice(0, 200)}...` : message;
};

/*
 * Pure: whether OneUptime answers at the ingress on this server, from the
 * answer to GET <ingress>/status/ready, and what the app said is not ready.
 */
const ingressFindings = (ingressUrl, response) => {
  if (response && response.status === 200) {
    return [
      finding("ingress-ready", "ok", `OneUptime answers at ${ingressUrl}.`),
    ];
  }

  const reason = notReadyReasonOf(response);

  return [
    finding(
      "ingress-not-ready",
      "fix",
      reason
        ? `OneUptime is not ready at ${ingressUrl} on this server (${answerOf(response)}: ${reason}), so nobody can use it.`
        : `OneUptime does not answer at ${ingressUrl} on this server (${answerOf(response)}), so nobody can use it.`,
      "Check the services above. While OneUptime starts, this takes a few minutes; then run npm run doctor again.",
    ),
  ];
};

// The fix line of a finding the server answered: its fix and where to make it.
const serverFixOf = (entry, publicUrl) => {
  const where = entry.adminPath
    ? `${publicUrl || ""}${entry.adminPath}`
    : entry.guidePath
      ? `${GUIDES_ORIGIN}${entry.guidePath}`
      : null;

  if (String(entry.id || "").indexOf("setup-") === 0 && where) {
    return entry.adminPath ? `Set it up at ${where}` : `See ${where}`;
  }

  if (entry.fixSentence && where) {
    return `${entry.fixSentence} ${where}`;
  }

  return entry.fixSentence || where;
};

/*
 * Where a finding the server answered is explained, with the commands that
 * confirm and fix it (#12794): its guide, on a line of its own, unless its
 * fix line ends with it already.
 */
const serverGuideOf = (entry, fix) => {
  const guide = entry.guidePath ? `${GUIDES_ORIGIN}${entry.guidePath}` : null;

  return guide && String(fix || "").indexOf(guide) === -1 ? guide : null;
};

/*
 * Pure: what to say about the server's own answer to POST
 * /api/admin/health/doctor: each of its findings, or why it did not answer.
 */
const serverFindings = (response, publicUrl) => {
  if (!response || response.error) {
    /*
     * Asked only once /status/ready answered 200 (#12760): OneUptime is up,
     * but did not say how it is, as when a datastore hangs. Nothing found
     * here is no all-clear: it would end in "Everything looks right."
     */
    return [
      finding(
        "server-not-answering",
        "fix",
        response && response.error === "ETIMEDOUT"
          ? `OneUptime did not answer its own health check within ${REQUEST_TIMEOUT_MS / 1000} seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.`
          : `OneUptime did not answer its own health check (${answerOf(response)}), so the doctor could not tell how its databases, migrations, queues and setup are.`,
        "Read the app's log with npm run logs --services=app, then run npm run doctor again.",
      ),
    ];
  }

  if (response.status === 404) {
    return [
      finding(
        "server-too-old",
        "warn",
        "This version of OneUptime cannot tell the doctor how its databases, migrations, queues and setup are.",
        "Update OneUptime with npm run update, then run npm run doctor again.",
      ),
    ];
  }

  if (response.status === 400 || response.status === 401) {
    return [
      finding(
        "server-key-refused",
        "warn",
        `OneUptime did not accept ONEUPTIME_SECRET from ${CONFIG_FILE}, so it runs with another one and the doctor cannot ask it how it is.`,
        `Run npm start, so OneUptime runs with the settings in ${CONFIG_FILE}.`,
      ),
    ];
  }

  /*
   * Asked inside the app's container: it runs with a key it refuses from
   * every caller, which the script there held back (DoctorInAppContainer.js).
   */
  if (response.skipped) {
    return [
      // diagnose.sh's id for the same key in the app pod (#12821).
      finding(
        "server-key-placeholder",
        "warn",
        "OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is.",
        `Set ONEUPTIME_SECRET in ${CONFIG_FILE} to a long random value (openssl rand -hex 32) and run npm start, so OneUptime runs with it.`,
      ),
    ];
  }

  if (response.status !== 200 || !response.json) {
    return [
      finding(
        "server-answer-unreadable",
        "warn",
        `OneUptime could not say how its databases, migrations, queues and setup are (${answerOf(response)}).`,
        "Read the app's log with npm run logs --services=app.",
      ),
    ];
  }

  const answer = response.json;
  const findings = [];
  // Info (#12885): worth knowing, nothing to fix - a note, after the rest.
  const notes = [];

  for (const entry of Array.isArray(answer.findings) ? answer.findings : []) {
    if (
      !entry ||
      !entry.sentence ||
      (entry.level !== "fix" &&
        entry.level !== "warn" &&
        entry.level !== "info")
    ) {
      continue;
    }

    const fix = entry.level === "info" ? null : serverFixOf(entry, publicUrl);
    const guide = serverGuideOf(entry, fix);
    // Lines under it, as written: a newer release's breaking changes.
    const details = (Array.isArray(entry.details) ? entry.details : [])
      .filter((line) => {
        return typeof line === "string" && line.trim();
      })
      .map((line) => {
        return `- ${line.trim()}`;
      });

    // With the server's own id, which --json keeps (#12821), and its guide (#12794).
    (entry.level === "info" ? notes : findings).push(
      Object.assign(
        finding(
          { id: entry.id, component: entry.title },
          entry.level === "info" ? "note" : entry.level,
          `${entry.title ? `${entry.title}: ` : ""}${entry.sentence}`,
          fix,
          details,
        ),
        { source: "server", sentence: entry.sentence },
        guide ? { guide: guide } : {},
      ),
    );
  }

  /*
   * The checks that could not run and are no finding of their own, a note
   * for each reason (#12759, UncheckedChecks): while one is, nothing says
   * the server is all right.
   */
  for (const note of uncheckedNotesOf(answer)) {
    findings.push(
      Object.assign(finding("server-checks-not-run", "note", note.message), {
        uncheckedCount: note.count,
        serverCheckedCount: note.checkedCount,
      }),
    );
  }

  if (findings.length === 0) {
    /*
     * The queues are moving only when the server read that a server takes
     * jobs from each of them and their scheduled jobs are on time (#12927):
     * it lists "queue-workers" as checked. Where Valkey refuses CLIENT
     * LIST, or from a server older than that check, nobody knows.
     */
    const isQueueWorkersChecked =
      Array.isArray(answer.checked) &&
      answer.checked.indexOf("queue-workers") !== -1;

    findings.push(
      finding(
        "server-healthy",
        "ok",
        isQueueWorkersChecked
          ? "PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up."
          : "PostgreSQL, ClickHouse and Valkey answer, migrations are complete and the server is set up.",
      ),
    );

    if (!isQueueWorkersChecked) {
      findings.push(
        finding(
          "queue-workers-unchecked",
          "note",
          "Whether a server takes jobs from the background queues could not be read: Valkey may not list its connections (CLIENT LIST), or OneUptime is older than this check.",
        ),
      );
    }
  }

  const version = answer.version || {};

  if (version.current && !version.isUpdateAvailable) {
    findings.push(
      finding(
        "version-current",
        "ok",
        version.latest
          ? `OneUptime ${version.current}, the latest release.`
          : `OneUptime ${version.current}.`,
      ),
    );
  }

  return findings.concat(notes);
};

// Where the products to run are chosen, and what SERVER_PRODUCTS takes.
const PRODUCTS_GUIDE = `${DOCS_URL}#run-only-what-you-need`;
const PRODUCTS_ADMIN_PATH = "/admin/settings/products";

// How many products a line names before "and N more".
const PRODUCTS_NAMED = 6;

// "Logs", "Logs and Traces", "Logs, Metrics and Traces", "A, B, C, D, E, F and 3 more".
const productList = (products) => {
  const titles = products.map((entry) => {
    return String(entry.title || entry.product || "");
  });

  if (titles.length > PRODUCTS_NAMED) {
    return `${titles.slice(0, PRODUCTS_NAMED).join(", ")} and ${titles.length - PRODUCTS_NAMED} more`;
  }

  return listed(titles);
};

/*
 * Pure: which products the server switches off (#7481), from the server's
 * answer (`products`, Common's InstallationHealthUtil.getProducts), so that
 * "where did Logs go?" is answered on the command line too. A product an
 * admin switched off is a choice, not a fault: notes, shown whenever there
 * are any and never counted. Only what SERVER_PRODUCTS got wrong, while it
 * is what applies, is worth a look. An older server says nothing of them.
 */
const productsFindings = (products, publicUrl) => {
  if (!products || typeof products !== "object") {
    return [];
  }

  const findings = [];
  const switchedOff = Array.isArray(products.switchedOff)
    ? products.switchedOff
    : [];
  const offByIngestion = Array.isArray(products.offByIngestion)
    ? products.offByIngestion
    : [];
  const unknownNames = Array.isArray(products.unknownNames)
    ? products.unknownNames.filter((name) => {
        return typeof name === "string" && name;
      })
    : [];
  const isSaved = products.source === "saved";

  if (switchedOff.length === 0) {
    findings.push(
      finding(
        "products-all-on",
        "ok",
        "Products: every product is switched on.",
      ),
    );
  } else {
    const count = `${products.onCount} of ${products.switchableCount} on`;
    const where = isSaved
      ? `set in the Admin Dashboard${publicUrl ? ` at ${publicUrl}${PRODUCTS_ADMIN_PATH}` : ""}`
      : `set by SERVER_PRODUCTS in ${CONFIG_FILE}`;

    findings.push(
      finding(
        "products-switched-off",
        "note",
        products.presetTitle
          ? `Products: ${products.presetTitle} (${count}), ${where}.`
          : `Products: ${count}, ${where}. Switched off: ${productList(switchedOff)}.`,
      ),
    );
  }

  // Once an admin saved the page, SERVER_PRODUCTS no longer applies.
  if (!isSaved && unknownNames.length > 0) {
    findings.push(
      finding(
        "products-unknown-names",
        "warn",
        `SERVER_PRODUCTS in ${CONFIG_FILE} names what OneUptime does not know, so it left ${unknownNames.length === 1 ? "it" : "them"} out: ${unknownNames.join(", ")}.`,
        `Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run npm start. See ${PRODUCTS_GUIDE}`,
      ),
    );
  }

  if (products.isTelemetryIngestionStopped && offByIngestion.length > 0) {
    findings.push(
      finding(
        "telemetry-ingestion-stopped",
        "note",
        `Telemetry ingestion is stopped (DISABLE_TELEMETRY_INGESTION=true), so ${productList(offByIngestion)} ${offByIngestion.length === 1 ? "is" : "are"} off for every project.`,
      ),
    );
  }

  if (products.shouldSuggestStoppingIngestion) {
    findings.push(
      finding(
        "telemetry-ingestion-unneeded",
        "note",
        `Every telemetry product is switched off, but telemetry ingestion still runs. You can also stop it to save memory: set DISABLE_TELEMETRY_INGESTION=true in ${CONFIG_FILE}, then run npm start.`,
      ),
    );
  }

  return findings;
};

/*
 * Pure: whether HOST reaches this OneUptime, from the answer to GET
 * <HOST>/status-page-api/custom-domain-readiness/<proof>, a proof only this
 * installation accepts.
 */
const addressFindings = (publicUrl, response) => {
  if (response && response.status === 200) {
    return [
      finding("address-reaches", "ok", `${publicUrl} reaches this OneUptime.`),
    ];
  }

  if (response && !response.error) {
    return [
      finding(
        "address-not-this-oneuptime",
        "fix",
        `${publicUrl} answers (${answerOf(response)}), but not as this OneUptime, so people who open it do not reach this server.`,
        "Point HOST's DNS record at this server. If a proxy is in front, have it pass every request on to OneUptime, with the host name the browser asked for.",
      ),
    ];
  }

  return [
    finding(
      "address-unreachable-from-server",
      "warn",
      `This server could not open ${publicUrl} (${answerOf(response)}).`,
      "If people can open it from elsewhere, nothing is wrong: some networks do not let a server reach its own public address. If they cannot, point HOST's DNS record at this server and open ports 80 and 443 in its firewall.",
    ),
  ];
};

/*
 * The host names OneUptime's ingress serves the whole application on
 * besides HOST (server_name in Nginx/default.conf.template): a request that
 * names one of them still reaches the dashboard, and any other name is
 * served as a status page's custom domain.
 */
const INGRESS_OWN_NAMES = ["localhost", "ingress"];

// A host name as two can be compared: lower case, no brackets, no trailing dot.
const comparableHostname = (hostname) => {
  let text = String(hostname || "")
    .trim()
    .toLowerCase();

  if (text.startsWith("[") && text.endsWith("]")) {
    text = text.slice(1, -1);
  }

  return text.endsWith(".") ? text.slice(0, -1) : text;
};

const PROXY_GUIDE = `${DOCS_URL}#use-your-own-reverse-proxy`;

/*
 * Pure: whether whatever stands in front of OneUptime - a reverse proxy, a
 * load balancer, a CDN - passes on what the browser asked for (#7050), from
 * the answer to the proof request addressFindings reads: the app says the
 * host name the request reached it with and whether it took it for HTTPS
 * (`request`, CustomDomainServerReadiness.answerTo). Nothing to say when the
 * request did not reach this OneUptime (addressFindings says so), or when
 * the server is older and does not say.
 *
 *   - The host name. OneUptime's ingress routes by it: HOST, localhost and
 *     ingress reach the application, and any other name is served as a
 *     status page's custom domain. A proxy that sends its upstream's name
 *     instead of the browser's (Nginx's default) sends HOST's visitors
 *     there: "OneUptime is not set up for this address", sign-in "Page not
 *     found". The app reads the Host header alone, never X-Forwarded-Host.
 *   - The scheme. A proxy that ends TLS and sends no X-Forwarded-Proto makes
 *     the app take HTTPS visitors for plain HTTP: links it writes for status
 *     pages start with http://, the sign-in cookies of status pages and
 *     dashboards on custom domains are not kept on HTTPS, and Twilio's calls
 *     to incoming call policies fail their signature check.
 *
 * Who a visitor is (X-Forwarded-For) is the Health page's "Visitors share an
 * address" card, which reads it from real sign-ins: one request from this
 * server cannot tell a proxy that drops it from no proxy at all.
 */
const proxyFindings = (publicUrl, host, response) => {
  const seen =
    response && response.status === 200 && response.json
      ? response.json.request
      : null;

  if (!seen || typeof seen !== "object") {
    return [];
  }

  const findings = [];
  const expected = comparableHostname(splitHost(host).hostname);
  const reached =
    typeof seen.host === "string" ? comparableHostname(seen.host) : "";
  const hostFix =
    "Have the proxy pass on the Host header the browser sent: Caddy and Traefik do unless told otherwise, Nginx with proxy_set_header Host $host; and Apache with ProxyPreserveHost On. A cloud load balancer passes it on.";

  if (reached !== expected) {
    const as = reached ? `as ${reached}` : "with no host name it could read";

    findings.push(
      INGRESS_OWN_NAMES.indexOf(reached) !== -1
        ? finding(
            "proxy-rewrites-host",
            "warn",
            `A proxy in front of OneUptime changes the host name: a request to ${publicUrl} reached OneUptime ${as}. The dashboard still opens, but status pages and dashboards on their own domains cannot be served through this proxy.`,
            `${hostFix} See ${PROXY_GUIDE}`,
          )
        : finding(
            "proxy-rewrites-host",
            "fix",
            `A proxy in front of OneUptime changes the host name: a request to ${publicUrl} reached OneUptime ${as}, so people who open ${publicUrl} get "OneUptime is not set up for this address", and signing in fails.`,
            `${hostFix} See ${PROXY_GUIDE}`,
          ),
    );
  }

  if (publicUrl.indexOf("https:") === 0 && seen.isHttps === false) {
    findings.push(
      finding(
        "proxy-drops-forwarded-proto",
        "warn",
        `A proxy in front of OneUptime drops X-Forwarded-Proto: OneUptime took an HTTPS request to ${publicUrl} for plain HTTP. Links it writes for status pages start with http://, the sign-in cookies of status pages and dashboards on custom domains are not kept on HTTPS, and Twilio's calls to incoming call policies are refused.`,
        `Have the proxy send X-Forwarded-Proto: https. Caddy, Traefik and cloud load balancers send it; in Nginx add proxy_set_header X-Forwarded-Proto $scheme; See ${PROXY_GUIDE}`,
      ),
    );
  }

  if (findings.length === 0) {
    findings.push(
      finding(
        "proxy-passes-host",
        "ok",
        `Requests to ${publicUrl} reach OneUptime with their host name${publicUrl.indexOf("https:") === 0 ? " and as HTTPS" : ""}.`,
      ),
    );
  }

  return findings;
};

/*
 * Pure: the certificate HOST presents on port 443, when PROVISION_SSL is
 * on. `certificate` is { authorized, authorizationError, subject, issuer,
 * validTo, altNames } or { error }; `sslLog` the app's last CoreSSL lines;
 * `acme` config.env's ACME_DIRECTORY_URL and ACME_DNS_PROVIDER, as
 * { directoryUrl, dnsProvider }, when it sets them (#12984).
 */
const certificateFindings = (hostname, certificate, now, sslLog, acme) => {
  const directoryUrl = String((acme && acme.directoryUrl) || "").trim();
  const dnsProvider = String((acme && acme.dnsProvider) || "").trim();
  const dnsProviderTitle =
    { cloudflare: "Cloudflare", route53: "Amazon Route 53" }[
      dnsProvider.toLowerCase()
    ] || dnsProvider;
  // Who checks HOST's name: Let's Encrypt, or the ACME server config.env names.
  const authority = directoryUrl ? "the ACME server" : "Let's Encrypt";
  // The app's last CoreSSL line says why, and what to do (#12969).
  const logFix = coreSslReasonOf(sslLog)
    ? `Do what the app's last CoreSSL line above says: it gives ${directoryUrl || dnsProvider ? "the order's" : "Let's Encrypt's"} own reason, and the next step.`
    : dnsProvider
      ? `Check that the ACME_DNS_ settings in config.env may add TXT records to HOST's zone through ${dnsProviderTitle}, so ${authority} can check the domain over DNS.`
      : `Check that HOST's DNS record points at this server and port 80 is open to ${directoryUrl ? "the ACME server" : "the internet"}, so ${authority} can check the domain.`;

  if (!certificate || certificate.error) {
    return [
      finding(
        "https-not-answering",
        "fix",
        `PROVISION_SSL=true, but ${hostname} does not answer over HTTPS on port 443 (${answerOf(certificate)}).`,
        logFix,
        sslLog,
      ),
    ];
  }

  const validTo = new Date(certificate.validTo);

  if (!certificate.authorized) {
    return [
      finding(
        "certificate-not-issued",
        "fix",
        `The certificate for ${hostname} is not issued yet: browsers warn about the one the ingress serves now (${certificate.authorizationError || "not trusted"}).${sslLog.length > 0 ? " The app's last lines about it:" : ""}`,
        logFix,
        sslLog,
      ),
    ];
  }

  if (Number.isNaN(validTo.getTime())) {
    return [];
  }

  const msLeft = validTo.getTime() - now.getTime();
  const daysLeft = Math.floor(msLeft / DAY_MS);
  const when = validTo.toISOString().slice(0, 10);
  /*
   * A certificate that lives less than 90 days - an ACME server of your own
   * may issue HOST's for a day (#12984) - expires soon in the same share of
   * its life as a 90-day one does in CERTIFICATE_WARN_DAYS.
   */
  const lifetimeMs =
    validTo.getTime() - new Date(certificate.validFrom || "").getTime();
  const warnMs =
    CERTIFICATE_WARN_DAYS *
    DAY_MS *
    (lifetimeMs > 0 && lifetimeMs < 89 * DAY_MS
      ? lifetimeMs / (90 * DAY_MS)
      : 1);

  if (daysLeft < 0) {
    return [
      finding(
        "certificate-expired",
        "fix",
        `The certificate for ${hostname} expired on ${when}.`,
        logFix,
        sslLog,
      ),
    ];
  }

  if (msLeft < warnMs) {
    return [
      finding(
        "certificate-expiring",
        "warn",
        `The certificate for ${hostname} expires on ${when}, in ${daysLeft >= 1 ? `${daysLeft} days` : `${Math.floor(msLeft / (60 * 60 * 1000))} hours`}, and has not been renewed yet.`,
        logFix,
        sslLog,
      ),
    ];
  }

  return [
    finding(
      "certificate-valid",
      "ok",
      `The certificate for ${hostname}${certificate.issuer ? `, from ${certificate.issuer},` : ""} is valid until ${when}.`,
    ),
  ];
};

// Pure: free disk where Docker keeps its images and volumes, of a disk of `totalBytes` when df said its size.
const diskFindings = (freeBytes, rootDirectory, totalBytes) => {
  if (
    freeBytes !== null &&
    freeBytes !== undefined &&
    freeBytes < MINIMUM_FREE_DISK_TO_RUN_BYTES
  ) {
    return [
      finding(
        "disk-low",
        "fix",
        `The disk at ${rootDirectory}, where Docker keeps OneUptime's images and databases, is nearly full: ${Math.round(freeBytes / (1000 * 1000))} MB free. The databases stop when it fills.`,
        FREE_DISK_FIX,
      ),
    ];
  }

  return fromPreflight(
    resourceFindings(0, freeBytes, rootDirectory, null, totalBytes),
  );
};

// "1 thing to fix.", "3 things to fix, and 2 worth a look.", "Everything looks right."
const summaryOf = (findings) => {
  const toFix = findings.filter((entry) => {
    return entry.level === "fix";
  }).length;
  const toWarn = findings.filter((entry) => {
    return entry.level === "warn";
  }).length;
  const things = (count) => {
    return `${count} ${count === 1 ? "thing" : "things"}`;
  };

  if (toFix > 0 && toWarn > 0) {
    return `${things(toFix)} to fix, and ${toWarn} worth a look.`;
  }

  if (toFix > 0) {
    return `${things(toFix)} to fix.`;
  }

  if (toWarn > 0) {
    return `Nothing to fix. ${things(toWarn)} worth a look.`;
  }

  // Never while a check of the server's could not run (#12759).
  const unchecked = uncheckedSummaryOf(findings);

  if (unchecked) {
    return unchecked;
  }

  return "Everything looks right.";
};

// The mark of a note: neither a fault nor a pass.
const NOTE_MARK = "•";

// A finding's lines: the mark and what is wrong, then its details and its fix, indented.
const linesOf = (entry) => {
  const mark =
    entry.level === "fix"
      ? MARKS.stop
      : entry.level === "ok"
        ? MARKS.ok
        : entry.level === "note"
          ? NOTE_MARK
          : MARKS.warn;
  const lines = [`  ${mark} ${entry.message}`];

  for (const detail of entry.details) {
    lines.push(`        ${detail}`);
  }

  if (entry.fix) {
    lines.push(`      Fix: ${entry.fix}`);
  }

  // Where it is explained, with the commands that confirm and fix it (#12794).
  if (entry.guide) {
    lines.push(`      Guide: ${entry.guide}`);
  }

  return lines;
};

/*
 * Pure: what --json prints of a run of npm run doctor in `folder`
 * (DoctorReport.js, #12821). given: { folder, host, now, findings, answer
 * (the server's answer to the doctor, or null), exitCode }.
 */
const composeReportOf = (given) => {
  return doctorReportOf({
    tool: "npm-run-doctor",
    checkedAt: given.now,
    target: { kind: "docker-compose", folder: given.folder, host: given.host },
    findings: given.findings,
    answer: given.answer,
    summary: summaryOf(given.findings),
    exitCode: given.exitCode,
  });
};

const defaultRunCommand = (command, args, options) => {
  // Standard input only for a command given some: a secret it reads there.
  const input = options ? options.input : undefined;

  return spawnSync(command, args, {
    cwd: (options && options.cwd) || process.cwd(),
    env: (options && options.env) || process.env,
    encoding: "utf8",
    input: input,
    stdio: [input === undefined ? "ignore" : "pipe", "pipe", "pipe"],
    // A fix's command may wait longer (DoctorFixes.js).
    timeout: (options && options.timeout) || COMMAND_TIMEOUT_MS,
    maxBuffer: 64 * 1024 * 1024,
  });
};

/*
 * Asks a URL, with a GET unless options.method names another method, which
 * sends an empty body (Content-Length: 0): { status, body, json } or
 * { error } (an error code). It never follows a redirect and accepts any
 * certificate: the certificate check says what is wrong with one.
 */
const defaultRequest = (url, options) => {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (answer) => {
      if (!settled) {
        settled = true;
        resolve(answer);
      }
    };

    let request;

    try {
      const client = url.indexOf("https:") === 0 ? https : http;
      const method = (options && options.method) || "GET";
      const headers = Object.assign({}, (options && options.headers) || {});

      if (method !== "GET") {
        headers["Content-Length"] = "0";
      }

      request = client.request(
        url,
        {
          method: method,
          headers: headers,
          rejectUnauthorized: false,
          timeout: REQUEST_TIMEOUT_MS,
        },
        (response) => {
          let body = "";
          response.setEncoding("utf8");
          response.on("data", (chunk) => {
            if (body.length < 4 * 1024 * 1024) {
              body += chunk;
            }
          });
          response.on("end", () => {
            let json = null;

            try {
              json = JSON.parse(body);
            } catch (_error) {
              json = null;
            }

            finish({ status: response.statusCode, body: body, json: json });
          });
        },
      );
    } catch (error) {
      finish({ error: (error && error.code) || "EINVAL" });
      return;
    }

    request.on("timeout", () => {
      request.destroy();
      finish({ error: "ETIMEDOUT" });
    });
    request.on("error", (error) => {
      finish({ error: (error && error.code) || "ERROR" });
    });
    request.end();
  });
};

const nameOf = (entity) => {
  if (!entity) {
    return "";
  }

  return entity.O || entity.CN || "";
};

/*
 * The certificate a host presents, for certificateFindings. `trustedCa`:
 * the certificate authorities of TRUSTED_CA_CERTIFICATES_FILE, in PEM form,
 * which it is checked against besides the public ones - an ACME server of
 * your own issues HOST's (#12984).
 */
const defaultCertificate = (hostname, port, trustedCa) => {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (answer) => {
      if (!settled) {
        settled = true;
        resolve(answer);
      }
    };

    const socket = tls.connect(
      {
        host: hostname,
        port: port,
        servername: hostname,
        rejectUnauthorized: false,
        timeout: TLS_TIMEOUT_MS,
        ...(trustedCa ? { ca: [...tls.rootCertificates, trustedCa] } : {}),
      },
      () => {
        const certificate = socket.getPeerCertificate() || {};

        finish({
          authorized: socket.authorized,
          authorizationError: socket.authorizationError
            ? String(socket.authorizationError)
            : null,
          subject: nameOf(certificate.subject),
          issuer: nameOf(certificate.issuer),
          validTo: certificate.valid_to || null,
          validFrom: certificate.valid_from || null,
          altNames: certificate.subjectaltname || "",
        });
        socket.end();
      },
    );

    socket.on("timeout", () => {
      socket.destroy();
      finish({ error: "ETIMEDOUT" });
    });
    socket.on("error", (error) => {
      finish({ error: (error && error.code) || "ERROR" });
    });
  });
};

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

/*
 * What the server says of itself (#6826), asked at the ingress on this host:
 * where ONEUPTIME_HTTP_PORT publishes it, under localhost, the name it
 * serves OneUptime under whatever address it listens on (#10024), with
 * config.env's key. A POST, as every request that presents the cluster key,
 * and the key URI-encoded, as the app presents its own and compares what it
 * is sent (ClusterKeyAuthorization.getClusterKey): a key with + / = @ & % or
 * a letter beyond ASCII is accepted too, and Node's http can send it.
 * Asked only once OneUptime answers there (ready, the answer to READY_PATH),
 * and resolves null, asking nothing, while it does not or config.env holds
 * no key of its own. given: run's options, for given.request. npm run
 * finish-setup asks with it too (FinishSetup.js, #12847), so the key is
 * presented in this one place on a Docker Compose host, which
 * ClusterKeyGuard holds. While the ingress takes the PROXY protocol
 * (#12980), at 127.0.0.1:7848, where it takes this server's own requests
 * without it, as READY_PATH is asked.
 */
const askTheServer = (given, settings, ready) => {
  const request = given.request || defaultRequest;
  const proxyProtocol = readsProxyProtocol(
    settings.get(PROXY_PROTOCOL_SETTING),
  );
  const ingress = ingressRequestOf(
    settings.get("ONEUPTIME_HTTP_PORT"),
    proxyProtocol,
  );
  const ingressUrl = ingress ? ingress.url : "http://localhost";
  const ingressHost = ingress ? ingress.host : "localhost";
  const secret = String(settings.get("ONEUPTIME_SECRET") || "").trim();

  if (ready && ready.status === 200 && secret && !isPlaceholderValue(secret)) {
    return request(`${ingressUrl}${DOCTOR_PATH}`, {
      method: "POST",
      headers: { Host: ingressHost, clusterkey: encodeURIComponent(secret) },
    });
  }

  return Promise.resolve(null);
};

/*
 * Runs every check and prints what it found. Returns the exit code: 1 when
 * something is marked ✗, 0 otherwise (always 0 after `npm start`).
 * Options, every effect passed in: cwd, env, log, argv, runCommand
 * (spawnSync's signature; its options may hold `input`, for standard
 * input), streamCommand(command, args, options, onLine) for the logs
 * (runCommand's output, a line at a time, when not given),
 * request(url, { method, headers }), certificate(hostname, port),
 * askOtlpGrpc(target, { proxyProtocol }) (OtlpGrpcCheck.js's), interfaces,
 * now, backupSchedule (BackupSchedule.js's scheduleBackups' signature),
 * offsiteCheck (BackupOffsiteCheck.js's checkOffsite's), doctorSchedule
 * (DoctorSchedule.js's scheduleDoctor's), sendHostChecks
 * (HostChecksReport.js's, handed `request` when one is given), and for
 * --fix: ask(question) (resolves the answer, or null when no one can
 * answer), fileSystem (config.env's writes), host (this machine, as
 * Preflight.js's dockerBootFindings takes it).
 */
const run = async (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const env = given.env || process.env;
  const argv = given.argv || process.argv.slice(2);
  /*
   * --json: the run as one JSON document, and nothing else (DoctorReport.js);
   * --quiet: nothing when all is well, else what needs attention (#12821).
   * Either way what the checks print on their way is not shown, and the
   * exit code is the one the run ends with without them.
   */
  const asJson = argv.indexOf("--json") !== -1;
  const quiet = !asJson && argv.indexOf("--quiet") !== -1;
  const say = given.log || console.log;
  // What it says, kept for --bundle's report.txt (SupportBundle.js, #12797).
  const said = [];
  const log = asJson || quiet ? () => {} : keepWhatIsSaid(say, said);
  const request = given.request || defaultRequest;
  const certificate = given.certificate || defaultCertificate;
  const askOtlpGrpc = given.askOtlpGrpc || defaultAskOtlpGrpc;
  const now = given.now || new Date();
  const interfaces =
    given.interfaces === undefined ? os.networkInterfaces() : given.interfaces;

  const afterStart = argv.indexOf("--after-start") !== -1;
  // After a step of npm start failed (DoctorOnFailure.sh, #12806).
  const afterFailure = argv.indexOf("--after-failure") !== -1;
  const showAll = argv.indexOf("--all") !== -1;
  const shouldFix = argv.indexOf("--fix") !== -1;
  // Yes to every fix --fix offers, without asking: for scripts (#12826).
  const answerYes = argv.indexOf("--yes") !== -1;
  // Everything support asks for, in one archive to attach (#12797).
  const writeBundle = argv.indexOf("--bundle") !== -1;
  // --since and --reference read the logs too, as --logs does (#12824).
  const givenSince = optionValueOf(argv, "--since");
  const givenReference = optionValueOf(argv, "--reference");
  const showLogs =
    argv.indexOf("--logs") !== -1 ||
    givenSince !== undefined ||
    givenReference !== undefined;
  const reference =
    givenReference === undefined ? null : referenceOf(givenReference);
  const since =
    givenSince === undefined
      ? reference
        ? DEFAULT_REFERENCE_SINCE
        : DEFAULT_SINCE
      : sinceOf(givenSince);
  /*
   * --report: what this run found told to OneUptime Health (#12820,
   * HostChecksReport.js); --every: how often the schedule that runs it does
   * (DoctorSchedule.js), none for a run by hand.
   */
  const shouldReport = argv.indexOf("--report") !== -1;
  const givenEvery = optionValueOf(argv, "--every");
  const everyMinutes =
    givenEvery === undefined ? null : everyMinutesOf(givenEvery);
  // HOST, and the server's answer to the doctor, for --json's report, once read.
  let reportHost = null;
  let serverAnswer = null;

  /*
   * How a run ends: as printed on the way, or with --json the report, and
   * with --quiet what needs attention. Returns the exit code.
   */
  const ended = (code, endFindings) => {
    if (asJson) {
      say(
        JSON.stringify(
          composeReportOf({
            folder: cwd,
            host: reportHost,
            now: now,
            findings: endFindings,
            answer: serverAnswer,
            exitCode: code,
          }),
          null,
          2,
        ),
      );
    } else if (quiet) {
      const lines = quietLinesOf(endFindings, summaryOf(endFindings), linesOf);

      if (lines.length > 0) {
        say(lines.join("\n"));
      }
    }

    return code;
  };
  // A run that stops at its start, on this finding.
  const stop = (code, entry) => {
    log(linesOf(entry).join("\n"));
    return ended(code, [entry]);
  };

  if (since === null) {
    return stop(
      2,
      finding(
        "doctor-option-invalid",
        "fix",
        givenSince
          ? `--since ${givenSince} is not a time to read the logs from.`
          : "--since needs how far back to read the logs.",
        "Give how far back to read, such as --since 30m, --since 6h or --since 2d, or a date, such as --since 2026-12-04.",
      ),
    );
  }

  if (givenReference !== undefined && reference === null) {
    return stop(
      2,
      finding(
        "doctor-option-invalid",
        "fix",
        givenReference
          ? `--reference ${givenReference} is not a reference.`
          : "--reference needs the reference to look for.",
        "Give the reference the error message shows, such as --reference 1a2b3c4d.",
      ),
    );
  }

  if (givenEvery !== undefined && (!shouldReport || everyMinutes === null)) {
    return stop(
      2,
      finding(
        "doctor-option-invalid",
        "fix",
        !shouldReport
          ? "--every says how often a schedule runs --report, so it goes with --report."
          : givenEvery
            ? `--every ${givenEvery} is not how often the doctor may run.`
            : "--every needs how often the doctor runs.",
        "Give 5m, 10m, 15m, 30m or 1h, such as --report --every 15m, or leave --every out for a run by hand.",
      ),
    );
  }

  // --fix asks before each fix it makes, and says what it did: no report (#12821).
  if (shouldFix && (asJson || quiet)) {
    return stop(
      2,
      finding(
        "doctor-option-invalid",
        "fix",
        `--fix asks before each fix it makes, and says what it changed, so it does not run with ${asJson ? "--json" : "--quiet"}.`,
        "Run npm run doctor -- --fix on its own, then check again.",
      ),
    );
  }

  /*
   * --bundle puts the report it prints in its archive, as report.txt, and
   * --json and --quiet print no report: refused, as --fix is, rather than
   * an archive without it (#12797).
   */
  if (writeBundle && (asJson || quiet)) {
    return stop(
      2,
      finding(
        "doctor-option-invalid",
        "fix",
        `--bundle puts the report it prints in the archive it writes, so it does not run with ${asJson ? "--json" : "--quiet"}.`,
        "Run npm run doctor -- --bundle on its own, and attach the archive it writes.",
      ),
    );
  }

  // Said before the checks, which take a few seconds, under what npm start printed.
  if (afterFailure) {
    log("npm start did not finish. Running npm run doctor to see why:");
  }

  const findings = [];
  const add = (list) => {
    for (const entry of list) {
      findings.push(entry);
    }
  };

  const configPath = path.join(cwd, CONFIG_FILE);

  if (!fs.existsSync(configPath)) {
    return stop(
      afterStart ? 0 : 1,
      finding(
        "config-missing",
        "fix",
        `${CONFIG_FILE} is missing, so this folder holds no OneUptime to check.`,
        "Run npm run doctor in the oneuptime folder that npm start ran in.",
      ),
    );
  }

  // A config.env this user cannot read: whose it is (ConfigFileAccess.js).
  const unreadable = unreadableFindingOf(configPath, "npm run doctor");

  if (unreadable) {
    return stop(
      afterStart ? 0 : 1,
      finding("config-unreadable", "fix", unreadable.message, unreadable.fix),
    );
  }

  let rawConfig = fs.readFileSync(configPath, "utf8");
  // What --fix changed in config.env, for the services that use it (DoctorFixes.js).
  let configChanges = [];

  if (shouldFix) {
    const fixed = applySafeConfigFixes(rawConfig, {
      makeSecret: given.makeSecret,
      makeLetsEncryptKey: given.makeLetsEncryptKey,
    });
    // config.env made its owner's alone, when others can read it.
    const madePrivate = makePrivate(configPath);

    if (madePrivate) {
      log(
        madePrivate.changed
          ? `  ${MARKS.ok} Fixed: ${madePrivate.line}`
          : `  ${MARKS.warn} ${madePrivate.line}`,
      );
    }

    if (fixed.fixes.length > 0) {
      /*
       * A copy first, then the new text whole or not at all: never a
       * config.env cut short on a full disk (WriteConfig.js, #12826).
       */
      let written = null;

      try {
        written = rewriteConfig(configPath, fixed.contents, {
          fileSystem: given.fileSystem,
          now: now,
        });
      } catch (error) {
        add([configNotWrittenFinding(error)]);
      }

      if (written) {
        configChanges = changedSettingsOf(rawConfig, fixed.contents);
        rawConfig = fixed.contents;
        for (const summaryLine of fixed.fixes) {
          log(`  ${MARKS.ok} Fixed: ${summaryLine}`);
        }
        log(
          `  ${NOTE_MARK} Kept ${CONFIG_FILE} as it was in ${path.basename(written.backupPath)}: copy it back to undo this.`,
        );
        log(
          `  ${NOTE_MARK} Run npm start so running containers pick up the updated ${CONFIG_FILE}.`,
        );
      }
    } else if (!madePrivate) {
      log(
        `  ${MARKS.ok} No safe automatic fixes were needed in ${CONFIG_FILE}.`,
      );
    }
  }

  const settings = readSettings(rawConfig);
  reportHost = String(settings.get("HOST") || "").trim() || null;
  // Compose gets config.env's settings over the shell's, as npm start exports them.
  const composeEnv = Object.assign({}, env, Object.fromEntries(settings));
  // ...and the files WithConfig.sh hands it (ComposeFiles.js).
  const filesEnv = composeEnvOf(composeEnv, cwd);
  const runInCwd = (command, args, extra) => {
    return (given.runCommand || defaultRunCommand)(
      command,
      args,
      Object.assign({ cwd: cwd, env: filesEnv }, extra || {}),
    );
  };
  // A command's output a line at a time, for --logs.
  const streamInCwd = (command, args, onLine) => {
    const stream =
      given.streamCommand ||
      (given.runCommand
        ? streamOverRunCommand(given.runCommand)
        : defaultStreamCommand);

    return stream(command, args, { cwd: cwd, env: filesEnv }, onLine);
  };
  // What a finding shows of a service's log (logDetailsOf).
  const logsOf = (service, lines) => {
    const result = runInCwd("docker", [
      "compose",
      "logs",
      "--no-color",
      "--tail",
      String(lines || ERROR_SEARCH_LINES),
      service,
    ]);

    return succeeded(result)
      ? logDetailsOf(logLinesOf(result.stdout, lines || ERROR_SEARCH_LINES))
      : [];
  };

  add(configFindings(settings, interfaces));

  // The file of your own certificate authorities, as npm start checks it (#12974).
  add(
    trustedCaFileFindings({ settings: settings, cwd: cwd }).map((entry) => {
      return finding(
        identityOf(entry),
        FROM_PREFLIGHT_LEVEL[entry.level] || "warn",
        entry.message,
        entry.fix,
      );
    }),
  );

  // Your own certificate for HOST, as npm start checks it (#12971).
  add(
    ownCertificateFindings({ settings: settings, cwd: cwd }).map((entry) => {
      return finding(
        identityOf(entry),
        FROM_PREFLIGHT_LEVEL[entry.level] || "warn",
        entry.message,
        entry.fix,
      );
    }),
  );

  // A config.env other users of this server can read (ConfigFileAccess.js).
  const shared = sharedFindingOf(configPath);

  if (shared) {
    add([
      finding("config-readable-by-others", "warn", shared.message, shared.fix),
    ]);
  }

  // A name in config.env that reaches no part of OneUptime (ConfigSettings.js).
  add(
    settingNameFindings(settings, knownSettingNames(cwd, settings)).map(
      (entry) => {
        return finding(
          identityOf(entry),
          entry.level,
          entry.message,
          entry.fix,
        );
      },
    ),
  );

  // Settings still at a default a release changed on purpose (ChangedDefaults.js).
  if (!afterStart) {
    add(
      changedDefaultFindings(rawConfig, readTemplateSettings(cwd)).map(
        (entry) => {
          return Object.assign(
            finding(identityOf(entry), entry.level, entry.message, entry.fix),
            {
              covers: entry.covers,
            },
          );
        },
      ),
    );
  }

  /*
   * Docker, and every service of this install. Not after `npm start`: its
   * preflight checked Docker and the disk, and the status check has just
   * seen every service answer.
   */
  const docker = afterStart
    ? { findings: [], docker: null }
    : dockerFindings(runInCwd, Object.assign({ untold: true }, given.host));
  add(fromPreflight(docker.findings));

  const dockerWorks =
    docker.docker !== null &&
    !docker.findings.some((entry) => {
      return entry.level === "stop";
    });
  // The install's services, those whose container runs, and of those the ones that pass their health check.
  let serviceNames = [];
  let runningServices = [];
  let healthyServices = [];
  // For --fix (DoctorFixes.js): the containers, who waits for whom, and whether a disk is nearly full.
  let containersSeen = [];
  let waitingSeen = {};
  let diskIsLow = false;

  if (dockerWorks) {
    const services = runInCwd("docker", ["compose", "config", "--services"]);
    const containers = runInCwd("docker", [
      "compose",
      "ps",
      "--all",
      "--format",
      "json",
    ]);

    if (succeeded(services) && succeeded(containers)) {
      const parsedContainers = containersOf(containers.stdout).map((entry) => {
        const state = String(entry.State || "").toLowerCase();

        if (
          entry.OOMKilled === undefined &&
          entry.Name &&
          (state === "exited" || state === "restarting")
        ) {
          const inspected = runInCwd("docker", [
            "inspect",
            "--format",
            "{{.State.OOMKilled}}",
            entry.Name,
          ]);

          if (
            succeeded(inspected) &&
            String(inspected.stdout || "")
              .trim()
              .toLowerCase() === "true"
          ) {
            return Object.assign({}, entry, { OOMKilled: true });
          }
        }

        return entry;
      });

      serviceNames = String(services.stdout || "")
        .split("\n")
        .map((line) => {
          return line.trim();
        })
        .filter(Boolean);
      runningServices = parsedContainers
        .filter((entry) => {
          return String(entry.State || "").toLowerCase() === "running";
        })
        .map((entry) => {
          return entry.Service;
        });
      healthyServices = parsedContainers
        .filter((entry) => {
          const health = String(entry.Health || "").toLowerCase();

          return (
            runningServices.indexOf(entry.Service) !== -1 &&
            health !== "unhealthy" &&
            health !== "starting"
          );
        })
        .map((entry) => {
          return entry.Service;
        });

      // A service that waits for one that fails is named in that one's finding (#12823).
      const waiting = waitingServicesOf(serviceNames, parsedContainers, () => {
        const rendered = runInCwd("docker", [
          "compose",
          "config",
          "--format",
          "json",
        ]);

        return succeeded(rendered) ? dependsOnOf(rendered.stdout) : {};
      });
      const waitingNames = Object.keys(waiting).reduce((names, service) => {
        return names.concat(waiting[service]);
      }, []);

      containersSeen = parsedContainers;
      waitingSeen = waiting;

      // Each service's log is read once, however many checks look at it.
      const logsRead = new Map();
      const logsOnce = (service) => {
        if (!logsRead.has(service)) {
          logsRead.set(service, logsOf(service));
        }

        return logsRead.get(service);
      };
      const notWaiting = (service) => {
        return waitingNames.indexOf(service) === -1;
      };

      add(
        withWaitingServices(
          serviceFindings(
            serviceNames.filter(notWaiting),
            parsedContainers,
            logsOnce,
            settings,
          ),
          waiting,
        ),
      );

      /*
       * A running service that restarted in the last day, how its last run
       * ended, and one close to its memory limit: its state now does not
       * say (ContainerRuns.js, #12815). And OneUptime's services on
       * different releases, or on another image than Compose would start
       * them on now (#12822).
       */
      add(
        containerRunFindings({
          runCommand: runInCwd,
          services: serviceNames.filter(notWaiting),
          containers: parsedContainers,
          settings: settings,
          now: now,
          composeFile: composeEnv.COMPOSE_FILE,
          composePathSeparator: composeEnv.COMPOSE_PATH_SEPARATOR,
          heapHint: heapOutOfMemoryHint,
          linesOf: (output) => {
            return logDetailsOf(logLinesOf(output, ERROR_SEARCH_LINES));
          },
          appTag: composeEnv.APP_TAG,
        }).map((entry) => {
          // With the id each has (#12821).
          return finding(
            { id: entry.id, component: entry.component },
            entry.level,
            entry.message,
            entry.fix,
            entry.details,
          );
        }),
      );

      // The scale overlay's tiers config.env hands work to (ScaleTiers.js).
      add(
        runningFindings({
          values: composeEnv,
          servicesOutput: services.stdout,
          containers: parsedContainers,
          runCommand: runInCwd,
          cwd: cwd,
        }).map((entry) => {
          return finding(
            identityOf(entry),
            entry.level,
            entry.message,
            entry.fix,
          );
        }),
      );

      // The cause, when the app stopped at start over ENCRYPTION_SECRET (#12874).
      add(
        encryptionSecretMismatchFindings(
          String(services.stdout || "")
            .split("\n")
            .map((line) => {
              return line.trim();
            })
            .filter(Boolean)
            .filter(notWaiting),
          parsedContainers,
          logsOnce,
          String(settings.get("ENCRYPTION_SECRET_FILE") || "").trim(),
        ),
      );

      // The bundled probes' URL in config.env, and where the ingress is (#12826).
      add(probeUrlFindings(rawConfig, parsedContainers, finding));
    }

    const rootDiskSpace = diskAt(runInCwd, docker.docker.rootDirectory);
    const rootDisk = diskFindings(
      rootDiskSpace ? rootDiskSpace.freeBytes : null,
      docker.docker.rootDirectory,
      rootDiskSpace ? rootDiskSpace.totalBytes : null,
    );

    add(rootDisk);

    // The disk each database's volume is on, read inside its container (#12825).
    const rootDf = docker.docker.rootDirectory
      ? runInCwd("df", ["-Pk", docker.docker.rootDirectory])
      : null;

    const volumeDisks = volumeDiskFindings(
      succeeded(rootDf) ? diskOf(rootDf.stdout) : null,
      docker.docker.rootDirectory,
      volumeDisksOf(runInCwd, runningServices),
      MINIMUM_FREE_DISK_TO_RUN_BYTES,
      finding,
    );

    add(volumeDisks);
    diskIsLow = rootDisk.concat(volumeDisks).some((entry) => {
      return entry.level === "fix";
    });
  }

  /*
   * OneUptime at the ingress, then what the server says of itself: asked
   * where ONEUPTIME_HTTP_PORT publishes the ingress, under localhost, the
   * name it serves OneUptime under whatever address it listens on (#10024).
   * While the ingress takes the PROXY protocol (#12980), at 127.0.0.1:7848,
   * where it takes this server's own requests without it.
   */
  const proxyProtocol = readsProxyProtocol(
    settings.get(PROXY_PROTOCOL_SETTING),
  );
  const ingress = ingressRequestOf(
    settings.get("ONEUPTIME_HTTP_PORT"),
    proxyProtocol,
  );
  const ingressUrl = ingress ? ingress.url : "http://localhost";
  const ready = await request(`${ingressUrl}${READY_PATH}`, {
    headers: { Host: ingress ? ingress.host : "localhost" },
  });
  add(ingressFindings(ingressUrl, ready));

  /*
   * OTLP over gRPC without TLS, where ONEUPTIME_OTLP_GRPC_PORT publishes it
   * (#12977), asked as an exporter with TLS off asks it, once the ingress
   * answers: until then, the line above says what is wrong. While the
   * ingress takes the PROXY protocol, the connection opens with it, as a
   * load balancer's does (#12980).
   */
  const otlpGrpcTarget = otlpGrpcTargetOf(settings);

  if (otlpGrpcTarget && ready && ready.status === 200) {
    add(
      otlpGrpcFindings(
        settings,
        await askOtlpGrpc(otlpGrpcTarget, { proxyProtocol: proxyProtocol }),
      ),
    );
  }

  /*
   * No address is built from a HOST the configuration check above stops on
   * (an IPv6 address without brackets, a placeholder, a listening address):
   * its fix is said there, and http://2001:db8::1 is no address to open or
   * to send people to.
   */
  const hostIsAnAddress = !hostFindings(settings, interfaces).some((entry) => {
    return entry.level === "stop";
  });
  const publicUrl = hostIsAnAddress ? publicUrlOf(settings) : null;
  let addressProof = null;
  // The app's answer to its checks, whole - its status and JSON - for --bundle's doctor.json.
  let bundleAnswer = null;
  // Whether the Enterprise Edition's scheduled backups are on (#12897); undefined when not asked.
  let areScheduledBackupsOn;
  // What the server says of itself, with config.env's key: null when it was not asked (askTheServer).
  const answer = await askTheServer(given, settings, ready);

  if (answer !== null) {
    add(serverFindings(withoutFindingsSaid(answer, findings), publicUrl));
    bundleAnswer = answer;

    if (answer && answer.status === 200 && answer.json) {
      serverAnswer = answer.json;
      addressProof = answer.json.addressProof || null;
      areScheduledBackupsOn = answer.json.areScheduledBackupsOn;
      // Which products the server switches off (#7481).
      add(productsFindings(answer.json.products, publicUrl));
    }
  } else if (dockerWorks && !(ready && ready.status === 200)) {
    /*
     * Not ready at the ingress, or no ingress to answer: the app's own
     * diagnosis, asked inside its container with the key it runs with,
     * which never leaves it; and each datastore's, asked inside theirs,
     * when the app cannot give it (DoctorInContainers.js, #12808). The
     * script in the container holds back a key the app refuses from every
     * caller itself: config.env's key is for askTheServer's request alone
     * (ClusterKeyGuard).
     */
    const inside =
      runningServices.indexOf(APP_SERVICE) !== -1 ? askTheApp(runInCwd) : null;

    bundleAnswer = inside;

    if (inside && inside.status === 200 && inside.json) {
      serverAnswer = inside.json;
      add(serverFindings(inside, publicUrl));
      add(productsFindings(inside.json.products, publicUrl));
    } else {
      if (inside && (inside.skipped || inside.status === 404)) {
        // It runs with a key it refuses from everyone, or has no doctor's endpoint.
        add(serverFindings(inside, publicUrl));
      }

      add(
        datastoreFindings(
          runInCwd,
          settings,
          serviceNames,
          healthyServices,
          finding,
        ),
      );
    }
  }

  /*
   * The nightly `npm run backup` (#12897, BackupSchedule.js): npm start and
   * --fix put it in place as BACKUP_SCHEDULE and BACKUP_AT say, unless the
   * Enterprise Edition's scheduled backups are on; the doctor says what is
   * missing. What it changed is said at once.
   */
  const backups = (given.backupSchedule || scheduleBackups)({
    folder: cwd,
    settings: settings,
    env: composeEnv,
    apply: afterStart || shouldFix,
    areScheduledBackupsOn: areScheduledBackupsOn,
  });

  for (const line of backups.lines) {
    log(line);
  }

  add(backups.findings);

  /*
   * The scheduled doctor (#12820, DoctorSchedule.js): npm start and --fix
   * schedule `npm run doctor -- --report` as DOCTOR_SCHEDULE says; the
   * doctor says what is missing. What it changed is said at once.
   */
  const doctorSchedule = (given.doctorSchedule || scheduleDoctor)({
    folder: cwd,
    settings: settings,
    env: composeEnv,
    apply: afterStart || shouldFix,
  });

  for (const line of doctorSchedule.lines) {
    log(line);
  }

  add(doctorSchedule.findings);

  /*
   * The copy of each backup off this server (#12899, BackupOffsiteCheck.js):
   * a test file written, read, listed and deleted at
   * BACKUP_OFFSITE_DESTINATION. Only while Docker works, and not after
   * `npm start`, which does not wait on the destination, nor in a scheduled
   * run (--every), which would write there every few minutes.
   */
  if (!afterStart && dockerWorks && givenEvery === undefined) {
    add(
      (given.offsiteCheck || checkOffsite)({
        folder: cwd,
        settings: settings,
        env: composeEnv,
      }).findings,
    );
  }

  // HOST, from outside the containers, and its certificate.
  const host = String(settings.get("HOST") || "").trim();

  if (addressProof && publicUrl && !isLoopbackOrEmpty(host)) {
    const reached = await request(
      `${publicUrl}/status-page-api/custom-domain-readiness/${addressProof}`,
      {},
    );

    add(addressFindings(publicUrl, reached));
    // And whether a proxy in front passed on the host name and the scheme.
    add(proxyFindings(publicUrl, host, reached));
  }

  const hostname = splitHost(host).hostname;

  /*
   * Not for an IP address, IPv4 or IPv6: Let's Encrypt certifies domain
   * names only, so CoreSSL orders nothing for one, and the configuration
   * check says so. Asked of [2001:db8::1], the TLS connection went to the
   * resolver with the brackets on and came back "the name does not resolve".
   * And only for PROVISION_SSL=true, as the app and the ingress read it: with
   * yes or 1 neither serves HOST over HTTPS, and there is no certificate to
   * check.
   */
  if (
    provisionsSsl(settings) &&
    hostIsAnAddress &&
    hostname &&
    !isLoopbackOrEmpty(host) &&
    !isIpAddress(hostname)
  ) {
    /*
     * Checked against your own certificate authorities too, as the app and
     * the browsers of your devices check it: an ACME server of your own
     * issues HOST's certificate (#12984).
     */
    const trustedCaFile = trustedCaFileOf(settings, cwd);
    let trustedCa = null;

    try {
      trustedCa = trustedCaFile ? fs.readFileSync(trustedCaFile, "utf8") : null;
    } catch (error) {
      // Unreadable: the trusted certificate authorities' check says so.
      trustedCa = null;
    }

    const presented = await certificate(hostname, 443, trustedCa);
    const sslLog =
      dockerWorks && (!presented || presented.error || !presented.authorized)
        ? (() => {
            const result = runInCwd("docker", [
              "compose",
              "logs",
              "--no-color",
              "--tail",
              "2000",
              "app",
            ]);

            return succeeded(result)
              ? coreSslLogLinesOf(result.stdout, 2000)
              : [];
          })()
        : [];

    add(
      certificateFindings(hostname, presented, now, sslLog, {
        directoryUrl: settings.get("ACME_DIRECTORY_URL"),
        dnsProvider: settings.get("ACME_DNS_PROVIDER"),
      }),
    );
  }

  /*
   * What this run found on this server, told to OneUptime Health with
   * --report (#12820, HostChecksReport.js): the doctor's own findings, but
   * not those that stand in for the server's (their `covers`), which it
   * says itself. With DOCTOR_SCHEDULE=off, npm start and --fix say so while
   * the server still has this server's reports, so it no longer awaits them.
   */
  const hostChecksBody = shouldReport
    ? hostChecksBodyOf(
        composeReportOf({
          folder: cwd,
          host: reportHost,
          now: now,
          findings: findings.filter((entry) => {
            return !(Array.isArray(entry.covers) && entry.covers.length > 0);
          }),
          answer: serverAnswer,
          exitCode: findings.some((entry) => {
            return entry.level === "fix";
          })
            ? 1
            : 0,
        }),
        everyMinutes,
      )
    : doctorSchedule.mode === "off" &&
        (afterStart || shouldFix) &&
        awaitsHostReports(serverAnswer)
      ? stoppedBodyOf()
      : null;

  if (hostChecksBody) {
    const told = await (given.sendHostChecks || sendHostChecks)({
      settings: settings,
      body: hostChecksBody,
      request: given.request,
    });

    if (!told.told) {
      add([
        finding("host-checks-not-reported", "warn", told.message, told.fix),
      ]);
    } else if (shouldReport) {
      add([
        finding(
          "host-checks-reported",
          "note",
          "OneUptime Health was told what this run found, and lists it under Seen from the host.",
        ),
      ]);
    } else {
      log(
        `  ${MARKS.ok} Checks: OneUptime Health no longer awaits the reports of npm run doctor -- --report: DOCTOR_SCHEDULE=off in config.env.`,
      );
    }
  }

  /*
   * What to print: what needs attention, worst first, then what is worth
   * knowing (after `npm start`, which says only what needs attention, only
   * the reminders; after a failed step, none), and what passed when asked.
   */
  const ofLevel = (level) => {
    return findings.filter((entry) => {
      return entry.level === level;
    });
  };
  const problems = ofLevel("fix").concat(ofLevel("warn"));
  const notes = ofLevel("note").filter((entry) => {
    return (
      !afterFailure &&
      (!afterStart || entry.isReminder === true || entry.uncheckedCount > 0)
    );
  });
  const shown = problems.concat(notes).concat(showAll ? ofLevel("ok") : []);
  const summary = summaryOf(findings);

  // --json and --quiet end here, with the code the run ends with without them (#12821).
  if (asJson || quiet) {
    return ended(
      !afterStart &&
        problems.some((entry) => {
          return entry.level === "fix";
        })
        ? 1
        : 0,
      findings,
    );
  }

  if (afterStart) {
    if (problems.length === 0) {
      // No pass while a check of the server's could not run (#12759).
      log(
        `${uncheckedCountOf(findings) > 0 ? NOTE_MARK : MARKS.ok} ${summary}`,
      );

      for (const entry of notes) {
        log(linesOf(entry).join("\n"));
      }

      return 0;
    }

    log("What needs attention on this server:");
  } else if (!afterFailure) {
    log("Checking this OneUptime:");
  }

  for (const entry of shown) {
    log(linesOf(entry).join("\n"));
  }

  if (showLogs && dockerWorks) {
    for (const line of await logsSectionOf(streamInCwd, since, reference)) {
      log(line);
    }
  }

  log("");
  log(summary);

  if (afterStart) {
    log("Run npm run doctor at any time to check again.");
    return 0;
  }

  if (problems.length > 0) {
    log(`The Docker Compose guide has more: ${DOCS_URL}#troubleshooting`);
  }

  // What to do next, after a failed step of npm start (#12806).
  if (afterFailure) {
    log(
      problems.some((entry) => {
        return entry.level === "fix";
      })
        ? `Fix what is marked ${MARKS.stop}, then run npm start again.`
        : `Nothing marked ${MARKS.stop} is in the way now: OneUptime may only have needed more time to start. Run npm start again.`,
    );
  }

  // Each fix --fix can make besides config.env's, named, and made on a yes (#12826).
  if (shouldFix && dockerWorks) {
    await makeFixes(
      fixesOf({
        cwd: cwd,
        env: composeEnv,
        run: runInCwd,
        settings: settings,
        rawConfig: rawConfig,
        configPath: configPath,
        fileSystem: given.fileSystem,
        now: now,
        serviceNames: serviceNames,
        containers: containersSeen,
        waiting: waitingSeen,
        configChanges: configChanges,
        diskIsLow: diskIsLow,
      }),
      {
        run: runInCwd,
        ask: given.ask || defaultAsk,
        yes: answerYes,
        log: log,
      },
    );
  }

  // --bundle: what it said, and what support asks for next, in one archive (SupportBundle.js).
  if (
    writeBundle &&
    !(await writeSupportBundle({
      cwd: cwd,
      settings: settings,
      rawConfig: rawConfig,
      run: runInCwd,
      request: given.request,
      dockerWorks: dockerWorks,
      serviceNames: serviceNames,
      runningServices: runningServices,
      serverAnswer: bundleAnswer,
      said: said,
      now: now,
      log: log,
    }))
  ) {
    return 2;
  }

  return problems.some((entry) => {
    return entry.level === "fix";
  })
    ? 1
    : 0;
};

/*
 * Run as a script (`node ./Scripts/Install/Doctor.js` from the repository
 * root) by `npm run doctor` and at the end of `npm start`. Requiring it, as
 * the tests do, only exports the functions.
 */
if (require.main === module) {
  run()
    .then((code) => {
      process.exitCode = code;
    })
    .catch((error) => {
      const said = `The doctor could not finish (${error && error.message ? error.message : error}).`;

      process.exitCode = process.argv.indexOf("--after-start") !== -1 ? 0 : 2;
      // With --json, still one JSON document (#12821).
      console.log(
        process.argv.indexOf("--json") !== -1
          ? JSON.stringify(
              composeReportOf({
                folder: process.cwd(),
                host: null,
                now: new Date(),
                findings: [finding("doctor-failed", "fix", said)],
                answer: null,
                exitCode: process.exitCode,
              }),
              null,
              2,
            )
          : said,
      );
    });
}

module.exports = {
  DOCTOR_PATH,
  READY_PATH,
  LOG_LINES,
  CERTIFICATE_WARN_DAYS,
  TROUBLESHOOTING_COVERAGE,
  MINIMUM_FREE_DISK_TO_RUN_BYTES,
  finding,
  reminder,
  http2SettingOf,
  http2Findings,
  applySafeConfigFixes,
  sslConfigFindings,
  day2ConfigFindings,
  configFindings,
  containersOf,
  logLinesOf,
  withFewerFramesOf,
  logDetailsOf,
  coreSslLogLinesOf,
  coreSslReasonOf,
  serviceFindings,
  dependsOnOf,
  waitingServicesOf,
  withWaitingServices,
  heapOutOfMemoryHint,
  ENCRYPTION_SECRET_MISMATCH_LINE,
  encryptionSecretMismatchFindings,
  recentErrorsOf,
  referencePlaceLinesOf,
  optionValueOf,
  logsSectionOf,
  publicUrlOf,
  answerOf,
  ingressFindings,
  serverFixOf,
  serverGuideOf,
  serverFindings,
  productsFindings,
  addressFindings,
  proxyFindings,
  certificateFindings,
  diskFindings,
  summaryOf,
  linesOf,
  defaultRequest,
  askTheServer,
  defaultCertificate,
  run,
};

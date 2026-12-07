// Once OneUptime is up: what a new server needs before people use it - its
// admin account, HTTPS, email, a probe and backups - checked, and said in one
// summary, with what to do for each that is not done.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { scheduleBackups } = require("./BackupSchedule");
const { defaultRequest: sendJson } = require("./BackupScriptRun");
const { unreadableFindingOf } = require("./ConfigFileAccess");
const {
  READY_PATH,
  answerOf,
  askTheServer,
  certificateFindings,
  coreSslLogLinesOf,
  defaultCertificate,
  defaultRequest,
  finding,
  linesOf,
  logLinesOf,
  publicUrlOf,
  serverFixOf,
  summaryOf,
} = require("./Doctor");
const {
  PROXY_PROTOCOL_SETTING,
  ingressRequestOf,
  readsProxyProtocol,
} = require("./FollowIngressPort");
const { isIpAddress, provisionsSsl, splitHost } = require("./Preflight");
const {
  isPlaceholderValue,
  readSettings,
} = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./RunningVersion");
const { listed } = require("./StartOutput");

/*
 * WHY
 *
 * The installer used to end where npm start does, at "OneUptime is up!": a
 * server that answers, and cannot yet send an invitation or a page.
 * Everything that makes it usable was left for later and spread over
 * several places - the sign-up link, the Admin Dashboard's email settings
 * and their test, a certificate Let's Encrypt issues a minute after the
 * start, the probe, backups - and the installer's backup tip was printed
 * before npm start's output scrolled it away (#12847). The checks for each
 * were there already: the server's setup checklist, which its answer to the
 * doctor carries, the doctor's certificate check, and the backup schedule
 * npm start puts in place.
 *
 * WHAT
 *
 * `npm run finish-setup`, which the installer runs once OneUptime is up,
 * asks this OneUptime at the ingress on this server - as npm run doctor
 * does, with the cluster key from config.env - and ends with one summary:
 *
 *   - Admin: whether the server has its admin account. The one config.env
 *     names (ONEUPTIME_FIRST_ADMIN_EMAIL, which the installer asks for) is
 *     created as OneUptime starts, and waited for; without one, the setup
 *     link that creates it, which holds the server's setup token.
 *   - HTTPS: with Let's Encrypt, the certificate HOST presents, waited for;
 *     with a proxy of your own, the one it presents; on plain HTTP, the
 *     setup checklist's words.
 *   - Email: while the checklist's email step is open, a test email to the
 *     admin through the server's own settings, as the Admin Dashboard's
 *     Send test email sends it, signed in as the admin with
 *     ONEUPTIME_FIRST_ADMIN_EMAIL and ONEUPTIME_FIRST_ADMIN_PASSWORD (the
 *     shell's, else config.env's), and signed out after it. A mail server
 *     that refuses it is quoted, with how to send another.
 *   - Probe: whether a global probe reports, waited for.
 *   - Backups: npm start's schedule of npm run backup, and how the last
 *     backup the server was told of went.
 *   - Sign-ups, while anyone who can open the server can create an account.
 *
 * It waits for what comes on its own - the certificate, the probe, the
 * admin account config.env names - up to ONEUPTIME_SETUP_WAIT_SECONDS
 * (300). Running it again checks again. It changes nothing but by the test
 * email, which it sends only while the server has not seen an email go out.
 *
 * It exits 1 when something is marked ✗, 0 otherwise. The installer goes
 * on either way: OneUptime is installed and running, and the summary says
 * what is left.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect is passed in to run(), so the tests
 * run it without a server, Docker or a clock.
 */

const CONFIG_FILE = "config.env";

// How to run it again, as every line that is not done says.
const COMMAND = "npm run finish-setup";

// The app's routes it asks, at the ingress (Identity and Notification).
const FIRST_ACCOUNT_PATH = "/api/identity/first-account";
const LOGIN_PATH = "/api/identity/login";
const LOGOUT_PATH = "/api/identity/logout";
const TEST_EMAIL_PATH = "/api/notification/server-test/email";

// The Admin Dashboard's pages a line sends people to.
const SETUP_PAGE = "/admin/setup";
const EMAIL_SETTINGS_PAGE = "/admin/settings/smtp";

const HTTPS_GUIDE =
  "https://oneuptime.com/docs/installation/self-hosting-guide#turn-on-https";
const PROXY_GUIDE =
  "https://oneuptime.com/docs/installation/docker-compose#use-your-own-reverse-proxy";

// The admin account config.env creates (Common/Server/Utils/FirstAdmin/FirstAdminFromConfiguration).
const ADMIN_EMAIL_SETTING = "ONEUPTIME_FIRST_ADMIN_EMAIL";
const ADMIN_PASSWORD_SETTING = "ONEUPTIME_FIRST_ADMIN_PASSWORD";

// How long it waits for the certificate, the probe and the admin account.
const WAIT_SETTING = "ONEUPTIME_SETUP_WAIT_SECONDS";
const DEFAULT_WAIT_SECONDS = 300;
const POLL_INTERVAL_MS = 10 * 1000;

/*
 * A test email waits for the mail server: the server gives it 15 seconds
 * to connect, and as long again to be greeted and answered
 * (ServerTestSendService).
 */
const TEST_EMAIL_TIMEOUT_MS = 90 * 1000;

// What the app writes when config.env's admin account was not created (FirstAdminFromConfiguration).
const ADMIN_NOT_CREATED_LINE = /(did not|could not) create the admin account/;

const settingOf = (settings, name) => {
  return String(settings.get(name) || "").trim();
};

// Pure: how long to wait, in seconds: ONEUPTIME_SETUP_WAIT_SECONDS, 300 when it is not a number, 0 at least.
const waitSecondsOf = (env) => {
  const text = String((env && env[WAIT_SETTING]) || "").trim();

  if (!/^\d+$/.test(text)) {
    return DEFAULT_WAIT_SECONDS;
  }

  return Number(text);
};

// Pure: "5 minutes", "1 minute", "90 seconds".
const durationOf = (seconds) => {
  if (seconds >= 60 && seconds % 60 === 0) {
    const minutes = seconds / 60;

    return `${minutes} ${minutes === 1 ? "minute" : "minutes"}`;
  }

  return `${seconds} ${seconds === 1 ? "second" : "seconds"}`;
};

/*
 * Pure: the admin's email and password to sign in with, for the test
 * email: the shell's ONEUPTIME_FIRST_ADMIN_EMAIL and
 * ONEUPTIME_FIRST_ADMIN_PASSWORD when both are set, else config.env's, else
 * null. A password is taken as it was set: its spaces may be part of it.
 */
const credentialsOf = (env, settings) => {
  const shellEmail = String((env && env[ADMIN_EMAIL_SETTING]) || "").trim();
  const shellPassword = String((env && env[ADMIN_PASSWORD_SETTING]) || "");

  if (shellEmail && shellPassword) {
    return { email: shellEmail, password: shellPassword };
  }

  const email = settingOf(settings, ADMIN_EMAIL_SETTING);
  const password = String(settings.get(ADMIN_PASSWORD_SETTING) || "");

  if (email && password) {
    return { email: email, password: password };
  }

  return null;
};

/*
 * Pure: the link that creates the admin account, as npm start prints it
 * (Tests/Scripts/status-check.sh): HOST's, holding ONEUPTIME_SETUP_TOKEN.
 * Without a token of the server's own in config.env, the app writes its
 * link to its log, and this says where.
 */
const setupLinkOf = (publicUrl, settings) => {
  const token = settingOf(settings, "ONEUPTIME_SETUP_TOKEN");

  if (!publicUrl || !token || isPlaceholderValue(token)) {
    return null;
  }

  return `${publicUrl}/accounts/register?setup=${encodeURIComponent(token)}`;
};

const createAdminAt = (setupLink) => {
  return setupLink
    ? `create it at ${setupLink} - only this link, which holds the server's setup token, can create the first account`
    : 'create it with the sign-up link the app wrote to its log: sh Scripts/Install/WithConfig.sh docker compose logs app | grep "Create the admin account at"';
};

/*
 * Pure: the host whose certificate people get, when HOST is a domain name
 * on HTTPS: { hostname, port, isLetsEncrypt }, or null. Let's Encrypt
 * certifies domain names only, so neither an IP address nor a name such as
 * localhost is asked for one.
 */
const tlsTargetOf = (settings) => {
  if (settingOf(settings, "HTTP_PROTOCOL") !== "https") {
    return null;
  }

  const host = splitHost(settingOf(settings, "HOST"));

  if (
    !host.hostname ||
    isIpAddress(host.hostname) ||
    host.hostname.indexOf(".") === -1
  ) {
    return null;
  }

  return {
    hostname: host.hostname,
    port: host.port || 443,
    isLetsEncrypt: provisionsSsl(settings),
  };
};

const isValidCertificate = (presented) => {
  return Boolean(presented) && !presented.error && presented.authorized;
};

// The server's answer to the doctor, when it gave one.
const isAnswered = (server) => {
  return (
    Boolean(server) &&
    server.status === 200 &&
    Boolean(server.json) &&
    Array.isArray(server.json.findings)
  );
};

// Whether the answer says how the server's setup stands: the checklist was read.
const isSetupRead = (server) => {
  return (
    isAnswered(server) &&
    Array.isArray(server.json.checked) &&
    server.json.checked.indexOf("server-setup") !== -1
  );
};

// The finding of the answer with this id, or null.
const findingOf = (server, id) => {
  if (!isAnswered(server)) {
    return null;
  }

  for (const entry of server.json.findings) {
    if (entry && entry.id === id && entry.sentence) {
      return entry;
    }
  }

  return null;
};

// A step of the setup checklist that is not done (its finding: "setup-email"), or null.
const openStepOf = (server, checkId) => {
  return isSetupRead(server) ? findingOf(server, `setup-${checkId}`) : null;
};

const levelOf = (entry) => {
  return entry && entry.level === "fix" ? "fix" : "warn";
};

const isAwaitingFirstAccount = (firstAccount) => {
  return (
    Boolean(firstAccount) &&
    firstAccount.status === 200 &&
    Boolean(firstAccount.json) &&
    firstAccount.json.isAwaitingFirstAccount === true
  );
};

// What came back, with the server's own words when it gave some.
const saidOf = (response) => {
  const message =
    response && response.json && typeof response.json.message === "string"
      ? response.json.message.trim()
      : "";

  return message ? `${message} (${answerOf(response)})` : answerOf(response);
};

// Why the setup checklist was not read, in a few words.
const unreadWhyOf = (server) => {
  if (!server) {
    return `${CONFIG_FILE} holds no ONEUPTIME_SECRET of its own to ask with`;
  }

  if (isAnswered(server)) {
    return "the server could not read it";
  }

  return `the server's answer: ${answerOf(server)}`;
};

/*
 * Pure: the admin account. facts: { firstAccount (the answer to POST
 * /api/identity/first-account), configuredAdmin (the email config.env
 * names, or ""), isPasswordLeftInConfig (config.env holds the account's
 * password still, and no test email needs it), setupLink, adminLogLines }.
 */
const adminFindingOf = (facts) => {
  const answer = facts.firstAccount;

  if (
    !answer ||
    answer.status !== 200 ||
    !answer.json ||
    typeof answer.json.isAwaitingFirstAccount !== "boolean"
  ) {
    return finding(
      "admin-account-unknown",
      "warn",
      `Admin: Whether the server has its admin account could not be read (${answerOf(answer)}).`,
      "Run npm run doctor to see why.",
    );
  }

  if (!answer.json.isAwaitingFirstAccount) {
    return finding(
      "admin-account-exists",
      "ok",
      "Admin: The server has its admin account.",
      null,
      facts.isPasswordLeftInConfig
        ? [
            `Delete ${ADMIN_PASSWORD_SETTING} from ${CONFIG_FILE}: the account exists, and OneUptime does not read it again.`,
          ]
        : [],
    );
  }

  if (facts.configuredAdmin) {
    return finding(
      "admin-account-not-created",
      "fix",
      `Admin: OneUptime has not created the admin account ${facts.configuredAdmin}, which ${ADMIN_EMAIL_SETTING} in ${CONFIG_FILE} names.${facts.adminLogLines.length > 0 ? " The app said why:" : ""}`,
      `${facts.adminLogLines.length > 0 ? "Do what it says" : "Read why in the app's log (npm run logs --services=app)"}, then run npm start. Or ${createAdminAt(facts.setupLink)}.`,
      facts.adminLogLines,
    );
  }

  return finding(
    "admin-account-missing",
    "warn",
    "Admin: The server has no account yet.",
    `Create the admin account: ${createAdminAt(facts.setupLink)}, which becomes the admin.`,
  );
};

/*
 * Pure: HTTPS. facts: { settings, publicUrl, server, tls (tlsTargetOf),
 * presented (the certificate the host presents), sslLog, now }.
 */
const httpsFindingOf = (facts) => {
  if (settingOf(facts.settings, "HTTP_PROTOCOL") !== "https") {
    const open = openStepOf(facts.server, "https");

    return open
      ? finding(
          "https-not-set-up",
          levelOf(open),
          `HTTPS: ${open.sentence}`,
          serverFixOf(open, facts.publicUrl),
        )
      : finding(
          "https-not-set-up",
          "fix",
          `HTTPS: Not set up: HTTP_PROTOCOL=http in ${CONFIG_FILE}, so passwords and sessions cross the network unencrypted.`,
          `See ${HTTPS_GUIDE}`,
        );
  }

  // Let's Encrypt's certificate, as npm run doctor checks it.
  if (facts.tls && facts.tls.isLetsEncrypt) {
    const said = certificateFindings(
      facts.tls.hostname,
      facts.presented,
      facts.now,
      facts.sslLog,
    )[0];

    return said
      ? Object.assign({}, said, { message: `HTTPS: ${said.message}` })
      : finding(
          "https-reachable",
          "ok",
          "HTTPS: People reach this server over HTTPS.",
        );
  }

  // Your own proxy's: what people get at HOST.
  if (facts.tls) {
    const presented = facts.presented;
    const where = `${facts.tls.hostname}${facts.tls.port === 443 ? "" : `:${facts.tls.port}`}`;

    if (!presented || presented.error) {
      return finding(
        "https-proxy-not-answering",
        "warn",
        `HTTPS: ${where} does not answer over HTTPS (${answerOf(presented)}). HTTP_PROTOCOL=https in ${CONFIG_FILE} says a proxy of your own ends HTTPS in front of OneUptime.`,
        `Set up the proxy for ${facts.tls.hostname}: ${PROXY_GUIDE}`,
      );
    }

    if (!presented.authorized) {
      return finding(
        "https-proxy-certificate-refused",
        "warn",
        `HTTPS: Browsers refuse the certificate ${where} presents (${presented.authorizationError || "not trusted"}).`,
        `Give the proxy a certificate for ${facts.tls.hostname}: ${PROXY_GUIDE}`,
      );
    }

    const validTo = new Date(presented.validTo);

    return finding(
      "https-proxy-certificate-valid",
      "ok",
      `HTTPS: The certificate for ${facts.tls.hostname}${presented.issuer ? `, from ${presented.issuer},` : ""} is valid${Number.isNaN(validTo.getTime()) ? "" : ` until ${validTo.toISOString().slice(0, 10)}`}.`,
    );
  }

  // An IP address on HTTPS: what the server reads of the certificate people get (#12970).
  const served = findingOf(facts.server, "tls-served-certificate");

  if (served) {
    return finding(
      "tls-served-certificate",
      levelOf(served),
      `HTTPS: ${served.sentence}`,
      serverFixOf(served, facts.publicUrl),
    );
  }

  return finding(
    "https-reachable",
    "ok",
    "HTTPS: People reach this server over HTTPS.",
  );
};

/*
 * Pure: email. facts: { settings, publicUrl, server, email: the test, as
 * testEmail says how it went }.
 */
const emailFindingOf = (facts) => {
  const open = openStepOf(facts.server, "email");
  const test = facts.email;
  const settingsPage = `${facts.publicUrl}${EMAIL_SETTINGS_PAGE}`;
  const isInConfig = Boolean(
    settingOf(facts.settings, "GLOBAL_EMAIL_SERVER_TYPE"),
  );
  const correct = isInConfig
    ? `Correct the GLOBAL_EMAIL_ settings in ${CONFIG_FILE} and run npm start`
    : `Correct the email settings at ${settingsPage}`;
  const openSaid = open
    ? open.sentence
    : "Whether OneUptime can send email could not be read.";

  if (test.kind === "done") {
    return finding(
      "email-set-up",
      "ok",
      "Email: Set up: OneUptime sends invitations, password resets and alerts by email.",
    );
  }

  if (test.kind === "sent") {
    const answer = test.answer;
    const said = answer && answer.status === 200 ? answer.json : null;

    if (!said || !said.result) {
      return finding(
        "test-email-not-sent",
        "fix",
        `Email: The test email to ${test.to} could not be sent: ${saidOf(answer)}.`,
        `Send one from ${facts.publicUrl}${SETUP_PAGE}, or run ${COMMAND} again.`,
      );
    }

    const to = said.to || test.to;
    const through = said.sentThrough || "The mail server";

    if (said.result === "accepted") {
      return finding(
        "test-email-accepted",
        "ok",
        `Email: ${through} accepted a test email to ${to}. Check that it arrived, in the spam folder too.`,
      );
    }

    if (said.result === "not-set-up") {
      return finding(
        "email-not-set-up",
        "fix",
        `Email: Not set up${said.message ? `: ${said.message}` : ": OneUptime cannot send invitations, password resets or alerts by email."}`,
        `Set it up at ${settingsPage}, or with the GLOBAL_EMAIL_ settings in ${CONFIG_FILE} and npm start. Then run ${COMMAND} to send a test email.`,
      );
    }

    return finding(
      "test-email-refused",
      "fix",
      `Email: ${through} refused a test email to ${to}${said.message ? `: ${said.message}` : "."}`,
      `${correct}, then run ${COMMAND} to send another.`,
    );
  }

  if (test.kind === "not-signed-in") {
    return finding(
      "test-email-sign-in-refused",
      open ? levelOf(open) : "warn",
      `Email: ${openSaid} No test email was sent: signing in as ${test.email} was refused: ${saidOf(test.answer)}.`,
      `Send one from ${facts.publicUrl}${SETUP_PAGE}.`,
    );
  }

  if (test.kind === "no-account") {
    return finding(
      "test-email-no-admin-account",
      open ? levelOf(open) : "warn",
      `Email: ${openSaid}`,
      `Once the admin account exists, run ${COMMAND} again to send it a test email, or send one from ${facts.publicUrl}${SETUP_PAGE}.`,
    );
  }

  // No admin's password to sign in with.
  return finding(
    "test-email-no-admin-password",
    open ? levelOf(open) : "warn",
    `Email: ${openSaid}`,
    open
      ? `${serverFixOf(open, facts.publicUrl)}, and send a test email from ${facts.publicUrl}${SETUP_PAGE}.`
      : "Run npm run doctor to see why.",
    [
      `To have ${COMMAND} send the admin a test email, run it with ${ADMIN_EMAIL_SETTING} and ${ADMIN_PASSWORD_SETTING} set to the admin's.`,
    ],
  );
};

// Pure: the probe. facts: { publicUrl, server }.
const probeFindingOf = (facts) => {
  if (!isSetupRead(facts.server)) {
    return finding(
      "probe-unchecked",
      "warn",
      `Probe: Could not be checked (${unreadWhyOf(facts.server)}).`,
      "Run npm run doctor to see why.",
    );
  }

  const open = openStepOf(facts.server, "probes");

  if (open) {
    return finding(
      "probe-not-reporting",
      levelOf(open),
      `Probe: ${open.sentence}`,
      `Run npm run doctor: it says why the bundled probe, probe-1, does not report. ${serverFixOf(open, facts.publicUrl)}`,
    );
  }

  return finding(
    "probe-reporting",
    "ok",
    "Probe: A global probe reports, or an admin marked probes as not needed.",
  );
};

/*
 * Pure: backups. facts: { settings, publicUrl, server, schedule (what
 * BackupSchedule.js's scheduleBackups found, checked without changing
 * anything) }.
 */
const backupsFindingsOf = (facts) => {
  const scheduled = (facts.schedule && facts.schedule.findings) || [];
  const problems = scheduled.filter((entry) => {
    return entry.level === "fix" || entry.level === "warn";
  });
  const open = openStepOf(facts.server, "backups");
  const isServerTold = isSetupRead(facts.server);

  if (problems.length > 0) {
    return problems.map((entry) => {
      return Object.assign({}, entry, { message: `Backups: ${entry.message}` });
    });
  }

  // A backup ran, and failed or is old: the server says so, with when.
  if (open && open.values && open.values.time) {
    return [
      finding(
        "backup-failed-or-old",
        levelOf(open),
        `Backups: ${open.sentence}`,
        `Run npm run backup to see why. ${serverFixOf(open, facts.publicUrl)}`,
      ),
    ];
  }

  const details = [];

  if (open) {
    details.push(
      "No backup has been made yet. npm run backup makes one now, and the server's setup checklist shows it.",
    );
  }

  if (!settingOf(facts.settings, "BACKUP_OFFSITE_DESTINATION")) {
    details.push(
      `Set BACKUP_OFFSITE_DESTINATION in ${CONFIG_FILE} to copy each backup off this server, and keep a copy of ${CONFIG_FILE}, which holds ENCRYPTION_SECRET, off it too.`,
    );
  }

  const said = scheduled[0];

  if (said) {
    return [
      finding(
        said.id || "backups-scheduled",
        said.level === "note" ? "note" : "ok",
        `Backups: ${said.message}`,
        null,
        details,
      ),
    ];
  }

  let backupsId = "backups-unchecked";

  if (open) {
    backupsId = "backup-not-made";
  } else if (isServerTold) {
    backupsId = "backups-made";
  }

  return [
    finding(
      backupsId,
      open ? "warn" : "ok",
      isServerTold && !open
        ? "Backups: The server is backed up."
        : "Backups: Back this server up with npm run backup.",
      null,
      details,
    ),
  ];
};

// Pure: who can sign up, said while anyone can. facts: { publicUrl, server }.
const signupsFindingsOf = (facts) => {
  const open = openStepOf(facts.server, "signups");

  return open
    ? [
        finding(
          "sign-ups-open",
          levelOf(open),
          `Sign-ups: ${open.sentence}`,
          serverFixOf(open, facts.publicUrl),
        ),
      ]
    : [];
};

// Whether email is known to work: the server has seen one go out, or a test email was just accepted.
const isEmailWorking = (email) => {
  return (
    email.kind === "done" ||
    (email.kind === "sent" &&
      Boolean(email.answer) &&
      email.answer.status === 200 &&
      Boolean(email.answer.json) &&
      email.answer.json.result === "accepted")
  );
};

/*
 * The test email (see WHY): { kind } - "done" (the server has seen an email
 * go out), "no-credentials", "no-account", "not-signed-in" { email, answer }
 * or "sent" { to, answer }.
 */
const testEmail = async (context) => {
  if (isSetupRead(context.server) && !openStepOf(context.server, "email")) {
    return { kind: "done" };
  }

  if (!context.credentials) {
    return { kind: "no-credentials" };
  }

  if (isAwaitingFirstAccount(context.firstAccount)) {
    return { kind: "no-account" };
  }

  const email = context.credentials.email;
  const login = await context.ask(LOGIN_PATH, {
    method: "POST",
    body: {
      data: {
        email: { _type: "Email", value: email },
        password: {
          _type: "HashedString",
          value: context.credentials.password,
        },
      },
    },
  });
  const session =
    login && login.status === 200 && login.json && login.json._miscData
      ? login.json._miscData
      : null;

  if (!session || !session.accessToken) {
    return { kind: "not-signed-in", email: email, answer: login };
  }

  const signedIn = { Authorization: `Bearer ${session.accessToken}` };
  const answer = await context.ask(TEST_EMAIL_PATH, {
    method: "POST",
    headers: signedIn,
    body: { toEmail: email },
    timeout: TEST_EMAIL_TIMEOUT_MS,
  });

  // The session was for the test alone.
  await context.ask(LOGOUT_PATH, {
    method: "POST",
    headers: signedIn,
    body: { refreshToken: session.refreshToken },
  });

  return { kind: "sent", to: email, answer: answer };
};

const defaultRunCommand = (command, args, options) => {
  return spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: 30 * 1000,
    maxBuffer: 64 * 1024 * 1024,
  });
};

// Asks with a JSON body when there is one, as the app's routes take it; else as npm run doctor asks.
const defaultHttp = (url, options) => {
  return options && options.body !== undefined
    ? sendJson(url, options)
    : defaultRequest(url, options);
};

const defaultSleep = (milliseconds) => {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
};

/*
 * Checks this server's setup and prints the summary: 1 when something is
 * marked ✗, 0 otherwise. options (all optional): cwd, env, log, request
 * (url, { method, headers, body, timeout }) resolving { status, json } or
 * { error }, certificate (hostname, port) as Doctor.js's, sleep (ms), now
 * () a Date, runCommand (command, args, { cwd, env }) as spawnSync's,
 * backupSchedule (BackupSchedule.js's scheduleBackups' signature),
 * fileSystem (fs, for the files in the folder).
 */
const run = async (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const env = given.env || process.env;
  const log = given.log || console.log;
  const request = given.request || defaultHttp;
  const certificate = given.certificate || defaultCertificate;
  const sleep = given.sleep || defaultSleep;
  const now =
    given.now ||
    (() => {
      return new Date();
    });
  const runCommand = given.runCommand || defaultRunCommand;
  const backupSchedule = given.backupSchedule || scheduleBackups;
  const say = (entries) => {
    for (const entry of entries) {
      log(linesOf(entry).join("\n"));
    }
  };

  const configPath = path.join(cwd, CONFIG_FILE);

  if (!fileSystem.existsSync(configPath)) {
    say([
      finding(
        "config-missing",
        "fix",
        `${CONFIG_FILE} is missing, so this folder holds no OneUptime to finish setting up.`,
        `Run ${COMMAND} in the oneuptime folder that npm start ran in.`,
      ),
    ]);
    return 1;
  }

  const unreadable = unreadableFindingOf(configPath, COMMAND, {
    fileSystem: fileSystem,
  });

  if (unreadable) {
    say([
      finding("config-unreadable", "fix", unreadable.message, unreadable.fix),
    ]);
    return 1;
  }

  const settings = readSettings(fileSystem.readFileSync(configPath, "utf8"));
  const publicUrl = publicUrlOf(settings) || "http://localhost";
  /*
   * While the ingress takes the PROXY protocol (#12980), at 127.0.0.1:7848,
   * where it takes this server's own requests without it, as npm run doctor
   * asks it.
   */
  const ingress = ingressRequestOf(
    settings.get("ONEUPTIME_HTTP_PORT"),
    readsProxyProtocol(settings.get(PROXY_PROTOCOL_SETTING)),
  );
  const ingressUrl = ingress ? ingress.url : "http://localhost";
  const ingressHost = ingress ? ingress.host : "localhost";

  // The app, at the ingress on this server, under the name it serves OneUptime under (#10024).
  const ask = (route, requestOptions) => {
    const asked = requestOptions || {};

    return request(
      `${ingressUrl}${route}`,
      Object.assign({}, asked, {
        headers: Object.assign({ Host: ingressHost }, asked.headers || {}),
      }),
    );
  };

  log("");
  log(`Finishing setting up OneUptime at ${publicUrl}:`);

  const ready = await ask(READY_PATH, {});

  if (!ready || ready.status !== 200) {
    say([
      finding(
        "server-not-answering",
        "fix",
        `OneUptime does not answer at ${ingressUrl} (${answerOf(ready)}), so its setup could not be checked.`,
        `Run npm run doctor to see why, then ${COMMAND}.`,
      ),
    ]);
    return 1;
  }

  /*
   * What the server says of itself, asked with config.env's key as npm run
   * doctor asks it, by Doctor.js's own request (askTheServer), so the key is
   * presented in that one place (ClusterKeyGuard): null while config.env
   * holds no key of its own to ask with.
   */
  const askServer = () => {
    return askTheServer({ request: request }, settings, ready);
  };
  const askFirstAccount = () => {
    return ask(FIRST_ACCOUNT_PATH, { method: "POST", body: {} });
  };

  const credentials = credentialsOf(env, settings);
  const configuredAdmin = settingOf(settings, ADMIN_EMAIL_SETTING);
  const tls = tlsTargetOf(settings);
  const isLetsEncrypt = Boolean(tls && tls.isLetsEncrypt);

  let server = await askServer();
  let firstAccount = await askFirstAccount();
  let presented = tls ? await certificate(tls.hostname, tls.port) : null;

  // What comes on its own, and is waited for.
  const awaited = () => {
    const waitingFor = [];

    if (isLetsEncrypt && !isValidCertificate(presented)) {
      waitingFor.push(`Let's Encrypt's certificate for ${tls.hostname}`);
    }

    if (openStepOf(server, "probes")) {
      waitingFor.push("a global probe to report");
    }

    if (configuredAdmin && isAwaitingFirstAccount(firstAccount)) {
      waitingFor.push(`the admin account ${configuredAdmin}`);
    }

    return waitingFor;
  };

  const waitSeconds = waitSecondsOf(env);
  const deadline = now().getTime() + waitSeconds * 1000;

  if (waitSeconds > 0 && awaited().length > 0) {
    log(
      `  • Waiting up to ${durationOf(waitSeconds)} for ${listed(awaited())}.`,
    );

    while (awaited().length > 0 && now().getTime() < deadline) {
      await sleep(Math.min(POLL_INTERVAL_MS, deadline - now().getTime()));

      if (isLetsEncrypt && !isValidCertificate(presented)) {
        presented = await certificate(tls.hostname, tls.port);
      }

      if (openStepOf(server, "probes")) {
        server = await askServer();
      }

      if (configuredAdmin && isAwaitingFirstAccount(firstAccount)) {
        firstAccount = await askFirstAccount();
      }
    }
  }

  /*
   * The app's own lines, for what did not come: the certificate, the admin
   * account. Asked of the files npm start hands Compose in this folder, the
   * override among them.
   */
  const composeEnv = composeEnvOf(env, settings, cwd, fileSystem);
  const appLogLines = () => {
    const result = runCommand(
      "docker",
      ["compose", "logs", "--no-color", "--tail", "2000", "app"],
      { cwd: cwd, env: composeEnv },
    );

    return result && !result.error && result.status === 0
      ? String(result.stdout || "")
      : "";
  };
  const isAdminMissing =
    Boolean(configuredAdmin) && isAwaitingFirstAccount(firstAccount);
  const isCertificateMissing = isLetsEncrypt && !isValidCertificate(presented);
  const appLog = isAdminMissing || isCertificateMissing ? appLogLines() : "";

  const email = await testEmail({
    ask: ask,
    server: server,
    firstAccount: firstAccount,
    credentials: credentials,
  });

  const facts = {
    settings: settings,
    publicUrl: publicUrl,
    server: server,
    firstAccount: firstAccount,
    configuredAdmin: configuredAdmin,
    isPasswordLeftInConfig:
      Boolean(settings.get(ADMIN_PASSWORD_SETTING)) && isEmailWorking(email),
    setupLink: setupLinkOf(publicUrl, settings),
    adminLogLines: isAdminMissing
      ? logLinesOf(appLog, 2000)
          .filter((line) => {
            return ADMIN_NOT_CREATED_LINE.test(line);
          })
          .slice(-1)
      : [],
    tls: tls,
    presented: presented,
    sslLog: isCertificateMissing ? coreSslLogLinesOf(appLog, 2000) : [],
    now: now(),
    email: email,
    schedule: backupSchedule({
      folder: cwd,
      settings: settings,
      env: env,
      apply: false,
      areScheduledBackupsOn: isAnswered(server)
        ? server.json.areScheduledBackupsOn
        : undefined,
    }),
  };

  const findings = [
    adminFindingOf(facts),
    httpsFindingOf(facts),
    emailFindingOf(facts),
    probeFindingOf(facts),
  ]
    .concat(backupsFindingsOf(facts))
    .concat(signupsFindingsOf(facts));

  say(findings);
  log("");
  log(summaryOf(findings));
  log(
    `Run ${COMMAND} in ${cwd} to check again. The rest of this server's setup, such as SMS and calls: ${publicUrl}${SETUP_PAGE}`,
  );

  return findings.some((entry) => {
    return entry.level === "fix";
  })
    ? 1
    : 0;
};

module.exports = {
  COMMAND,
  FIRST_ACCOUNT_PATH,
  LOGIN_PATH,
  LOGOUT_PATH,
  TEST_EMAIL_PATH,
  WAIT_SETTING,
  DEFAULT_WAIT_SECONDS,
  POLL_INTERVAL_MS,
  TEST_EMAIL_TIMEOUT_MS,
  waitSecondsOf,
  durationOf,
  credentialsOf,
  setupLinkOf,
  tlsTargetOf,
  adminFindingOf,
  httpsFindingOf,
  emailFindingOf,
  probeFindingOf,
  backupsFindingsOf,
  signupsFindingsOf,
  run,
};

/*
 * Run as a script (`node ./Scripts/Install/FinishSetup.js` from the
 * repository root) by `npm run finish-setup`, which the installer runs once
 * OneUptime is up. Requiring it, as the tests do, only exports the
 * functions.
 */
if (require.main === module) {
  run()
    .then((code) => {
      process.exitCode = code;
    })
    .catch((error) => {
      console.log(
        `The server's setup could not be checked (${error && error.message ? error.message : error}). Run npm run doctor to see why.`,
      );
      process.exitCode = 1;
    });
}

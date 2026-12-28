"use strict";

/**
 * What the installer ends with (#12847): Scripts/Install/FinishSetup.js,
 * `npm run finish-setup`.
 *
 * The installer used to end at "OneUptime is up!", with a server that could
 * not yet send an invitation or a page: the admin account, email and its
 * test, the certificate, the probe and backups were left for later, in
 * several places. Now, once OneUptime is up, it checks each - waiting for
 * what comes on its own - and ends with one summary that says what to do
 * for each that is not done.
 *
 * The server is a fake here, and so are the clock, the certificate, Docker
 * and the backup schedule: these tests send no email and ask no server.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  COMMAND,
  FIRST_ACCOUNT_PATH,
  LOGIN_PATH,
  LOGOUT_PATH,
  TEST_EMAIL_PATH,
  DEFAULT_WAIT_SECONDS,
  POLL_INTERVAL_MS,
  TEST_EMAIL_TIMEOUT_MS,
  waitSecondsOf,
  durationOf,
  credentialsOf,
  setupLinkOf,
  tlsTargetOf,
  run,
} = require("../../Scripts/Install/FinishSetup");
const { DOCTOR_PATH, READY_PATH } = require("../../Scripts/Install/Doctor");
const {
  READ_OUTSIDE_CONTAINERS,
} = require("../../Scripts/Install/ConfigSettings");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TEMPLATE = path.join(REPO_ROOT, "config.example.env");
const SCRIPT = path.join(REPO_ROOT, "Scripts", "Install", "FinishSetup.js");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);

const URL = "https://oneuptime.example.com";
const START = Date.parse("2026-12-04T10:00:00Z");

// What npm start leaves in config.env, on a server set up for Let's Encrypt.
const LETS_ENCRYPT = {
  HOST: "oneuptime.example.com",
  HTTP_PROTOCOL: "https",
  PROVISION_SSL: "true",
  ONEUPTIME_SECRET: "the-cluster-key+/=",
  ONEUPTIME_SETUP_TOKEN: "setup+token",
};

const ADMIN = {
  ONEUPTIME_FIRST_ADMIN_EMAIL: "admin@example.com",
  ONEUPTIME_FIRST_ADMIN_PASSWORD: "a password of 15 characters",
};

// The server's setup checklist's words for an open step, as its answer to the doctor carries them.
const SENTENCES = {
  emailNotSetUp:
    "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
  emailUntested:
    "Set up, but not tested yet: send a test email to make sure it arrives.",
  https:
    "Not set up yet: passwords and sessions cross the network unencrypted, and passkeys need HTTPS.",
  signups:
    "Anyone who can open this server can create an account. Turn this off once your team has its accounts.",
  probes:
    "No global probe is reporting, so monitors that run on global probes are not checked.",
  backupsNotSetUp:
    "Not set up yet: back up the database regularly, so a lost disk does not lose your monitors, incidents and history.",
  backupsFailing: "Failing: the last backup failed on Dec 3, 2026, 03:00 UTC.",
};

const STEPS = {
  email: {
    level: "fix",
    title: "Email",
    adminPath: "/admin/settings/smtp",
    sentence: SENTENCES.emailUntested,
  },
  https: {
    level: "fix",
    title: "HTTPS",
    guidePath: "/docs/installation/self-hosting-guide#turn-on-https",
    sentence: SENTENCES.https,
  },
  signups: {
    level: "fix",
    title: "Sign-ups",
    adminPath: "/admin/settings/authentication",
    sentence: SENTENCES.signups,
  },
  probes: {
    level: "warn",
    title: "Probes",
    adminPath: "/admin/settings/probes",
    sentence: SENTENCES.probes,
  },
  backups: {
    level: "warn",
    title: "Backups",
    guidePath: "/docs/installation/docker-compose#back-up-and-restore",
    sentence: SENTENCES.backupsNotSetUp,
  },
};

// An open step of the setup checklist, as a finding of the server's answer.
const open = (id, extra) => {
  return Object.assign(
    {
      id: `setup-${id}`,
      words: "",
      fix: null,
      values: {},
      adminPath: null,
      guidePath: null,
      fixSentence: null,
    },
    STEPS[id],
    extra || {},
  );
};

// The server's answer to POST /api/admin/health/doctor, with these findings.
const answerWith = (findings, extra) => {
  return {
    status: 200,
    json: Object.assign(
      {
        findings: findings,
        checked: ["postgres", "clickhouse", "valkey", "server-setup"],
        version: { current: "18.4.0" },
        products: null,
        areScheduledBackupsOn: false,
        addressProof: null,
        checkedAt: "2026-12-04T10:00:00.000Z",
      },
      extra || {},
    ),
  };
};

const SET_UP = answerWith([]);

const accepted = (extra) => {
  return {
    status: 200,
    json: Object.assign(
      {
        channel: "email",
        result: "accepted",
        to: "admin@example.com",
        sentThrough: "smtp.example.com",
        message: null,
      },
      extra || {},
    ),
  };
};

const VALID = {
  authorized: true,
  authorizationError: null,
  subject: "oneuptime.example.com",
  issuer: "Let's Encrypt",
  validTo: "Mar  4 10:00:00 2027 GMT",
  altNames: "DNS:oneuptime.example.com",
};

const NOT_ISSUED = {
  authorized: false,
  authorizationError: "SELF_SIGNED_CERT_IN_CHAIN",
  subject: "oneuptime.example.com",
  issuer: "OneUptime",
  validTo: "Dec  4 10:00:00 2027 GMT",
  altNames: "",
};

const SCHEDULED = {
  level: "ok",
  message:
    "npm run backup runs every day at 03:00 (systemd timer oneuptime-backup.timer).",
  fix: null,
  details: [],
};

// A folder that holds config.env: config.example.env with these settings, as npm start leaves it.
const folderWith = (settings) => {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-finish-"));
  let text = fs.readFileSync(TEMPLATE, "utf8");

  for (const [key, value] of Object.entries(settings)) {
    const line = new RegExp(`^${key}=.*$`, "m");

    text = line.test(text)
      ? text.replace(line, () => {
          return `${key}=${value}`;
        })
      : `${text}\n${key}=${value}\n`;
  }

  fs.writeFileSync(path.join(folder, "config.env"), text, { mode: 0o600 });

  return folder;
};

// Each call takes the next of these answers; the last is kept.
const inTurn = (answers) => {
  let index = 0;

  return () => {
    const answer = answers[Math.min(index, answers.length - 1)];
    index += 1;
    return answer;
  };
};

/*
 * Runs `npm run finish-setup` against a fake server. given: settings
 * (config.env's, on top of LETS_ENCRYPT), files (more files in the folder,
 * by name), env, ready, answers (the doctor's, in turn), awaiting
 * (first-account's, in turn), login, testEmail, certificates (in turn),
 * appLog, schedule, noConfig.
 */
const finish = async (given) => {
  const folder = folderWith(
    Object.assign({}, LETS_ENCRYPT, (given && given.settings) || {}),
  );
  const world = Object.assign(
    {
      env: {},
      ready: { status: 200, json: {} },
      answers: [SET_UP],
      awaiting: [false],
      login: {
        status: 200,
        json: {
          _miscData: {
            accessToken: "the-access-token",
            refreshToken: "the-refresh-token",
          },
        },
      },
      testEmail: accepted(),
      certificates: [VALID],
      appLog: "",
      schedule: { lines: [], findings: [SCHEDULED] },
    },
    given || {},
  );
  const nextAnswer = inTurn(world.answers);
  const nextAwaiting = inTurn(world.awaiting);
  const nextCertificate = inTurn(world.certificates);
  const calls = [];
  const certificates = [];
  const sleeps = [];
  const commands = [];
  // The environment each of commands ran with, in turn.
  const commandEnvs = [];
  const schedules = [];
  const lines = [];
  let clock = START;

  if (world.noConfig) {
    fs.rmSync(path.join(folder, "config.env"));
  }

  for (const [name, text] of Object.entries(world.files || {})) {
    fs.writeFileSync(path.join(folder, name), text);
  }

  try {
    const code = await run({
      cwd: folder,
      env: world.env,
      log: (text) => {
        lines.push(...String(text).split("\n"));
      },
      request: async (url, options) => {
        const asked = options || {};
        const route = url.replace(/^http:\/\/[^/]+/, "");

        calls.push({
          url: url,
          route: route,
          method: asked.method || "GET",
          headers: asked.headers || {},
          body: asked.body,
          timeout: asked.timeout,
        });

        if (route === READY_PATH) {
          return world.ready;
        }

        if (route === DOCTOR_PATH) {
          return nextAnswer();
        }

        if (route === FIRST_ACCOUNT_PATH) {
          const awaiting = nextAwaiting();

          return awaiting === null
            ? { status: 404, json: null }
            : { status: 200, json: { isAwaitingFirstAccount: awaiting } };
        }

        if (route === LOGIN_PATH) {
          return world.login;
        }

        if (route === TEST_EMAIL_PATH) {
          return world.testEmail;
        }

        if (route === LOGOUT_PATH) {
          return { status: 200, json: {} };
        }

        return { status: 404, json: null };
      },
      certificate: async (hostname, port) => {
        certificates.push({ hostname, port });
        return nextCertificate();
      },
      sleep: async (milliseconds) => {
        sleeps.push(milliseconds);
        clock += milliseconds;
      },
      now: () => {
        return new Date(clock);
      },
      runCommand: (command, args, options) => {
        commands.push({ command, args, cwd: options.cwd });
        commandEnvs.push(options.env);
        return { status: 0, stdout: world.appLog, stderr: "" };
      },
      backupSchedule: (options) => {
        schedules.push(options);
        return world.schedule;
      },
    });

    return {
      code,
      lines,
      output: lines.join("\n"),
      calls,
      certificates,
      sleeps,
      commands,
      commandEnvs,
      schedules,
      folder,
    };
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
};

const routesOf = (result) => {
  return result.calls.map((call) => {
    return call.route;
  });
};

const callsTo = (result, route) => {
  return result.calls.filter((call) => {
    return call.route === route;
  });
};

describe("the summary the installer ends with (#12847)", () => {
  test("a server that is set up says so, item by item, and the summary says how to check again", async () => {
    const result = await finish({});

    expect(result.code).toBe(0);
    expect(result.lines).toEqual([
      "",
      `Finishing setting up OneUptime at ${URL}:`,
      "  ✓ Admin: The server has its admin account.",
      "  ✓ HTTPS: The certificate for oneuptime.example.com, from Let's Encrypt, is valid until 2027-03-04.",
      "  ✓ Email: Set up: OneUptime sends invitations, password resets and alerts by email.",
      "  ✓ Probe: A global probe reports, or an admin marked probes as not needed.",
      "  ✓ Backups: npm run backup runs every day at 03:00 (systemd timer oneuptime-backup.timer).",
      "        Set BACKUP_OFFSITE_DESTINATION in config.env to copy each backup off this server, and keep a copy of config.env, which holds ENCRYPTION_SECRET, off it too.",
      "",
      "Everything looks right.",
      `Run npm run finish-setup in ${result.folder} to check again. The rest of this server's setup, such as SMS and calls: ${URL}/admin/setup`,
    ]);
    // Nothing to wait for, and no test email: the server has seen one go out.
    expect(result.sleeps).toEqual([]);
    expect(routesOf(result)).toEqual([
      READY_PATH,
      DOCTOR_PATH,
      FIRST_ACCOUNT_PATH,
    ]);
  });

  test("it asks this OneUptime at the ingress on this server, under localhost, with the cluster key, as npm run doctor does", async () => {
    const result = await finish({
      settings: { ONEUPTIME_HTTP_PORT: "127.0.0.1:8080" },
    });
    const [doctor] = callsTo(result, DOCTOR_PATH);

    expect(doctor.url).toBe("http://127.0.0.1:8080/api/admin/health/doctor");
    expect(doctor.method).toBe("POST");
    expect(doctor.headers).toEqual({
      Host: "localhost:8080",
      clusterkey: encodeURIComponent("the-cluster-key+/="),
    });
    for (const call of result.calls) {
      expect(call.url.startsWith("http://127.0.0.1:8080/")).toBe(true);
      expect(call.headers.Host).toBe("localhost:8080");
    }
    // The first-account question is a POST with a JSON body, as the register page asks it.
    expect(callsTo(result, FIRST_ACCOUNT_PATH)[0]).toEqual(
      expect.objectContaining({ method: "POST", body: {} }),
    );
  });

  test("OneUptime that does not answer is one line, and nothing else is asked", async () => {
    const result = await finish({ ready: { error: "ECONNREFUSED" } });

    expect(result.code).toBe(1);
    expect(result.lines.slice(-2)).toEqual([
      "  ✗ OneUptime does not answer at http://localhost (connection refused), so its setup could not be checked.",
      "      Fix: Run npm run doctor to see why, then npm run finish-setup.",
    ]);
    expect(routesOf(result)).toEqual([READY_PATH]);
  });

  test("a folder without config.env holds nothing to check", async () => {
    const result = await finish({ noConfig: true });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "✗ config.env is missing, so this folder holds no OneUptime to finish setting up.",
    );
    expect(result.calls).toEqual([]);
  });

  test("it exits 1 while something is marked ✗, and the summary counts what is left", async () => {
    const result = await finish({
      answers: [answerWith([open("signups"), open("backups")])],
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain("1 thing to fix.");
  });
});

describe("email: a test email to the admin, while the server has not seen one go out (#12847)", () => {
  test("it signs in as the admin config.env names, sends the test to them through the server's own settings, and signs out", async () => {
    const result = await finish({
      settings: ADMIN,
      answers: [answerWith([open("email")])],
    });

    expect(routesOf(result).slice(3)).toEqual([
      LOGIN_PATH,
      TEST_EMAIL_PATH,
      LOGOUT_PATH,
    ]);
    const [login] = callsTo(result, LOGIN_PATH);
    const [test] = callsTo(result, TEST_EMAIL_PATH);
    const [logout] = callsTo(result, LOGOUT_PATH);

    // The envelope the Accounts app sends, as the Helm chart's test signs in.
    expect(login.body).toEqual({
      data: {
        email: { _type: "Email", value: "admin@example.com" },
        password: {
          _type: "HashedString",
          value: "a password of 15 characters",
        },
      },
    });
    expect(test.headers.Authorization).toBe("Bearer the-access-token");
    expect(test.body).toEqual({ toEmail: "admin@example.com" });
    // Longer than the server gives the mail server.
    expect(test.timeout).toBe(TEST_EMAIL_TIMEOUT_MS);
    expect(TEST_EMAIL_TIMEOUT_MS).toBeGreaterThan(15 * 1000);
    expect(logout.headers.Authorization).toBe("Bearer the-access-token");
    expect(logout.body).toEqual({ refreshToken: "the-refresh-token" });
    expect(result.output).toContain(
      "  ✓ Email: smtp.example.com accepted a test email to admin@example.com. Check that it arrived, in the spam folder too.",
    );
    expect(result.code).toBe(0);
  });

  test("a mail server that refuses it is quoted, with how to correct the settings and send another; the summary still ends", async () => {
    const result = await finish({
      settings: Object.assign({}, ADMIN, {
        GLOBAL_EMAIL_SERVER_TYPE: "custom-smtp",
      }),
      answers: [answerWith([open("email")])],
      testEmail: accepted({
        result: "refused",
        message:
          "The mail server refused the username or password. smtp.example.com said: 535 5.7.8 Authentication credentials invalid",
      }),
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      [
        "  ✗ Email: smtp.example.com refused a test email to admin@example.com: The mail server refused the username or password. smtp.example.com said: 535 5.7.8 Authentication credentials invalid",
        "      Fix: Correct the GLOBAL_EMAIL_ settings in config.env and run npm start, then run npm run finish-setup to send another.",
      ].join("\n"),
    );
    expect(result.output).toContain("  ✓ Probe:");
    expect(result.output).toContain("1 thing to fix.");
  });

  test("email set up in the Admin Dashboard is corrected there", async () => {
    const result = await finish({
      settings: ADMIN,
      answers: [answerWith([open("email")])],
      testEmail: accepted({ result: "refused", message: "Connection refused" }),
    });

    expect(result.output).toContain(
      `      Fix: Correct the email settings at ${URL}/admin/settings/smtp, then run npm run finish-setup to send another.`,
    );
  });

  test("a server with nothing set up says what its settings miss", async () => {
    const result = await finish({
      settings: ADMIN,
      answers: [
        answerWith([open("email", { sentence: SENTENCES.emailNotSetUp })]),
      ],
      testEmail: accepted({
        result: "not-set-up",
        sentThrough: null,
        message: "No mail server is set up.",
      }),
    });

    expect(result.output).toContain(
      [
        "  ✗ Email: Not set up: No mail server is set up.",
        `      Fix: Set it up at ${URL}/admin/settings/smtp, or with the GLOBAL_EMAIL_ settings in config.env and npm start. Then run npm run finish-setup to send a test email.`,
      ].join("\n"),
    );
  });

  test("the shell's admin email and password are signed in with before config.env's", async () => {
    const result = await finish({
      settings: ADMIN,
      env: {
        ONEUPTIME_FIRST_ADMIN_EMAIL: "ops@example.com",
        ONEUPTIME_FIRST_ADMIN_PASSWORD: "the shell's own password",
      },
      answers: [answerWith([open("email")])],
    });

    expect(callsTo(result, LOGIN_PATH)[0].body.data.email.value).toBe(
      "ops@example.com",
    );
    expect(callsTo(result, TEST_EMAIL_PATH)[0].body).toEqual({
      toEmail: "ops@example.com",
    });
  });

  test("without the admin's password no test is sent, and the line says how to have one sent", async () => {
    const result = await finish({
      answers: [
        answerWith([open("email", { sentence: SENTENCES.emailNotSetUp })]),
      ],
    });

    expect(callsTo(result, LOGIN_PATH)).toEqual([]);
    expect(result.output).toContain(
      [
        `  ✗ Email: ${SENTENCES.emailNotSetUp}`,
        "        To have npm run finish-setup send the admin a test email, run it with ONEUPTIME_FIRST_ADMIN_EMAIL and ONEUPTIME_FIRST_ADMIN_PASSWORD set to the admin's.",
        `      Fix: Set it up at ${URL}/admin/settings/smtp, and send a test email from ${URL}/admin/setup.`,
      ].join("\n"),
    );
  });

  test("a sign-in the server refuses sends no test, and says what it answered", async () => {
    const result = await finish({
      settings: ADMIN,
      answers: [answerWith([open("email")])],
      login: {
        status: 400,
        json: { message: "Email or password does not match." },
      },
    });

    expect(callsTo(result, TEST_EMAIL_PATH)).toEqual([]);
    expect(result.output).toContain(
      `  ✗ Email: ${SENTENCES.emailUntested} No test email was sent: signing in as admin@example.com was refused: Email or password does not match. (HTTP 400).`,
    );
    expect(result.output).toContain(
      `      Fix: Send one from ${URL}/admin/setup.`,
    );
  });

  test("a test the server could not answer says so, and how to send another", async () => {
    const result = await finish({
      settings: ADMIN,
      answers: [answerWith([open("email")])],
      testEmail: { error: "ETIMEDOUT" },
    });

    expect(result.output).toContain(
      "  ✗ Email: The test email to admin@example.com could not be sent: no answer in time.",
    );
  });

  test("once email works, the admin's password left in config.env is pointed out; while a test may still need it, it is not", async () => {
    const working = await finish({ settings: ADMIN });
    const refused = await finish({
      settings: ADMIN,
      answers: [answerWith([open("email")])],
      testEmail: accepted({ result: "refused", message: "No." }),
    });
    const advice =
      "        Delete ONEUPTIME_FIRST_ADMIN_PASSWORD from config.env: the account exists, and OneUptime does not read it again.";

    expect(working.lines).toContain(advice);
    expect(refused.lines).not.toContain(advice);
  });
});

describe("what comes on its own is waited for (#12847)", () => {
  test("Let's Encrypt's certificate, a global probe and the admin account config.env names, every 10 seconds", async () => {
    const result = await finish({
      settings: ADMIN,
      certificates: [NOT_ISSUED, NOT_ISSUED, VALID],
      answers: [
        answerWith([open("probes")]),
        answerWith([open("probes")]),
        SET_UP,
      ],
      awaiting: [true, false],
    });

    expect(
      result.lines.filter((line) => {
        return line.indexOf("Waiting") !== -1;
      }),
    ).toEqual([
      "  • Waiting up to 5 minutes for Let's Encrypt's certificate for oneuptime.example.com, a global probe to report and the admin account admin@example.com.",
    ]);
    expect(result.sleeps).toEqual([POLL_INTERVAL_MS, POLL_INTERVAL_MS]);
    expect(result.certificates).toEqual([
      { hostname: "oneuptime.example.com", port: 443 },
      { hostname: "oneuptime.example.com", port: 443 },
      { hostname: "oneuptime.example.com", port: 443 },
    ]);
    // The admin account came at the first look again: it is not asked for after.
    expect(callsTo(result, FIRST_ACCOUNT_PATH)).toHaveLength(2);
    expect(result.output).toContain(
      "  ✓ HTTPS: The certificate for oneuptime.example.com, from Let's Encrypt, is valid until 2027-03-04.",
    );
    expect(result.output).toContain(
      "  ✓ Admin: The server has its admin account.",
    );
    expect(result.output).toContain("  ✓ Probe: A global probe reports");
    expect(result.code).toBe(0);
  });

  test("a certificate that does not come in the wait is said with the app's CoreSSL lines, as npm run doctor says it", async () => {
    const result = await finish({
      env: { ONEUPTIME_SETUP_WAIT_SECONDS: "25" },
      certificates: [NOT_ISSUED],
      appLog: [
        "app-1  | 2026-12-04T10:00:05Z INFO Starting",
        "app-1  | CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com: DNS problem: NXDOMAIN looking up A for oneuptime.example.com. Point HOST's DNS record at this server.",
      ].join("\n"),
    });

    expect(result.lines).toContain(
      "  • Waiting up to 25 seconds for Let's Encrypt's certificate for oneuptime.example.com.",
    );
    expect(result.sleeps).toEqual([POLL_INTERVAL_MS, POLL_INTERVAL_MS, 5000]);
    expect(result.commands).toEqual([
      {
        command: "docker",
        args: ["compose", "logs", "--no-color", "--tail", "2000", "app"],
        cwd: result.folder,
      },
    ]);
    expect(result.output).toContain(
      [
        "  ✗ HTTPS: The certificate for oneuptime.example.com is not issued yet: browsers warn about the one the ingress serves now (SELF_SIGNED_CERT_IN_CHAIN). The app's last lines about it:",
        "        CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com: DNS problem: NXDOMAIN looking up A for oneuptime.example.com. Point HOST's DNS record at this server.",
        "      Fix: Do what the app's last CoreSSL line above says: it gives Let's Encrypt's own reason, and the next step.",
      ].join("\n"),
    );
    expect(result.code).toBe(1);
  });

  /*
   * The app's lines are asked of the project npm start runs, as
   * WithConfig.sh hands Compose its files: with COMPOSE_FILE set, the
   * folder's docker-compose.override.yml is added last. It was left out
   * before: no folder was looked in for it.
   */
  test("the app's lines are asked with the files npm start hands Compose: the override is added to COMPOSE_FILE", async () => {
    const result = await finish({
      settings: {
        COMPOSE_FILE: "docker-compose.yml:docker-compose.scale.yml",
      },
      files: { "docker-compose.override.yml": "services: {}\n" },
      env: { ONEUPTIME_SETUP_WAIT_SECONDS: "0" },
      certificates: [NOT_ISSUED],
    });

    expect(result.commands).toEqual([
      {
        command: "docker",
        args: ["compose", "logs", "--no-color", "--tail", "2000", "app"],
        cwd: result.folder,
      },
    ]);
    expect(result.commandEnvs[0].COMPOSE_FILE).toBe(
      "docker-compose.yml:docker-compose.scale.yml:docker-compose.override.yml",
    );
  });

  test("a probe that does not report in the wait is said in the server's words, with where to look", async () => {
    const result = await finish({
      env: { ONEUPTIME_SETUP_WAIT_SECONDS: "10" },
      answers: [answerWith([open("probes")])],
    });

    expect(result.output).toContain(
      [
        `  ! Probe: ${SENTENCES.probes}`,
        `      Fix: Run npm run doctor: it says why the bundled probe, probe-1, does not report. Set it up at ${URL}/admin/settings/probes`,
      ].join("\n"),
    );
    // Asked again after the wait.
    expect(callsTo(result, DOCTOR_PATH)).toHaveLength(2);
  });

  test("ONEUPTIME_SETUP_WAIT_SECONDS=0 waits for nothing, and says what is there now", async () => {
    const result = await finish({
      env: { ONEUPTIME_SETUP_WAIT_SECONDS: "0" },
      certificates: [NOT_ISSUED],
      answers: [answerWith([open("probes")])],
    });

    expect(result.sleeps).toEqual([]);
    expect(result.output).not.toContain("Waiting");
    expect(result.output).toContain("  ✗ HTTPS: The certificate for");
  });

  test("how long it waits: ONEUPTIME_SETUP_WAIT_SECONDS, or 300 seconds", () => {
    expect(DEFAULT_WAIT_SECONDS).toBe(300);
    expect(waitSecondsOf({})).toBe(300);
    expect(waitSecondsOf({ ONEUPTIME_SETUP_WAIT_SECONDS: "600" })).toBe(600);
    expect(waitSecondsOf({ ONEUPTIME_SETUP_WAIT_SECONDS: " 0 " })).toBe(0);
    expect(waitSecondsOf({ ONEUPTIME_SETUP_WAIT_SECONDS: "five" })).toBe(300);
    expect(waitSecondsOf({ ONEUPTIME_SETUP_WAIT_SECONDS: "-5" })).toBe(300);
    expect(durationOf(300)).toBe("5 minutes");
    expect(durationOf(60)).toBe("1 minute");
    expect(durationOf(90)).toBe("90 seconds");
    expect(durationOf(1)).toBe("1 second");
    // npm start does not warn about it in config.env.
    expect(READ_OUTSIDE_CONTAINERS).toContain("ONEUPTIME_SETUP_WAIT_SECONDS");
  });
});

describe("the admin account (#12847)", () => {
  test("a server waiting for its first account, with none named in config.env, gives the setup link that creates it", async () => {
    const result = await finish({ awaiting: [true] });

    expect(result.output).toContain(
      [
        "  ! Admin: The server has no account yet.",
        `      Fix: Create the admin account: create it at ${URL}/accounts/register?setup=setup%2Btoken - only this link, which holds the server's setup token, can create the first account, which becomes the admin.`,
      ].join("\n"),
    );
    // Not waited for: the person creates it in the browser.
    expect(result.sleeps).toEqual([]);
  });

  test("without a setup token of the server's own in config.env, the link is the one the app wrote to its log", async () => {
    const settings = readSettings(
      "HOST=oneuptime.example.com\nONEUPTIME_SETUP_TOKEN=please-change-this-to-random-value\n",
    );

    expect(setupLinkOf(URL, settings)).toBeNull();

    const result = await finish({
      awaiting: [true],
      settings: { ONEUPTIME_SETUP_TOKEN: "please-change-this-to-random-value" },
    });

    expect(result.output).toContain(
      'create it with the sign-up link the app wrote to its log: sh Scripts/Install/WithConfig.sh docker compose logs app | grep "Create the admin account at"',
    );
  });

  test("the account config.env names that OneUptime did not create is said with the app's own line", async () => {
    const line =
      "ONEUPTIME_FIRST_ADMIN_PASSWORD does not meet OneUptime's password rule, so OneUptime did not create the admin account: Password must contain a number. Change it, and restart OneUptime.";
    const result = await finish({
      settings: ADMIN,
      env: { ONEUPTIME_SETUP_WAIT_SECONDS: "10" },
      awaiting: [true],
      answers: [answerWith([open("email")])],
      appLog: `app-1  | ${line}\napp-1  | Create the admin account at ${URL}/accounts/register?setup=setup%2Btoken - this OneUptime server has no accounts yet.`,
    });

    expect(result.output).toContain(
      [
        "  ✗ Admin: OneUptime has not created the admin account admin@example.com, which ONEUPTIME_FIRST_ADMIN_EMAIL in config.env names. The app said why:",
        `        ${line}`,
        `      Fix: Do what it says, then run npm start. Or create it at ${URL}/accounts/register?setup=setup%2Btoken - only this link, which holds the server's setup token, can create the first account.`,
      ].join("\n"),
    );
    // No account to sign in as: no test email, and the line says when one is sent.
    expect(callsTo(result, LOGIN_PATH)).toEqual([]);
    expect(result.output).toContain(
      `      Fix: Once the admin account exists, run npm run finish-setup again to send it a test email, or send one from ${URL}/admin/setup.`,
    );
  });

  test("a server that cannot say whether it has an account is said, and the rest is checked", async () => {
    const result = await finish({ awaiting: [null] });

    expect(result.output).toContain(
      "  ! Admin: Whether the server has its admin account could not be read (HTTP 404).",
    );
    expect(result.output).toContain("  ✓ Probe:");
  });

  test("the admin's email and password: the shell's when both are set, else config.env's", () => {
    const settings = readSettings(
      "ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com\nONEUPTIME_FIRST_ADMIN_PASSWORD=from config.env\n",
    );

    expect(credentialsOf({}, settings)).toEqual({
      email: "admin@example.com",
      password: "from config.env",
    });
    expect(
      credentialsOf(
        {
          ONEUPTIME_FIRST_ADMIN_EMAIL: " ops@example.com ",
          ONEUPTIME_FIRST_ADMIN_PASSWORD: " spaces kept ",
        },
        settings,
      ),
    ).toEqual({ email: "ops@example.com", password: " spaces kept " });
    // An email alone in the shell is no sign-in.
    expect(
      credentialsOf(
        { ONEUPTIME_FIRST_ADMIN_EMAIL: "ops@example.com" },
        settings,
      ),
    ).toEqual({ email: "admin@example.com", password: "from config.env" });
    expect(credentialsOf({}, readSettings("HOST=x\n"))).toBeNull();
  });
});

describe("HTTPS (#12847)", () => {
  test("on plain HTTP, the setup checklist's words and its guide; no certificate is asked for", async () => {
    const result = await finish({
      settings: { HTTP_PROTOCOL: "http", PROVISION_SSL: "false" },
      answers: [answerWith([open("https")])],
    });

    expect(result.output).toContain(
      [
        `  ✗ HTTPS: ${SENTENCES.https}`,
        "      Fix: See https://oneuptime.com/docs/installation/self-hosting-guide#turn-on-https",
      ].join("\n"),
    );
    expect(result.certificates).toEqual([]);
    expect(result.lines[1]).toBe(
      "Finishing setting up OneUptime at http://oneuptime.example.com:",
    );
  });

  test("behind a proxy of your own, the certificate HOST presents is checked once, and not waited for", async () => {
    const result = await finish({
      settings: { PROVISION_SSL: "false" },
      certificates: [{ error: "ECONNREFUSED" }],
    });

    expect(result.certificates).toHaveLength(1);
    expect(result.sleeps).toEqual([]);
    expect(result.output).toContain(
      [
        "  ! HTTPS: oneuptime.example.com does not answer over HTTPS (connection refused). HTTP_PROTOCOL=https in config.env says a proxy of your own ends HTTPS in front of OneUptime.",
        "      Fix: Set up the proxy for oneuptime.example.com: https://oneuptime.com/docs/installation/docker-compose#use-your-own-reverse-proxy",
      ].join("\n"),
    );

    const trusted = await finish({
      settings: { PROVISION_SSL: "false" },
      certificates: [Object.assign({}, VALID, { issuer: "Sectigo" })],
    });

    expect(trusted.output).toContain(
      "  ✓ HTTPS: The certificate for oneuptime.example.com, from Sectigo, is valid until 2027-03-04.",
    );
  });

  test("an IP address on HTTPS is the server's to judge: it reads the certificate people get", async () => {
    const result = await finish({
      settings: { HOST: "203.0.113.5", PROVISION_SSL: "false" },
      answers: [
        answerWith([
          {
            id: "tls-served-certificate",
            level: "fix",
            title: "HTTPS",
            sentence:
              "Browsers refuse the certificate people get at 203.0.113.5: it is self-signed.",
            fixSentence: "Give the proxy a certificate browsers trust.",
            adminPath: null,
            guidePath: null,
            values: {},
          },
        ]),
      ],
    });

    expect(result.certificates).toEqual([]);
    expect(result.output).toContain(
      [
        "  ✗ HTTPS: Browsers refuse the certificate people get at 203.0.113.5: it is self-signed.",
        "      Fix: Give the proxy a certificate browsers trust.",
      ].join("\n"),
    );
  });

  test("which host's certificate is checked: a domain name on HTTPS, on HOST's port", () => {
    const of = (text) => {
      return tlsTargetOf(readSettings(text));
    };

    expect(
      of(
        "HOST=oneuptime.example.com\nHTTP_PROTOCOL=https\nPROVISION_SSL=true\n",
      ),
    ).toEqual({
      hostname: "oneuptime.example.com",
      port: 443,
      isLetsEncrypt: true,
    });
    expect(
      of("HOST=oneuptime.example.com:8443\nHTTP_PROTOCOL=https\n"),
    ).toEqual({
      hostname: "oneuptime.example.com",
      port: 8443,
      isLetsEncrypt: false,
    });
    expect(of("HOST=oneuptime.example.com\nHTTP_PROTOCOL=http\n")).toBeNull();
    expect(of("HOST=203.0.113.5\nHTTP_PROTOCOL=https\n")).toBeNull();
    expect(of("HOST=[2001:db8::1]\nHTTP_PROTOCOL=https\n")).toBeNull();
    expect(of("HOST=localhost\nHTTP_PROTOCOL=https\n")).toBeNull();
  });
});

describe("backups and sign-ups (#12847)", () => {
  test("backups: npm start's schedule, checked without changing it, and the first backup still to make", async () => {
    const result = await finish({
      answers: [
        answerWith([open("backups")], { areScheduledBackupsOn: false }),
      ],
    });

    expect(result.schedules).toEqual([
      expect.objectContaining({
        folder: result.folder,
        apply: false,
        areScheduledBackupsOn: false,
      }),
    ]);
    expect(result.output).toContain(
      [
        "  ✓ Backups: npm run backup runs every day at 03:00 (systemd timer oneuptime-backup.timer).",
        "        No backup has been made yet. npm run backup makes one now, and the server's setup checklist shows it.",
        "        Set BACKUP_OFFSITE_DESTINATION in config.env to copy each backup off this server, and keep a copy of config.env, which holds ENCRYPTION_SECRET, off it too.",
      ].join("\n"),
    );

    const offsite = await finish({
      settings: { BACKUP_OFFSITE_DESTINATION: "s3://backups/oneuptime" },
    });

    expect(offsite.output).not.toContain("BACKUP_OFFSITE_DESTINATION");
  });

  test("a backup that failed is said in the server's words", async () => {
    const result = await finish({
      answers: [
        answerWith([
          open("backups", {
            sentence: SENTENCES.backupsFailing,
            values: { time: "Dec 3, 2026, 03:00 UTC" },
          }),
        ]),
      ],
    });

    expect(result.output).toContain(
      [
        `  ! Backups: ${SENTENCES.backupsFailing}`,
        "      Fix: Run npm run backup to see why. See https://oneuptime.com/docs/installation/docker-compose#back-up-and-restore",
      ].join("\n"),
    );
  });

  test("a schedule that is missing or out of date is said as npm run doctor says it", async () => {
    const result = await finish({
      schedule: {
        lines: [],
        findings: [
          {
            level: "warn",
            message:
              "Nothing runs npm run backup on this server, so it is not backed up.",
            fix: "Run npm run doctor -- --fix (or npm start) to run it every day at 03:00.",
            details: [],
          },
        ],
      },
    });

    expect(result.output).toContain(
      [
        "  ! Backups: Nothing runs npm run backup on this server, so it is not backed up.",
        "      Fix: Run npm run doctor -- --fix (or npm start) to run it every day at 03:00.",
      ].join("\n"),
    );
  });

  test("sign-ups are said while anyone can create an account, and not once only invited people can", async () => {
    const result = await finish({
      answers: [answerWith([open("signups")])],
    });

    expect(result.output).toContain(
      [
        `  ✗ Sign-ups: ${SENTENCES.signups}`,
        `      Fix: Set it up at ${URL}/admin/settings/authentication`,
      ].join("\n"),
    );
    expect((await finish({})).output).not.toContain("Sign-ups");
  });

  test("a server that does not say how its setup stands still gets its test email, and the rest says it could not be checked", async () => {
    const result = await finish({
      settings: ADMIN,
      answers: [{ status: 401, json: { message: "Invalid cluster key." } }],
    });

    expect(callsTo(result, TEST_EMAIL_PATH)).toHaveLength(1);
    expect(result.output).toContain(
      "  ✓ Email: smtp.example.com accepted a test email to admin@example.com.",
    );
    expect(result.output).toContain(
      [
        "  ! Probe: Could not be checked (the server's answer: HTTP 401).",
        "      Fix: Run npm run doctor to see why.",
      ].join("\n"),
    );
  });
});

describe("npm run finish-setup (#12847)", () => {
  test("is the script the installer runs once OneUptime is up", () => {
    expect(COMMAND).toBe("npm run finish-setup");
    expect(ROOT_PACKAGE.scripts["finish-setup"]).toBe(
      "node ./Scripts/Install/FinishSetup.js",
    );
  });

  test("run as a script in a folder without config.env, it says so and exits 1", () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-finish-"));

    try {
      const result = spawnSync(process.execPath, [SCRIPT], {
        cwd: folder,
        env: { PATH: process.env.PATH },
        encoding: "utf8",
      });

      expect(result.status).toBe(1);
      expect(result.stdout).toContain(
        "✗ config.env is missing, so this folder holds no OneUptime to finish setting up.",
      );
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });
});

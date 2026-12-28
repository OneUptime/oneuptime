"use strict";

/**
 * `npm run doctor` (Scripts/Install/Doctor.js, #6826): what is wrong with a
 * Docker Compose install, worst first, each line with its fix, ending in one
 * line - "Everything looks right." or "3 things to fix." - and an exit code
 * scripts can use.
 *
 * Every check is tested with a passing and a failing fixture, then the
 * whole run with stubs (a healthy server says so in one line; the server of
 * the issue - HOST left at localhost, a certificate that failed, no email
 * and a stopped probe - names all four with their fixes), and once against
 * a real HTTP server standing in for the ingress. Nothing here starts
 * Docker or reaches the network.
 */

const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const ts = require("typescript");
const {
  DOCTOR_PATH,
  READY_PATH,
  CERTIFICATE_WARN_DAYS,
  TROUBLESHOOTING_COVERAGE,
  MINIMUM_FREE_DISK_TO_RUN_BYTES,
  http2SettingOf,
  http2Findings,
  applySafeConfigFixes,
  sslConfigFindings,
  day2ConfigFindings,
  composeEnvFileFindings,
  reminder,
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
  LOG_LINES,
  ENCRYPTION_SECRET_MISMATCH_LINE,
  encryptionSecretMismatchFindings,
  recentErrorsOf,
  optionValueOf,
  publicUrlOf,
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
  finding,
  defaultRequest,
  run,
} = require("../../Scripts/Install/Doctor");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { CHANGED_DEFAULTS } = require("../../Scripts/Install/ChangedDefaults");
const { DATA_DISK_URL } = require("../../Scripts/Install/DataDisk");
// What the server prints of a request that failed, in both formats: its own tests hold it to
// this file (rust/crates/ou-runtime/src/log_lines.rs).
const PRINTED_BY_THE_SERVER = require("../../rust/crates/ou-runtime/tests/fixtures/printed_lines.json");
const {
  APP_ANSWER_MARK,
  POSTGRES_MARK,
  VALKEY_MARK,
  CLICKHOUSE_MARK,
  POSTGRES_CHECK_SCRIPT,
  CHANGE_PASSWORD_DOCS_URL,
  FREE_DISK_FIX,
} = require("../../Scripts/Install/DoctorInContainers");
const {
  ADDRESS_CHECK_PATH,
} = require("../../Scripts/Install/DoctorAddressCheck");
const {
  installModulesRequiredBy,
  copyInstallModule,
} = require("./Utils/InstallModules");
const { reportProblemsOf } = require("./Utils/DoctorReportSchema");
// The capacity plans the server answers, as its own tests write them down.
const CAPACITY_PLANS = require("../../rust/crates/ou-admin/tests/fixtures/capacity_plans.json");

const REPO_ROOT = path.resolve(__dirname, "../..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);

const SECRET = "a".repeat(64);
const NOW = new Date("2026-11-12T10:00:00.000Z");
const SERVICES = [
  "postgres",
  "valkey",
  "clickhouse",
  "app",
  "probe-1",
  "global-runner",
  "ingress",
];

const settingsOf = (lines) => {
  return readSettings(lines.join("\n"));
};

/*
 * docker-compose.yml's services with what each depends on, as `docker
 * compose config --format json` renders them: ingress, probe-1 and
 * global-runner wait for app, and every service for the datastores.
 */
const RENDERED_DEPENDS_ON = (() => {
  const compose = require("js-yaml").load(
    fs.readFileSync(path.join(REPO_ROOT, "docker-compose.yml"), "utf8"),
  );
  const services = {};

  for (const service of SERVICES) {
    services[service] = {
      depends_on: (compose.services[service] || {}).depends_on || {},
    };
  }

  return { services: services };
})();

const VALID_ACME_KEY = Buffer.from(
  "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCtest\n-----END PRIVATE KEY-----\n",
).toString("base64");

// A config.env as `npm start` leaves it: every secret its own.
const healthyConfig = (overrides) => {
  const lines = [
    "HOST=oneuptime.example.com",
    "HTTP_PROTOCOL=https",
    "PROVISION_SSL=true",
    `LETS_ENCRYPT_ACCOUNT_KEY=${VALID_ACME_KEY}`,
    "LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@mycompany.io",
    `ONEUPTIME_SECRET=${SECRET}`,
    `ENCRYPTION_SECRET=${"b".repeat(64)}`,
    `DATABASE_PASSWORD=${"c".repeat(64)}`,
    `CLICKHOUSE_PASSWORD=${"d".repeat(64)}`,
    `VALKEY_PASSWORD=${"e".repeat(64)}`,
    `REGISTER_PROBE_KEY=${"f".repeat(64)}`,
    `GLOBAL_PROBE_1_KEY=${"1".repeat(64)}`,
    `GLOBAL_PROBE_2_KEY=${"2".repeat(64)}`,
    `GLOBAL_RUNNER_KEY=${"3".repeat(64)}`,
  ];

  return lines.concat(overrides || []).join("\n");
};

const workspace = (config) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "doctor-"));

  // Readable by its owner alone, as npm start makes it (#12881).
  if (config !== null) {
    fs.writeFileSync(path.join(directory, "config.env"), config, {
      mode: 0o600,
    });
  }

  return directory;
};

const running = (service, extra) => {
  return Object.assign(
    { Service: service, State: "running", Health: "", ExitCode: 0 },
    extra || {},
  );
};

/*
 * A fake `docker`: { containers, logs: { service: text }, free (bytes),
 * dockerFails, services (the project's, SERVICES by default), labelled
 * (what `docker ps` finds by Compose's labels), exec: { service: result,
 * or (args, options) => result }, volumeDisks: { service: result of df on
 * its volume, inside its container; the disk at Docker's root unless
 * given }, rendered (what `docker compose config --format json` renders),
 * composeUp (its result), images (`docker image ls`'s lines), imagesInUse
 * (`docker ps --all`'s), dockerName (the server `docker info` names),
 * dockerUnit (what `systemctl show` says of docker.service) and answer:
 * (args, options) => the result of any other command, or undefined } ->
 * runCommand(command, args, options), recording each call, and what each
 * was given on standard input (null for nothing) in `inputs`, the options
 * of each in `options`, and the COMPOSE_FILE each `docker compose` call was
 * given, null for none, in `composeFiles`.
 */
const fakeDocker = (state) => {
  const calls = [];
  const inputs = [];
  const optionsGiven = [];
  // The COMPOSE_FILE each `docker compose` call was given, null for none.
  const composeFiles = [];
  const given = state || {};
  const containers =
    given.containers ||
    SERVICES.map((service) => {
      return running(service);
    });

  // df's answer for the disk at Docker's root directory.
  const rootDf = () => {
    return `Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 500000000 100000000 ${Math.round((given.free === undefined ? 200 * 1000 * 1000 * 1000 : given.free) / 1024)} 20% /`;
  };

  const runCommand = (command, givenArgs, options) => {
    calls.push([command].concat(givenArgs).join(" "));
    inputs.push(options && options.input !== undefined ? options.input : null);
    optionsGiven.push(options || {});
    if (givenArgs[0] === "compose") {
      const env = (options && options.env) || {};

      composeFiles.push(
        Object.prototype.hasOwnProperty.call(env, "COMPOSE_FILE")
          ? env.COMPOSE_FILE
          : null,
      );
    }
    const ok = (stdout) => {
      return { status: 0, stdout: stdout, stderr: "" };
    };
    // Without the -f options --fix names the containers' Compose files with (#12826).
    const args = givenArgs.filter((arg, index) => {
      return (
        givenArgs[0] !== "compose" ||
        (arg !== "-f" && givenArgs[index - 1] !== "-f")
      );
    });

    // A command a test answers itself, such as docker inspect (#12815).
    if (given.answer) {
      const answered = given.answer(args, options || {});

      if (answered !== undefined) {
        return answered;
      }
    }

    if (args[0] === "compose" && args[1] === "up") {
      return given.composeUp === undefined ? ok("") : given.composeUp;
    }

    if (args[0] === "image" && args[1] === "ls") {
      return ok(given.images || "");
    }

    if (args[0] === "image" && args[1] === "rm") {
      return ok("");
    }

    // The images containers use (`docker ps --all --format {{.Image}}`).
    if (args[0] === "ps" && args.indexOf("--all") !== -1) {
      return ok(given.imagesInUse || "");
    }

    // df inside a database's container, on its volume (#12825).
    if (args[0] === "compose" && args[1] === "exec" && args[4] === "df") {
      const disk = (given.volumeDisks || {})[args[3]];

      return disk === undefined ? ok(rootDf()) : disk;
    }

    // docker compose exec -T <service> <command...>
    if (args[0] === "compose" && args[1] === "exec") {
      const exec = (given.exec || {})[args[3]];

      if (typeof exec === "function") {
        return exec(args.slice(4), options || {});
      }

      if (exec !== undefined) {
        return exec;
      }
    }

    // Whether Docker starts at boot (#12846).
    if (command === "systemctl" && given.dockerUnit !== undefined) {
      return ok(given.dockerUnit);
    }

    if (args[0] === "info" && given.dockerName) {
      return ok(
        `29.0.1|16000000000|/var/lib/docker|${given.dockerName}|[name=seccomp,profile=builtin]`,
      );
    }

    if (command === "df") {
      return given.rootDf === undefined ? ok(rootDf()) : given.rootDf;
    }

    if (args[0] === "info") {
      return given.dockerFails
        ? {
            status: 1,
            stdout: "",
            stderr:
              "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
          }
        : ok("29.0.1|16000000000|/var/lib/docker");
    }

    if (args[0] === "compose" && args[1] === "version") {
      return ok("2.29.7");
    }

    // What each service depends on, as Compose renders docker-compose.yml (#12823).
    if (
      args[0] === "compose" &&
      args[1] === "config" &&
      args.indexOf("--format") !== -1
    ) {
      return ok(
        JSON.stringify(
          given.rendered === undefined ? RENDERED_DEPENDS_ON : given.rendered,
        ),
      );
    }

    if (args[0] === "compose" && args[1] === "config") {
      return ok(`${(given.services || SERVICES).join("\n")}\n`);
    }

    if (args[0] === "ps") {
      return ok(given.labelled || "");
    }

    if (args[0] === "compose" && args[1] === "ps") {
      return ok(
        containers
          .map((container) => {
            return JSON.stringify(container);
          })
          .join("\n"),
      );
    }

    if (args[0] === "compose" && args[1] === "logs") {
      const service = args[args.length - 1];
      const logs = given.logs || {};

      if (logs[service] !== undefined) {
        return ok(logs[service]);
      }

      return ok(given.allLogs || "");
    }

    return { status: 1, stdout: "", stderr: `unexpected ${command}` };
  };

  return {
    runCommand: runCommand,
    calls: calls,
    inputs: inputs,
    options: optionsGiven,
    composeFiles: composeFiles,
  };
};

// Why who works the queues could not be checked, where Valkey does not list its connections (#12759).
const UNLISTED_CONNECTIONS =
  "Could not be checked: Valkey did not list its connections (CLIENT LIST), so whether a server takes jobs from each queue is not known. Some managed Valkey and Redis services never list them.";

// The server's answer: a healthy one, or with these findings.
const serverAnswer = (findings, extra) => {
  return Object.assign(
    {
      findings: findings || [],
      // A server works every queue, its scheduled jobs on time (#12927).
      checked: ["postgres", "clickhouse", "valkey", "queue-workers"],
      version: {
        current: "14.0.108",
        latest: "14.0.108",
        isUpdateAvailable: false,
        isUpdateCheckDisabled: false,
      },
      addressProof: "0123abcd.signature",
      checkedAt: NOW.toISOString(),
    },
    extra || {},
  );
};

const EMAIL_NOT_SET_UP = {
  id: "setup-email",
  level: "fix",
  title: "Email",
  words:
    "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
  fix: "Finish it on the Server setup page.",
  values: {},
  adminPath: "/admin/settings/smtp",
  guidePath: null,
  sentence:
    "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
  fixSentence: "Finish it on the Server setup page.",
};

// A newer release, as a server that reads the releases in between says it (#12885).
const NEWER_RELEASE = {
  current: "18.0.0",
  latest: "18.4.0",
  isUpdateAvailable: true,
  isUpdateCheckDisabled: false,
};

const UPDATE_WITH_NOTHING_TO_READ = {
  id: "update-available",
  level: "info",
  title: "Version",
  words:
    "This server runs OneUptime {{current}}. {{latest}} is out, and no release in between lists a breaking change.",
  fix: "Back up, then update with npm run update.",
  values: { current: "18.0.0", latest: "18.4.0" },
  adminPath: null,
  guidePath: "/docs/installation/upgrading",
  sentence:
    "This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
  fixSentence: "Back up, then update with npm run update.",
};

const UPDATE_WITH_BREAKING_CHANGES = {
  ...UPDATE_WITH_NOTHING_TO_READ,
  level: "warn",
  words:
    "This server runs OneUptime {{current}}. {{latest}} is out, with {{changes}} in between. Read them before you update.",
  values: {
    current: "18.0.0",
    latest: "18.4.0",
    changes: "2 breaking changes",
  },
  details: [
    "18.4.0: Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
    "18.1.0: Helm: The chart needs Helm 3.14 (#12300)",
    7,
    "  ",
  ],
  sentence:
    "This server runs OneUptime 18.0.0. 18.4.0 is out, with 2 breaking changes in between. Read them before you update.",
};

const PROBES_NOT_REPORTING = {
  id: "setup-probes",
  level: "warn",
  title: "Probes",
  words:
    "No global probe is reporting, so monitors that run on global probes are not checked.",
  fix: "Finish it on the Server setup page.",
  values: {},
  adminPath: "/admin/settings/probes",
  guidePath: null,
  sentence:
    "No global probe is reporting, so monitors that run on global probes are not checked.",
  fixSentence: "Finish it on the Server setup page.",
};

/*
 * How the app answers a GET of the doctor's path without a master admin's
 * session: the GET is the Admin Dashboard's, and the cluster key opens only
 * the POST.
 */
const GET_OF_THE_DOCTORS_PATH = {
  status: 401,
  body: JSON.stringify({ message: "Unauthorized: Access token is required." }),
  json: { message: "Unauthorized: Access token is required." },
};

/*
 * What a container printed for a check of DoctorInContainers.js (#12808):
 * the app's answer to the doctor's question, or a datastore check's mark,
 * then what the datastore said.
 */
const appAnswered = (status, answer) => {
  return {
    status: 0,
    stdout: `${APP_ANSWER_MARK}${JSON.stringify({
      status: status,
      body: typeof answer === "string" ? answer : JSON.stringify(answer),
    })}\n`,
    stderr: "",
  };
};

const checkSaid = (mark, word, lines) => {
  return {
    status: 0,
    stdout: `${[`${mark}${word}`].concat(lines || []).join("\n")}\n`,
    stderr: "",
  };
};

// The server's address check, as a server answers it that found nothing to say (#12976).
const NOTHING_CHECKED = { result: null, findings: [] };

/*
 * A fake network: { ready, doctor, address, addressCheck } are the answers
 * to the ready check, the server's answer (to a POST, as the app answers),
 * the address check and the server's check of what the proxy in front lets
 * through (#12976); every request is recorded with its method and headers.
 */
const fakeNetwork = (answers) => {
  const given = answers || {};
  const requests = [];

  const request = (url, options) => {
    const method = (options && options.method) || "GET";

    requests.push({
      url: url,
      method: method,
      headers: (options && options.headers) || {},
    });

    if (url.endsWith(READY_PATH)) {
      return Promise.resolve(
        given.ready === undefined ? { status: 200, body: "" } : given.ready,
      );
    }

    if (url.endsWith(DOCTOR_PATH)) {
      if (method !== "POST") {
        return Promise.resolve(GET_OF_THE_DOCTORS_PATH);
      }

      if (given.doctor !== undefined) {
        return Promise.resolve(given.doctor);
      }

      const answer = serverAnswer();
      return Promise.resolve({
        status: 200,
        body: JSON.stringify(answer),
        json: answer,
      });
    }

    if (url.indexOf("/status-page-api/custom-domain-readiness/") !== -1) {
      return Promise.resolve(
        given.address === undefined ? { status: 200, body: "" } : given.address,
      );
    }

    if (url.endsWith(ADDRESS_CHECK_PATH) && method === "POST") {
      return Promise.resolve(
        given.addressCheck === undefined
          ? {
              status: 200,
              body: JSON.stringify(NOTHING_CHECKED),
              json: NOTHING_CHECKED,
            }
          : given.addressCheck,
      );
    }

    return Promise.resolve({ error: "ECONNREFUSED" });
  };

  return { request: request, requests: requests };
};

const VALID_CERTIFICATE = {
  authorized: true,
  authorizationError: null,
  subject: "oneuptime.example.com",
  issuer: "Let's Encrypt",
  validTo: "Feb 10 10:00:00 2027 GMT",
  altNames: "DNS:oneuptime.example.com",
};

/*
 * Runs the doctor with stubs; { code, output, docker, network, certificates,
 * trustedCas, files, configMode }, certificates the "hostname:port" of each
 * certificate it asked for, trustedCas the certificate authorities of your
 * own it checked each against (null for none, #12984), files what the
 * folder holds after it: { name: contents },
 * configMode config.env's mode after it (#12881). ask(question,
 * { output, calls }) is given what was said and run before each question.
 */
const runDoctor = async (options) => {
  const given = options || {};
  const directory = workspace(
    given.config === undefined ? healthyConfig() : given.config,
  );

  // Files beside config.env, such as config.example.env: { name: contents }.
  for (const name of Object.keys(given.files || {})) {
    fs.writeFileSync(path.join(directory, name), given.files[name]);
  }

  const configPath = path.join(directory, "config.env");

  // config.env's mode, when the test is of who can read it (#12881).
  if (given.configMode !== undefined) {
    fs.chmodSync(configPath, given.configMode);
  }

  const docker = fakeDocker(given.docker);
  const network = fakeNetwork(given.network);
  const certificates = [];
  const trustedCas = [];
  const lines = [];

  try {
    const code = await run({
      cwd: directory,
      env: {},
      argv: given.argv || [],
      log: (line) => {
        lines.push(line);
      },
      runCommand: docker.runCommand,
      streamCommand: given.streamCommand,
      ask: given.ask
        ? (question) => {
            return given.ask(question, {
              output: lines.join("\n"),
              calls: docker.calls.slice(),
            });
          }
        : () => {
            return Promise.resolve(null);
          },
      fileSystem: given.fileSystem,
      request: network.request,
      // The ingest's answer to a call without a key, unless the test gives
      // its own: no test calls this machine's own port 4317 (#12977).
      askOtlpGrpc:
        given.askOtlpGrpc ||
        (() => {
          return Promise.resolve({ httpStatus: 200, grpcStatus: "16" });
        }),
      certificate: (hostname, port, trustedCa) => {
        certificates.push(`${hostname}:${port}`);
        trustedCas.push(trustedCa === undefined ? null : trustedCa);

        return Promise.resolve(
          given.certificate === undefined
            ? VALID_CERTIFICATE
            : given.certificate,
        );
      },
      interfaces: {},
      now: NOW,
      host: given.host,
      backupSchedule: given.backupSchedule,
      offsiteCheck: given.offsiteCheck,
      doctorSchedule: given.doctorSchedule,
      sendHostChecks: given.sendHostChecks,
    });

    // config.env's mode as the doctor left it (#12881), read before `files` reads it.
    const configMode = fs.existsSync(configPath)
      ? fs.statSync(configPath).mode & 0o777
      : null;

    if (configMode !== null && (configMode & 0o400) === 0) {
      // One the test made unreadable, readable again for `files` below.
      fs.chmodSync(configPath, configMode | 0o600);
    }

    const files = {};

    for (const name of fs.readdirSync(directory)) {
      files[name] = fs.readFileSync(path.join(directory, name), "utf8");
    }

    return {
      code: code,
      output: lines.join("\n"),
      docker: docker,
      network: network,
      certificates: certificates,
      trustedCas: trustedCas,
      cwd: directory,
      files: files,
      configMode: configMode,
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

describe("config.env", () => {
  test("a config.env npm start left says nothing", () => {
    expect(
      configFindings(settingsOf(healthyConfig().split("\n")), {}).filter(
        (entry) => {
          return entry.level !== "ok";
        },
      ),
    ).toEqual([]);
  });

  test("HOST left at localhost is worth a look, with the setting to change", () => {
    const findings = configFindings(
      settingsOf(["HOST=localhost", "HTTP_PROTOCOL=http"]),
      { eth0: [{ family: "IPv4", internal: false, address: "203.0.113.7" }] },
    );

    expect(findings).toHaveLength(1);
    expect(findings[0].level).toBe("warn");
    expect(findings[0].message).toContain("HOST is localhost");
    expect(findings[0].message).toContain("HOST=203.0.113.7");
  });

  test("an empty HOST is something to fix", () => {
    const findings = configFindings(settingsOf(["HOST="]), {});

    expect(findings[0].level).toBe("fix");
    expect(findings[0].message).toContain("HOST in config.env is empty");
  });

  test.each(["yes", "1", "on", "TRUE", "True"])(
    "PROVISION_SSL=%s warns that OneUptime reads it as false (#10207)",
    (value) => {
      const findings = configFindings(
        settingsOf([
          "HOST=oneuptime.example.com",
          "HTTP_PROTOCOL=https",
          `PROVISION_SSL=${value}`,
        ]),
        {},
      );

      expect(findings).toEqual([
        finding(
          "provision-ssl-invalid",
          "warn",
          `PROVISION_SSL in config.env is ${value}, which OneUptime reads as false, so it orders no certificate for HOST. It takes true or false, in lowercase: set PROVISION_SSL=true to have OneUptime serve HTTPS for HOST.`,
        ),
      ]);
    },
  );

  test("PROVISION_SSL with an IP address, and without HTTP_PROTOCOL=https, are each named", () => {
    const messages = configFindings(
      settingsOf([
        "HOST=203.0.113.7",
        "HTTP_PROTOCOL=http",
        "PROVISION_SSL=true",
      ]),
      {},
    ).map((entry) => {
      return entry.message;
    });

    expect(messages.join("\n")).toContain(
      "Let's Encrypt issues certificates for domain names only",
    );
    expect(messages.join("\n")).toContain("set HTTP_PROTOCOL=https too");
  });

  /*
   * An IPv6 HOST goes in brackets (#8022): the doctor says what npm start
   * stops on, as a thing to fix, with the line to write.
   */
  test("an IPv6 HOST without brackets is something to fix, with the line that brackets it", () => {
    expect(
      configFindings(
        settingsOf(["HOST=2001:db8::1", "HTTP_PROTOCOL=http"]),
        {},
      ),
    ).toEqual([
      finding(
        "host-invalid",
        "fix",
        "HOST in config.env is 2001:db8::1, an IPv6 address without the brackets a web address needs around one, so no browser can open OneUptime at it. Write HOST=[2001:db8::1].",
      ),
    ]);
    expect(
      configFindings(
        settingsOf(["HOST=2001:db8::1:8080", "HTTP_PROTOCOL=http"]),
        {},
      )[0].message,
    ).toContain(
      "Write HOST=[2001:db8::1:8080], or HOST=[2001:db8::1]:8080 if 8080 is the port people open it on.",
    );
  });

  /*
   * A name that is not a domain name (#8877), which the app stops at as it
   * starts: the doctor says what npm start stops on, as a thing to fix.
   */
  test("a HOST with a character no domain name has is something to fix, saying which", () => {
    expect(
      configFindings(
        settingsOf(["HOST=oneuptime,example.com", "HTTP_PROTOCOL=http"]),
        {},
      ),
    ).toEqual([
      finding(
        "host-invalid",
        "fix",
        'HOST in config.env is oneuptime,example.com, which is not a domain name: a domain name has the letters a to z, digits, hyphens and dots only, and "," is none of them.',
      ),
    ]);
    expect(
      configFindings(
        settingsOf(["HOST=bücher.example:8443", "HTTP_PROTOCOL=https"]),
        {},
      )[0].message,
    ).toContain("Write HOST=xn--bcher-kva.example:8443.");
  });

  test.each([
    "[2001:db8::1]",
    "[2001:db8::1]:8080",
    "203.0.113.7",
    "203.0.113.7:8080",
    "oneuptime.example.com",
    "oneuptime.example.com:8080",
    "one_uptime.example.com",
    "xn--bcher-kva.example:8080",
  ])("HOST=%s, with a port or without, says nothing", (host) => {
    expect(
      configFindings(settingsOf([`HOST=${host}`, "HTTP_PROTOCOL=https"]), {}),
    ).toEqual([]);
  });

  test("the ingress moved off port 80 while HOST has no port is named", () => {
    const messages = configFindings(
      settingsOf([
        "HOST=oneuptime.example.com",
        "HTTP_PROTOCOL=http",
        "ONEUPTIME_HTTP_PORT=8080",
      ]),
      {},
    ).map((entry) => {
      return entry.message;
    });

    expect(messages.join("\n")).toContain(
      "set HOST=oneuptime.example.com:8080",
    );
  });

  test("every secret still at config.example.env's placeholder is one thing to fix, naming each", () => {
    const findings = configFindings(readSettings(TEMPLATE), {});
    const secrets = findings.find((entry) => {
      return entry.message.indexOf("placeholder") !== -1;
    });

    expect(secrets.level).toBe("fix");
    expect(secrets.message).toContain("ONEUPTIME_SECRET");
    expect(secrets.message).toContain("GLOBAL_PROBE_1_KEY");
    // The bundled datastores' passwords: npm start gives them values too.
    expect(secrets.message).toContain("CLICKHOUSE_PASSWORD");
    expect(secrets.message).toContain("VALKEY_PASSWORD");
    expect(secrets.message).toContain("are still the placeholder");
    expect(secrets.fix).toBe(
      "Run npm start: it gives each its own random value and restarts OneUptime with it.",
    );
  });

  test("a placeholder DATABASE_PASSWORD is worth a look, with the guide that changes it in PostgreSQL too", () => {
    const findings = configFindings(
      settingsOf(
        healthyConfig([
          "DATABASE_PASSWORD=please-change-this-to-random-value",
        ]).split("\n"),
      ),
      {},
    );

    expect(findings).toEqual([
      Object.assign(
        finding(
          "database-password-placeholder",
          "warn",
          "DATABASE_PASSWORD in config.env is still the placeholder config.example.env ships, which everybody knows.",
          "Change it in PostgreSQL and in config.env together: https://oneuptime.com/docs/installation/docker-compose#change-the-database-password",
        ),
        // OneUptime Health's finding on the same password (#12774).
        { covers: ["shipped-datastore-password"] },
      ),
    ]);
  });

  /*
   * #12774: the server names the same secrets on OneUptime Health while it
   * runs with them. Each line here says them in place of the server's
   * finding (withoutFindingsSaid), so one thing is said once.
   */
  test("the placeholders say OneUptime Health's findings on the same secrets in their place", () => {
    const secrets = configFindings(readSettings(TEMPLATE), {}).find((entry) => {
      return entry.message.indexOf("GLOBAL_PROBE_1_KEY") !== -1;
    });

    expect(secrets.covers).toEqual([
      "shipped-probe-key",
      "shipped-cluster-key",
      "shipped-datastore-password",
    ]);
  });

  test("a datastore OneUptime does not run, which the doctor leaves to the operator, leaves the server's finding on the passwords to say", () => {
    const findings = configFindings(
      settingsOf(
        healthyConfig([
          "DATABASE_PASSWORD=please-change-this-to-random-value",
          "CLICKHOUSE_HOST=clickhouse.internal.example.com",
          "CLICKHOUSE_PASSWORD=please-change-this-to-random-value",
        ]).split("\n"),
      ),
      {},
    );

    expect(
      findings.map((entry) => {
        return entry.covers;
      }),
    ).toEqual([[]]);
  });

  test("a placeholder ENCRYPTION_SECRET is worth a look, and its fix rotates it on an install that holds data (#12875)", () => {
    const findings = configFindings(
      settingsOf(
        healthyConfig([
          "ENCRYPTION_SECRET=please-change-this-to-random-value",
        ]).split("\n"),
      ),
      {},
    );

    expect(findings).toEqual([
      finding(
        "shipped-encryption-secret",
        "warn",
        "ENCRYPTION_SECRET in config.env is still the placeholder config.example.env ships, which everybody knows.",
        "On a brand-new install before creating data, set ENCRYPTION_SECRET to a long random value (openssl rand -hex 32) and run npm start. On an install that already stores credentials, rotate it with npm run rotate-encryption-secret: changing the value alone makes stored credentials unreadable. https://oneuptime.com/docs/self-hosted/secrets#rotate-encryption_secret",
      ),
    ]);
  });

  test("the password of a datastore OneUptime does not run is not npm start's to change", () => {
    const findings = configFindings(
      settingsOf(
        healthyConfig([
          "CLICKHOUSE_HOST=clickhouse.internal.example.com",
          "CLICKHOUSE_PASSWORD=please-change-this-to-random-value",
        ]).split("\n"),
      ),
      {},
    );

    expect(findings).toEqual([]);
  });

  test("one placeholder says is", () => {
    const findings = configFindings(
      settingsOf(
        healthyConfig([
          "ONEUPTIME_SECRET=please-change-this-to-random-value",
        ]).split("\n"),
      ),
      {},
    );

    expect(findings.map((entry) => entry.message)).toContain(
      "ONEUPTIME_SECRET in config.env is still the placeholder config.example.env ships, which everybody knows.",
    );
  });

  test("ENCRYPTION_SECRET and the ACME account key OneUptime reads from files, NAME_FILE, are the files': what config.env holds for them says nothing (#12881)", () => {
    const findings = configFindings(
      settingsOf(
        healthyConfig([
          "ENCRYPTION_SECRET=please-change-this-to-random-value",
          "ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret",
          "LETS_ENCRYPT_ACCOUNT_KEY=not-a-base64-pem-key",
          "LETS_ENCRYPT_ACCOUNT_KEY_FILE=/run/secrets/acme_account_key",
        ]).split("\n"),
      ),
      {},
    );

    expect(findings).toEqual([]);
  });

  test("a secret other containers read from config.env is still said, file or not: the ingress reads ONEUPTIME_SECRET there", () => {
    const messages = configFindings(
      settingsOf(
        healthyConfig([
          "ONEUPTIME_SECRET=please-change-this-to-random-value",
          "ONEUPTIME_SECRET_FILE=/run/secrets/oneuptime_secret",
        ]).split("\n"),
      ),
      {},
    ).map((entry) => {
      return entry.message;
    });

    expect(messages).toContain(
      "ONEUPTIME_SECRET in config.env is still the placeholder config.example.env ships, which everybody knows.",
    );
  });

  test("the same values, with no file named, are still said", () => {
    const messages = configFindings(
      settingsOf(
        healthyConfig([
          "ENCRYPTION_SECRET=please-change-this-to-random-value",
          "LETS_ENCRYPT_ACCOUNT_KEY=not-a-base64-pem-key",
        ]).split("\n"),
      ),
      {},
    ).map((entry) => {
      return entry.message;
    });

    expect(messages).toContain(
      "ENCRYPTION_SECRET in config.env is still the placeholder config.example.env ships, which everybody knows.",
    );
    expect(messages).toContain(
      "PROVISION_SSL=true, but LETS_ENCRYPT_ACCOUNT_KEY in config.env is not a valid base64-encoded PEM private key.",
    );
  });

  /*
   * Left empty, as config.example.env ships it, the server makes its own
   * account key on first use and keeps it (#13112): nothing to fix, and
   * nothing for --fix to write over the key it kept.
   */
  test("an empty LETS_ENCRYPT_ACCOUNT_KEY is no fault: OneUptime makes its own account key and keeps it", () => {
    const findings = configFindings(
      settingsOf(healthyConfig(["LETS_ENCRYPT_ACCOUNT_KEY="]).split("\n")),
      {},
    );

    expect(findings).toEqual([]);
  });
});

describe("who can read config.env (#12881)", () => {
  test("one other users of this server can read is worth a look, and is left as it is", async () => {
    const result = await runDoctor({ configMode: 0o644 });

    expect(result.output).toContain(
      "  ! Other users of this server can read config.env (mode 644), and it holds OneUptime's passwords and keys.",
    );
    expect(result.output).toContain(
      "      Fix: Run chmod 600 config.env, or npm run doctor -- --fix, so only you can.",
    );
    expect(result.configMode).toBe(0o644);
  });

  test("one only its owner can read says nothing", async () => {
    const result = await runDoctor({});

    expect(result.output).not.toContain("config.env (mode");
    expect(result.configMode).toBe(0o600);
  });

  test("--fix makes it its owner's alone, says so, and leaves its settings as they were", async () => {
    const result = await runDoctor({ argv: ["--fix"], configMode: 0o664 });

    expect(result.output).toMatch(
      /  ✓ Fixed: Made config\.env private: only .+ can read and change it now \(mode 600\)\./,
    );
    expect(result.output).not.toContain("No safe automatic fixes");
    expect(result.output).not.toContain("Other users of this server");
    expect(result.configMode).toBe(0o600);
    expect(result.output).toContain("Everything looks right.");
  });

  const runsAsRoot =
    typeof process.getuid === "function" && process.getuid() === 0;

  // Root reads every file, so only another user can run this.
  (runsAsRoot ? test.skip : test)(
    "one this user cannot read stops the check, saying what to run",
    async () => {
      const result = await runDoctor({ configMode: 0o000 });

      expect(result.code).toBe(1);
      expect(result.output).toBe(
        [
          "  ✗ config.env is here, but its mode, 000, lets nobody read it.",
          "      Fix: Run chmod 600 config.env: then only you can.",
        ].join("\n"),
      );
      expect(result.docker.calls).toEqual([]);
    },
  );
});

/*
 * #12774: OneUptime Health names a REGISTER_PROBE_KEY it refuses, which
 * config.env's placeholder line says too: npm run doctor says it once.
 */
describe("a secret config.env and the server both name", () => {
  const PROBE_KEY_WORDS =
    "REGISTER_PROBE_KEY is unset or still a value shipped in the OneUptime repository, so OneUptime refuses it and no probe can register as a global probe.";
  const PROBE_KEY_FIX =
    "Set REGISTER_PROBE_KEY to a long random value (openssl rand -hex 32 makes one): in config.env and run npm start (Docker Compose), or as registerProbeKey in your Helm values and run helm upgrade (Kubernetes). Give every global probe you run elsewhere the same value.";
  const PROBE_KEY_REFUSED = {
    id: "shipped-probe-key",
    level: "fix",
    title: "Global probe registration",
    words: PROBE_KEY_WORDS,
    fix: PROBE_KEY_FIX,
    values: {},
    adminPath: null,
    guidePath: "/docs/self-hosted/secrets#register_probe_key",
    sentence: PROBE_KEY_WORDS,
    fixSentence: PROBE_KEY_FIX,
  };
  const answering = (answer) => {
    return {
      doctor: { status: 200, body: JSON.stringify(answer), json: answer },
    };
  };

  test("is said once, by config.env's line", async () => {
    const result = await runDoctor({
      config: healthyConfig([
        "REGISTER_PROBE_KEY=please-change-this-to-random-value",
      ]),
      network: answering(serverAnswer([PROBE_KEY_REFUSED])),
    });

    expect(result.output).toContain(
      "  ✗ REGISTER_PROBE_KEY in config.env is still the placeholder config.example.env ships, which everybody knows.",
    );
    expect(result.output).not.toContain("Global probe registration");
    expect(result.output).toContain("1 thing to fix.");
  });

  test("is said by the server while config.env holds a value of its own, as after npm start with a server that runs with an empty one", async () => {
    const result = await runDoctor({
      argv: ["--after-start"],
      network: answering(serverAnswer([PROBE_KEY_REFUSED])),
    });

    expect(result.output).toContain(
      `  ✗ Global probe registration: ${PROBE_KEY_WORDS}`,
    );
  });
});

describe("the services", () => {
  const noLogs = () => {
    return [];
  };

  test("every service running and healthy is one passing line", () => {
    const findings = serviceFindings(
      SERVICES,
      SERVICES.map((service) => {
        return running(
          service,
          service === "postgres" ? { Health: "healthy" } : {},
        );
      }),
      noLogs,
    );

    expect(findings).toEqual([
      finding(
        "services-running",
        "ok",
        `Every service is running: ${SERVICES.join(", ")}.`,
      ),
    ]);
  });

  test("a service with no container is something to fix: npm start starts it", () => {
    const findings = serviceFindings(
      ["app", "probe-1"],
      [running("app")],
      noLogs,
    );

    expect(findings).toEqual([
      finding(
        { id: "service-no-container", component: "probe-1" },
        "fix",
        "The probe-1 service is not running: it has no container.",
        "Run npm start to start every service.",
      ),
    ]);
  });

  test("a stopped service says its exit code and shows the last lines of its log", () => {
    const findings = serviceFindings(
      ["probe-1"],
      [running("probe-1", { State: "exited", ExitCode: 137 })],
      (service) => {
        return [`${service}: out of memory`];
      },
    );

    expect(findings[0].level).toBe("fix");
    expect(findings[0].message).toBe(
      "The probe-1 service stopped (exit code 137). Its last lines:",
    );
    expect(findings[0].details).toEqual(["probe-1: out of memory"]);
    expect(findings[0].fix).toContain("npm run logs -- probe-1");
    expect(findings[0].fix).toContain("npm start");
  });

  test("a service that keeps restarting, and one that fails its health check, are each something to fix", () => {
    const findings = serviceFindings(
      ["app", "postgres"],
      [
        running("app", { State: "restarting" }),
        running("postgres", { Health: "unhealthy" }),
      ],
      noLogs,
    );

    expect(findings.map((entry) => entry.level)).toEqual(["fix", "fix"]);
    expect(findings[0].message).toContain("keeps restarting");
    expect(findings[1].message).toContain("fails its health check");
  });

  test("a service still starting is worth a look, not a fault", () => {
    const findings = serviceFindings(
      ["clickhouse"],
      [running("clickhouse", { Health: "starting" })],
      noLogs,
    );

    expect(findings).toEqual([
      finding(
        { id: "service-starting", component: "clickhouse" },
        "warn",
        "The clickhouse service is still starting.",
        "Wait a minute, then run npm run doctor again.",
      ),
    ]);
  });

  test("containers are read from Compose's JSON lines and from its older array", () => {
    const lines = `${JSON.stringify(running("app"))}\n${JSON.stringify(running("ingress"))}\n`;
    const array = JSON.stringify([running("app"), running("ingress")]);

    expect(containersOf(lines).map((entry) => entry.Service)).toEqual([
      "app",
      "ingress",
    ]);
    expect(containersOf(array).map((entry) => entry.Service)).toEqual([
      "app",
      "ingress",
    ]);
    expect(containersOf("")).toEqual([]);
    expect(containersOf("not json\n")).toEqual([]);
  });

  test("a log's lines lose Compose's service prefix and the blank lines, and keep the last ones", () => {
    const log = [
      "app-1  | first",
      "",
      "app-1  | second",
      "app-1  | Error: third | with a bar",
    ].join("\n");

    expect(logLinesOf(log, 2)).toEqual(["second", "Error: third | with a bar"]);
  });
});

/*
 * The files npm start hands Compose (#12841): WithConfig.sh adds
 * docker-compose.override.yml to a COMPOSE_FILE that leaves it out, so the
 * doctor's own Compose commands read it too, and check the services and
 * containers npm start runs.
 */
describe("the files Compose reads", () => {
  test("with COMPOSE_FILE in config.env, every Compose command of the doctor reads docker-compose.override.yml last, as npm start does", async () => {
    const result = await runDoctor({
      config: healthyConfig([
        "COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml",
      ]),
      files: { "docker-compose.override.yml": "services: {}\n" },
    });

    expect(result.docker.composeFiles.length).toBeGreaterThan(0);
    expect(new Set(result.docker.composeFiles)).toEqual(
      new Set([
        "docker-compose.yml:docker-compose.low-ram.yml:docker-compose.override.yml",
      ]),
    );
  });

  test("with no COMPOSE_FILE, Compose picks the files itself, as before", async () => {
    const result = await runDoctor({
      files: { "docker-compose.override.yml": "services: {}\n" },
    });

    expect(new Set(result.docker.composeFiles)).toEqual(new Set([null]));
  });
});

/*
 * The scale overlay's tiers config.env hands work to (#12928): an update run
 * by hand, or before config.env named the overlay, can leave the app with
 * DISABLE_QUEUE_WORKERS=true and no worker, and nothing working the queues.
 */
describe("the scale overlay's tiers", () => {
  const TIERS_CONFIG = [
    "DISABLE_QUEUE_WORKERS=true",
    "TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
    "DATABASE_HOST=pgbouncer",
  ];

  test("DISABLE_QUEUE_WORKERS=true and no worker anywhere is something to fix, with the settings that keep one", async () => {
    const result = await runDoctor({
      argv: ["--all"],
      config: healthyConfig([
        "DISABLE_QUEUE_WORKERS=true",
        "COMPOSE_PROFILES=clamav",
      ]),
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "  ✗ DISABLE_QUEUE_WORKERS=true leaves the queues to worker containers, and none runs: this Compose project has no worker service, so nothing sends notifications, runs scheduled jobs or processes probe results and telemetry.\n      Fix: Add COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=clamav,worker to config.env, or set DISABLE_QUEUE_WORKERS=false, so the app works the queues. If the workers run on another server and share this one's Valkey, set ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker. Then run npm start.",
    );
    // Asked by Compose's labels too, as `docker compose ps` may not list a service the project left out.
    expect(result.docker.calls).toContain(
      `docker ps --quiet --filter label=com.docker.compose.project.working_dir=${result.cwd} --filter label=com.docker.compose.service=worker`,
    );
  });

  test.each([
    [
      "listed by docker compose ps",
      {
        containers: SERVICES.concat(["worker"]).map((service) => {
          return running(service);
        }),
      },
    ],
    ["found by Compose's labels", { labelled: "0123456789ab\n" }],
  ])(
    "worker containers that run while config.env leaves their service out are worth a look: the next npm start stops (%s)",
    async (_how, docker) => {
      const result = await runDoctor({
        config: healthyConfig(["DISABLE_QUEUE_WORKERS=true"]),
        docker: docker,
      });

      expect(result.output).toContain(
        "  ! worker containers run, and DISABLE_QUEUE_WORKERS=true hands them work, but COMPOSE_FILE and COMPOSE_PROFILES in config.env leave the worker service out: the next npm start or npm run update stops before it starts anything.\n      Fix: Add COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=worker to config.env, then run npm start.",
      );
      expect(result.output).not.toContain("✗ DISABLE_QUEUE_WORKERS");
    },
  );

  test("with the tiers in the project, it is the services check that looks at their containers", async () => {
    const services = SERVICES.concat([
      "worker",
      "telemetry-writer",
      "pgbouncer",
    ]);
    const result = await runDoctor({
      config: healthyConfig(TIERS_CONFIG),
      docker: {
        services: services,
        containers: services.map((service) => {
          return running(service);
        }),
      },
    });

    expect(result.code).toBe(0);
    expect(result.output).toBe(
      ["Checking this OneUptime:", "", "Everything looks right."].join("\n"),
    );
  });

  test("each tier config.env hands work to that is neither in the project nor running has its own line", async () => {
    const result = await runDoctor({ config: healthyConfig(TIERS_CONFIG) });

    expect(
      result.output.split("\n").filter((line) => {
        return line.startsWith("  ✗ ");
      }),
    ).toEqual([
      "  ✗ DISABLE_QUEUE_WORKERS=true leaves the queues to worker containers, and none runs: this Compose project has no worker service, so nothing sends notifications, runs scheduled jobs or processes probe results and telemetry.",
      "  ✗ TELEMETRY_WRITER_URL=http://telemetry-writer:3002 sends telemetry's ClickHouse inserts to telemetry-writer containers, and none runs: this Compose project has no telemetry-writer service, so logs, traces and metrics are not stored.",
      "  ✗ DATABASE_HOST=pgbouncer connects OneUptime to PostgreSQL through a pgbouncer container, and none runs: this Compose project has no pgbouncer service, so OneUptime cannot reach its database.",
    ]);
  });

  test("WORKER_QUEUES=-critical and no critical worker anywhere is something to fix, with the settings that keep one (#12914)", async () => {
    const result = await runDoctor({
      argv: ["--all"],
      config: healthyConfig(["WORKER_QUEUES=-critical"]),
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "  ✗ WORKER_QUEUES=-critical leaves on-call paging and the probes' results to critical-worker containers, and none runs: this Compose project has no critical-worker service, so nothing pages the on-call, opens incidents from the probes' results or evaluates telemetry monitors.\n      Fix: Add COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=critical-worker to config.env, or empty WORKER_QUEUES, so the app and the workers work every queue. If the critical workers run on another server and share this one's Valkey, set ONEUPTIME_TIERS_ON_OTHER_HOSTS=critical-worker. Then run npm start.",
    );
  });

  test("a tier named in ONEUPTIME_TIERS_ON_OTHER_HOSTS is not looked for here", async () => {
    const result = await runDoctor({
      config: healthyConfig([
        "DISABLE_QUEUE_WORKERS=true",
        "ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker",
      ]),
    });

    expect(result.code).toBe(0);
    expect(result.output).not.toContain("worker");
  });

  test("the stock install hands no tier work, and is not asked about any", async () => {
    const result = await runDoctor({});

    expect(result.output).not.toContain("COMPOSE_PROFILES");
    expect(
      result.docker.calls.filter((call) => {
        return call.startsWith("docker ps ");
      }),
    ).toEqual([]);
  });

  /*
   * The config.env lines OneUptime Health > Capacity > Plan prints to move
   * a stock install that is short to the medium profile (#12915, as the
   * server's own tests write them down): once npm start runs the tiers they
   * hand work to, the doctor has nothing to say.
   */
  test("the lines OneUptime Health > Capacity > Plan prints for medium look right once npm start runs their tiers (#12915)", async () => {
    const lines =
      CAPACITY_PLANS.plans["compose-short"].changes[0].code.split("\n");
    const services = SERVICES.concat([
      "worker",
      "critical-worker",
      "telemetry-writer",
      "pgbouncer",
    ]);
    const result = await runDoctor({
      config: healthyConfig(lines),
      docker: {
        services: services,
        containers: services.map((service) => {
          return running(service);
        }),
      },
    });

    expect(lines).toContain(
      "COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer",
    );
    expect(result.code).toBe(0);
    expect(result.output).toBe(
      ["Checking this OneUptime:", "", "Everything looks right."].join("\n"),
    );
  });
});

describe("a crash's error line, and the services that wait for one that fails (#12823)", () => {
  const frames = (count) => {
    const lines = [];

    for (let index = 1; index <= count; index += 1) {
      lines.push(`    at frame${index} (/usr/src/app/Index.js:${index}:5)`);
    }

    return lines;
  };
  // How a Node.js process that crashed ends its log.
  const CRASH = ["Server is starting"]
    .concat([
      "/usr/src/app/node_modules/pg/lib/client.js:132",
      "Error: connect ECONNREFUSED 172.18.0.2:5432",
    ])
    .concat(frames(14))
    .concat(["", "Node.js v26.1.1"]);

  test("a crash whose last lines are all stack frames still shows its error line, and three frames", () => {
    const lines = CRASH.filter(Boolean);

    // The tail alone is frames and the version: the error is above it.
    expect(
      lines.slice(-LOG_LINES).some((line) => {
        return line.indexOf("Error:") !== -1;
      }),
    ).toBe(false);
    expect(logDetailsOf(lines)).toEqual([
      "Server is starting",
      "/usr/src/app/node_modules/pg/lib/client.js:132",
      "Error: connect ECONNREFUSED 172.18.0.2:5432",
      "    at frame1 (/usr/src/app/Index.js:1:5)",
      "    at frame2 (/usr/src/app/Index.js:2:5)",
      "    at frame3 (/usr/src/app/Index.js:3:5)",
      "    ... 11 more frames",
      "Node.js v26.1.1",
    ]);
  });

  test("an error with more than a finding's lines after it: the error and the two lines after it, then the last lines", () => {
    const after = [];

    for (let index = 1; index <= 20; index += 1) {
      after.push(`shutting down ${index}`);
    }

    const details = logDetailsOf(
      ["started", "Error: boom", "    at here (a.js:1:1)", "cause: x"].concat(
        after,
      ),
    );

    expect(details).toEqual(
      ["Error: boom", "    at here (a.js:1:1)", "cause: x", "..."].concat(
        after.slice(-LOG_LINES),
      ),
    );
  });

  test("an error just above the last lines leaves no gap and says no line twice", () => {
    const tail = [];

    for (let index = 1; index <= LOG_LINES; index += 1) {
      tail.push(`line ${index}`);
    }

    expect(logDetailsOf(["Error: boom", "next"].concat(tail))).toEqual(
      ["Error: boom", "next"].concat(tail),
    );
  });

  test("a log without an error, or whose error is among its last lines, shows its last lines", () => {
    const quiet = [];

    for (let index = 1; index <= 30; index += 1) {
      quiet.push(`line ${index}`);
    }

    expect(logDetailsOf(quiet)).toEqual(quiet.slice(-LOG_LINES));
    expect(logDetailsOf(["a", "Error: boom", "b"])).toEqual([
      "a",
      "Error: boom",
      "b",
    ]);
    expect(logDetailsOf([])).toEqual([]);
  });

  test("a frame is no error line, whatever its file is called", () => {
    const lines = ["Error: the real one"]
      .concat(frames(2))
      .concat(["    at handler (/usr/src/app/node_modules/x/error.js:1:1)"])
      .concat(frames(12));

    expect(logDetailsOf(lines)[0]).toBe("Error: the real one");
  });

  test("each run of frames is cut to three, with how many more there were", () => {
    expect(
      withFewerFramesOf(
        ["Error: one"]
          .concat(frames(4))
          .concat(["Error: two"])
          .concat(frames(3)),
      ),
    ).toEqual(
      ["Error: one"]
        .concat(frames(3))
        .concat(["    ... 1 more frame", "Error: two"])
        .concat(frames(3)),
    );
  });

  test("npm run doctor shows a crash-looping app's error line", async () => {
    const result = await runDoctor({
      docker: {
        containers: SERVICES.map((service) => {
          return running(
            service,
            service === "app" ? { State: "restarting" } : {},
          );
        }),
        logs: {
          app: CRASH.map((line) => {
            return `app-1  | ${line}`;
          }).join("\n"),
        },
      },
    });

    expect(result.output).toContain(
      "        Error: connect ECONNREFUSED 172.18.0.2:5432",
    );
    expect(result.output).toContain("        ... 11 more frames");
  });

  test("what each service depends on, as Compose renders it", () => {
    expect(dependsOnOf(JSON.stringify(RENDERED_DEPENDS_ON))).toEqual({
      postgres: [],
      valkey: [],
      clickhouse: [],
      app: ["postgres", "clickhouse"],
      "probe-1": ["app", "ingress"],
      "global-runner": ["app"],
      ingress: ["postgres", "app"],
    });
    expect(
      dependsOnOf(JSON.stringify({ services: { a: { depends_on: ["b"] } } })),
    ).toEqual({ a: ["b"] });
    expect(dependsOnOf("not json")).toEqual({});
  });

  const DEPENDS_ON = dependsOnOf(JSON.stringify(RENDERED_DEPENDS_ON));
  const APP_CRASHING = running("app", { State: "restarting" });
  const created = (service) => {
    return running(service, { State: "created" });
  };

  test("ingress, probe-1 and global-runner, created or with no container, wait for an app that keeps restarting", () => {
    const containers = [
      running("postgres"),
      running("valkey"),
      running("clickhouse"),
      APP_CRASHING,
      created("probe-1"),
      created("ingress"),
    ];

    expect(
      waitingServicesOf(SERVICES, containers, () => {
        return DEPENDS_ON;
      }),
    ).toEqual({ app: ["probe-1", "global-runner", "ingress"] });
  });

  test("a service waits through one that waits in turn, and every service for a datastore that fails", () => {
    const containers = [
      running("postgres", { Health: "unhealthy" }),
      running("valkey"),
      running("clickhouse"),
      created("app"),
      created("probe-1"),
      created("global-runner"),
      created("ingress"),
    ];

    expect(
      waitingServicesOf(SERVICES, containers, () => {
        return DEPENDS_ON;
      }),
    ).toEqual({
      postgres: ["app", "probe-1", "global-runner", "ingress"],
    });
  });

  test("a service that has not started while all it depends on run waits for nothing: it is said on its own", () => {
    // global-runner has no container; ingress, which it does not depend on, keeps restarting.
    const containers = SERVICES.filter((service) => {
      return service !== "global-runner";
    }).map((service) => {
      return running(
        service,
        service === "ingress" ? { State: "restarting" } : {},
      );
    });

    expect(
      waitingServicesOf(SERVICES, containers, () => {
        return DEPENDS_ON;
      }),
    ).toEqual({});
  });

  test("what each service depends on is read only when a service has not started while another fails", () => {
    let read = 0;
    const readDependsOn = () => {
      read += 1;
      return DEPENDS_ON;
    };

    waitingServicesOf(
      SERVICES,
      SERVICES.map((service) => {
        return running(service);
      }),
      readDependsOn,
    );
    waitingServicesOf(
      SERVICES,
      SERVICES.map((service) => {
        return service === "app" ? APP_CRASHING : running(service);
      }),
      readDependsOn,
    );
    waitingServicesOf(["app", "ingress"], [created("ingress")], readDependsOn);

    expect(read).toBe(0);
  });

  test("services that depend on each other end the search", () => {
    expect(
      waitingServicesOf(
        ["a", "b", "c"],
        [created("a"), created("b"), running("c", { State: "exited" })],
        () => {
          return { a: ["b"], b: ["a"] };
        },
      ),
    ).toEqual({});
  });

  test("the finding of the service others wait for names them, before its last lines", () => {
    const findings = [
      finding(
        "fix",
        "The app service keeps restarting, so it never stays up. Its last lines:",
        "Read the lines above. For more, run npm run logs -- app.",
        ["Error: boom"],
      ),
      finding(
        "warn",
        "The clickhouse service is still starting.",
        "Wait a minute, then run npm run doctor again.",
      ),
    ];

    expect(
      withWaitingServices(findings, {
        app: ["probe-1", "global-runner", "ingress"],
        clickhouse: ["app"],
      }),
    ).toEqual([
      finding(
        "fix",
        "The app service keeps restarting, so it never stays up. The probe-1, global-runner and ingress services wait for it, so they have not started. Its last lines:",
        "Read the lines above. For more, run npm run logs -- app.",
        ["Error: boom"],
      ),
      finding(
        "warn",
        "The clickhouse service is still starting. The app service waits for it, so it has not started.",
        "Wait a minute, then run npm run doctor again.",
      ),
    ]);
  });

  test("with app crash-looping, one finding to fix for app names the services waiting for it, and they have none of their own", async () => {
    const result = await runDoctor({
      network: { ready: { status: 502, body: "" } },
      docker: {
        containers: [
          running("postgres"),
          running("valkey"),
          running("clickhouse"),
          APP_CRASHING,
          created("probe-1"),
          created("ingress"),
        ],
        logs: {
          app: CRASH.map((line) => {
            return `app-1  | ${line}`;
          }).join("\n"),
        },
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "  ✗ The app service keeps restarting, so it never stays up. The probe-1, global-runner and ingress services wait for it, so they have not started. Its last lines:",
    );
    expect(
      result.output.match(/The (probe-1|global-runner|ingress) service /g),
    ).toBeNull();
    expect(result.output).not.toContain("npm start to start");
    // Their logs, empty while they wait, are not read.
    expect(
      result.docker.calls.filter((call) => {
        return call.indexOf("docker compose logs") === 0;
      }),
    ).toEqual([`docker compose logs --no-color --tail 200 app`]);
  });

  test("a healthy install reads nothing more", async () => {
    const result = await runDoctor({});

    expect(
      result.docker.calls.some((call) => {
        return (
          call.indexOf("--format json") !== -1 &&
          call.indexOf(" config ") !== -1
        );
      }),
    ).toBe(false);
  });
});

describe("--logs: recent errors across services", () => {
  test("only the lines that report an error, the last few of each service, with the service named", () => {
    const log = [
      "app-1  | Server started",
      "app-1  | Error: connect ECONNREFUSED 10.0.0.2:5432",
      "ingress-1  | 2026/11/12 [error] upstream timed out",
      "probe-1-1  | Probe registered",
      "app-1  | Unhandled rejection: boom",
    ].join("\n");

    expect(recentErrorsOf(log)).toEqual([
      {
        service: "app",
        lines: [
          "Error: connect ECONNREFUSED 10.0.0.2:5432",
          "Unhandled rejection: boom",
        ],
      },
      { service: "ingress", lines: ["2026/11/12 [error] upstream timed out"] },
    ]);
  });

  test("a log without errors has none", () => {
    expect(recentErrorsOf("app-1  | all good\n")).toEqual([]);
  });

  test("at most five errors a service", () => {
    const log = Array.from({ length: 9 }, (_value, index) => {
      return `app-1  | Error number ${index}`;
    }).join("\n");

    expect(recentErrorsOf(log)[0].lines).toEqual([
      "Error number 4",
      "Error number 5",
      "Error number 6",
      "Error number 7",
      "Error number 8",
    ]);
  });
});

describe("--logs: each error's time, a window, and the lines of a reference (#12824)", () => {
  const UNEXPLAINED =
    "Unexplained error, reference abc123: GET /api/monitor failed with the error logged before this line, and its answer says only that the server ran into a problem.";
  const FRAMES = Array.from({ length: 14 }, (_value, index) => {
    return `app-1  | 2026-11-11T22:15:01.000000000Z     at frame${index + 1} (/usr/src/app/Index.js:${index + 1}:5)`;
  });
  // What app logged after the failure: 600 requests and 10 newer errors.
  const LATER = Array.from({ length: 610 }, (_value, index) => {
    return index % 61 === 60
      ? `app-1  | 2026-11-12T09:40:00.000000000Z Error: newer failure ${index}`
      : `app-1  | 2026-11-12T09:40:00.000000000Z GET /api/monitor ${index} 200`;
  });
  const logsCallsOf = (result) => {
    return result.docker.calls.filter((call) => {
      return call.startsWith("docker compose logs");
    });
  };

  test("--logs reads the last hour with Docker's timestamps, and prints each error's time", async () => {
    const result = await runDoctor({
      argv: ["--logs"],
      docker: {
        allLogs: [
          "app-1  | 2026-11-12T09:30:00.123456789Z Server started",
          "app-1  | 2026-11-12T09:31:05.000000000Z Error: connect ECONNREFUSED 10.0.0.2:5432",
          "app-1  | 2026-11-12T09:31:05.000000000Z     at Object.error (/usr/src/app/node_modules/x/error.js:10:5)",
          'postgres-1  | 2026-11-12T09:32:00.000000000Z 2026-11-12 09:32:00.000 UTC [27] ERROR:  relation "x" does not exist',
        ].join("\n"),
      },
    });

    expect(logsCallsOf(result)).toEqual([
      "docker compose logs --no-color --timestamps --since 1h",
    ]);
    expect(result.output).toContain(
      [
        "Errors in the last hour, the last 5 of each service:",
        "  app",
        "    2026-11-12 09:31:05 UTC  Error: connect ECONNREFUSED 10.0.0.2:5432",
        "  postgres",
        '    2026-11-12 09:32:00.000 UTC [27] ERROR:  relation "x" does not exist',
        "",
      ].join("\n"),
    );
  });

  test.each([
    [["--logs", "--since", "6h"], "6h", "in the last 6 hours"],
    [["--logs", "--since=2d"], "48h", "in the last 2 days"],
    [["--logs", "--since", "90m"], "90m", "in the last 90 minutes"],
    [["--since", "2026-11-01"], "2026-11-01", "since 2026-11-01"],
  ])("%j reads --since %s", async (argv, since, window) => {
    const result = await runDoctor({ argv: argv });

    expect(result.code).toBe(0);
    expect(logsCallsOf(result)).toEqual([
      `docker compose logs --no-color --timestamps --since ${since}`,
    ]);
    expect(result.output).toContain(`No service logged an error ${window}.`);
  });

  test.each([
    [
      ["--logs", "--since", "yesterday"],
      "--since yesterday is not a time to read the logs from.",
    ],
    [["--logs", "--since"], "--since needs how far back to read the logs."],
    [["--since", "--logs"], "--since needs how far back to read the logs."],
    [["--logs", "--reference", "abc!"], "--reference abc! is not a reference."],
    [["--reference"], "--reference needs the reference to look for."],
  ])(
    "%j stops before anything runs, and says what to give",
    async (argv, message) => {
      const result = await runDoctor({ argv: argv });

      expect(result.code).toBe(2);
      expect(result.output.split("\n")[0]).toBe(`  ✗ ${message}`);
      expect(result.output).toContain(
        argv.join(" ").includes("--reference")
          ? "Fix: Give the reference the error message shows, such as --reference 1a2b3c4d."
          : "Fix: Give how far back to read, such as --since 30m, --since 6h or --since 2d, or a date, such as --since 2026-12-04.",
      );
      expect(result.docker.calls).toEqual([]);
      expect(result.network.requests).toEqual([]);
    },
  );

  test("--logs --reference prints the error logged with that reference, though more than 500 lines and newer errors came after it", async () => {
    const result = await runDoctor({
      argv: ["--logs", "--reference", "abc123"],
      docker: {
        allLogs: [
          "app-1  | 2026-11-11T22:15:00.000000000Z GET /api/project 200",
          "app-1  | 2026-11-11T22:15:01.000000000Z Error: connect ECONNREFUSED 10.0.0.2:5432",
        ]
          .concat(FRAMES, [
            `app-1  | 2026-11-11T22:15:01.000000000Z ${UNEXPLAINED}`,
          ])
          .concat(LATER)
          .join("\n"),
      },
    });

    expect(LATER.length).toBeGreaterThan(500);
    expect(result.code).toBe(0);
    // A reference is looked for in the last 24 hours, and in every line of them.
    expect(logsCallsOf(result)).toEqual([
      "docker compose logs --no-color --timestamps --since 24h",
    ]);
    expect(result.output).toContain(
      [
        "Lines that name reference abc123, in the last 24 hours:",
        "  app",
        "    2026-11-11 22:15:00 UTC  GET /api/project 200",
        "    2026-11-11 22:15:01 UTC  Error: connect ECONNREFUSED 10.0.0.2:5432",
        "        at frame1 (/usr/src/app/Index.js:1:5)",
        "        at frame2 (/usr/src/app/Index.js:2:5)",
        "        at frame3 (/usr/src/app/Index.js:3:5)",
        "        ... 11 more frames",
        `    2026-11-11 22:15:01 UTC  ${UNEXPLAINED}`,
        "    2026-11-12 09:40:00 UTC  GET /api/monitor 0 200",
        "    2026-11-12 09:40:00 UTC  GET /api/monitor 1 200",
        "",
      ].join("\n"),
    );
    // The reference's lines, not the newer errors.
    expect(result.output).not.toContain("newer failure");
    expect(result.output).not.toContain("Errors in the last");
  });

  // Only the lines' level says that they are errors, and none names its reference in its words.
  test.each(["text", "json"])(
    "an error as the server prints it is shown, and found by its reference: LOG_FORMAT=%s",
    async (format) => {
      const docker = {
        allLogs: PRINTED_BY_THE_SERVER[format]
          .map((line) => {
            return `app-1  | 2026-12-24T03:12:09.120456789Z ${line}`;
          })
          .join("\n"),
      };
      const shown = ["  app"]
        .concat(
          PRINTED_BY_THE_SERVER.text.map((line) => {
            return `    ${line}`;
          }),
          [""],
        )
        .join("\n");

      const errors = await runDoctor({ argv: ["--logs"], docker: docker });

      expect(errors.output).toContain(
        `Errors in the last hour, the last 5 of each service:\n${shown}`,
      );

      const named = await runDoctor({
        argv: ["--logs", "--reference", "1a2b3c4d"],
        docker: docker,
      });

      expect(named.output).toContain(
        `Lines that name reference 1a2b3c4d, in the last 24 hours:\n${shown}`,
      );
    },
  );

  test("--reference alone reads the logs as --logs does, and an upper-case reference is the same", async () => {
    const result = await runDoctor({
      argv: ["--reference=ABC123"],
      docker: {
        allLogs: `app-1  | 2026-11-12T09:00:00.000000000Z ${UNEXPLAINED}`,
      },
    });

    expect(result.output).toContain(
      `Lines that name reference abc123, in the last 24 hours:\n  app\n    2026-11-12 09:00:00 UTC  ${UNEXPLAINED}`,
    );
  });

  test("a reference no line names: said, with how to look further back", async () => {
    const result = await runDoctor({
      argv: ["--logs", "--reference", "1a2b3c4d", "--since", "6h"],
      docker: { allLogs: LATER.join("\n") },
    });

    expect(logsCallsOf(result)).toEqual([
      "docker compose logs --no-color --timestamps --since 6h",
    ]);
    expect(result.output).toContain(
      [
        "No service logged a line that names reference 1a2b3c4d in the last 6 hours.",
        "If the error is older, say how far back to look, such as npm run doctor -- --logs --reference 1a2b3c4d --since 7d.",
      ].join("\n"),
    );
  });

  test("more places than are shown: how many more lines name it", async () => {
    const lines = [];

    for (let index = 0; index < 12; index += 1) {
      lines.push(
        `app-1  | 2026-11-12T09:00:00.000000000Z GET /api/x ${index}: reference abc123`,
        "app-1  | 2026-11-12T09:00:01.000000000Z a",
        "app-1  | 2026-11-12T09:00:01.000000000Z b",
        "app-1  | 2026-11-12T09:00:01.000000000Z c",
      );
    }

    const result = await runDoctor({
      argv: ["--logs", "--reference", "abc123"],
      docker: { allLogs: lines.join("\n") },
    });

    expect(result.output).toContain("GET /api/x 9: reference abc123");
    expect(result.output).not.toContain("GET /api/x 10: reference abc123");
    expect(result.output).toContain("2 more lines name it after these.");
  });

  test("logs that could not be read are said, never as a log without errors", async () => {
    const result = await runDoctor({
      argv: ["--logs"],
      streamCommand: () => {
        return Promise.resolve({
          status: 1,
          stderr:
            "\nError response from daemon: configured logging driver does not support reading\n",
        });
      },
    });

    expect(result.output).toContain(
      "The services' logs could not be read (Error response from daemon: configured logging driver does not support reading).",
    );
    expect(result.output).not.toContain("No service logged an error");
  });

  test("a read that takes too long shows what it read, and says it read only part of the window", async () => {
    const calls = [];
    const result = await runDoctor({
      argv: ["--logs", "--since", "30d"],
      streamCommand: (command, args, options, onLine) => {
        calls.push({ command: command, args: args, cwd: options.cwd });
        onLine("app-1  | 2026-11-12T09:00:00.000000000Z Error: boom");
        return Promise.resolve({ error: { code: "ETIMEDOUT" }, stderr: "" });
      },
    });

    expect(calls.length).toBe(1);
    expect(calls[0].args).toEqual([
      "compose",
      "logs",
      "--no-color",
      "--timestamps",
      "--since",
      "720h",
    ]);
    expect(result.output).toContain(
      [
        "Errors in the last 30 days, the last 5 of each service:",
        "  app",
        "    2026-11-12 09:00:00 UTC  Error: boom",
        "Reading the logs took more than 3 minutes, so only part of the window was read: a shorter --since reads less.",
      ].join("\n"),
    );
  });

  test("an option's value: after it, or after =; none when another option follows", () => {
    expect(optionValueOf(["--logs", "--since", "6h"], "--since")).toBe("6h");
    expect(optionValueOf(["--since=6h"], "--since")).toBe("6h");
    expect(optionValueOf(["--since="], "--since")).toBe("");
    expect(optionValueOf(["--since"], "--since")).toBe("");
    expect(optionValueOf(["--since", "--logs"], "--since")).toBe("");
    expect(optionValueOf(["--logs"], "--since")).toBe(undefined);
    expect(optionValueOf(["--sincere"], "--since")).toBe(undefined);
  });

  test("save-logs writes each line's time too", () => {
    expect(ROOT_PACKAGE.scripts["save-logs"]).toBe(
      "sh ./Scripts/Install/WithConfig.sh docker compose logs --timestamps --tail=100000 $npm_config_services > logs.txt",
    );
  });
});

describe("OneUptime at the ingress", () => {
  test("ready is one passing line", () => {
    expect(ingressFindings("http://localhost", { status: 200 })).toEqual([
      finding("ingress-ready", "ok", "OneUptime answers at http://localhost."),
    ]);
  });

  test("no answer is something to fix, saying what came back", () => {
    const refused = ingressFindings("http://localhost:8080", {
      error: "ECONNREFUSED",
    })[0];
    const failing = ingressFindings("http://localhost", { status: 502 })[0];

    expect(refused.level).toBe("fix");
    expect(refused.message).toBe(
      "OneUptime does not answer at http://localhost:8080 on this server (connection refused), so nobody can use it.",
    );
    expect(failing.message).toContain("(HTTP 502)");
  });

  test("an app that is not ready names the check that failed, and it is said (#12808)", () => {
    const answer = (status, message) => {
      return {
        status: status,
        body: JSON.stringify({ message: message }),
        json: { message: message },
      };
    };

    expect(
      ingressFindings(
        "http://localhost",
        answer(500, "Postgres is not connected"),
      )[0].message,
    ).toBe(
      "OneUptime is not ready at http://localhost on this server (HTTP 500: Postgres is not connected), so nobody can use it.",
    );
    expect(
      ingressFindings(
        "http://localhost",
        answer(503, "  Server is\n shutting down. "),
      )[0].message,
    ).toBe(
      "OneUptime is not ready at http://localhost on this server (HTTP 503: Server is shutting down), so nobody can use it.",
    );
    // The ingress's own error page, or a body without a message, says nothing more.
    expect(
      ingressFindings("http://localhost", {
        status: 502,
        body: "<html>502 Bad Gateway</html>",
        json: null,
      })[0].message,
    ).toBe(
      "OneUptime does not answer at http://localhost on this server (HTTP 502), so nobody can use it.",
    );
    expect(
      ingressFindings("http://localhost", answer(503, ""))[0].message,
    ).toBe(
      "OneUptime does not answer at http://localhost on this server (HTTP 503), so nobody can use it.",
    );
  });

  /*
   * While the app starts, BootStatus answers /status/ready, and says why in
   * `error` (#12920, #12924; Common's BootStatus.test.ts pins these
   * bodies). The ingress can be up meanwhile: npm run upgrade recreates
   * the app while it serves, and the app restarts after a crash. Its words
   * are the reason, never "does not answer" (#13113). The longest migration
   * there is keeps the sentence that says a restart rolls it back.
   */
  const LONGEST_MIGRATION =
    "AddTelemetryExceptionFormerFingerprintAndSplitFromIndexesAndKeys1809187540628";
  const MIGRATING = `Applying schema migration ${LONGEST_MIGRATION} (312 of 340), 12m05s so far. The app is ready once its migrations are done: restarting it rolls this one back, and the next start runs it again.`;

  test.each([
    [
      "waiting for PostgreSQL",
      {
        error: "Waiting for PostgreSQL at postgres:5432: connection refused.",
        waitingFor: "postgres",
        reason: "connection refused",
        since: "2026-12-04T09:58:00.000Z",
      },
      "Waiting for PostgreSQL at postgres:5432: connection refused",
    ],
    [
      "applying a migration",
      {
        error: MIGRATING,
        waitingFor: null,
        phase: "migrating",
        migration: LONGEST_MIGRATION,
        since: "2026-12-04T09:48:00.000Z",
      },
      MIGRATING.replace(/\.$/, ""),
    ],
    [
      "starting",
      {
        error: "OneUptime is starting. Please try again in a few seconds.",
        waitingFor: null,
      },
      "OneUptime is starting. Please try again in a few seconds",
    ],
    [
      "shutting down",
      { error: "Server is shutting down.", waitingFor: null },
      "Server is shutting down",
    ],
  ])(
    "an app that is starting, %s, says why in error, and it is said (#13113)",
    (_case, body, reason) => {
      const said = ingressFindings("http://localhost", {
        status: 503,
        body: JSON.stringify(body),
        json: body,
      })[0];

      expect(said.id).toBe("ingress-not-ready");
      expect(said.message).toBe(
        `OneUptime is not ready at http://localhost on this server (HTTP 503: ${reason}), so nobody can use it.`,
      );
    },
  );

  test("message wins over error; one that is empty or not words says nothing more; a hostile one is cut short", () => {
    const reasonOf = (json) => {
      const said = ingressFindings("http://localhost", {
        status: 503,
        body: JSON.stringify(json),
        json: json,
      })[0].message;
      const match = /\(HTTP 503: (.*)\), so nobody can use it\.$/.exec(said);

      return match ? match[1] : null;
    };

    expect(
      reasonOf({
        message: "Postgres is not connected",
        error: "Server is shutting down.",
      }),
    ).toBe("Postgres is not connected");
    expect(
      reasonOf({ message: " . ", error: "Server is shutting down." }),
    ).toBe("Server is shutting down");
    expect(reasonOf({ error: { code: 503 } })).toBeNull();
    expect(reasonOf({ error: "  " })).toBeNull();
    expect(reasonOf(["Server is shutting down."])).toBeNull();
    expect(reasonOf({ error: "x".repeat(5000) })).toBe(`${"x".repeat(300)}...`);
  });

  /*
   * Every answer BootStatus.getNotReadyAnswer gives names its sentence in
   * `error` or `message`, the two the doctor reads: one renamed would be
   * said as "does not answer" again. An answer another of BootStatus's
   * methods builds, as the migrate Job's wait's is (#13078), is read in
   * that method's own returns.
   */
  test("every not-ready answer /status/ready gives says why in a field the doctor reads", () => {
    const file = path.join(REPO_ROOT, "rust/crates/ou-runtime/src/lib.rs");
    const source = fs.readFileSync(file, "utf8");
    const start = source.indexOf("async fn status_ready(");

    expect(start).toBeGreaterThan(-1);

    const end = source.indexOf("\nasync fn ", start + 1);
    const body = end === -1 ? source.slice(start) : source.slice(start, end);
    const notReadyBlocks = body
      .split("StatusCode::SERVICE_UNAVAILABLE")
      .slice(1);

    // GateState::Starting, GateState::ShuttingDown, and ready_check Err(reason).
    expect(notReadyBlocks.length).toBeGreaterThanOrEqual(3);

    for (const block of notReadyBlocks) {
      const snippet = block.slice(0, 220);

      expect({
        snippet: snippet.slice(0, 60),
        readable:
          snippet.includes('"error":') || snippet.includes('"message":'),
      }).toEqual({
        snippet: snippet.slice(0, 60),
        readable: true,
      });
    }
  });
});

describe("when OneUptime is not ready at the ingress, asked inside the containers (#12808)", () => {
  const POSTGRES_DOES_NOT_ANSWER = {
    id: "postgres",
    level: "fix",
    title: "PostgreSQL",
    words:
      "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
    fix: "Check that PostgreSQL is running, and read its log for the reason.",
    values: {},
    adminPath: "/admin/health/postgres",
    guidePath: null,
    sentence:
      "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
    fixSentence:
      "Check that PostgreSQL is running, and read its log for the reason.",
  };
  // What /status/ready answers while PostgreSQL is away (Common/Server/Infrastructure/Status.ts).
  const POSTGRES_NOT_CONNECTED = {
    status: 500,
    body: JSON.stringify({ message: "Postgres is not connected" }),
    json: { message: "Postgres is not connected" },
  };
  const NO_INGRESS = { error: "ECONNREFUSED" };
  const BAD_GATEWAY = { status: 502, body: "<html>502 Bad Gateway</html>" };

  const containersWith = (changes) => {
    return SERVICES.map((service) => {
      return changes[service] || running(service);
    });
  };
  const APP_CRASHING = {
    Service: "app",
    State: "restarting",
    Health: "",
    ExitCode: 1,
  };
  const PASSWORD_REFUSED = checkSaid(POSTGRES_MARK, "refused", [
    'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  password authentication failed for user "postgres"',
  ]);
  const PASSWORD_ACCEPTED = checkSaid(POSTGRES_MARK, "accepted");
  const VALKEY_ANSWERS = checkSaid(VALKEY_MARK, "answered", [
    "# Memory",
    "used_memory:1048576",
    "used_memory_human:1.00M",
    "maxmemory:2147483648",
    "maxmemory_human:2.00G",
  ]);
  const CLICKHOUSE_ANSWERS = checkSaid(CLICKHOUSE_MARK, "answered", ["Ok."]);
  const DATASTORES_ANSWER = {
    postgres: PASSWORD_ACCEPTED,
    valkey: VALKEY_ANSWERS,
    clickhouse: CLICKHOUSE_ANSWERS,
  };

  // What was asked inside a service's container, but df on its volume (#12825).
  const execsIn = (result, service) => {
    return result.docker.calls.filter((call) => {
      return (
        call.indexOf(`docker compose exec -T ${service} `) === 0 &&
        call.indexOf(`docker compose exec -T ${service} df `) !== 0
      );
    });
  };

  test("PostgreSQL stopped after boot: readiness says so, and the server's own PostgreSQL finding is asked inside the app container", async () => {
    const result = await runDoctor({
      network: { ready: POSTGRES_NOT_CONNECTED },
      docker: {
        containers: containersWith({
          postgres: {
            Service: "postgres",
            State: "exited",
            Health: "",
            ExitCode: 0,
          },
          app: running("app", { Health: "unhealthy" }),
        }),
        logs: {
          postgres: "postgres-1  | LOG:  database system is shut down",
          app: "app-1  | Ready check: failed",
        },
        exec: {
          app: appAnswered(200, serverAnswer([POSTGRES_DOES_NOT_ANSWER])),
        },
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "✗ OneUptime is not ready at http://localhost on this server (HTTP 500: Postgres is not connected), so nobody can use it.",
    );
    expect(result.output).toContain(
      [
        "  ✗ PostgreSQL: PostgreSQL does not answer, so OneUptime cannot read or save anything.",
        "      Fix: Check that PostgreSQL is running, and read its log for the reason. https://oneuptime.example.com/admin/health/postgres",
      ].join("\n"),
    );
    expect(execsIn(result, "app")).toHaveLength(1);
    expect(execsIn(result, "app")[0]).toBe(
      "docker compose exec -T app oneuptime in-container doctor",
    );
    expect(
      result.network.requests.some((entry) => entry.url.endsWith(DOCTOR_PATH)),
    ).toBe(false);
    // The server said how its datastores are: they are not asked as well.
    for (const datastore of ["postgres", "valkey", "clickhouse"]) {
      expect(execsIn(result, datastore)).toEqual([]);
    }
  });

  /*
   * The app restarting behind the ingress, as npm run upgrade recreates it
   * or after a crash: BootStatus answers /status/ready, with why in `error`
   * (#13113). The doctor says what it waits for, not that OneUptime does
   * not answer.
   */
  test("the app starting behind the ingress, waiting for PostgreSQL: its own words are the reason", async () => {
    const waiting = {
      error: "Waiting for PostgreSQL at postgres:5432: connection refused.",
      waitingFor: "postgres",
      reason: "connection refused",
      since: "2026-12-04T09:58:00.000Z",
    };
    const result = await runDoctor({
      network: {
        ready: { status: 503, body: JSON.stringify(waiting), json: waiting },
      },
      docker: {
        containers: containersWith({
          postgres: {
            Service: "postgres",
            State: "exited",
            Health: "",
            ExitCode: 0,
          },
        }),
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "✗ OneUptime is not ready at http://localhost on this server (HTTP 503: Waiting for PostgreSQL at postgres:5432: connection refused), so nobody can use it.",
    );
    expect(result.output).not.toContain("OneUptime does not answer at");
  });

  test("the ingress stopped and the app healthy: the server's findings are still said, and HOST is not asked for its proof", async () => {
    const result = await runDoctor({
      network: { ready: NO_INGRESS },
      docker: {
        containers: containersWith({
          ingress: {
            Service: "ingress",
            State: "exited",
            Health: "",
            ExitCode: 1,
          },
        }),
        logs: {
          ingress:
            "ingress-1  | nginx: [emerg] bind() to 0.0.0.0:80 failed (98: Address in use)",
        },
        exec: {
          app: appAnswered(
            200,
            serverAnswer([EMAIL_NOT_SET_UP, PROBES_NOT_REPORTING]),
          ),
        },
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "✗ The ingress service stopped (exit code 1). Its last lines:",
    );
    expect(result.output).toContain(
      "✗ OneUptime does not answer at http://localhost on this server (connection refused), so nobody can use it.",
    );
    expect(result.output).toContain(
      "✗ Email: Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
    );
    expect(result.output).toContain(
      "! Probes: No global probe is reporting, so monitors that run on global probes are not checked.",
    );
    expect(
      result.network.requests.map((entry) => {
        return entry.url;
      }),
    ).toEqual([`http://localhost${READY_PATH}`]);
  });

  test("the app container not running: it says PostgreSQL refuses config.env's DATABASE_PASSWORD, which reaches psql on standard input only", async () => {
    const result = await runDoctor({
      network: { ready: BAD_GATEWAY },
      docker: {
        containers: containersWith({ app: APP_CRASHING }),
        logs: {
          app: 'app-1  | error: password authentication failed for user "postgres"',
        },
        exec: Object.assign({}, DATASTORES_ANSWER, {
          postgres: PASSWORD_REFUSED,
        }),
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      [
        "  ✗ PostgreSQL refuses the DATABASE_PASSWORD in config.env, so OneUptime cannot use its database.",
        '        connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL: password authentication failed for user "postgres"',
        `      Fix: PostgreSQL keeps the password it was created with: put that one back in DATABASE_PASSWORD, or change it in PostgreSQL and in config.env together, as ${CHANGE_PASSWORD_DOCS_URL} shows. Then run npm start.`,
      ].join("\n"),
    );
    // The app does not run: it is not asked.
    expect(execsIn(result, "app")).toEqual([]);

    // config.env's connection as arguments; its password on standard input, and on no command line.
    const at = result.docker.calls.indexOf(execsIn(result, "postgres")[0]);

    expect(result.docker.calls[at]).toBe(
      [
        "docker",
        "compose",
        "exec",
        "-T",
        "postgres",
        "sh",
        "-c",
        POSTGRES_CHECK_SCRIPT,
        "oneuptime-doctor",
        "postgres",
        "5432",
        "postgres",
        "oneuptimedb",
      ].join(" "),
    );
    expect(result.docker.inputs[at]).toBe(`${"c".repeat(64)}\n`);
    for (const call of result.docker.calls) {
      expect(call).not.toContain("c".repeat(64));
    }
  });

  test("the app container not running and PostgreSQL taking the password: a note, so it is said either way; what passed, with --all", async () => {
    const options = {
      network: { ready: BAD_GATEWAY },
      docker: {
        containers: containersWith({
          app: { Service: "app", State: "exited", Health: "", ExitCode: 1 },
        }),
        exec: DATASTORES_ANSWER,
      },
    };
    const result = await runDoctor(options);

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "  • PostgreSQL accepts the DATABASE_PASSWORD in config.env, so the app can sign in to its database.",
    );
    expect(result.output).not.toContain("Valkey answers");

    const all = await runDoctor(Object.assign({ argv: ["--all"] }, options));

    expect(all.output).toContain(
      "  ✓ Valkey answers, and holds 1.00M of the 2.00G it may use.",
    );
    expect(all.output).toContain("  ✓ ClickHouse answers.");
  });

  test("the cluster key never leaves the app container: on no command line, on no standard input, and not through the ingress", async () => {
    const asked = [];
    const result = await runDoctor({
      network: { ready: POSTGRES_NOT_CONNECTED },
      docker: {
        exec: {
          app: (args, options) => {
            asked.push({ args: args, input: options.input });
            return appAnswered(200, serverAnswer([]));
          },
        },
      },
    });

    expect(asked).toHaveLength(1);
    expect(asked[0].args).toEqual(["oneuptime", "in-container", "doctor"]);
    expect(asked[0].input).toBeUndefined();
    for (const call of result.docker.calls) {
      expect(call).not.toContain(SECRET);
      expect(call).not.toContain(encodeURIComponent(SECRET));
    }
    expect(
      result.docker.inputs.filter((input) => {
        return input !== null && input.indexOf(SECRET) !== -1;
      }),
    ).toEqual([]);
    for (const entry of result.network.requests) {
      expect(entry.headers.clusterkey).toBeUndefined();
    }
  });

  test("an app that runs with a key it refuses from everyone: said, with how to give it one, and the datastores are checked", async () => {
    const result = await runDoctor({
      network: { ready: POSTGRES_NOT_CONNECTED },
      docker: {
        exec: Object.assign({}, DATASTORES_ANSWER, {
          app: {
            status: 0,
            stdout: `${APP_ANSWER_MARK}${JSON.stringify({ skipped: true })}\n`,
            stderr: "",
          },
        }),
      },
    });

    expect(result.output).toContain(
      [
        "! OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is.",
        "      Fix: Set ONEUPTIME_SECRET in config.env to a long random value (openssl rand -hex 32) and run npm start, so OneUptime runs with it.",
      ].join("\n"),
    );
    expect(result.output).toContain(
      "• PostgreSQL accepts the DATABASE_PASSWORD in config.env",
    );
  });

  test("an app too old to have the doctor's endpoint: the update advice, and the datastores are checked", async () => {
    const result = await runDoctor({
      network: { ready: POSTGRES_NOT_CONNECTED },
      docker: {
        exec: Object.assign({}, DATASTORES_ANSWER, {
          app: appAnswered(404, "Not Found"),
        }),
      },
    });

    expect(result.output).toContain(
      "! This version of OneUptime cannot tell the doctor how its databases, migrations, queues and setup are.",
    );
    expect(execsIn(result, "postgres")).toHaveLength(1);
  });

  test("an app that does not answer inside its container either: the datastores are checked", async () => {
    const result = await runDoctor({
      network: { ready: BAD_GATEWAY },
      docker: {
        containers: containersWith({
          app: running("app", { Health: "starting" }),
        }),
        exec: Object.assign({}, DATASTORES_ANSWER, {
          app: {
            status: 0,
            stdout: `${APP_ANSWER_MARK}${JSON.stringify({ error: "ECONNREFUSED" })}\n`,
            stderr: "",
          },
          postgres: PASSWORD_REFUSED,
        }),
      },
    });

    expect(execsIn(result, "app")).toHaveLength(1);
    expect(result.output).toContain("! The app service is still starting.");
    expect(result.output).toContain(
      "✗ PostgreSQL refuses the DATABASE_PASSWORD in config.env, so OneUptime cannot use its database.",
    );
  });

  test("a datastore that fails its health check is left to the services check, with its log", async () => {
    const result = await runDoctor({
      network: { ready: BAD_GATEWAY },
      docker: {
        containers: containersWith({
          app: APP_CRASHING,
          postgres: running("postgres", { Health: "unhealthy" }),
        }),
        logs: { postgres: "postgres-1  | FATAL:  could not open file" },
        exec: DATASTORES_ANSWER,
      },
    });

    expect(result.output).toContain(
      "✗ The postgres service runs, but fails its health check. Its last lines:",
    );
    expect(execsIn(result, "postgres")).toEqual([]);
    expect(execsIn(result, "valkey")).toHaveLength(1);
    expect(result.output).not.toContain("accepts the DATABASE_PASSWORD");
  });

  test("a datastore check that cannot run says so, and never that all is well", async () => {
    const result = await runDoctor({
      network: { ready: BAD_GATEWAY },
      docker: {
        containers: containersWith({ app: APP_CRASHING }),
        exec: Object.assign({}, DATASTORES_ANSWER, {
          postgres: {
            status: 1,
            stdout: "",
            stderr: 'service "postgres" is not running\n',
          },
        }),
      },
    });

    expect(result.output).toContain(
      '• The doctor could not check whether PostgreSQL accepts the DATABASE_PASSWORD in config.env: service "postgres" is not running.',
    );
    expect(result.output).not.toContain(
      "accepts the DATABASE_PASSWORD in config.env, so",
    );
  });

  /*
   * config.env's key is for the request at the ingress alone
   * (ClusterKeyGuard): the script inside the app's container holds back the
   * key the container runs with when the app refuses it from every caller.
   */
  test("a placeholder ONEUPTIME_SECRET: the doctor never sends it, the app's script holds it back, and the datastores are asked", async () => {
    const PLACEHOLDER = "please-change-this-to-random-value";
    const result = await runDoctor({
      config: healthyConfig([`ONEUPTIME_SECRET=${PLACEHOLDER}`]),
      network: { ready: POSTGRES_NOT_CONNECTED },
      docker: {
        exec: Object.assign({}, DATASTORES_ANSWER, {
          app: {
            status: 0,
            stdout: `${APP_ANSWER_MARK}${JSON.stringify({ skipped: true })}\n`,
            stderr: "",
          },
        }),
      },
    });

    expect(execsIn(result, "app")).toHaveLength(1);
    for (const call of result.docker.calls) {
      expect(call).not.toContain(PLACEHOLDER);
    }
    for (const entry of result.network.requests) {
      expect(entry.headers.clusterkey).toBeUndefined();
    }
    expect(result.output).toContain(
      "! OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships",
    );
    expect(execsIn(result, "postgres")).toHaveLength(1);
  });

  test("OneUptime ready at the ingress: nothing is asked inside the containers but the free disk of each database's volume", async () => {
    const result = await runDoctor({ docker: { exec: DATASTORES_ANSWER } });

    expect(result.code).toBe(0);
    expect(
      result.docker.calls.filter((call) => {
        return call.indexOf("docker compose exec ") === 0;
      }),
    ).toEqual([
      "docker compose exec -T postgres df -Pk -- /var/lib/postgresql/data",
      "docker compose exec -T clickhouse df -Pk -- /var/lib/clickhouse",
      "docker compose exec -T valkey df -Pk -- /data",
    ]);
  });

  test("after npm start, which uses no Docker, nothing is asked inside the containers either", async () => {
    const result = await runDoctor({
      argv: ["--after-start"],
      network: { ready: POSTGRES_NOT_CONNECTED },
      docker: { exec: DATASTORES_ANSWER },
    });

    expect(result.code).toBe(0);
    expect(result.docker.calls).toEqual([]);
  });
});

describe("what the server says of itself", () => {
  const ok = (findings, extra) => {
    const answer = serverAnswer(findings, extra);
    return { status: 200, json: answer, body: JSON.stringify(answer) };
  };

  test("a healthy server: datastores, migrations, queues and setup in one passing line, and the version", () => {
    expect(serverFindings(ok([]), "https://oneuptime.example.com")).toEqual([
      finding(
        "server-healthy",
        "ok",
        "PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up.",
      ),
      finding(
        "version-current",
        "ok",
        "OneUptime 14.0.108, the latest release.",
      ),
    ]);
  });

  test("a healthy server that runs without Valkey is not said to have one that answers", () => {
    const without = { valkey: { configured: false, reachable: false } };

    expect(
      serverFindings(ok([], without), "https://oneuptime.example.com")[0],
    ).toEqual(
      finding(
        "server-healthy",
        "ok",
        "PostgreSQL and ClickHouse answer, migrations are complete, the queues are moving and the server is set up.",
      ),
    );
  });

  /*
   * #12927: with no consumer, a scheduled-job queue shows nothing waiting
   * while nothing runs. The queues are moving only where the server read
   * that a server takes jobs from each, and their scheduled jobs are on
   * time: where Valkey refuses CLIENT LIST, or from a server older than
   * that check, the passing line says nothing of them, and a note says why.
   */
  test("the queues are moving only where the server read who works them", () => {
    const unread = [
      finding(
        "server-healthy",
        "ok",
        "PostgreSQL, ClickHouse and Valkey answer, migrations are complete and the server is set up.",
      ),
      finding(
        "queue-workers-unchecked",
        "note",
        "Whether a server takes jobs from the background queues could not be read: Valkey may not list its connections (CLIENT LIST), or OneUptime is older than this check.",
      ),
      finding(
        "version-current",
        "ok",
        "OneUptime 14.0.108, the latest release.",
      ),
    ];

    expect(
      serverFindings(
        ok([], { checked: ["postgres", "clickhouse", "valkey"] }),
        "https://oneuptime.example.com",
      ),
    ).toEqual(unread);
    // A server from before any list of checks.
    expect(
      serverFindings(
        ok([], { checked: undefined }),
        "https://oneuptime.example.com",
      ),
    ).toEqual(unread);
  });

  /*
   * #12759: a check of the server's that could not run is never read as a
   * pass. One whose own read failed is the server's finding, worth a look;
   * the rest are a note for each reason, naming its checks, and the
   * passing line is not said.
   */
  test("checks that could not run: a note for each reason, naming them, and no passing line", () => {
    const findings = serverFindings(
      ok([], {
        checked: ["postgres", "clickhouse", "valkey", "queues"],
        unchecked: [
          {
            check: "queue-workers",
            title: "Queue workers",
            sentence: UNLISTED_CONNECTIONS,
          },
          {
            check: "clickhouse-disk",
            title: "ClickHouse disk",
            sentence: "Could not be checked, as ClickHouse does not answer.",
          },
          {
            check: "clickhouse-health",
            title: "ClickHouse health",
            sentence: "Could not be checked, as ClickHouse does not answer.",
          },
        ],
      }),
      null,
    );

    expect(
      findings.map((entry) => {
        return [entry.level, entry.message];
      }),
    ).toEqual([
      ["note", `Queue workers: ${UNLISTED_CONNECTIONS}`],
      [
        "note",
        "ClickHouse disk, ClickHouse health: Could not be checked, as ClickHouse does not answer.",
      ],
      ["ok", "OneUptime 14.0.108, the latest release."],
    ]);
    expect(summaryOf(findings)).toBe(
      "Nothing wrong found in 4 of the server's 7 checks; 3 could not run.",
    );
  });

  test("a check whose own read failed is the server's finding, worth a look, and said once", () => {
    const findings = serverFindings(
      ok(
        [
          {
            id: "unchecked-clickhouse-disk",
            level: "warn",
            title: "ClickHouse disk",
            sentence: "Could not be checked: Timeout error.",
            fixSentence: "Read the app's log for the reason, then check again.",
            adminPath: "/admin/health/clickhouse",
          },
        ],
        {
          unchecked: [
            {
              check: "clickhouse-disk",
              title: "ClickHouse disk",
              sentence: "Could not be checked: Timeout error.",
            },
          ],
        },
      ),
      "https://oneuptime.example.com",
    );

    expect(
      findings.map((entry) => {
        return [entry.level, entry.message];
      }),
    ).toEqual([
      ["warn", "ClickHouse disk: Could not be checked: Timeout error."],
      ["ok", "OneUptime 14.0.108, the latest release."],
    ]);
    expect(findings[0].fix).toBe(
      "Read the app's log for the reason, then check again. https://oneuptime.example.com/admin/health/clickhouse",
    );
    expect(summaryOf(findings)).toBe("Nothing to fix. 1 thing worth a look.");
  });

  test("every check ran: the passing line, as from a server older than the list", () => {
    expect(
      serverFindings(
        ok([], { unchecked: [] }),
        "https://oneuptime.example.com",
      ),
    ).toEqual(serverFindings(ok([]), "https://oneuptime.example.com"));
  });

  test("each finding keeps its level, its title and its words, and a setup step says where to set it up", () => {
    const findings = serverFindings(
      ok([EMAIL_NOT_SET_UP, PROBES_NOT_REPORTING]),
      "https://oneuptime.example.com",
    );

    // With the server's own id, and its title as what it is about, for --json (#12821).
    expect(findings[0]).toEqual(
      Object.assign(
        finding(
          { id: "setup-email", component: "Email" },
          "fix",
          "Email: Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
          "Set it up at https://oneuptime.example.com/admin/settings/smtp",
        ),
        {
          source: "server",
          sentence:
            "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
        },
      ),
    );
    expect(findings[1].id).toBe("setup-probes");
    expect(findings[1].level).toBe("warn");
    expect(findings[1].fix).toBe(
      "Set it up at https://oneuptime.example.com/admin/settings/probes",
    );
    // No passing line while something is wrong.
    expect(
      findings.filter((entry) => {
        return (
          entry.level === "ok" && entry.message.indexOf("PostgreSQL") === 0
        );
      }),
    ).toEqual([]);
  });

  test("a finding with a fix of its own says it, then where", () => {
    expect(
      serverFixOf(
        {
          id: "clickhouse-disk",
          fixSentence: "Give the disk more space.",
          adminPath: "/admin/health/clickhouse",
        },
        "http://203.0.113.7",
      ),
    ).toBe(
      "Give the disk more space. http://203.0.113.7/admin/health/clickhouse",
    );
    expect(
      serverFixOf(
        {
          id: "update-available",
          fixSentence: "Back up, then update.",
          guidePath: "/docs/installation/upgrading",
        },
        "http://203.0.113.7",
      ),
    ).toBe(
      "Back up, then update. https://oneuptime.com/docs/installation/upgrading",
    );
    expect(
      serverFixOf(
        {
          id: "setup-https",
          guidePath: "/docs/installation/docker-compose#set-up-https",
        },
        null,
      ),
    ).toBe(
      "See https://oneuptime.com/docs/installation/docker-compose#set-up-https",
    );
    expect(
      serverFixOf({ id: "postgres", fixSentence: "Check it." }, null),
    ).toBe("Check it.");
  });

  /*
   * Every finding links its guide (#12794): the docs section that says how
   * to confirm and fix it, with the commands for Docker Compose and
   * Kubernetes. Under the fix, on a line of its own, unless the fix line
   * ends with it already.
   */
  test("a finding's guide is printed under its fix, once", () => {
    const GUIDE =
      "https://oneuptime.com/docs/self-hosted/oneuptime-health#clickhouse-disk";
    const [onAPage] = serverFindings(
      ok([
        {
          id: "clickhouse-disk",
          level: "warn",
          title: "ClickHouse disk",
          sentence: "ClickHouse's disk default has 9 GB free of 100 GB.",
          fixSentence: "Give the disk more space.",
          adminPath: "/admin/health/clickhouse",
          guidePath: "/docs/self-hosted/oneuptime-health#clickhouse-disk",
        },
      ]),
      "http://203.0.113.7",
    );

    expect(serverGuideOf({ guidePath: null }, "Check it.")).toBe(null);
    expect(onAPage.guide).toBe(GUIDE);
    expect(linesOf(onAPage)).toEqual([
      "  ! ClickHouse disk: ClickHouse's disk default has 9 GB free of 100 GB.",
      "      Fix: Give the disk more space. http://203.0.113.7/admin/health/clickhouse",
      `      Guide: ${GUIDE}`,
    ]);

    // A fix that names no page ends with the guide: it is not said twice.
    const [inTheFix] = serverFindings(
      ok([
        {
          id: "update-available",
          level: "warn",
          title: "Version",
          sentence: "This server runs OneUptime 14.0.100. 14.0.108 is out.",
          fixSentence: "Back up, then update with npm run update.",
          adminPath: null,
          guidePath: "/docs/installation/upgrading",
        },
      ]),
      null,
    );

    expect(inTheFix.guide).toBeUndefined();
    expect(linesOf(inTheFix)).toEqual([
      "  ! Version: This server runs OneUptime 14.0.100. 14.0.108 is out.",
      "      Fix: Back up, then update with npm run update. https://oneuptime.com/docs/installation/upgrading",
    ]);
  });

  test("a row that is not a finding is left out", () => {
    expect(
      serverFindings(
        ok([null, { level: "fix" }, { level: "panic", sentence: "x" }]),
        null,
      ).map((entry) => entry.level),
    ).toEqual(["ok", "ok"]);
  });

  /*
   * #12885: a newer release with nothing to read before taking it is
   * worth knowing, never a warning - a note after the rest, and the passing
   * line still says all is right. One whose releases in between list
   * breaking changes is worth a look, with each under it as its notes
   * title it.
   */
  test("a newer release with nothing to read first is a note after the rest, with no fix", () => {
    const findings = serverFindings(
      ok([UPDATE_WITH_NOTHING_TO_READ], { version: NEWER_RELEASE }),
      "https://oneuptime.example.com",
    );

    // With the server's own id, its title and its guide (#12821, #12794).
    expect(findings).toEqual([
      finding(
        "server-healthy",
        "ok",
        "PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up.",
      ),
      Object.assign(
        finding(
          { id: "update-available", component: "Version" },
          "note",
          "Version: This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
        ),
        {
          source: "server",
          sentence:
            "This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
          guide: "https://oneuptime.com/docs/installation/upgrading",
        },
      ),
    ]);
  });

  test("breaking changes in between are worth a look, each under it as its notes title it", () => {
    expect(
      serverFindings(
        ok([UPDATE_WITH_BREAKING_CHANGES], { version: NEWER_RELEASE }),
        null,
      ),
    ).toEqual([
      // Its guide is in its fix already, so it is not said twice (#12794).
      Object.assign(
        finding(
          { id: "update-available", component: "Version" },
          "warn",
          "Version: This server runs OneUptime 18.0.0. 18.4.0 is out, with 2 breaking changes in between. Read them before you update.",
          "Back up, then update with npm run update. https://oneuptime.com/docs/installation/upgrading",
          [
            "- 18.4.0: Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
            "- 18.1.0: Helm: The chart needs Helm 3.14 (#12300)",
          ],
        ),
        {
          source: "server",
          sentence:
            "This server runs OneUptime 18.0.0. 18.4.0 is out, with 2 breaking changes in between. Read them before you update.",
        },
      ),
    ]);
  });

  // #12885: a newer release with nothing to read before taking it.
  test("npm run doctor says a routine newer release as a note, counts it as nothing, and exits 0", async () => {
    const answer = serverAnswer([UPDATE_WITH_NOTHING_TO_READ], {
      version: NEWER_RELEASE,
    });
    const result = await runDoctor({
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });

    expect(result.output).toBe(
      [
        "Checking this OneUptime:",
        "  • Version: This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
        // Where updating is explained (#12794).
        "      Guide: https://oneuptime.com/docs/installation/upgrading",
        "",
        "Everything looks right.",
      ].join("\n"),
    );
    expect(result.code).toBe(0);
  });

  test("npm run doctor prints each breaking change in between under the warning", async () => {
    const answer = serverAnswer([UPDATE_WITH_BREAKING_CHANGES], {
      version: NEWER_RELEASE,
    });
    const result = await runDoctor({
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });

    expect(result.output).toContain(
      [
        "  ! Version: This server runs OneUptime 18.0.0. 18.4.0 is out, with 2 breaking changes in between. Read them before you update.",
        "        - 18.4.0: Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
        "        - 18.1.0: Helm: The chart needs Helm 3.14 (#12300)",
        "      Fix: Back up, then update with npm run update. https://oneuptime.com/docs/installation/upgrading",
      ].join("\n"),
    );
    expect(result.code).toBe(0);
  });

  test("an update is not called the latest release", () => {
    const findings = serverFindings(
      ok([], {
        version: {
          current: "14.0.100",
          latest: "14.0.108",
          isUpdateAvailable: true,
        },
      }),
      null,
    );

    expect(findings.map((entry) => entry.message).join("\n")).not.toContain(
      "latest release",
    );
  });

  test("a key OneUptime refuses: it runs with other settings than config.env's", () => {
    for (const status of [400, 401]) {
      const findings = serverFindings({ status: status, body: "" }, null);

      expect(findings[0].level).toBe("warn");
      expect(findings[0].message).toContain("did not accept ONEUPTIME_SECRET");
      expect(findings[0].fix).toContain("npm start");
    }
  });

  /*
   * #13114: with ONEUPTIME_SECRET_FILE in config.env, the app reads its key
   * from that file (#12881), and the doctor presents config.env's
   * ONEUPTIME_SECRET: npm start alone changes nothing then.
   */
  test("a key OneUptime refuses while config.env names ONEUPTIME_SECRET_FILE: the file, and the key to put in config.env", () => {
    const [entry] = serverFindings(
      { status: 400, body: "" },
      null,
      "/etc/oneuptime/oneuptime_secret",
    );

    expect(entry.id).toBe("server-key-refused");
    expect(entry.message).toBe(
      "OneUptime did not accept ONEUPTIME_SECRET from config.env, so the doctor cannot ask it how it is: OneUptime reads its key from /etc/oneuptime/oneuptime_secret, the file ONEUPTIME_SECRET_FILE in config.env names, which holds another.",
    );
    expect(entry.fix).toBe(
      "Set ONEUPTIME_SECRET in config.env to the key in that file, as npm run doctor and the ingress present it. Then run npm start, and restart the app, which reads the file only as it starts: sh Scripts/Install/WithConfig.sh docker compose restart app.",
    );
    // A blank one is none, as the app reads it.
    expect(serverFindings({ status: 400, body: "" }, null, " ")).toEqual(
      serverFindings({ status: 400, body: "" }, null),
    );
  });

  // The key read in the app's container from that file, when the ingress does not answer.
  test("a key file the app's container cannot read, or holds a value OneUptime ships: named, with what to put in it", () => {
    const [unread] = serverFindings(
      {
        skipped: true,
        keyFile: "/run/secrets/oneuptime_secret",
        keyFileError: "EACCES",
      },
      null,
    );
    const [shipped] = serverFindings(
      { skipped: true, keyFile: "/run/secrets/oneuptime_secret" },
      null,
    );

    expect(unread.id).toBe("server-key-file-unreadable");
    expect(unread.message).toBe(
      "Could not ask OneUptime how it is: ONEUPTIME_SECRET_FILE names /run/secrets/oneuptime_secret, which could not be read where OneUptime runs (EACCES).",
    );
    expect(shipped.id).toBe("server-key-placeholder");
    expect(shipped.message).toContain(
      "ONEUPTIME_SECRET, read from /run/secrets/oneuptime_secret (ONEUPTIME_SECRET_FILE), is empty or still a value OneUptime ships",
    );

    for (const entry of [unread, shipped]) {
      expect(entry.fix).toBe(
        "Put a long random value in that file (openssl rand -hex 32), readable by the user OneUptime runs as (UID 1000), and the same in ONEUPTIME_SECRET in config.env, as npm run doctor presents it. Then run npm start, and restart the app, which reads the file only as it starts: sh Scripts/Install/WithConfig.sh docker compose restart app.",
      );
    }
  });

  test("a version without the route: update", () => {
    expect(serverFindings({ status: 404, body: "" }, null)[0].fix).toContain(
      "npm run update",
    );
  });

  test("any other answer: the app's log", () => {
    const findings = serverFindings({ status: 500, body: "boom" }, null);

    expect(findings[0].message).toContain("(HTTP 500)");
    expect(findings[0].fix).toContain("npm run logs -- app");
  });

  /*
   * #12760: the doctor asks the server only once /status/ready answered
   * 200, so a question that fails or gets no answer in time is OneUptime
   * up but not saying how it is, as when a datastore hangs: something to
   * fix, never nothing found, which ended in "Everything looks right."
   */
  test("no answer in time, once the ready check passed, is something to fix: a datastore may be hanging", () => {
    const findings = serverFindings({ error: "ETIMEDOUT" }, null);

    expect(findings).toHaveLength(1);
    expect(findings[0].level).toBe("fix");
    expect(findings[0].message).toBe(
      "OneUptime did not answer its own health check within 10 seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.",
    );
    expect(findings[0].fix).toBe(
      "Read the app's log with npm run logs -- app, then run npm run doctor again.",
    );
  });

  test("any other failed question is something to fix too, saying what came back", () => {
    const findings = serverFindings({ error: "ECONNRESET" }, null);

    expect(findings).toHaveLength(1);
    expect(findings[0].level).toBe("fix");
    expect(findings[0].message).toBe(
      "OneUptime did not answer its own health check (the connection was closed), so the doctor could not tell how its databases, migrations, queues and setup are.",
    );
    expect(serverFindings(null, null)[0].level).toBe("fix");
  });

  test("npm run doctor whose health check gets no answer in time exits 1, and never says everything looks right", async () => {
    const result = await runDoctor({
      network: { doctor: { error: "ETIMEDOUT" } },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "OneUptime did not answer its own health check within 10 seconds",
    );
    expect(result.output).not.toContain("Everything looks right.");
  });
});

/*
 * #7481: which products the server switches off, from its own answer, so
 * that "where did Logs go?" is answered from the command line. A product an
 * admin switched off is no fault: a note, shown whenever there is one and
 * never counted. What SERVER_PRODUCTS got wrong, while it applies, is worth
 * a look.
 */
const TELEMETRY_OFF = [
  { product: "logs", title: "Logs" },
  { product: "metrics", title: "Metrics" },
  { product: "traces", title: "Traces" },
  { product: "profiles", title: "Profiles" },
  { product: "exceptions", title: "Exceptions" },
];

const products = (overrides) => {
  return Object.assign(
    {
      switchableCount: 44,
      onCount: 44,
      preset: "everything",
      presetTitle: "Everything",
      source: "starting-value",
      switchedOff: [],
      unknownNames: [],
      isTelemetryIngestionStopped: false,
      offByIngestion: [],
      shouldSuggestStoppingIngestion: false,
    },
    overrides || {},
  );
};

const MONITORING_ONLY = products({
  onCount: 5,
  preset: "monitoring-and-status-pages",
  presetTitle: "Monitoring and status pages",
  source: "saved",
  switchedOff: TELEMETRY_OFF.concat([{ product: "alerts", title: "Alerts" }]),
});

describe("the products switched off on the server", () => {
  const PUBLIC_URL = "https://oneuptime.example.com";

  test("every product on is one passing line", () => {
    expect(productsFindings(products(), PUBLIC_URL)).toEqual([
      finding(
        "products-all-on",
        "ok",
        "Products: every product is switched on.",
      ),
    ]);
  });

  test("a preset an admin saved: its name, how many are on, and where to change it", () => {
    expect(productsFindings(MONITORING_ONLY, PUBLIC_URL)).toEqual([
      finding(
        "products-switched-off",
        "note",
        "Products: Monitoring and status pages (5 of 44 on), set in the Admin Dashboard at https://oneuptime.example.com/admin/settings/products.",
      ),
    ]);
  });

  test("without an address to name, it says only where", () => {
    expect(productsFindings(MONITORING_ONLY, null)[0].message).toBe(
      "Products: Monitoring and status pages (5 of 44 on), set in the Admin Dashboard.",
    );
  });

  test("set by SERVER_PRODUCTS, it says so", () => {
    expect(
      productsFindings(
        Object.assign({}, MONITORING_ONLY, { source: "starting-value" }),
        PUBLIC_URL,
      )[0].message,
    ).toBe(
      "Products: Monitoring and status pages (5 of 44 on), set by SERVER_PRODUCTS in config.env.",
    );
  });

  test.each([
    [[{ product: "logs", title: "Logs" }], "Switched off: Logs."],
    [TELEMETRY_OFF.slice(0, 2), "Switched off: Logs and Metrics."],
    [
      TELEMETRY_OFF.concat([
        { product: "alerts", title: "Alerts" },
        { product: "slos", title: "SLOs" },
        { product: "workflows", title: "Workflows" },
      ]),
      "Switched off: Logs, Metrics, Traces, Profiles, Exceptions, Alerts and 2 more.",
    ],
  ])(
    "a choice of one's own names what is switched off: %j",
    (switchedOff, named) => {
      const found = productsFindings(
        products({
          onCount: 44 - switchedOff.length,
          preset: null,
          presetTitle: null,
          source: "saved",
          switchedOff: switchedOff,
        }),
        PUBLIC_URL,
      );

      expect(found.length).toBe(1);
      expect(found[0].level).toBe("note");
      expect(found[0].message).toBe(
        `Products: ${44 - switchedOff.length} of 44 on, set in the Admin Dashboard at https://oneuptime.example.com/admin/settings/products. ${named}`,
      );
    },
  );

  test("names SERVER_PRODUCTS held that OneUptime did not know are worth a look, with the names and the fix", () => {
    const found = productsFindings(
      products({ unknownNames: ["monitor", "statuspages"] }),
      PUBLIC_URL,
    );

    expect(found).toEqual([
      finding(
        "products-all-on",
        "ok",
        "Products: every product is switched on.",
      ),
      finding(
        "products-unknown-names",
        "warn",
        "SERVER_PRODUCTS in config.env names what OneUptime does not know, so it left them out: monitor, statuspages.",
        "Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run npm start. See https://oneuptime.com/docs/installation/docker-compose#run-only-what-you-need",
      ),
    ]);
  });

  test("one unknown name is said as one", () => {
    expect(
      productsFindings(products({ unknownNames: ["monitor"] }), PUBLIC_URL)[1]
        .message,
    ).toContain("so it left it out: monitor.");
  });

  test("once an admin saved the page, SERVER_PRODUCTS no longer applies, and what it got wrong is not said", () => {
    expect(
      productsFindings(
        Object.assign({}, MONITORING_ONLY, { unknownNames: ["monitor"] }),
        PUBLIC_URL,
      ).map((entry) => {
        return entry.level;
      }),
    ).toEqual(["note"]);
  });

  test("telemetry ingestion stopped is a note naming the products it turns off", () => {
    expect(
      productsFindings(
        products({
          isTelemetryIngestionStopped: true,
          offByIngestion: TELEMETRY_OFF,
        }),
        PUBLIC_URL,
      ),
    ).toEqual([
      finding(
        "products-all-on",
        "ok",
        "Products: every product is switched on.",
      ),
      finding(
        "telemetry-ingestion-stopped",
        "note",
        "Telemetry ingestion is stopped (DISABLE_TELEMETRY_INGESTION=true), so Logs, Metrics, Traces, Profiles and Exceptions are off for every project.",
      ),
    ]);
  });

  test("every telemetry product switched off while ingestion runs is a note with how to save memory", () => {
    const found = productsFindings(
      Object.assign({}, MONITORING_ONLY, {
        shouldSuggestStoppingIngestion: true,
      }),
      PUBLIC_URL,
    );

    expect(found[1]).toEqual(
      finding(
        "telemetry-ingestion-unneeded",
        "note",
        "Every telemetry product is switched off, but telemetry ingestion still runs. You can also stop it to save memory: set DISABLE_TELEMETRY_INGESTION=true in config.env, then run npm start.",
      ),
    );
  });

  test.each([
    ["an older server, which does not say", undefined],
    ["a server that could not read them", null],
    ["an answer that is no object", "everything"],
  ])("nothing is said for %s", (_label, value) => {
    expect(productsFindings(value, PUBLIC_URL)).toEqual([]);
  });

  test("npm run doctor prints the note on a healthy server, counts it as nothing, and exits 0", async () => {
    const answer = serverAnswer([], { products: MONITORING_ONLY });
    const result = await runDoctor({
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });

    expect(result.output).toBe(
      [
        "Checking this OneUptime:",
        "  • Products: Monitoring and status pages (5 of 44 on), set in the Admin Dashboard at https://oneuptime.example.com/admin/settings/products.",
        "",
        "Everything looks right.",
      ].join("\n"),
    );
    expect(result.code).toBe(0);
  });

  test("the note comes after what needs attention", async () => {
    const answer = serverAnswer([EMAIL_NOT_SET_UP], {
      products: products({ unknownNames: ["monitor"] }),
    });
    const result = await runDoctor({
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });
    const marks = result.output
      .split("\n")
      .filter((line) => {
        return /^ {2}[✗!•✓] /.test(line);
      })
      .map((line) => {
        return line.slice(2, 3);
      });

    expect(marks).toEqual(["✗", "!"]);
    expect(result.output).toContain("1 thing to fix, and 1 worth a look.");
  });

  test("after npm start, a note is not said: only what needs attention is", async () => {
    const answer = serverAnswer([], { products: MONITORING_ONLY });
    const result = await runDoctor({
      argv: ["--after-start"],
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });

    expect(result.output).not.toContain("Products:");
    expect(result.output).toBe("✓ Everything looks right.");
    expect(result.code).toBe(0);

    // Nor beside something that does need attention.
    const withProblem = serverAnswer([EMAIL_NOT_SET_UP], {
      products: MONITORING_ONLY,
    });
    const problem = await runDoctor({
      argv: ["--after-start"],
      network: {
        doctor: {
          status: 200,
          body: JSON.stringify(withProblem),
          json: withProblem,
        },
      },
    });

    expect(problem.output).toContain("What needs attention on this server:");
    expect(problem.output).toContain("✗ Email: Not set up yet");
    expect(problem.output).not.toContain("Products:");
  });

  test("--all says every product is on", async () => {
    const answer = serverAnswer([], { products: products() });
    const result = await runDoctor({
      argv: ["--all"],
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });

    expect(result.output).toContain(
      "  ✓ Products: every product is switched on.",
    );
  });
});

// OneUptime's services run no Node.js any more (#14756).
describe("a service that printed a Node.js heap out of memory, from the first line to the last", () => {
  test("npm run doctor names no heap to raise, whatever heap config.env still sets", async () => {
    const result = await runDoctor({
      config: healthyConfig(["GLOBAL_RUNNER_NODE_MAX_HEAP_MB=384"]),
      docker: {
        containers: SERVICES.map((service) => {
          return running(
            service,
            service === "global-runner" ? { State: "restarting" } : {},
          );
        }),
        logs: {
          "global-runner":
            "global-runner-1  | FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory\n",
        },
      },
    });

    expect(result.output).toContain(
      "The global-runner service keeps restarting, so it never stays up.",
    );
    expect(result.output).toContain(
      "Fix: Read the lines above. For more, run npm run logs -- global-runner.",
    );
    expect(result.output).not.toContain("GLOBAL_RUNNER_NODE_MAX_HEAP_MB");
  });
});

describe("HOST, from outside the containers", () => {
  test("HOST answering the server's proof is this OneUptime", () => {
    expect(
      addressFindings("https://oneuptime.example.com", { status: 200 }),
    ).toEqual([
      finding(
        "address-reaches",
        "ok",
        "https://oneuptime.example.com reaches this OneUptime.",
      ),
    ]);
  });

  test("HOST answering something else is another server or a proxy that does not pass requests on", () => {
    const found = addressFindings("https://oneuptime.example.com", {
      status: 404,
    })[0];

    expect(found.level).toBe("fix");
    expect(found.message).toContain(
      "answers (HTTP 404), but not as this OneUptime",
    );
    expect(found.fix).toContain("Point HOST's DNS record at this server");
  });

  test("HOST this server cannot open is worth a look, with the reason", () => {
    const found = addressFindings("https://oneuptime.example.com", {
      error: "ENOTFOUND",
    })[0];

    expect(found.level).toBe("warn");
    expect(found.message).toContain("(the name does not resolve)");
  });
});

/*
 * #7050: the server says how the doctor's request to HOST reached it - the
 * host name and whether it took it for HTTPS - so a proxy in front that does
 * not pass them on is named, with the fix for the proxies people run.
 */
describe("a proxy in front of OneUptime", () => {
  const PUBLIC_URL = "https://oneuptime.example.com";
  const reachedAs = (request) => {
    const json = { proof: "0123abcd.signature", request: request };

    return { status: 200, body: JSON.stringify(json), json: json };
  };

  test("that passes on the host name and HTTPS is one passing line", () => {
    expect(
      proxyFindings(
        PUBLIC_URL,
        "oneuptime.example.com",
        reachedAs({ host: "oneuptime.example.com", isHttps: true }),
      ),
    ).toEqual([
      finding(
        "proxy-passes-host",
        "ok",
        "Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.",
      ),
    ]);
  });

  test.each([
    ["the proxy's upstream address", "127.0.0.1"],
    ["the proxy's own name for OneUptime", "oneuptime-upstream"],
    ["another site's name", "status.example.org"],
  ])(
    "that sends %s instead of the host name is something to fix: HOST's visitors are served as a status page's domain",
    (_label, seenHost) => {
      const found = proxyFindings(
        PUBLIC_URL,
        "oneuptime.example.com",
        reachedAs({ host: seenHost, isHttps: true }),
      );

      expect(found.length).toBe(1);
      expect(found[0].level).toBe("fix");
      expect(found[0].message).toBe(
        `A proxy in front of OneUptime changes the host name: a request to https://oneuptime.example.com reached OneUptime as ${seenHost}, so people who open https://oneuptime.example.com get "OneUptime is not set up for this address", and signing in fails.`,
      );
      expect(found[0].fix).toContain("proxy_set_header Host $host;");
      expect(found[0].fix).toContain("ProxyPreserveHost On");
      expect(found[0].fix).toContain(
        "https://oneuptime.com/docs/installation/docker-compose#use-your-own-reverse-proxy",
      );
    },
  );

  test.each(["localhost", "ingress"])(
    "that sends %s, a name OneUptime's ingress still serves the dashboard on, is worth a look: custom domains cannot work through it",
    (seenHost) => {
      const found = proxyFindings(
        PUBLIC_URL,
        "oneuptime.example.com",
        reachedAs({ host: seenHost, isHttps: true }),
      );

      expect(found.length).toBe(1);
      expect(found[0].level).toBe("warn");
      expect(found[0].message).toContain(`reached OneUptime as ${seenHost}.`);
      expect(found[0].message).toContain(
        "status pages and dashboards on their own domains cannot be served through this proxy",
      );
    },
  );

  test("that sends no host name OneUptime can read is something to fix", () => {
    const found = proxyFindings(
      PUBLIC_URL,
      "oneuptime.example.com",
      reachedAs({ host: null, isHttps: true }),
    );

    expect(found[0].level).toBe("fix");
    expect(found[0].message).toContain(
      "reached OneUptime with no host name it could read",
    );
  });

  test.each([
    [
      "with a port in HOST",
      "oneuptime.example.com:8443",
      "oneuptime.example.com",
    ],
    ["in other capitals", "OneUptime.Example.com", "oneuptime.example.com"],
    ["with a trailing dot", "oneuptime.example.com.", "oneuptime.example.com"],
    ["an IPv6 address in brackets", "[2001:db8::1]:8443", "[2001:db8::1]"],
    [
      "an IPv6 address the server names without them",
      "[2001:db8::1]",
      "2001:db8::1",
    ],
  ])(
    "the same host name %s is the host name passed on",
    (_label, host, seenHost) => {
      expect(
        proxyFindings(
          PUBLIC_URL,
          host,
          reachedAs({ host: seenHost, isHttps: true }),
        ).map((entry) => {
          return entry.level;
        }),
      ).toEqual(["ok"]);
    },
  );

  test("that ends TLS and drops X-Forwarded-Proto is worth a look, with what goes wrong and the fix", () => {
    const found = proxyFindings(
      PUBLIC_URL,
      "oneuptime.example.com",
      reachedAs({ host: "oneuptime.example.com", isHttps: false }),
    );

    expect(found.length).toBe(1);
    expect(found[0].level).toBe("warn");
    expect(found[0].message).toBe(
      "A proxy in front of OneUptime drops X-Forwarded-Proto: OneUptime took an HTTPS request to https://oneuptime.example.com for plain HTTP. Links it writes for status pages start with http://, the sign-in cookies of status pages and dashboards on custom domains are not kept on HTTPS, and Twilio's calls to incoming call policies are refused.",
    );
    expect(found[0].fix).toContain("X-Forwarded-Proto: https");
    expect(found[0].fix).toContain(
      "proxy_set_header X-Forwarded-Proto $scheme;",
    );
    expect(found[0].fix).toContain("Caddy, Traefik and cloud load balancers");
  });

  test("both at once are both said, the host name first", () => {
    expect(
      proxyFindings(
        PUBLIC_URL,
        "oneuptime.example.com",
        reachedAs({ host: "127.0.0.1", isHttps: false }),
      ).map((entry) => {
        return entry.level;
      }),
    ).toEqual(["fix", "warn"]);
  });

  test("over plain HTTP, the scheme is not asked about", () => {
    expect(
      proxyFindings(
        "http://oneuptime.example.com",
        "oneuptime.example.com",
        reachedAs({ host: "oneuptime.example.com", isHttps: false }),
      ),
    ).toEqual([
      finding(
        "proxy-passes-host",
        "ok",
        "Requests to http://oneuptime.example.com reach OneUptime with their host name.",
      ),
    ]);
  });

  test.each([
    [
      "HOST did not reach this OneUptime",
      { status: 404, body: "", json: null },
    ],
    ["no answer", { error: "ETIMEDOUT" }],
    [
      "an older server, which does not say how the request arrived",
      { status: 200, body: "{}", json: { proof: "0123abcd.signature" } },
    ],
    ["an answer that is no JSON", { status: 200, body: "OK", json: null }],
  ])("nothing is said when %s", (_label, response) => {
    expect(
      proxyFindings(PUBLIC_URL, "oneuptime.example.com", response),
    ).toEqual([]);
  });
});

describe("the certificate, when PROVISION_SSL is on", () => {
  test("issued and far from expiry: who issued it and until when", () => {
    expect(
      certificateFindings("oneuptime.example.com", VALID_CERTIFICATE, NOW, []),
    ).toEqual([
      finding(
        "certificate-valid",
        "ok",
        "The certificate for oneuptime.example.com, from Let's Encrypt, is valid until 2027-02-10.",
      ),
    ]);
  });

  test("not issued: the reason from the app's log, and what Let's Encrypt needs", () => {
    const found = certificateFindings(
      "oneuptime.example.com",
      {
        authorized: false,
        authorizationError: "DEPTH_ZERO_SELF_SIGNED_CERT",
        validTo: "Feb 10 10:00:00 2027 GMT",
      },
      NOW,
      ["CoreSSL:EnsurePrimaryHostCertificate: DNS problem: NXDOMAIN"],
    )[0];

    expect(found.level).toBe("fix");
    expect(found.message).toContain("is not issued yet");
    expect(found.message).toContain("DEPTH_ZERO_SELF_SIGNED_CERT");
    expect(found.message).toContain("The app's last lines about it:");
    expect(found.details).toEqual([
      "CoreSSL:EnsurePrimaryHostCertificate: DNS problem: NXDOMAIN",
    ]);
    expect(found.fix).toContain("port 80 is open to the internet");
  });

  test("not issued, for a reason the app's CoreSSL line gives (#12969): the line, and a fix that points at it", () => {
    const line =
      'CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com: Let\'s Encrypt refused the certificate for oneuptime.example.com: CAA record for example.com prevents issuance. Add letsencrypt.org to that CAA record (0 issue "letsencrypt.org"), or remove the record.';

    const found = certificateFindings(
      "oneuptime.example.com",
      {
        authorized: false,
        authorizationError: "DEPTH_ZERO_SELF_SIGNED_CERT",
        validTo: "Feb 10 10:00:00 2027 GMT",
      },
      NOW,
      [line],
    )[0];

    expect(found.level).toBe("fix");
    expect(found.details).toEqual([line]);
    expect(linesOf(found).join("\n")).toContain(
      "CAA record for example.com prevents issuance",
    );
    expect(found.fix).toContain("CoreSSL line above");
    expect(found.fix).not.toContain("port 80");
  });

  test("coreSslReasonOf reads the reason on the app's last CoreSSL failure line, and nothing else", () => {
    expect(
      coreSslReasonOf([
        "CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com: Let's Encrypt refused the certificate for oneuptime.example.com: DNS problem: NXDOMAIN.",
        "CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com:8443: OneUptime could not reach Let's Encrypt.",
      ]),
    ).toBe("OneUptime could not reach Let's Encrypt.");
    expect(
      coreSslReasonOf([
        "CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com.",
        "ServerException: No lets encrypt account key found in environment variables.",
      ]),
    ).toBeNull();
    expect(
      coreSslReasonOf([
        "Error ordering certificate for domain: oneuptime.example.com: failed to provision SSL for x: y",
      ]),
    ).toBeNull();
    expect(coreSslReasonOf([])).toBeNull();
    expect(coreSslReasonOf(undefined)).toBeNull();
  });

  test("no HTTPS at all is something to fix", () => {
    const found = certificateFindings(
      "oneuptime.example.com",
      { error: "ECONNREFUSED" },
      NOW,
      [],
    )[0];

    expect(found.level).toBe("fix");
    expect(found.message).toContain("does not answer over HTTPS on port 443");
  });

  test(`expiring within ${CERTIFICATE_WARN_DAYS} days is worth a look; expired is something to fix`, () => {
    const soon = certificateFindings(
      "oneuptime.example.com",
      Object.assign({}, VALID_CERTIFICATE, {
        validTo: "Nov 20 10:00:00 2026 GMT",
      }),
      NOW,
      [],
    )[0];
    const expired = certificateFindings(
      "oneuptime.example.com",
      Object.assign({}, VALID_CERTIFICATE, {
        validTo: "Nov 01 10:00:00 2026 GMT",
      }),
      NOW,
      [],
    )[0];

    expect(soon.level).toBe("warn");
    expect(soon.message).toContain("expires on 2026-11-20, in 8 days");
    expect(expired.level).toBe("fix");
    expect(expired.message).toContain("expired on 2026-11-01");
  });

  /*
   * An ACME server of your own may issue HOST's certificate for a day
   * (step-ca's default, #12984): it expires soon in the same share of its
   * life as a 90-day one does in two weeks, not all its life.
   */
  test("a certificate that lives a day expires soon only in the last share of its life", () => {
    const hoursFromNow = (hours) => {
      return new Date(NOW.getTime() + hours * 60 * 60 * 1000).toUTCString();
    };
    const dayLong = (hoursLeft) => {
      return certificateFindings(
        "oneuptime.example.com",
        Object.assign({}, VALID_CERTIFICATE, {
          issuer: "Smallstep",
          validFrom: hoursFromNow(hoursLeft - 24),
          validTo: hoursFromNow(hoursLeft),
        }),
        NOW,
        [],
      )[0];
    };

    expect(dayLong(12).level).toBe("ok");
    expect(dayLong(3).level).toBe("warn");
    expect(dayLong(3).message).toContain(
      "in 3 hours, and has not been renewed yet",
    );
  });

  /*
   * PROVISION_SSL as the app (EnvironmentConfig's ProvisionSsl) and the
   * ingress (run.sh) read it: "true" alone. The doctor took yes, 1 and on
   * as well, asked HOST for a certificate neither of them serves, and
   * reported "PROVISION_SSL=true, but ... does not answer over HTTPS".
   */
  test.each(["yes", "1", "on", "TRUE", "True"])(
    "PROVISION_SSL=%s, which OneUptime reads as off, asks for no certificate",
    async (value) => {
      const result = await runDoctor({
        config: healthyConfig([`PROVISION_SSL=${value}`]),
        certificate: { error: "ECONNREFUSED" },
      });

      expect(result.certificates).toEqual([]);
      expect(result.output).not.toContain("does not answer over HTTPS");
      expect(result.output).toContain(
        `PROVISION_SSL in config.env is ${value}, which OneUptime reads as false`,
      );
      expect(result.code).toBe(0);
    },
  );

  test.each(["true", " true ", '"true"'])(
    "PROVISION_SSL=%s asks HOST for its certificate on port 443",
    async (value) => {
      const result = await runDoctor({
        config: healthyConfig([`PROVISION_SSL=${value}`]),
      });

      expect(result.certificates).toEqual(["oneuptime.example.com:443"]);
      // Against the public certificate authorities alone.
      expect(result.trustedCas).toEqual([null]);
    },
  );

  /*
   * An ACME server of your own issues HOST's certificate (#12984): browsers
   * on your devices trust it, and so does the doctor, through
   * TRUSTED_CA_CERTIFICATES_FILE, which the app trusts the ACME server by.
   */
  test("checks HOST's certificate against TRUSTED_CA_CERTIFICATES_FILE's certificate authorities too", async () => {
    const pem =
      "-----BEGIN CERTIFICATE-----\nTUlJ\n-----END CERTIFICATE-----\n";
    const result = await runDoctor({
      config: healthyConfig([
        "PROVISION_SSL=true",
        "TRUSTED_CA_CERTIFICATES_FILE=./ca-certificates.pem",
      ]),
      files: { "ca-certificates.pem": pem },
    });

    expect(result.certificates).toEqual(["oneuptime.example.com:443"]);
    expect(result.trustedCas).toEqual([pem]);
  });

  test("from an ACME server of your own, or over DNS: the fix says who checks HOST's name, and how (#12984)", () => {
    const fixWith = (acme, sslLog) => {
      return certificateFindings(
        "oneuptime.example.com",
        {
          authorized: false,
          authorizationError: "DEPTH_ZERO_SELF_SIGNED_CERT",
          validTo: "Feb 10 10:00:00 2027 GMT",
        },
        NOW,
        sslLog || [],
        acme,
      )[0].fix;
    };
    const ownServer = {
      directoryUrl: "https://ca.example.internal/acme/acme/directory",
    };

    expect(fixWith(ownServer)).toBe(
      "Check that HOST's DNS record points at this server and port 80 is open to the ACME server, so the ACME server can check the domain.",
    );
    expect(fixWith({ dnsProvider: "cloudflare" })).toBe(
      "Check that the ACME_DNS_ settings in config.env may add TXT records to HOST's zone through Cloudflare, so Let's Encrypt can check the domain over DNS.",
    );
    expect(
      fixWith(Object.assign({ dnsProvider: "route53" }, ownServer)),
    ).toContain("so the ACME server can check the domain over DNS.");
    expect(
      fixWith(ownServer, [
        "CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com: The ACME server at ca.example.internal refused the order.",
      ]),
    ).toBe(
      "Do what the app's last CoreSSL line above says: it gives the order's own reason, and the next step.",
    );
    // Neither set, or empty: Let's Encrypt, on port 80, as before.
    expect(fixWith({ directoryUrl: "", dnsProvider: "" })).toBe(
      "Check that HOST's DNS record points at this server and port 80 is open to the internet, so Let's Encrypt can check the domain.",
    );
  });
});

/*
 * #9973: NGINX_HTTP2=off turns HTTP/2 off for HOST on the ingress, for when
 * nginx fixes a vulnerability in HTTP/2 and OneUptime cannot be upgraded yet
 * (#9846). It lasts through restarts and upgrades until it is set back, and
 * OTLP over gRPC to HOST is refused meanwhile, so the doctor reminds of it -
 * a note, no fault - and so does npm start. Only with PROVISION_SSL=true:
 * otherwise the ingress serves no HTTPS for HOST, and the setting changes
 * nothing. The setting is read as the ingress's envsubst-on-templates.sh
 * reads it, and the tests hold the two to each other.
 */
const ENVSUBST_SCRIPT = path.join(
  REPO_ROOT,
  "packages",
  "Nginx",
  "envsubst-on-templates.sh",
);
const WITH_CONFIG = path.join(REPO_ROOT, "Scripts", "Install", "WithConfig.sh");

// Every way to write off that the ingress takes: off, false, no and 0, in any case and with whitespace anywhere.
const HTTP2_OFF = [
  "off",
  "OFF",
  "Off",
  "oFf",
  "false",
  "FALSE",
  "False",
  "no",
  "NO",
  "No",
  "0",
  " off ",
  "\toff\t",
  "o f f",
  "F A L S E",
];
// And every way to keep it on: on, true, yes, 1, or nothing.
const HTTP2_ON = [
  "",
  "on",
  "ON",
  "On",
  "true",
  "TRUE",
  "yes",
  "YES",
  "1",
  " on ",
];
// Anything else, which the ingress reads as on, and warns of in its log.
const HTTP2_UNKNOWN = [
  "disabled",
  "offf",
  "2",
  "off;",
  "off; listen 1234",
  "nope",
  "-",
  // A space beyond ASCII is no space to the ingress's tr.
  "off ",
];

/*
 * What the ingress's own script makes of NGINX_HTTP2: "off", "on" or
 * "unknown", from what it logs. Without PROVISION_SSL, so it needs no
 * certificate: it says that off changes nothing, and warns of an unknown
 * value. `config`, when given, is a config.env, run through WithConfig.sh
 * as npm start hands it to Compose.
 */
const ingressReadsHttp2 = (value, config) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "doctor-http2-"));

  try {
    const env = {
      PATH: process.env.PATH,
      HOST: "oneuptime.example.com",
      // Nothing to render: the script returns before it writes a file.
      NGINX_ENVSUBST_TEMPLATE_DIR: path.join(directory, "no-templates"),
    };
    let command = ["sh", [ENVSUBST_SCRIPT]];

    if (config === undefined) {
      env.NGINX_HTTP2 = value;
    } else {
      fs.writeFileSync(path.join(directory, "config.env"), config);
      command = ["sh", [WITH_CONFIG, "sh", ENVSUBST_SCRIPT]];
    }

    const result = spawnSync(command[0], command[1], {
      cwd: directory,
      env: env,
      encoding: "utf8",
    });

    expect({ status: result.status, stderr: result.stderr }).toEqual({
      status: 0,
      stderr: "",
    });

    if (result.stdout.includes("NGINX_HTTP2 is off, which changes nothing")) {
      return "off";
    }

    if (result.stdout.includes("WARNING: NGINX_HTTP2 is")) {
      return "unknown";
    }

    return "on";
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

describe("HTTP/2 turned off for HOST (#9973)", () => {
  const REMINDER =
    "HTTP/2 is off for oneuptime.example.com (NGINX_HTTP2=off in config.env), so OTLP over gRPC to it is refused. Restarts and upgrades keep it off: once OneUptime's ingress runs a fixed nginx, set NGINX_HTTP2=on and run npm start.";

  const http2With = (lines) => {
    return http2Findings(settingsOf(lines));
  };

  describe("NGINX_HTTP2, read as the ingress reads it", () => {
    test.each(HTTP2_OFF)("%j is off", (value) => {
      expect(http2SettingOf(value)).toBe("off");
    });

    test.each(HTTP2_ON)("%j is on", (value) => {
      expect(http2SettingOf(value)).toBe("on");
    });

    test("no setting at all is on, as Compose hands the ingress on for it", () => {
      expect(http2SettingOf(undefined)).toBe("on");
      expect(http2SettingOf(null)).toBe("on");
    });

    test.each(HTTP2_UNKNOWN)(
      "%j is neither, which keeps HTTP/2 on",
      (value) => {
        expect(http2SettingOf(value)).toBe("unknown");
      },
    );

    test.each(HTTP2_OFF.concat(HTTP2_ON, HTTP2_UNKNOWN))(
      "the ingress's envsubst-on-templates.sh reads %j the same way",
      (value) => {
        expect(ingressReadsHttp2(value)).toBe(http2SettingOf(value));
      },
    );

    /*
     * From config.env, the doctor reads a line as readSettings does, and
     * npm start hands Compose what WithConfig.sh makes of it: quotes and
     * the spaces around the value go, the rest stays.
     */
    test.each([
      "NGINX_HTTP2=off",
      'NGINX_HTTP2="off"',
      "NGINX_HTTP2='FALSE'",
      'NGINX_HTTP2=" Off "',
      "  NGINX_HTTP2 = no  ",
      "NGINX_HTTP2=0",
      "NGINX_HTTP2=on",
      'NGINX_HTTP2=""',
      "NGINX_HTTP2=",
      "NGINX_HTTP2=disabled",
      'NGINX_HTTP2="off; listen 1234"',
    ])(
      "the line %j in config.env reaches the ingress as the doctor reads it",
      (line) => {
        const config = `HOST=oneuptime.example.com\n${line}\n`;

        expect(ingressReadsHttp2(undefined, config)).toBe(
          http2SettingOf(readSettings(config).get("NGINX_HTTP2")),
        );
      },
    );
  });

  test.each(HTTP2_OFF)(
    "NGINX_HTTP2=%j with PROVISION_SSL=true is a reminder: a note, no fault",
    (value) => {
      const found = http2With([
        "HOST=oneuptime.example.com",
        "PROVISION_SSL=true",
        `NGINX_HTTP2=${value}`,
      ]);
      const written = value.trim();

      expect(found).toEqual([
        reminder(
          "http2-off",
          REMINDER.replace("NGINX_HTTP2=off in", `NGINX_HTTP2=${written} in`),
        ),
      ]);
      expect(found[0]).toEqual(
        expect.objectContaining({ level: "note", isReminder: true, fix: null }),
      );
    },
  );

  test("the reminder names the host without its port, and the brackets of an IPv6 one", () => {
    expect(
      http2With([
        "HOST=oneuptime.example.com:8443",
        "PROVISION_SSL=true",
        "NGINX_HTTP2=off",
      ])[0].message,
    ).toBe(REMINDER);
    expect(
      http2With([
        "HOST=[2001:db8::1]:8443",
        "PROVISION_SSL=true",
        "NGINX_HTTP2=off",
      ])[0].message,
    ).toContain(
      "HTTP/2 is off for [2001:db8::1] (NGINX_HTTP2=off in config.env)",
    );
  });

  test.each(HTTP2_ON)(
    "NGINX_HTTP2=%j with PROVISION_SSL=true says nothing",
    (value) => {
      expect(
        http2With([
          "HOST=oneuptime.example.com",
          "PROVISION_SSL=true",
          `NGINX_HTTP2=${value}`,
        ]),
      ).toEqual([]);
    },
  );

  // No HOST, no certificate to serve it by: the ingress serves no HTTPS, and HOST's own check says so.
  test("without a HOST, off says nothing", () => {
    for (const host of [[], ["HOST="], ["HOST=  "]]) {
      expect(
        http2With(["PROVISION_SSL=true", "NGINX_HTTP2=off"].concat(host)),
      ).toEqual([]);
    }
  });

  test("a config.env without NGINX_HTTP2, from before the setting, says nothing", () => {
    expect(
      http2With(["HOST=oneuptime.example.com", "PROVISION_SSL=true"]),
    ).toEqual([]);
  });

  /*
   * Without PROVISION_SSL the ingress serves no HTTPS for HOST and speaks
   * HTTP/1.1 alone: off changes nothing, and neither does a typo.
   */
  test.each([
    ["PROVISION_SSL=false", ["PROVISION_SSL=false"]],
    ["PROVISION_SSL empty", ["PROVISION_SSL="]],
    ["no PROVISION_SSL at all", []],
    ["PROVISION_SSL=yes, which OneUptime reads as off", ["PROVISION_SSL=yes"]],
    [
      "PROVISION_SSL=TRUE, which OneUptime reads as off",
      ["PROVISION_SSL=TRUE"],
    ],
    ["PROVISION_SSL=1, which OneUptime reads as off", ["PROVISION_SSL=1"]],
  ])(
    "with %s, NGINX_HTTP2=off and an unknown value say nothing",
    (_label, ssl) => {
      for (const value of ["off", "FALSE", "0", "disabled"]) {
        expect(
          http2With(
            ["HOST=oneuptime.example.com", `NGINX_HTTP2=${value}`].concat(ssl),
          ),
        ).toEqual([]);
      }
    },
  );

  test.each(
    HTTP2_UNKNOWN.filter((value) => {
      return value.trim() === value;
    }),
  )(
    "NGINX_HTTP2=%j with PROVISION_SSL=true is worth a look: HTTP/2 stays on, which whoever wrote it did not mean",
    (value) => {
      expect(
        http2With([
          "HOST=oneuptime.example.com",
          "PROVISION_SSL=true",
          `NGINX_HTTP2=${value}`,
        ]),
      ).toEqual([
        finding(
          "http2-setting-unknown",
          "warn",
          `NGINX_HTTP2 in config.env is ${value}, which the ingress reads as neither on nor off, so HTTP/2 stays on for oneuptime.example.com.`,
          "To turn it off, set NGINX_HTTP2=off, then run npm start. To keep it on, set NGINX_HTTP2=on.",
        ),
      ]);
    },
  );

  test("config.env's checks include it", () => {
    expect(
      configFindings(
        settingsOf(healthyConfig(["NGINX_HTTP2=off"]).split("\n")),
        {},
      ),
    ).toEqual([reminder("http2-off", REMINDER)]);
  });

  test("config.example.env ships it on, so a new install is reminded of nothing", () => {
    const template = readSettings(TEMPLATE);

    expect(template.get("NGINX_HTTP2")).toBe("on");
    expect(
      http2Findings(
        new Map(
          Array.from(template.entries()).concat([
            ["HOST", "oneuptime.example.com"],
            ["PROVISION_SSL", "true"],
          ]),
        ),
      ),
    ).toEqual([]);
  });

  test("the hardening guide sets it back with the line the reminder gives", () => {
    const guide = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages/App/FeatureSet/Docs/Content/en/self-hosted/hardening.md",
      ),
      "utf8",
    );

    expect(guide).toContain("Until you set it back: `NGINX_HTTP2=on`");
    expect(guide).toContain("set it back once your gateway runs a fixed nginx");
    expect(REMINDER).toContain("set NGINX_HTTP2=on and run npm start");
  });

  test("npm run doctor says it on a healthy server, counts it as nothing, and exits 0", async () => {
    const result = await runDoctor({
      config: healthyConfig(["NGINX_HTTP2=off"]),
    });

    expect(result.output).toBe(
      [
        "Checking this OneUptime:",
        `  • ${REMINDER}`,
        "",
        "Everything looks right.",
      ].join("\n"),
    );
    expect(result.code).toBe(0);
  });

  test("after npm start it is said too, under the one line a healthy server gets", async () => {
    const result = await runDoctor({
      argv: ["--after-start"],
      config: healthyConfig(["NGINX_HTTP2=off"]),
    });

    expect(result.output).toBe(
      ["✓ Everything looks right.", `  • ${REMINDER}`].join("\n"),
    );
    expect(result.code).toBe(0);
  });

  test("after npm start, beside what needs attention, it comes after it and is not counted", async () => {
    const answer = serverAnswer([EMAIL_NOT_SET_UP], {
      products: MONITORING_ONLY,
    });
    const result = await runDoctor({
      argv: ["--after-start"],
      config: healthyConfig(["NGINX_HTTP2=off"]),
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });
    const marks = result.output
      .split("\n")
      .filter((line) => {
        return /^ {2}[✗!•✓] /.test(line);
      })
      .map((line) => {
        return line.slice(2, 3);
      });

    expect(result.output.split("\n")[0]).toBe(
      "What needs attention on this server:",
    );
    expect(marks).toEqual(["✗", "•"]);
    expect(result.output).toContain(`  • ${REMINDER}`);
    // The products switched off are still no reminder: npm start leaves them out.
    expect(result.output).not.toContain("Products:");
    expect(result.output).toContain("1 thing to fix.");
    expect(result.code).toBe(0);
  });

  test("after npm start, the other notes stay unsaid beside it", async () => {
    const answer = serverAnswer([], { products: MONITORING_ONLY });
    const result = await runDoctor({
      argv: ["--after-start"],
      config: healthyConfig(["NGINX_HTTP2=off"]),
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });

    expect(result.output).toBe(
      ["✓ Everything looks right.", `  • ${REMINDER}`].join("\n"),
    );

    // While npm run doctor says both.
    const doctor = await runDoctor({
      config: healthyConfig(["NGINX_HTTP2=off"]),
      network: {
        doctor: { status: 200, body: JSON.stringify(answer), json: answer },
      },
    });

    expect(doctor.output).toContain(`  • ${REMINDER}`);
    expect(doctor.output).toContain(
      "  • Products: Monitoring and status pages",
    );
  });

  test("an unknown value after npm start is worth a look, with its fix", async () => {
    const result = await runDoctor({
      argv: ["--after-start"],
      config: healthyConfig(["NGINX_HTTP2=disabled"]),
    });

    expect(result.output).toContain(
      "! NGINX_HTTP2 in config.env is disabled, which the ingress reads as neither on nor off, so HTTP/2 stays on for oneuptime.example.com.",
    );
    expect(result.output).toContain(
      "Fix: To turn it off, set NGINX_HTTP2=off, then run npm start.",
    );
    expect(result.output).toContain("Nothing to fix. 1 thing worth a look.");
    expect(result.code).toBe(0);
  });

  test("with PROVISION_SSL off, npm start and npm run doctor say nothing of it", async () => {
    for (const argv of [[], ["--after-start"]]) {
      const result = await runDoctor({
        argv: argv,
        config: healthyConfig([
          "HTTP_PROTOCOL=http",
          "PROVISION_SSL=false",
          "NGINX_HTTP2=off",
        ]),
      });

      expect(result.output).not.toContain("HTTP/2");
      expect(result.output).toContain("Everything looks right.");
    }
  });

  /*
   * The script itself, as npm start ends: nothing answers at the ingress
   * here (port 1), so the doctor says so, and the reminder follows it. HOST
   * is localhost, so that it asks no name on the network for a certificate.
   */
  test("the real script, run as npm start runs it, prints the reminder after what needs attention", () => {
    const directory = workspace(
      healthyConfig([
        "HOST=localhost",
        "NGINX_HTTP2=off",
        "ONEUPTIME_HTTP_PORT=127.0.0.1:1",
      ]),
    );

    try {
      const result = spawnSync(
        process.execPath,
        [
          path.join(REPO_ROOT, "Scripts", "Install", "Doctor.js"),
          "--after-start",
        ],
        {
          cwd: directory,
          env: { PATH: process.env.PATH, HOME: directory },
          encoding: "utf8",
          timeout: 60 * 1000,
        },
      );
      const lines = result.stdout.split("\n");

      expect(result.status).toBe(0);
      expect(lines[0]).toBe("What needs attention on this server:");
      expect(result.stdout).toContain(
        "✗ OneUptime does not answer at http://127.0.0.1:1 on this server (connection refused)",
      );
      expect(result.stdout).toContain(
        "  • HTTP/2 is off for localhost (NGINX_HTTP2=off in config.env), so OTLP over gRPC to it is refused.",
      );
      expect(
        lines.findIndex((line) => {
          return line.startsWith("  • HTTP/2 is off");
        }),
      ).toBeGreaterThan(
        lines.findIndex((line) => {
          return line.startsWith("  ✗ OneUptime does not answer");
        }),
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

describe("disk", () => {
  test("plenty free is a passing line", () => {
    expect(diskFindings(200 * 1000 * 1000 * 1000, "/var/lib/docker")).toEqual([
      finding("disk-ok", "ok", "200 GB free for Docker's images and data."),
    ]);
  });

  test("short of room is worth a look; nearly full is something to fix", () => {
    const short = diskFindings(10 * 1000 * 1000 * 1000, "/var/lib/docker")[0];
    const full = diskFindings(
      MINIMUM_FREE_DISK_TO_RUN_BYTES - 1,
      "/var/lib/docker",
    )[0];

    expect(short.level).toBe("warn");
    expect(full.level).toBe("fix");
    expect(full.message).toContain("is nearly full");
    expect(full.fix).toContain("npm run cleanup");
  });

  /*
   * #12825: `docker system prune` without -a removes only the images no tag
   * names, so earlier OneUptime versions' images, which fill the disk after
   * updates, stayed. #12845: with -a it, and docker image prune -a, remove
   * every other project's unused images too. The fix is npm run cleanup,
   * which removes the images of earlier OneUptime releases no container
   * uses, and never a volume.
   */
  test("nearly full: the fix removes the images of earlier releases no container uses, of this install alone, and never a volume", () => {
    const full = diskFindings(
      MINIMUM_FREE_DISK_TO_RUN_BYTES - 1,
      "/var/lib/docker",
    )[0];

    expect(full.fix).toContain(
      "npm run cleanup removes the images of earlier OneUptime releases that no container uses, and nothing of another project on this server.",
    );
    expect(full.fix).not.toContain("prune");
    expect(full.fix).toContain(
      "Never remove a volume: OneUptime keeps its data in its volumes.",
    );
  });

  test("a disk it cannot measure says nothing", () => {
    expect(diskFindings(null, "/var/lib/docker")).toEqual([]);
  });

  test("less than a fifth of its disk free is worth a look, with the guide's section on a larger disk (#12919)", () => {
    const gigabytes = 1000 * 1000 * 1000;

    expect(
      diskFindings(60 * gigabytes, "/var/lib/docker", 400 * gigabytes),
    ).toEqual([
      finding(
        "disk-share-low",
        "warn",
        `Only 60 GB free at /var/lib/docker, 15% of its disk, where Docker keeps its images and data. OneUptime's databases grow with your data: free up space or give them a larger disk (${DATA_DISK_URL}), or OneUptime may stop when the disk fills.`,
      ),
    ]);
    expect(
      diskFindings(80 * gigabytes, "/var/lib/docker", 400 * gigabytes),
    ).toEqual([
      finding("disk-ok", "ok", "80 GB free for Docker's images and data."),
    ]);
  });

  test("npm run doctor reads the size of the disk with what is free on it (#12919)", async () => {
    // 60 GB free on the fake df's disk of 512 GB: 11%.
    const result = await runDoctor({
      docker: { free: 60 * 1000 * 1000 * 1000 },
    });

    expect(result.output).toContain(
      "  ! Only 60 GB free at /var/lib/docker, 11% of its disk, where Docker keeps its images and data.",
    );
  });
});

describe("the disk each database's volume is on, read inside its container (#12825)", () => {
  const LOW = "1500000";
  const dfSaid = (filesystem, totalKilobytes, freeKilobytes) => {
    return {
      status: 0,
      stdout: `Filesystem     1024-blocks      Used Available Capacity Mounted on\n${filesystem} ${totalKilobytes} 0 ${freeKilobytes} 50% /var/lib/postgresql/data\n`,
      stderr: "",
    };
  };
  const DOCKER_DESKTOP = {
    status: 1,
    stdout: "",
    stderr: "df: /var/lib/docker: No such file or directory",
  };
  const allVolumesOn = (result) => {
    return { postgres: result, clickhouse: result, valkey: result };
  };

  test("on Docker Desktop, whose disk this computer cannot read, the disk its volumes are on is read inside the databases", async () => {
    const result = await runDoctor({
      argv: ["--all"],
      docker: {
        rootDf: DOCKER_DESKTOP,
        volumeDisks: allVolumesOn(dfSaid("/dev/vda1", "61255492", "41000000")),
      },
    });

    expect(result.code).toBe(0);
    expect(result.output).toContain(
      "  ✓ 42 GB free on the disk the postgres, clickhouse and valkey volumes are on.",
    );
    expect(result.output).not.toContain("Free disk could not be checked");
  });

  test("on Docker Desktop, a nearly full disk is something to fix, with where Docker Desktop sets its size", async () => {
    const result = await runDoctor({
      docker: {
        rootDf: DOCKER_DESKTOP,
        volumeDisks: allVolumesOn(dfSaid("/dev/vda1", "61255492", LOW)),
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      [
        "  ✗ The disk the postgres, clickhouse and valkey volumes are on is nearly full: 1536 MB free. The databases stop when it fills.",
        `      Fix: ${FREE_DISK_FIX} On Docker Desktop, Settings > Resources sets how much disk Docker may use.`,
      ].join("\n"),
    );
  });

  test("on Docker Desktop with no database running to read it from, it says it could not check", async () => {
    const result = await runDoctor({
      docker: {
        rootDf: DOCKER_DESKTOP,
        containers: SERVICES.filter((service) => {
          return ["postgres", "clickhouse", "valkey"].indexOf(service) === -1;
        }).map((service) => {
          return running(service);
        }),
      },
    });

    expect(result.output).toContain(
      "  • Free disk could not be checked: Docker keeps its images and data at /var/lib/docker this computer cannot read, as Docker Desktop does inside its virtual machine, and no OneUptime database runs to read it from. On Docker Desktop, Settings > Resources shows how much disk Docker may use.",
    );
    expect(
      result.docker.calls.filter((call) => {
        return call.indexOf(" df -Pk ") !== -1;
      }),
    ).toEqual([]);
  });

  test("a volume on another disk, such as a bind mount, is checked as Docker's own disk is", async () => {
    const result = await runDoctor({
      docker: {
        volumeDisks: { postgres: dfSaid("/dev/sdb1", "103081248", LOW) },
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      [
        "  ✗ The disk the postgres volume is on is nearly full: 1536 MB free. The databases stop when it fills.",
        `      Fix: ${FREE_DISK_FIX}`,
      ].join("\n"),
    );
    // The disk at Docker's root has room, and is not said twice.
    expect(result.output).not.toContain("/var/lib/docker");
  });

  test("volumes on Docker's own disk are not said again, and a database df cannot answer in is left out", async () => {
    const result = await runDoctor({
      argv: ["--all"],
      docker: {
        volumeDisks: {
          valkey: { status: 1, stdout: "", stderr: "df: not found" },
        },
      },
    });

    expect(result.code).toBe(0);
    expect(result.output).toContain(
      "  ✓ 200 GB free for Docker's images and data.",
    );
    expect(result.output).not.toContain("volume is on");
    expect(result.output).not.toContain("volumes are on");
    expect(result.output).not.toContain("Free disk could not be checked");
  });
});

describe("the output", () => {
  test("the summary line: all right, things to fix, worth a look, singular and plural", () => {
    const fix = finding("fix", "x");
    const warn = finding("warn", "y");
    const ok = finding("ok", "z");

    expect(summaryOf([ok])).toBe("Everything looks right.");
    expect(summaryOf([fix, ok])).toBe("1 thing to fix.");
    expect(summaryOf([fix, fix, fix])).toBe("3 things to fix.");
    expect(summaryOf([fix, fix, warn])).toBe(
      "2 things to fix, and 1 worth a look.",
    );
    expect(summaryOf([warn, warn])).toBe(
      "Nothing to fix. 2 things worth a look.",
    );
    expect(summaryOf([warn])).toBe("Nothing to fix. 1 thing worth a look.");
  });

  test("the summary line while checks of the server's could not run: never all right (#12759)", () => {
    const unchecked = Object.assign(
      finding("note", "Queue workers: Could not be checked."),
      { uncheckedCount: 2, serverCheckedCount: 22 },
    );

    expect(summaryOf([unchecked, finding("ok", "z")])).toBe(
      "Nothing wrong found in 22 of the server's 24 checks; 2 could not run.",
    );
    expect(summaryOf([unchecked, finding("warn", "y")])).toBe(
      "Nothing to fix. 1 thing worth a look.",
    );
    // A note of another kind is no check that could not run.
    expect(summaryOf([finding("note", "Logs are switched off.")])).toBe(
      "Everything looks right.",
    );
  });

  test("a finding is its mark and what is wrong, its log lines indented, then its fix", () => {
    expect(
      linesOf(
        finding("fix", "The app service stopped.", "Run npm start.", [
          "Error: boom",
        ]),
      ),
    ).toEqual([
      "  ✗ The app service stopped.",
      "        Error: boom",
      "      Fix: Run npm start.",
    ]);
    expect(linesOf(finding("warn", "Worth a look."))).toEqual([
      "  ! Worth a look.",
    ]);
    expect(linesOf(finding("ok", "Fine."))).toEqual(["  ✓ Fine."]);
  });

  test("the address people open, from HOST and HTTP_PROTOCOL", () => {
    expect(
      publicUrlOf(settingsOf(["HOST=a.example.com", "HTTP_PROTOCOL=https"])),
    ).toBe("https://a.example.com");
    expect(publicUrlOf(settingsOf(["HOST=a.example.com:8080"]))).toBe(
      "http://a.example.com:8080",
    );
    expect(publicUrlOf(settingsOf(["HOST="]))).toBe(null);
  });

  test.each([
    ["[2001:db8::1]", "https://[2001:db8::1]", "[2001:db8::1]", ""],
    [
      "[2001:db8::1]:8443",
      "https://[2001:db8::1]:8443",
      "[2001:db8::1]",
      "8443",
    ],
    ["203.0.113.7:8443", "https://203.0.113.7:8443", "203.0.113.7", "8443"],
    ["a.example.com", "https://a.example.com", "a.example.com", ""],
  ])(
    "HOST=%s is opened at %s, a web address on host %s, port %j",
    (host, url, hostname, port) => {
      const publicUrl = publicUrlOf(
        settingsOf([`HOST=${host}`, "HTTP_PROTOCOL=https"]),
      );
      const parsed = new URL(publicUrl);

      expect(publicUrl).toBe(url);
      expect(parsed.hostname).toBe(hostname);
      expect(parsed.port).toBe(port);
    },
  );
});

describe("npm run doctor", () => {
  test("on a healthy server it says so in one line, and exits 0", async () => {
    const result = await runDoctor();

    expect(result.code).toBe(0);
    expect(result.output).toBe(
      ["Checking this OneUptime:", "", "Everything looks right."].join("\n"),
    );
  });

  test("a check of the server's that could not run is named, and it never says everything looks right (#12759)", async () => {
    const answer = serverAnswer([], {
      checked: ["postgres", "clickhouse", "valkey"],
      unchecked: [
        {
          check: "queue-workers",
          title: "Queue workers",
          sentence: UNLISTED_CONNECTIONS,
        },
      ],
    });
    const result = await runDoctor({
      network: { doctor: { status: 200, json: answer } },
    });

    expect(result.code).toBe(0);
    expect(result.output).toBe(
      [
        "Checking this OneUptime:",
        `  • Queue workers: ${UNLISTED_CONNECTIONS}`,
        "",
        "Nothing wrong found in 3 of the server's 4 checks; 1 could not run.",
      ].join("\n"),
    );
  });

  test("--all also lists what passed", async () => {
    const result = await runDoctor({ argv: ["--all"] });

    expect(result.code).toBe(0);
    expect(result.output).toContain(
      "✓ Docker 29.0.1 with Docker Compose 2.29.7.",
    );
    expect(result.output).toContain("✓ Every service is running");
    expect(result.output).toContain("✓ OneUptime answers at http://localhost.");
    expect(result.output).toContain(
      "✓ https://oneuptime.example.com reaches this OneUptime.",
    );
    expect(result.output).toContain(
      "✓ The certificate for oneuptime.example.com, from Let's Encrypt, is valid until 2027-02-10.",
    );
    expect(result.output.endsWith("Everything looks right.")).toBe(true);
  });

  test("the server of the issue - HOST left at localhost, a failed certificate, no email, a stopped probe - names all four with their fixes, and exits 1", async () => {
    const answer = serverAnswer([EMAIL_NOT_SET_UP, PROBES_NOT_REPORTING]);
    const result = await runDoctor({
      config: healthyConfig(["HOST=localhost", "PROVISION_SSL=true"]),
      docker: {
        containers: SERVICES.map((service) => {
          return service === "probe-1"
            ? running(service, { State: "exited", ExitCode: 1 })
            : running(service);
        }),
        logs: {
          "probe-1": "probe-1-1  | Error: cannot reach http://localhost:8080\n",
          app: "app-1  | CoreSSL:EnsurePrimaryHostCertificate: rate limited\n",
        },
      },
      network: {
        doctor: { status: 200, json: answer, body: JSON.stringify(answer) },
      },
      certificate: {
        authorized: false,
        authorizationError: "DEPTH_ZERO_SELF_SIGNED_CERT",
      },
    });

    expect(result.code).toBe(1);
    // HOST at localhost.
    expect(result.output).toContain(
      "HOST is localhost, so only this computer can open OneUptime.",
    );
    // The stopped probe, its log, and the server saying no probe reports.
    expect(result.output).toContain(
      "The probe-1 service stopped (exit code 1).",
    );
    expect(result.output).toContain(
      "Error: cannot reach http://localhost:8080",
    );
    expect(result.output).toContain("Probes: No global probe is reporting");
    // No email.
    expect(result.output).toContain("Email: Not set up yet");
    expect(result.output).toContain(
      "Fix: Set it up at https://localhost/admin/settings/smtp",
    );
    // A certificate for localhost is not asked for: Let's Encrypt cannot issue one.
    expect(result.output).toContain(
      "Let's Encrypt issues certificates for domain names only",
    );
    // Worst first: every ✗ before every !.
    const lines = result.output.split("\n");
    const lastFix = Math.max(
      ...lines
        .map((line, index) => (line.startsWith("  ✗") ? index : -1))
        .filter((index) => index !== -1),
    );
    const firstWarn = lines.findIndex((line) => line.startsWith("  !"));
    expect(lastFix).toBeLessThan(firstWarn);
    expect(lines[lines.length - 2]).toBe(
      "2 things to fix, and 4 worth a look.",
    );
    expect(result.output).toContain(
      "HTTP_PROTOCOL=https is paired with loopback HOST=localhost",
    );
    expect(lines[lines.length - 1]).toContain("#troubleshooting");
  });

  test("a certificate that failed, on a HOST that is a domain name: named with the app's CoreSSL lines", async () => {
    const result = await runDoctor({
      docker: {
        logs: {
          app: [
            "app-1  | Server started",
            "app-1  | CoreSSL:EnsurePrimaryHostCertificate: Error: DNS problem: NXDOMAIN looking up A for oneuptime.example.com",
          ].join("\n"),
        },
      },
      certificate: {
        authorized: false,
        authorizationError: "DEPTH_ZERO_SELF_SIGNED_CERT",
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "✗ The certificate for oneuptime.example.com is not issued yet",
    );
    expect(result.output).toContain(
      "        CoreSSL:EnsurePrimaryHostCertificate: Error: DNS problem: NXDOMAIN",
    );
    expect(result.output).not.toContain("Server started");
    expect(result.output.split("\n").pop()).toContain("#troubleshooting");
  });

  test("CoreSSL log capture preserves multi-line errors logged immediately after a CoreSSL line", () => {
    const output = [
      "app-1  | Server started",
      "app-1  | CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com.",
      "app-1  | ServerException: No lets encrypt account key found in environment variables.",
      "app-1  |     at GreenlockUtil.orderCertWithLockHeld (Greenlock.ts:911)",
      "app-1  | Unrelated later log line",
    ].join("\n");

    const lines = coreSslLogLinesOf(output, 2000);
    expect(lines).toEqual([
      "CoreSSL:EnsurePrimaryHostCertificate: failed to provision SSL for oneuptime.example.com.",
      "ServerException: No lets encrypt account key found in environment variables.",
      "    at GreenlockUtil.orderCertWithLockHeld (Greenlock.ts:911)",
    ]);
    expect(lines.join("\n")).not.toContain("Server started");
    expect(lines.join("\n")).not.toContain("Unrelated later log line");
  });

  /*
   * An empty LETS_ENCRYPT_ACCOUNT_KEY is no fault (#13112): the server makes
   * its own account key on first use and keeps it, as npm start's check
   * (Preflight.js) knows. A key that is set must be one.
   */
  test("sslConfigFindings flags a malformed LETS_ENCRYPT_ACCOUNT_KEY as fix, an empty one not at all, and a blank or example email as warn", () => {
    const levelsOf = (lines) => {
      return sslConfigFindings(settingsOf(lines)).map((entry) => {
        return [entry.id, entry.level];
      });
    };

    expect(
      levelsOf([
        "PROVISION_SSL=true",
        "LETS_ENCRYPT_ACCOUNT_KEY=",
        "LETS_ENCRYPT_NOTIFICATION_EMAIL=notifications@example.com",
      ]),
    ).toEqual([["lets-encrypt-email-invalid", "warn"]]);
    expect(
      levelsOf([
        "PROVISION_SSL=true",
        "LETS_ENCRYPT_ACCOUNT_KEY=",
        "LETS_ENCRYPT_NOTIFICATION_EMAIL=",
      ]),
    ).toEqual([["lets-encrypt-email-missing", "warn"]]);

    for (const malformed of [
      "not-a-base64-pem-key",
      Buffer.from("no key here").toString("base64"),
      "please-change-this-to-random-value",
    ]) {
      expect({
        malformed,
        found: levelsOf([
          "PROVISION_SSL=true",
          `LETS_ENCRYPT_ACCOUNT_KEY=${malformed}`,
          "LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@mycompany.io",
        ]),
      }).toEqual({
        malformed,
        found: [["lets-encrypt-account-key-invalid", "fix"]],
      });
    }

    expect(
      sslConfigFindings(
        settingsOf([
          "PROVISION_SSL=true",
          `LETS_ENCRYPT_ACCOUNT_KEY=${VALID_ACME_KEY}`,
          "LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@mycompany.io",
        ]),
      ),
    ).toEqual([]);
  });

  // It made npm run doctor exit 1, and npm run upgrade stop before it changed anything (#13112).
  test("an install with PROVISION_SSL=true and an empty LETS_ENCRYPT_ACCOUNT_KEY has nothing to fix, and exits 0", async () => {
    const result = await runDoctor({
      config: healthyConfig(["LETS_ENCRYPT_ACCOUNT_KEY="]),
    });

    expect(result.code).toBe(0);
    expect(result.output).toContain("Everything looks right.");
    expect(result.output).not.toContain("LETS_ENCRYPT_ACCOUNT_KEY");
  });

  test("warnings alone exit 0", async () => {
    const answer = serverAnswer([PROBES_NOT_REPORTING]);
    const result = await runDoctor({
      network: { doctor: { status: 200, json: answer } },
    });

    expect(result.code).toBe(0);
    expect(result.output).toContain("Nothing to fix. 1 thing worth a look.");
  });

  /*
   * An IPv6 HOST without brackets is no address (#8022): the doctor says how
   * to write it and builds nothing from it - no http://2001:db8::1 to ask
   * from outside, and no such link in a fix.
   */
  test("an IPv6 HOST without brackets is the thing to fix, and no address is built from it", async () => {
    const answer = serverAnswer([EMAIL_NOT_SET_UP]);
    const result = await runDoctor({
      config: healthyConfig(["HOST=2001:db8::1", "PROVISION_SSL=false"]),
      network: {
        doctor: { status: 200, json: answer, body: JSON.stringify(answer) },
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "  ✗ HOST in config.env is 2001:db8::1, an IPv6 address without the brackets a web address needs around one, so no browser can open OneUptime at it. Write HOST=[2001:db8::1].",
    );
    // The server is still asked, at the ingress on this server.
    expect(
      result.network.requests.map((entry) => {
        return entry.url;
      }),
    ).toEqual([
      `http://localhost${READY_PATH}`,
      `http://localhost${DOCTOR_PATH}`,
    ]);
    expect(result.output).not.toContain("2001:db8::1/");
    expect(result.output).toContain("Fix: Set it up at /admin/settings/smtp");
    expect(result.certificates).toEqual([]);
  });

  test.each([
    "<your-address>",
    "http://oneuptime.example.com/",
    "0.0.0.0",
    "[oneuptime.example.com]",
    // Not a domain name (#8877): the app stops at its start with either.
    "oneuptime,example.com",
    "one_uptime-.example.com:8443",
  ])(
    "HOST=%s, which npm start stops on, is never asked for from outside",
    async (host) => {
      const result = await runDoctor({
        config: healthyConfig([`HOST=${host}`]),
      });

      expect(result.code).toBe(1);
      expect(
        result.network.requests.map((entry) => {
          return entry.url;
        }),
      ).toEqual([
        `http://localhost${READY_PATH}`,
        `http://localhost${DOCTOR_PATH}`,
      ]);
      expect(result.certificates).toEqual([]);
      expect(result.output).toContain(`  ✗ HOST in config.env is ${host}`);
    },
  );

  test("an IPv6 HOST in brackets is asked for from outside at its own address, and its certificate is not asked for", async () => {
    const result = await runDoctor({
      config: healthyConfig([
        "HOST=[2001:db8::1]:8443",
        "HTTP_PROTOCOL=https",
        "PROVISION_SSL=true",
      ]),
      argv: ["--all"],
    });

    expect(
      result.network.requests.map((entry) => {
        return entry.url;
      }),
    ).toEqual([
      `http://localhost${READY_PATH}`,
      `http://localhost${DOCTOR_PATH}`,
      "https://[2001:db8::1]:8443/status-page-api/custom-domain-readiness/0123abcd.signature",
    ]);
    expect(result.output).toContain(
      "✓ https://[2001:db8::1]:8443 reaches this OneUptime.",
    );
    /*
     * Let's Encrypt certifies domain names only, which the configuration
     * check says; asked of "[2001:db8::1]", the TLS connection went to the
     * resolver with the brackets on and answered "the name does not resolve".
     */
    expect(result.certificates).toEqual([]);
    expect(result.output).toContain(
      "! PROVISION_SSL=true, but HOST is [2001:db8::1]:8443: Let's Encrypt issues certificates for domain names only.",
    );
    expect(result.output).not.toContain("does not answer over HTTPS");
    expect(result.code).toBe(0);
  });

  test.each(["203.0.113.7", "203.0.113.7:8443", "[2001:db8::1]", "[::1]"])(
    "HOST=%s, an IP address: no certificate is asked for",
    async (host) => {
      const result = await runDoctor({
        config: healthyConfig([`HOST=${host}`, "PROVISION_SSL=true"]),
      });

      expect(result.certificates).toEqual([]);
    },
  );

  test("a domain name's certificate is asked for on port 443 by its name", async () => {
    const result = await runDoctor({
      config: healthyConfig(["HOST=oneuptime.example.com:8443"]),
    });

    expect(result.certificates).toEqual(["oneuptime.example.com:443"]);
  });

  test("the cluster key goes to the ingress on this server, in the clusterkey header of a POST, and never to HOST", async () => {
    const result = await runDoctor();
    // A request presents the key by its header, under either name, or by its value anywhere.
    const presentsTheKey = (entry) => {
      return (
        entry.url.indexOf(SECRET) !== -1 ||
        Object.keys(entry.headers).some((name) => {
          return /^(?:x-)?clusterkey$/i.test(name);
        }) ||
        Object.values(entry.headers).some((value) => {
          return String(value).indexOf(SECRET) !== -1;
        })
      );
    };

    expect(result.network.requests.filter(presentsTheKey)).toEqual([
      {
        url: `http://localhost${DOCTOR_PATH}`,
        method: "POST",
        headers: { Host: "localhost", clusterkey: SECRET },
      },
    ]);
    // HOST is asked for the server's proof, with a GET and without the key.
    expect(
      result.network.requests.filter((entry) => {
        return !presentsTheKey(entry);
      }),
    ).toContainEqual({
      url: "https://oneuptime.example.com/status-page-api/custom-domain-readiness/0123abcd.signature",
      method: "GET",
      headers: {},
    });
  });

  test("a proxy in front that rewrites the host name and drops X-Forwarded-Proto is named, each with its fix, and the doctor exits 1 (#7050)", async () => {
    const reached = {
      proof: "0123abcd.signature",
      request: { host: "127.0.0.1", isHttps: false },
    };
    const result = await runDoctor({
      config: healthyConfig(["PROVISION_SSL=false"]),
      network: {
        address: {
          status: 200,
          body: JSON.stringify(reached),
          json: reached,
        },
      },
    });

    expect(result.output).toContain(
      '  ✗ A proxy in front of OneUptime changes the host name: a request to https://oneuptime.example.com reached OneUptime as 127.0.0.1, so people who open https://oneuptime.example.com get "OneUptime is not set up for this address", and signing in fails.\n      Fix: Have the proxy pass on the Host header the browser sent:',
    );
    expect(result.output).toContain(
      "  ! A proxy in front of OneUptime drops X-Forwarded-Proto: OneUptime took an HTTPS request to https://oneuptime.example.com for plain HTTP.",
    );
    // HOST still reaches this OneUptime: only the proxy's headers are wrong.
    expect(result.output).not.toContain("but not as this OneUptime");
    expect(result.output).toContain("1 thing to fix, and 1 worth a look.");
    expect(result.code).toBe(1);
  });

  test("a proxy that passes on the host name and HTTPS says so with --all, and nothing without it", async () => {
    const reached = {
      proof: "0123abcd.signature",
      request: { host: "oneuptime.example.com", isHttps: true },
    };
    const network = {
      address: { status: 200, body: JSON.stringify(reached), json: reached },
    };

    const quiet = await runDoctor({ network: network });

    expect(quiet.output).not.toContain("A proxy in front");
    expect(quiet.output).toContain("Everything looks right.");
    expect(quiet.code).toBe(0);

    const all = await runDoctor({ network: network, argv: ["--all"] });

    expect(all.output).toContain(
      "  ✓ Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.",
    );
  });

  /*
   * What the proxy in front lets through (#12976): the server opens HOST as
   * a visitor does and answers what did not get through in its own words,
   * with the fix of the proxy it found; the doctor prints them as they are.
   */
  describe("what the proxy in front lets through, as the server checks it (#12976)", () => {
    const ADDRESS = "https://oneuptime.example.com";
    const GUIDE_PATH =
      "/docs/self-hosted/oneuptime-health#the-proxy-in-front-of-oneuptime";
    const REACHED = {
      proof: "0123abcd.signature",
      request: { host: "oneuptime.example.com", isHttps: true },
    };
    const reachedAnswer = (seen) => {
      const json = Object.assign({}, REACHED, seen ? { request: seen } : {});

      return { status: 200, body: JSON.stringify(json), json: json };
    };
    const step = (name, outcome, extra) => {
      return Object.assign(
        {
          step: name,
          outcome: outcome,
          reason: null,
          status: null,
          error: null,
          bytes: null,
          value: null,
        },
        extra || {},
      );
    };
    const THROUGH = [
      step("dns", "ok", { value: "203.0.113.10" }),
      step("reach", "ok", { status: 200 }),
      step("host", "ok", { value: "oneuptime.example.com" }),
      step("forwarded-proto", "ok"),
    ];
    // The server's answer: what the check found, and its findings as it words them.
    const checkAnswer = (steps, findings) => {
      const json = {
        result: {
          checkedAt: NOW.toISOString(),
          address: ADDRESS,
          proxy: "nginx",
          server: "nginx/1.24.0",
          proxyHeaders: [],
          forwardedForCount: 2,
          steps: steps,
        },
        findings: findings,
      };

      return { status: 200, body: JSON.stringify(json), json: json };
    };
    const serverFinding = (id, level, sentence, fixSentence) => {
      return {
        id: id,
        level: level,
        title: "Proxy",
        words: sentence,
        fix: fixSentence,
        values: {},
        adminPath: null,
        guidePath: GUIDE_PATH,
        sentence: sentence,
        fixSentence: fixSentence,
      };
    };
    const NGINX_WEBSOCKET = serverFinding(
      "proxy-blocks-websocket",
      "warn",
      "A proxy in front of OneUptime does not pass WebSocket connections on: a WebSocket request for /realtime/ at https://oneuptime.example.com reached OneUptime without its Upgrade header. Live updates fall back to long-polling, which is slower and needs each page's requests to reach the same App server.",
      'In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx.',
    );
    const NGINX_BODY_LIMIT = serverFinding(
      "proxy-limits-request-size",
      "fix",
      "A proxy in front of OneUptime refused a request of 5 MB to https://oneuptime.example.com (HTTP 413). OneUptime takes requests of up to 50 MB, so larger attachments, probes' screenshots and telemetry batches fail.",
      "In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx.",
    );
    const addressChecksOf = (result) => {
      return result.network.requests.filter((entry) => {
        return entry.url.endsWith(ADDRESS_CHECK_PATH);
      });
    };

    test("an Nginx in front without the Upgrade headers: WebSockets do not get through, worth a look, with the two lines to add", async () => {
      const result = await runDoctor({
        network: {
          address: reachedAnswer(),
          addressCheck: checkAnswer(
            THROUGH.concat([
              step("websocket", "failed", {
                reason: "upgrade-dropped",
                status: 400,
              }),
              step("request-size", "ok", { bytes: 50000000 }),
              step("grpc", "ok", { status: 200 }),
            ]),
            [NGINX_WEBSOCKET],
          ),
        },
      });

      expect(result.output).toContain(
        "  ! Proxy: A proxy in front of OneUptime does not pass WebSocket connections on: a WebSocket request for /realtime/ at https://oneuptime.example.com reached OneUptime without its Upgrade header.",
      );
      expect(result.output).toContain(
        '      Fix: In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection "upgrade"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx. https://oneuptime.com/docs/self-hosted/oneuptime-health#the-proxy-in-front-of-oneuptime',
      );
      expect(result.output).toContain("Nothing to fix. 1 thing worth a look.");
      expect(result.code).toBe(0);
    });

    test("a proxy that refuses a body of 5 MB (client_max_body_size 1m): the limit it hit is something to fix, with the setting that raises it to 50M", async () => {
      const result = await runDoctor({
        network: {
          address: reachedAnswer(),
          addressCheck: checkAnswer(
            THROUGH.concat([
              step("websocket", "ok", { status: 101 }),
              step("request-size", "failed", {
                reason: "too-large",
                status: 413,
                bytes: 5000000,
              }),
              step("grpc", "ok", { status: 200 }),
            ]),
            [NGINX_BODY_LIMIT],
          ),
        },
      });

      expect(result.output).toContain(
        "  ✗ Proxy: A proxy in front of OneUptime refused a request of 5 MB to https://oneuptime.example.com (HTTP 413).",
      );
      expect(result.output).toContain(
        "      Fix: In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx.",
      );
      expect(result.output).toContain("1 thing to fix.");
      expect(result.code).toBe(1);
    });

    test("it is asked of the ingress on this server, with the key in a POST, and never of HOST", async () => {
      const result = await runDoctor({
        network: { address: reachedAnswer() },
      });
      const withTheKey = result.network.requests.filter((entry) => {
        return (
          Object.keys(entry.headers).some((name) => {
            return /^(?:x-)?clusterkey$/i.test(name);
          }) ||
          Object.values(entry.headers).some((value) => {
            return String(value).indexOf(SECRET) !== -1;
          })
        );
      });

      expect(withTheKey).toEqual([
        {
          url: `http://localhost${DOCTOR_PATH}`,
          method: "POST",
          headers: { Host: "localhost", clusterkey: SECRET },
        },
        {
          url: `http://localhost${ADDRESS_CHECK_PATH}`,
          method: "POST",
          headers: { Host: "localhost", clusterkey: SECRET },
        },
      ]);
    });

    test("what the server's check said is said once, in its words: the doctor's own words for the host name are left out", async () => {
      const rewritten = serverFinding(
        "proxy-rewrites-host",
        "fix",
        "A proxy in front of OneUptime changes the host name: a request to https://oneuptime.example.com reached OneUptime as 127.0.0.1, so people who open https://oneuptime.example.com are told OneUptime is not set up for that address, and signing in fails.",
        "In Nginx, add proxy_set_header Host $host; where it passes requests on to OneUptime, then reload Nginx.",
      );
      const result = await runDoctor({
        network: {
          address: reachedAnswer({ host: "127.0.0.1", isHttps: true }),
          addressCheck: checkAnswer(
            [
              step("dns", "ok"),
              step("reach", "ok", { status: 200 }),
              step("host", "failed", { value: "127.0.0.1" }),
              step("forwarded-proto", "ok"),
              step("websocket", "not-checked", { reason: "host-rewritten" }),
              step("request-size", "not-checked", {
                reason: "host-rewritten",
              }),
              step("grpc", "not-checked", { reason: "host-rewritten" }),
            ],
            [rewritten],
          ),
        },
        argv: ["--json"],
      });
      const report = JSON.parse(result.output);
      const ids = report.findings.map((entry) => {
        return entry.id;
      });

      expect(
        ids.filter((id) => {
          return id === "proxy-rewrites-host";
        }),
      ).toEqual(["proxy-rewrites-host"]);
      expect(
        report.findings.find((entry) => {
          return entry.id === "proxy-rewrites-host";
        }),
      ).toEqual(
        expect.objectContaining({
          source: "server",
          level: "fix",
          title: rewritten.sentence,
        }),
      );
      expect(result.code).toBe(1);
    });

    test("all of it through: said with --all, and nothing without it", async () => {
      const network = {
        address: reachedAnswer(),
        addressCheck: checkAnswer(
          THROUGH.concat([
            step("websocket", "ok", { status: 101 }),
            step("request-size", "ok", { bytes: 50000000 }),
            step("grpc", "ok", { status: 200 }),
          ]),
          [],
        ),
      };

      const quiet = await runDoctor({ network: network });

      expect(quiet.output).toContain("Everything looks right.");
      expect(quiet.output).not.toContain("Through https://");

      const all = await runDoctor({ network: network, argv: ["--all"] });

      expect(all.output).toContain(
        "  ✓ Through https://oneuptime.example.com, WebSocket connections are passed on, requests of 50 MB get through and OTLP over gRPC is answered.",
      );
    });

    test("OTLP over gRPC that does not get through is a note: worth knowing, nothing to fix", async () => {
      const result = await runDoctor({
        network: {
          address: reachedAnswer(),
          addressCheck: checkAnswer(
            THROUGH.concat([
              step("websocket", "ok", { status: 101 }),
              step("request-size", "ok", { bytes: 50000000 }),
              step("grpc", "info", { reason: "no-http2" }),
            ]),
            [
              serverFinding(
                "proxy-blocks-grpc",
                "info",
                "https://oneuptime.example.com does not speak HTTP/2, so OpenTelemetry exporters cannot send OTLP over gRPC there. OTLP over HTTP at /otlp works.",
                "Have the proxy speak HTTP/2.",
              ),
            ],
          ),
        },
      });

      expect(result.output).toContain(
        "  • Proxy: https://oneuptime.example.com does not speak HTTP/2, so OpenTelemetry exporters cannot send OTLP over gRPC there.",
      );
      expect(result.output).not.toContain("Fix: Have the proxy speak HTTP/2.");
      expect(result.code).toBe(0);
    });

    test("not asked after npm start, nor of a server that does not say how the request arrived", async () => {
      const afterStart = await runDoctor({
        network: { address: reachedAnswer() },
        argv: ["--after-start"],
      });

      expect(addressChecksOf(afterStart)).toEqual([]);

      const older = await runDoctor({
        network: { address: { status: 200, body: "" } },
      });

      expect(addressChecksOf(older)).toEqual([]);

      const unreached = await runDoctor({
        network: { address: { status: 404, body: "Not found" } },
      });

      expect(addressChecksOf(unreached)).toEqual([]);
    });

    test("a check that did not finish is a note; a server from before the check says nothing", async () => {
      const timedOut = await runDoctor({
        network: {
          address: reachedAnswer(),
          addressCheck: { error: "ETIMEDOUT" },
        },
      });

      expect(timedOut.output).toContain(
        "  • What the proxy in front of OneUptime lets through to https://oneuptime.example.com was not checked: OneUptime did not finish the check (no answer in time).",
      );
      expect(timedOut.code).toBe(0);

      const older = await runDoctor({
        network: {
          address: reachedAnswer(),
          addressCheck: { status: 404, body: "Not found" },
        },
      });

      expect(older.output).not.toContain("What the proxy in front");
      expect(older.output).toContain("Everything looks right.");
    });

    test("an address OneUptime's containers cannot open is a note, and nothing else is said of the proxy", async () => {
      const result = await runDoctor({
        network: {
          address: reachedAnswer(),
          addressCheck: checkAnswer(
            [
              step("dns", "ok"),
              step("reach", "not-checked", {
                reason: "unreachable",
                error: "ECONNREFUSED",
              }),
              step("host", "not-checked", { reason: "unreachable" }),
              step("websocket", "not-checked", { reason: "unreachable" }),
              step("request-size", "not-checked", { reason: "unreachable" }),
            ],
            [],
          ),
        },
      });

      expect(result.output).toContain(
        "  • What the proxy in front of OneUptime lets through was not checked: from OneUptime's own containers, https://oneuptime.example.com could not be opened (connection refused).",
      );
      expect(result.code).toBe(0);
    });
  });

  test("the ingress on another port is checked there", async () => {
    const result = await runDoctor({
      config: healthyConfig([
        "HOST=oneuptime.example.com:8080",
        "ONEUPTIME_HTTP_PORT=8080",
      ]),
    });

    expect(result.network.requests[0].url).toBe(
      `http://localhost:8080${READY_PATH}`,
    );
    expect(result.network.requests[0].headers).toEqual({
      Host: "localhost:8080",
    });
  });

  /*
   * By the address it is published on, the ingress serves a status page's
   * custom domain: the server is asked where ONEUPTIME_HTTP_PORT publishes
   * it, under localhost, the name it serves OneUptime under (#10024).
   */
  test.each([
    ["8080", "http://localhost:8080", "localhost:8080"],
    ["0.0.0.0:8080", "http://localhost:8080", "localhost:8080"],
    // Docker publishes :: on IPv6 alone.
    ["[::]:8080", "http://[::1]:8080", "localhost:8080"],
    ["127.0.0.1:8080", "http://127.0.0.1:8080", "localhost:8080"],
    ["127.0.0.1:80", "http://127.0.0.1", "localhost"],
    ["[::1]:8080", "http://[::1]:8080", "localhost:8080"],
    ["::1:8080", "http://[::1]:8080", "localhost:8080"],
    ["10.0.0.5:8443", "http://10.0.0.5:8443", "localhost:8443"],
    ["[2001:db8::5]:8080", "http://[2001:db8::5]:8080", "localhost:8080"],
  ])(
    "ONEUPTIME_HTTP_PORT=%s: the server is asked at %s, with Host: %s",
    async (setting, origin, host) => {
      const result = await runDoctor({
        config: healthyConfig([`ONEUPTIME_HTTP_PORT=${setting}`]),
      });
      const atTheIngress = result.network.requests.filter((entry) => {
        return entry.url.indexOf("custom-domain-readiness") === -1;
      });

      expect(
        atTheIngress.map((entry) => {
          return [entry.method, entry.url, entry.headers.Host];
        }),
      ).toEqual([
        ["GET", `${origin}${READY_PATH}`, host],
        ["POST", `${origin}${DOCTOR_PATH}`, host],
      ]);
      expect(result.output).not.toContain("does not answer at");

      const all = await runDoctor({
        config: healthyConfig([`ONEUPTIME_HTTP_PORT=${setting}`]),
        argv: ["--all"],
      });

      expect(all.output).toContain(`✓ OneUptime answers at ${origin}.`);
    },
  );

  test("HOST, asked from outside, keeps its own name: only the ingress is asked under localhost", async () => {
    const result = await runDoctor({
      config: healthyConfig(["ONEUPTIME_HTTP_PORT=127.0.0.1:8080"]),
    });
    const outside = result.network.requests.filter((entry) => {
      return entry.url.indexOf("custom-domain-readiness") !== -1;
    });

    expect(outside).toHaveLength(1);
    expect(outside[0].url.startsWith("https://oneuptime.example.com/")).toBe(
      true,
    );
    expect(outside[0].headers).toEqual({});
  });

  test("a placeholder ONEUPTIME_SECRET is never sent: the server is not asked", async () => {
    const result = await runDoctor({
      config: healthyConfig([
        "ONEUPTIME_SECRET=please-change-this-to-random-value",
      ]),
    });

    expect(
      result.network.requests.some((entry) => entry.url.endsWith(DOCTOR_PATH)),
    ).toBe(false);
    expect(result.code).toBe(1);
  });

  test("OneUptime not answering at the ingress is something to fix, and the server is asked inside the app container, never through the ingress (#12808)", async () => {
    const result = await runDoctor({
      network: { ready: { error: "ECONNREFUSED" } },
      docker: {
        exec: { app: appAnswered(200, serverAnswer([EMAIL_NOT_SET_UP])) },
      },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "✗ OneUptime does not answer at http://localhost on this server (connection refused)",
    );
    expect(result.output).toContain(
      "✗ Email: Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
    );
    expect(
      result.network.requests.some((entry) => entry.url.endsWith(DOCTOR_PATH)),
    ).toBe(false);
  });

  test("Docker not running: said, and the containers are not asked about", async () => {
    const result = await runDoctor({ docker: { dockerFails: true } });

    expect(result.code).toBe(1);
    expect(result.output).toContain("Docker is installed but not running.");
    expect(
      result.docker.calls.some((call) => call.indexOf("compose ps") !== -1),
    ).toBe(false);
  });

  // A Linux server started by systemd, named server-1, whose Docker answers.
  const SERVER_1 = { platform: "linux", hostname: "server-1", systemd: true };

  test("a Docker that does not start at boot: a warning that names sudo systemctl enable docker (#12846)", async () => {
    const result = await runDoctor({
      docker: {
        dockerName: "server-1",
        dockerUnit: "ActiveState=active\nUnitFileState=disabled\n",
      },
      host: SERVER_1,
    });

    expect(result.code).toBe(0);
    expect(result.output).toContain(
      "  ! Docker does not start at boot (docker.service is disabled), so OneUptime will not come back after a reboot: run sudo systemctl enable docker.",
    );
    expect(result.docker.calls).toContain(
      "systemctl show docker.service --property=ActiveState --property=UnitFileState",
    );
  });

  test("a Docker that starts at boot says nothing; one systemd does not run is a note that the doctor could not tell (#12846)", async () => {
    const enabled = await runDoctor({
      docker: {
        dockerName: "server-1",
        dockerUnit: "ActiveState=active\nUnitFileState=enabled\n",
      },
      host: SERVER_1,
    });

    expect(enabled.output).not.toContain("at boot");

    const snap = await runDoctor({
      docker: {
        dockerName: "server-1",
        dockerUnit: "ActiveState=inactive\nUnitFileState=\n",
      },
      host: SERVER_1,
    });

    expect(snap.code).toBe(0);
    expect(snap.output).toContain(
      "  • Could not tell whether Docker starts at boot: systemd does not run it as docker.service. OneUptime comes back after a reboot only if Docker does, so make sure it starts at every boot.",
    );
  });

  test("--logs shows the recent errors of every service, with the service named", async () => {
    const result = await runDoctor({
      argv: ["--logs"],
      docker: {
        allLogs: ["app-1  | Error: something broke", "ingress-1  | ok"].join(
          "\n",
        ),
      },
    });

    expect(result.code).toBe(0);
    expect(result.output).toContain(
      [
        "Errors in the last hour, the last 5 of each service:",
        "  app",
        "    Error: something broke",
      ].join("\n"),
    );
  });

  test("--logs on a quiet server says there are none", async () => {
    const result = await runDoctor({ argv: ["--logs"] });

    expect(result.output).toContain(
      "No service logged an error in the last hour.",
    );
  });

  test("without config.env it says where to run it, and exits 1", async () => {
    const result = await runDoctor({ config: null });

    expect(result.code).toBe(1);
    expect(result.output).toContain("config.env is missing");
  });
});

describe("after npm start", () => {
  test("npm start ends with the doctor's quiet run, after the status check", () => {
    const steps = ROOT_PACKAGE.scripts.start.split(" && ");

    expect(steps.slice(-3)).toEqual([
      // Its full run when the check fails (#12806).
      "sh ./Scripts/Install/DoctorOnFailure.sh npm run status-check",
      // The bundled Valkey goes once OneUptime runs without it (#18704).
      "node ./Scripts/Install/StopTurnedOffServices.js --after-start",
      "node ./Scripts/Install/Doctor.js --after-start",
    ]);
    expect(ROOT_PACKAGE.scripts.doctor).toBe(
      "node ./Scripts/Install/Doctor.js",
    );
  });

  test("a healthy server: one line", async () => {
    const result = await runDoctor({ argv: ["--after-start"] });

    expect(result.code).toBe(0);
    expect(result.output).toBe("✓ Everything looks right.");
  });

  test("what needs attention is the last thing on screen, and the start never fails", async () => {
    const answer = serverAnswer([EMAIL_NOT_SET_UP]);
    const result = await runDoctor({
      argv: ["--after-start"],
      network: { doctor: { status: 200, json: answer } },
    });
    const lines = result.output.split("\n");

    expect(result.code).toBe(0);
    expect(lines[0]).toBe("What needs attention on this server:");
    expect(result.output).toContain("✗ Email: Not set up yet");
    expect(lines.slice(-2)).toEqual([
      "1 thing to fix.",
      "Run npm run doctor at any time to check again.",
    ]);
  });

  test("a check of the server's that could not run is said with a note's mark, never a pass (#12759)", async () => {
    const answer = serverAnswer([], {
      checked: ["postgres", "clickhouse", "valkey"],
      unchecked: [
        {
          check: "queue-workers",
          title: "Queue workers",
          sentence: UNLISTED_CONNECTIONS,
        },
      ],
    });
    const result = await runDoctor({
      argv: ["--after-start"],
      network: { doctor: { status: 200, json: answer } },
    });

    expect(result.code).toBe(0);
    expect(result.output).toBe(
      [
        "• Nothing wrong found in 3 of the server's 4 checks; 1 could not run.",
        `  • Queue workers: ${UNLISTED_CONNECTIONS}`,
      ].join("\n"),
    );
  });

  test("it leaves Docker alone: the preflight and the status check have just looked", async () => {
    const result = await runDoctor({ argv: ["--after-start"] });

    expect(result.docker.calls).toEqual([]);
  });

  test("without config.env the start does not fail", async () => {
    const result = await runDoctor({ argv: ["--after-start"], config: null });

    expect(result.code).toBe(0);
  });
});

/*
 * When a step of npm start fails (#12806): `docker compose up` and the
 * status check run through DoctorOnFailure.sh, which runs the doctor with
 * --after-failure when the step fails, then exits with the step's own
 * status. npm start used to end with the doctor's quiet run only, which ran
 * only when OneUptime was already up.
 */
describe("when a step of npm start fails (#12806)", () => {
  const WRAPPER = "sh ./Scripts/Install/DoctorOnFailure.sh ";

  test("npm start runs Compose and the status check through DoctorOnFailure.sh, and nothing else does", () => {
    const steps = ROOT_PACKAGE.scripts.start.split(" && ");

    expect(
      steps
        .filter((step) => {
          return step.indexOf(WRAPPER) === 0;
        })
        .map((step) => {
          return step.slice(WRAPPER.length);
        }),
    ).toEqual([
      "sh ./Scripts/Install/WithConfig.sh sh ./Scripts/Install/StartBeside.sh docker compose up --remove-orphans -d $npm_config_services",
      "npm run status-check",
    ]);
    // The quiet run still ends a start that worked.
    expect(steps[steps.length - 1]).toBe(
      "node ./Scripts/Install/Doctor.js --after-start",
    );
    // npm run update runs npm start, so its start runs the doctor too.
    expect(ROOT_PACKAGE.scripts.update.split(" && ")).toContain(
      "npm run start",
    );
    for (const [name, command] of Object.entries(ROOT_PACKAGE.scripts)) {
      expect({
        name,
        runsIt:
          name !== "start" && command.indexOf("DoctorOnFailure.sh") !== -1,
      }).toEqual({ name, runsIt: false });
    }
  });

  /*
   * DoctorOnFailure.sh in a throwaway folder, beside a Doctor.js that says
   * what it was run with and in which folder, and exits with `doctorExit`.
   */
  const wrapperRun = (step, doctorExit) => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "doctor-on-failure-"),
    );

    try {
      fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
        recursive: true,
      });
      fs.copyFileSync(
        path.join(REPO_ROOT, "Scripts", "Install", "DoctorOnFailure.sh"),
        path.join(directory, "Scripts", "Install", "DoctorOnFailure.sh"),
      );
      fs.writeFileSync(
        path.join(directory, "Scripts", "Install", "Doctor.js"),
        [
          'console.log(`doctor ${process.argv.slice(2).join(" ")} in ${process.cwd()}`);',
          `process.exitCode = ${doctorExit || 0};`,
          "",
        ].join("\n"),
      );

      const result = spawnSync(
        "sh",
        ["./Scripts/Install/DoctorOnFailure.sh"].concat(step),
        { cwd: directory, encoding: "utf8", timeout: 30 * 1000 },
      );

      return {
        status: result.status,
        output: `${result.stdout || ""}${result.stderr || ""}`,
        folder: fs.realpathSync(directory),
      };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };

  test("a step that works runs alone, with its own status", () => {
    const result = wrapperRun(["sh", "-c", "echo started"]);

    expect(result.status).toBe(0);
    expect(result.output).toBe("started\n");
  });

  test("a step that fails: the doctor runs after what the step printed, in the same folder, and the step's status is kept", () => {
    const result = wrapperRun([
      "sh",
      "-c",
      "echo 'dependency failed to start'; exit 3",
    ]);

    expect(result.status).toBe(3);
    expect(result.output).toBe(
      `dependency failed to start\n\ndoctor --after-failure in ${result.folder}\n`,
    );
  });

  test.each([1, 2])(
    "a doctor that exits %i changes nothing: the status is the step's",
    (doctorExit) => {
      const result = wrapperRun(["sh", "-c", "exit 4"], doctorExit);

      expect(result.status).toBe(4);
      expect(result.output).toContain("doctor --after-failure");
    },
  );

  test("a step that said why it failed, while OneUptime goes on answering, has the last word", () => {
    const result = wrapperRun([
      "sh",
      "-c",
      "echo 'The release that ran before goes on serving.'; exit 75",
    ]);

    expect(result.status).toBe(75);
    expect(result.output).toBe(
      "The release that ran before goes on serving.\n",
    );
  });

  test("a step a signal stopped gets no doctor: the person stopped it", () => {
    const result = wrapperRun(["sh", "-c", "exit 130"]);

    expect(result.status).toBe(130);
    expect(result.output).toBe("");
  });

  test("Ctrl-C gets no doctor, even when the step then fails as a step would", () => {
    // The interrupt reaches this script as Ctrl-C would; the step exits 1.
    const result = wrapperRun(["sh", "-c", 'kill -INT "$PPID"; exit 1']);

    expect(result.status).toBe(1);
    expect(result.output).toBe("");
  });

  test("without a step it says how to run it", () => {
    const result = wrapperRun([]);

    expect(result.status).toBe(64);
    expect(result.output).toBe(
      "Usage: sh Scripts/Install/DoctorOnFailure.sh <command> [arguments...]\n",
    );
  });

  const STOPPED_RUNNER = SERVICES.map((service) => {
    return service === "global-runner"
      ? running(service, { State: "exited", ExitCode: 1 })
      : running(service);
  });

  test("the doctor says first that it looks for why, then what is wrong, worst first, and what to do next", async () => {
    const result = await runDoctor({
      argv: ["--after-failure"],
      docker: {
        containers: STOPPED_RUNNER,
        logs: {
          "global-runner": "Error: connect ECONNREFUSED 172.18.0.5:3002",
        },
      },
    });
    const lines = result.output.split("\n");

    expect(result.code).toBe(1);
    expect(lines[0]).toBe(
      "npm start did not finish. Running npm run doctor to see why:",
    );
    expect(lines[1]).toBe(
      "  ✗ The global-runner service stopped (exit code 1). Its last lines:",
    );
    expect(result.output).toContain(
      "Error: connect ECONNREFUSED 172.18.0.5:3002",
    );
    expect(result.output).not.toContain("Checking this OneUptime:");
    expect(lines.slice(-3)).toEqual([
      "1 thing to fix.",
      "The Docker Compose guide has more: https://oneuptime.com/docs/installation/docker-compose#troubleshooting",
      "Fix what is marked ✗, then run npm start again.",
    ]);
    // Every check, Docker's among them, unlike after a start that worked.
    expect(result.docker.calls).toContain(
      "docker compose ps --all --format json",
    );
  });

  test("on a server that looks right by now, it says OneUptime may only have needed more time, and leaves out the notes", async () => {
    const result = await runDoctor({
      argv: ["--after-failure"],
      config: healthyConfig(["NGINX_HTTP2=off"]),
    });

    expect(result.code).toBe(0);
    expect(result.output).toBe(
      [
        "npm start did not finish. Running npm run doctor to see why:",
        "",
        "Everything looks right.",
        "Nothing marked ✗ is in the way now: OneUptime may only have needed more time to start. Run npm start again.",
      ].join("\n"),
    );
  });

  /*
   * npm itself runs the root package's start script in a throwaway copy of
   * the repository's layout - its steps, the modules they require, and
   * config.example.env as config.env - with a `docker` on PATH that records
   * its calls and answers as below, after `composeUp` (a branch of its
   * `case "$*"`), and `statusCheck` as the status check. postgres fails its
   * health check, for want of disk, and app waits for it.
   */
  const npmStart = (composeUp, statusCheck) => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "doctor-npm-start-"),
    );
    const calls = path.join(directory, "docker-calls.log");
    const containers = [
      {
        Service: "postgres",
        Name: "oneuptime-postgres-1",
        State: "running",
        Health: "unhealthy",
        ExitCode: 0,
      },
      {
        Service: "app",
        Name: "oneuptime-app-1",
        State: "created",
        Health: "",
        ExitCode: 0,
      },
    ];
    const rendered = {
      services: {
        postgres: {},
        app: { depends_on: { postgres: { condition: "service_healthy" } } },
      },
    };

    try {
      fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
        recursive: true,
      });
      for (const match of ROOT_PACKAGE.scripts.start.matchAll(
        /(?:node|sh) (\.\/Scripts\/Install\/[\w.-]+\.(?:js|sh))/g,
      )) {
        fs.copyFileSync(
          path.join(REPO_ROOT, match[1]),
          path.join(directory, match[1]),
        );
      }
      // The modules the steps require besides one another (Utils/InstallModules.js).
      for (const file of installModulesRequiredBy(
        fs.readdirSync(path.join(directory, "Scripts", "Install")),
      )) {
        copyInstallModule(directory, file);
      }
      fs.writeFileSync(path.join(directory, "config.env"), TEMPLATE);
      fs.writeFileSync(
        path.join(directory, "package.json"),
        JSON.stringify({
          name: "npm-start-doctor-on-failure",
          version: "1.0.0",
          private: true,
          scripts: {
            start: ROOT_PACKAGE.scripts.start,
            "status-check": statusCheck,
          },
        }),
      );
      fs.mkdirSync(path.join(directory, "bin"));
      fs.writeFileSync(
        path.join(directory, "bin", "docker"),
        [
          "#!/bin/sh",
          `echo "$*" >> "${calls}"`,
          'case "$*" in',
          composeUp,
          `  "info "*) echo "29.0.1|16000000000|${directory}" ;;`,
          '  "compose version"*) echo 2.29.7 ;;',
          '  "compose run "*) echo oneuptime-database:created ;;',
          "  \"compose config --services\") printf 'postgres\\napp\\n' ;;",
          `  "compose config --format json") echo '${JSON.stringify(rendered)}' ;;`,
          `  "compose ps --all --format json") printf '%s\\n' ${containers
            .map((container) => {
              return `'${JSON.stringify(container)}'`;
            })
            .join(" ")} ;;`,
          '  "compose logs "*) echo \'postgres-1  | 2026-12-04 10:00:00.000 UTC [1] FATAL:  could not write to file "pg_wal/xlogtemp.1": No space left on device\' ;;',
          '  "compose exec "* | "inspect "*) exit 1 ;;',
          "esac",
          "exit 0",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );

      const env = {};
      for (const [key, value] of Object.entries(process.env)) {
        if (!key.toLowerCase().startsWith("npm_")) {
          env[key] = value;
        }
      }
      env.PATH = `${path.join(directory, "bin")}${path.delimiter}${process.env.PATH}`;
      env.npm_config_update_notifier = "false";
      // The checks of the server have suites of their own (Preflight.test.js).
      env.ONEUPTIME_SKIP_PREFLIGHT = "true";

      const result = spawnSync("npm", ["start"], {
        cwd: directory,
        env,
        encoding: "utf8",
        timeout: 120 * 1000,
      });

      return {
        status: result.status,
        stdout: result.stdout || "",
        output: `${result.stdout || ""}${result.stderr || ""}`,
        calls: fs.existsSync(calls)
          ? fs.readFileSync(calls, "utf8").trim().split("\n")
          : [],
      };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };

  test("Compose cannot start a container: the doctor's findings are printed before npm start exits non-zero, and the status check never runs", () => {
    const result = npmStart(
      '  "compose up "*) echo "dependency failed to start: container oneuptime-postgres-1 is unhealthy" >&2; exit 1 ;;',
      "echo status-check >> docker-calls.log",
    );

    expect(result.status).not.toBe(0);
    expect(result.output).toContain(
      "dependency failed to start: container oneuptime-postgres-1 is unhealthy",
    );
    expect(result.stdout).toContain(
      "npm start did not finish. Running npm run doctor to see why:",
    );
    expect(result.stdout).toContain(
      "  ✗ The postgres service runs, but fails its health check. The app service waits for it, so it has not started. Its last lines:",
    );
    expect(result.stdout).toContain("No space left on device");
    expect(result.stdout).toContain(
      "Fix what is marked ✗, then run npm start again.",
    );
    expect(result.calls).toContain("compose up --remove-orphans -d");
    expect(result.calls).not.toContain("status-check");
    // Not the quiet run that ends a start that worked.
    expect(result.stdout).not.toContain(
      "Run npm run doctor at any time to check again.",
    );
  });

  test("the status check gives up: the doctor runs after its message, and npm start still exits non-zero", () => {
    const result = npmStart(
      "",
      "echo status-check >> docker-calls.log && echo '❌ Error: Maximum retries reached, App still not returning HTTP 200.' && exit 1",
    );
    const gaveUp = result.stdout.indexOf("❌ Error: Maximum retries reached");

    expect(result.status).not.toBe(0);
    expect(result.calls).toContain("compose up --remove-orphans -d");
    expect(result.calls).toContain("status-check");
    expect(gaveUp).toBeGreaterThan(-1);
    expect(
      result.stdout.indexOf(
        "npm start did not finish. Running npm run doctor to see why:",
      ),
    ).toBeGreaterThan(gaveUp);
    expect(result.stdout).toContain(
      "  ✗ The postgres service runs, but fails its health check. The app service waits for it, so it has not started. Its last lines:",
    );
    expect(result.stdout).not.toContain(
      "Run npm run doctor at any time to check again.",
    );
  });
});

/*
 * #12897: npm start schedules the nightly `npm run backup`, and the doctor
 * says what is missing (BackupSchedule.js, tested in BackupSchedule.test.js).
 * Here: what the doctor hands it and does with its answer.
 */
describe("the nightly backup", () => {
  const scheduleThat = (answer) => {
    const calls = [];

    return {
      calls: calls,
      backupSchedule: (given) => {
        calls.push(given);
        return answer || { lines: [], findings: [] };
      },
    };
  };

  test("after npm start it is put in place, and what changed is said before the summary", async () => {
    const schedule = scheduleThat({
      lines: ["  ✓ Backups: npm run backup now runs every day at 03:00."],
      findings: [finding("ok", "npm run backup runs every day at 03:00.")],
    });
    const result = await runDoctor({
      argv: ["--after-start"],
      backupSchedule: schedule.backupSchedule,
    });

    expect(result.code).toBe(0);
    expect(result.output).toBe(
      "  ✓ Backups: npm run backup now runs every day at 03:00.\n✓ Everything looks right.",
    );
    expect(schedule.calls).toHaveLength(1);
    expect(schedule.calls[0].apply).toBe(true);
    expect(schedule.calls[0].settings.get("HOST")).toBe(
      "oneuptime.example.com",
    );
    // The folder npm start ran in, where config.env is.
    expect(path.basename(schedule.calls[0].folder)).toMatch(/^doctor-/);
  });

  test("npm run doctor only checks it, and says what is missing among what needs attention", async () => {
    const schedule = scheduleThat({
      lines: [],
      findings: [
        finding(
          "warn",
          "Nothing runs npm run backup on this server, so it is not backed up.",
          "Run npm run doctor -- --fix (or npm start) to run it every day at 03:00, this server's time.",
        ),
      ],
    });
    const result = await runDoctor({ backupSchedule: schedule.backupSchedule });

    expect(schedule.calls[0].apply).toBe(false);
    expect(result.output).toContain(
      "Nothing runs npm run backup on this server, so it is not backed up.",
    );
    // Worth a look: the doctor still exits 0.
    expect(result.code).toBe(0);
  });

  test("npm run doctor -- --fix puts it in place", async () => {
    const schedule = scheduleThat();

    await runDoctor({
      argv: ["--fix"],
      backupSchedule: schedule.backupSchedule,
    });

    expect(schedule.calls[0].apply).toBe(true);
  });

  test("whether the Enterprise Edition's scheduled backups are on comes from the server's answer, and is undefined when it did not say", async () => {
    for (const [answer, expected] of [
      [serverAnswer([], { areScheduledBackupsOn: true }), true],
      [serverAnswer([], { areScheduledBackupsOn: false }), false],
      [serverAnswer([], { areScheduledBackupsOn: null }), null],
      [serverAnswer(), undefined],
    ]) {
      const schedule = scheduleThat();

      await runDoctor({
        argv: ["--after-start"],
        network: { doctor: { status: 200, json: answer } },
        backupSchedule: schedule.backupSchedule,
      });

      expect(schedule.calls[0].areScheduledBackupsOn).toBe(expected);
    }

    const unanswered = scheduleThat();

    await runDoctor({
      argv: ["--after-start"],
      network: { doctor: { status: 503, json: null } },
      backupSchedule: unanswered.backupSchedule,
    });

    expect(unanswered.calls[0].areScheduledBackupsOn).toBe(undefined);
  });

  test("a folder without backup.sh, as these tests' are, is left alone by the real schedule", async () => {
    const result = await runDoctor({ argv: ["--after-start"] });

    expect(result.output).toBe("✓ Everything looks right.");
  });
});

/*
 * #12899: npm run doctor tries BACKUP_OFFSITE_DESTINATION before a night's
 * copy does (BackupOffsiteCheck.js, tested in BackupOffsiteCheck.test.js).
 * Here: when the doctor asks it, with what, and what it does with its answer.
 */
describe("the copy of each backup off the server", () => {
  const DESTINATION = ["BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime"];

  const checkThat = (answer) => {
    const calls = [];

    return {
      calls: calls,
      offsiteCheck: (given) => {
        calls.push(given);
        return answer || { findings: [] };
      },
    };
  };

  test("npm run doctor tries it, in the folder, with config.env's settings, and says what it found among what needs attention", async () => {
    const check = checkThat({
      findings: [
        finding(
          "warn",
          "npm run backup cannot copy backups off this server, to BACKUP_OFFSITE_DESTINATION: each backup stays on this server only, and each run ends with an error.",
          "Check BACKUP_OFFSITE_DESTINATION and the BACKUP_OFFSITE_* settings beside it in config.env, as the test says above, then run npm run doctor again.",
        ),
      ],
    });
    const result = await runDoctor({
      config: healthyConfig(DESTINATION),
      offsiteCheck: check.offsiteCheck,
    });

    expect(check.calls).toHaveLength(1);
    expect(path.basename(check.calls[0].folder)).toMatch(/^doctor-/);
    expect(check.calls[0].settings.get("BACKUP_OFFSITE_DESTINATION")).toBe(
      "s3://my-bucket/oneuptime",
    );
    expect(check.calls[0].env.BACKUP_OFFSITE_DESTINATION).toBe(
      "s3://my-bucket/oneuptime",
    );
    expect(result.output).toContain(
      "npm run backup cannot copy backups off this server, to BACKUP_OFFSITE_DESTINATION",
    );
    // Worth a look: the doctor still exits 0.
    expect(result.code).toBe(0);
  });

  test("not after npm start, which does not wait on the destination", async () => {
    const check = checkThat();

    await runDoctor({
      argv: ["--after-start"],
      config: healthyConfig(DESTINATION),
      offsiteCheck: check.offsiteCheck,
    });

    expect(check.calls).toEqual([]);
  });

  test("not while Docker does not work, which the doctor says first", async () => {
    const check = checkThat();

    await runDoctor({
      config: healthyConfig(DESTINATION),
      docker: { dockerFails: true },
      offsiteCheck: check.offsiteCheck,
    });

    expect(check.calls).toEqual([]);
  });

  test("with the setting empty, as it ships, the real check says nothing", async () => {
    const result = await runDoctor();

    expect(result.output).not.toContain("off this server");
    expect(result.output).not.toContain("BACKUP_OFFSITE_DESTINATION");
  });
});

/*
 * #12820: npm start schedules `npm run doctor -- --report` (DoctorSchedule.js,
 * tested in DoctorSchedule.test.js), and --report tells OneUptime Health what
 * the run found (HostChecksReport.js, tested in HostChecksReport.test.js).
 * Here: what the doctor hands them, and does with their answers.
 */
describe("the scheduled doctor", () => {
  const HOST_CHECKS_URL = "http://localhost/api/admin/health/host-checks";

  const scheduleThat = (answer) => {
    const calls = [];

    return {
      calls: calls,
      doctorSchedule: (given) => {
        calls.push(given);
        return answer || { lines: [], findings: [], mode: "scheduled" };
      },
    };
  };

  const tellThat = (told) => {
    const calls = [];

    return {
      calls: calls,
      sendHostChecks: (given) => {
        calls.push(given);
        return Promise.resolve(
          told || { told: true, message: null, fix: null },
        );
      },
    };
  };

  // The server's answer while it has the last report of this server's doctor.
  const awaitingAnswer = () => {
    const answer = serverAnswer([], {
      hostChecks: [
        {
          source: "host",
          receivedAt: NOW.toISOString(),
          everyMinutes: 15,
          isOverdue: false,
          skipped: [],
        },
      ],
    });

    return { status: 200, json: answer, body: JSON.stringify(answer) };
  };

  test("after npm start it is put in place, and what changed is said before the summary", async () => {
    const schedule = scheduleThat({
      lines: [
        "  ✓ Checks: npm run doctor -- --report now runs every 15 minutes.",
      ],
      findings: [
        finding("ok", "npm run doctor -- --report runs every 15 minutes."),
      ],
      mode: "scheduled",
    });
    const result = await runDoctor({
      argv: ["--after-start"],
      doctorSchedule: schedule.doctorSchedule,
    });

    expect(result.code).toBe(0);
    expect(result.output).toBe(
      "  ✓ Checks: npm run doctor -- --report now runs every 15 minutes.\n✓ Everything looks right.",
    );
    expect(schedule.calls).toHaveLength(1);
    expect(schedule.calls[0].apply).toBe(true);
    expect(schedule.calls[0].settings.get("HOST")).toBe(
      "oneuptime.example.com",
    );
    // The folder npm start ran in, where config.env is.
    expect(path.basename(schedule.calls[0].folder)).toMatch(/^doctor-/);
  });

  test("npm run doctor only checks it, and --fix puts it in place", async () => {
    const checked = scheduleThat();

    await runDoctor({ doctorSchedule: checked.doctorSchedule });

    expect(checked.calls[0].apply).toBe(false);

    const fixed = scheduleThat();

    await runDoctor({ argv: ["--fix"], doctorSchedule: fixed.doctorSchedule });

    expect(fixed.calls[0].apply).toBe(true);
  });

  test("a folder without docker-compose.yml, as these tests' are, is left alone by the real schedule", async () => {
    const result = await runDoctor({ argv: ["--after-start"] });

    expect(result.output).toBe("✓ Everything looks right.");
    expect(
      result.network.requests.filter((entry) => {
        return entry.url === HOST_CHECKS_URL;
      }),
    ).toEqual([]);
  });

  test("--report tells OneUptime Health the doctor's own findings, without their details, and says it did", async () => {
    const tell = tellThat();
    const result = await runDoctor({
      argv: ["--report"],
      certificate: { error: "ECONNREFUSED" },
      sendHostChecks: tell.sendHostChecks,
    });

    expect(tell.calls).toHaveLength(1);
    expect(tell.calls[0].settings.get("ONEUPTIME_SECRET")).toBe(SECRET);

    const body = tell.calls[0].body;

    // A run by hand: no schedule.
    expect(body.everyMinutes).toBe(null);
    expect(body.report.tool).toBe("npm-run-doctor");
    expect(
      body.report.findings.map((entry) => {
        return entry.id;
      }),
    ).toContain("https-not-answering");

    for (const entry of body.report.findings) {
      expect(entry.source).toBe("host");
      expect(["fix", "warn"]).toContain(entry.level);
      expect(entry.details).toEqual([]);
    }

    expect(body.report.target.folder).toBe(null);
    expect(result.output).toContain(
      "OneUptime Health was told what this run found, and lists it under Seen from the host.",
    );
  });

  test("with the doctor's own request: a POST to the ingress on this server, with the cluster key", async () => {
    const result = await runDoctor({ argv: ["--report"] });

    expect(
      result.network.requests.filter((entry) => {
        return entry.url === HOST_CHECKS_URL;
      }),
    ).toEqual([
      {
        url: HOST_CHECKS_URL,
        method: "POST",
        headers: { Host: "localhost", clusterkey: encodeURIComponent(SECRET) },
      },
    ]);
    // The fake ingress takes nothing there: said, worth a look.
    expect(result.output).toContain(
      "OneUptime did not answer at http://localhost (ECONNREFUSED), so OneUptime Health was not told what this run found.",
    );
    expect(result.code).toBe(0);
  });

  test("a scheduled run says how often it runs, tries no backup destination, and is quiet when all is well", async () => {
    const tell = tellThat();
    const offsite = [];
    const result = await runDoctor({
      argv: ["--report", "--every", "15m", "--quiet"],
      config: healthyConfig([
        "BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime",
      ]),
      offsiteCheck: (given) => {
        offsite.push(given);
        return { findings: [] };
      },
      sendHostChecks: tell.sendHostChecks,
    });

    expect(tell.calls[0].body.everyMinutes).toBe(15);
    expect(offsite).toEqual([]);
    expect(result.output).toBe("");
    expect(result.code).toBe(0);
  });

  test("a report OneUptime did not take is worth a look, with why", async () => {
    const tell = tellThat({
      told: false,
      message:
        "This OneUptime does not take the doctor's reports yet, so OneUptime Health does not show what this server sees.",
      fix: "Update it with npm run update: the next run tells it.",
    });
    const result = await runDoctor({
      argv: ["--report", "--every", "15m", "--quiet"],
      sendHostChecks: tell.sendHostChecks,
    });

    expect(result.output).toContain(
      "This OneUptime does not take the doctor's reports yet",
    );
    expect(result.output).toContain(
      "Update it with npm run update: the next run tells it.",
    );
    expect(result.code).toBe(0);
  });

  test("a finding that says one of the server's own in its place is not sent: the server says it itself", async () => {
    const tell = tellThat();
    const result = await runDoctor({
      argv: ["--report"],
      config: healthyConfig([
        "DATABASE_PASSWORD=please-change-this-to-random-value",
      ]),
      sendHostChecks: tell.sendHostChecks,
    });

    expect(result.output).toContain(
      "DATABASE_PASSWORD in config.env is still the placeholder",
    );
    expect(JSON.stringify(tell.calls[0].body)).not.toContain(
      "DATABASE_PASSWORD",
    );
  });

  test.each([
    [
      ["--every", "15m"],
      "--every says how often a schedule runs --report, so it goes with --report.",
    ],
    [
      ["--report", "--every", "7m"],
      "--every 7m is not how often the doctor may run.",
    ],
    [["--report", "--every"], "--every needs how often the doctor runs."],
  ])("%j is refused before any check", async (argv, message) => {
    const tell = tellThat();
    const result = await runDoctor({
      argv: argv,
      sendHostChecks: tell.sendHostChecks,
    });

    expect(result.code).toBe(2);
    expect(result.output).toContain(message);
    expect(result.docker.calls).toEqual([]);
    expect(tell.calls).toEqual([]);
  });

  test("DOCTOR_SCHEDULE=off: npm start says so while the server still awaits this server's reports", async () => {
    const tell = tellThat();
    const result = await runDoctor({
      argv: ["--after-start"],
      network: { doctor: awaitingAnswer() },
      doctorSchedule: scheduleThat({ lines: [], findings: [], mode: "off" })
        .doctorSchedule,
      sendHostChecks: tell.sendHostChecks,
    });

    expect(
      tell.calls.map((entry) => {
        return entry.body;
      }),
    ).toEqual([{ stopped: true, tool: "npm-run-doctor" }]);
    expect(result.output).toBe(
      "  ✓ Checks: OneUptime Health no longer awaits the reports of npm run doctor -- --report: DOCTOR_SCHEDULE=off in config.env.\n✓ Everything looks right.",
    );
  });

  test("...and says nothing when the server awaits none, when the schedule is on, or in a run that only checks", async () => {
    for (const run of [
      { argv: ["--after-start"], mode: "off", network: {} },
      {
        argv: ["--after-start"],
        mode: "scheduled",
        network: { doctor: awaitingAnswer() },
      },
      { argv: [], mode: "off", network: { doctor: awaitingAnswer() } },
    ]) {
      const tell = tellThat();

      await runDoctor({
        argv: run.argv,
        network: run.network,
        doctorSchedule: scheduleThat({
          lines: [],
          findings: [],
          mode: run.mode,
        }).doctorSchedule,
        sendHostChecks: tell.sendHostChecks,
      });

      expect(tell.calls).toEqual([]);
    }
  });
});

describe("tidied", () => {
  test("npm run run-probes starts only the probe the stock compose file defines", () => {
    const compose = fs.readFileSync(
      path.join(REPO_ROOT, "docker-compose.yml"),
      "utf8",
    );

    expect(ROOT_PACKAGE.scripts["run-probes"]).toBe(
      "sh ./Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d probe-1",
    );
    expect(compose).toMatch(/^ {2}probe-1:$/m);
    expect(compose).not.toMatch(/^ {2}probe-2:$/m);
  });

  test("config.example.env no longer asks people to change the secrets npm start generates", () => {
    expect(TEMPLATE).not.toContain("PLEASE CHANGE");
    expect(TEMPLATE).toContain(
      "# Secrets. npm start gives each one its own random value the first time it runs,",
    );
  });
});

describe("against a real HTTP server standing in for the ingress", () => {
  let server;
  let port;
  // Another server, which nothing should reach.
  let elsewhere;
  let elsewherePort;
  // Where the doctor's path redirects to, when a test says.
  let redirectTo = null;
  // The ONEUPTIME_SECRET the app runs with, which it compares the key with.
  let appKey = SECRET;
  const seen = [];
  const seenElsewhere = [];
  // The Host header of each request the stand-in ingress took, by its path.
  const hosts = [];

  const recordOf = (req) => {
    return {
      method: req.method,
      url: req.url,
      clusterkey: req.headers.clusterkey,
      contentLength: req.headers["content-length"],
      transferEncoding: req.headers["transfer-encoding"],
    };
  };

  beforeAll(async () => {
    server = http.createServer((req, res) => {
      seen.push(recordOf(req));
      hosts.push({ url: req.url, host: req.headers.host });

      if (req.url === READY_PATH) {
        res.writeHead(200);
        res.end("ok");
        return;
      }

      if (req.url === DOCTOR_PATH) {
        if (req.method !== "POST") {
          res.writeHead(GET_OF_THE_DOCTORS_PATH.status, {
            "content-type": "application/json",
          });
          res.end(GET_OF_THE_DOCTORS_PATH.body);
          return;
        }

        if (redirectTo) {
          res.writeHead(307, { location: redirectTo });
          res.end();
          return;
        }

        // As the app compares a key: with its own, URI-encoded (ClusterKeyAuthorization.getClusterKey).
        if (req.headers.clusterkey !== encodeURIComponent(appKey)) {
          res.writeHead(400, { "content-type": "application/json" });
          res.end(JSON.stringify({ error: "Invalid cluster key" }));
          return;
        }

        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify(serverAnswer([EMAIL_NOT_SET_UP])));
        return;
      }

      res.writeHead(404);
      res.end();
    });
    elsewhere = http.createServer((req, res) => {
      seenElsewhere.push(recordOf(req));
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(serverAnswer([EMAIL_NOT_SET_UP])));
    });

    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    port = server.address().port;
    await new Promise((resolve) => {
      elsewhere.listen(0, "127.0.0.1", resolve);
    });
    elsewherePort = elsewhere.address().port;
  });

  afterAll(async () => {
    await new Promise((resolve) => {
      server.close(resolve);
    });
    await new Promise((resolve) => {
      elsewhere.close(resolve);
    });
  });

  beforeEach(() => {
    redirectTo = null;
    appKey = SECRET;
    seen.length = 0;
    seenElsewhere.length = 0;
    hosts.length = 0;
  });

  // The doctor's POST, as the server saw it.
  const DOCTORS_POST = {
    method: "POST",
    url: DOCTOR_PATH,
    clusterkey: SECRET,
    // An empty body, said so.
    contentLength: "0",
    transferEncoding: undefined,
  };

  const runAgainstServer = async (config) => {
    const directory = workspace(config);
    const lines = [];

    try {
      const code = await run({
        cwd: directory,
        env: {},
        argv: [],
        log: (line) => {
          lines.push(line);
        },
        runCommand: fakeDocker().runCommand,
        interfaces: {},
        now: NOW,
      });

      return { code: code, output: lines.join("\n") };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };

  test("the real request reads the server's answer, with the key from config.env", async () => {
    const result = await runAgainstServer(
      healthyConfig([
        `HOST=127.0.0.1:${port}`,
        "HTTP_PROTOCOL=http",
        "PROVISION_SSL=false",
        `ONEUPTIME_HTTP_PORT=127.0.0.1:${port}`,
      ]),
    );

    expect(result.output).toContain("✗ Email: Not set up yet");
    expect(result.code).toBe(1);
    // One request presents the key: the doctor's POST.
    expect(
      seen.filter((entry) => {
        return entry.url === DOCTOR_PATH || entry.clusterkey !== undefined;
      }),
    ).toEqual([DOCTORS_POST]);
    expect(seen).toContainEqual({
      method: "GET",
      url: READY_PATH,
      clusterkey: undefined,
      contentLength: undefined,
      transferEncoding: undefined,
    });
  });

  /*
   * The ingress published on 127.0.0.1 alone, as behind a reverse proxy of
   * one's own: the doctor connects there, and asks for localhost, the name
   * the ingress serves OneUptime under. Asked as 127.0.0.1, the ingress
   * serves a status page's custom domain (#10024).
   */
  test("the real requests go where ONEUPTIME_HTTP_PORT publishes the ingress, under the name localhost", async () => {
    // A HOST of this computer, which the doctor does not ask from outside; the name sent is not HOST's.
    const result = await runAgainstServer(
      healthyConfig([
        "HOST=127.0.0.1",
        "HTTP_PROTOCOL=http",
        "PROVISION_SSL=false",
        `ONEUPTIME_HTTP_PORT=127.0.0.1:${port}`,
      ]),
    );

    expect(hosts).toEqual([
      { url: READY_PATH, host: `localhost:${port}` },
      { url: DOCTOR_PATH, host: `localhost:${port}` },
    ]);
    expect(result.output).not.toContain("does not answer at");
    expect(result.output).toContain("✗ Email: Not set up yet");
  });

  test("a redirect is not followed, so the key reaches no other server", async () => {
    redirectTo = `http://127.0.0.1:${elsewherePort}${DOCTOR_PATH}`;

    const result = await runAgainstServer(
      healthyConfig([
        `HOST=127.0.0.1:${port}`,
        "HTTP_PROTOCOL=http",
        "PROVISION_SSL=false",
        `ONEUPTIME_HTTP_PORT=127.0.0.1:${port}`,
      ]),
    );

    expect(
      seen.filter((entry) => {
        return entry.url === DOCTOR_PATH;
      }),
    ).toEqual([DOCTORS_POST]);
    expect(seenElsewhere).toEqual([]);
    expect(result.output).toContain(
      "OneUptime could not say how its databases, migrations, queues and setup are (HTTP 307).",
    );
  });

  /*
   * Keys with characters URI-encoding changes: + / = @ & %, a Latin-1
   * letter, which Node's http would send as one byte, and letters beyond
   * Latin-1, which it would not send at all.
   */
  test.each([
    ["+ / = @ & %", "Ab+c/d=e@f&g%h"],
    ["a Latin-1 letter", "clé-du-cluster"],
    ["letters beyond Latin-1", "clé-du-cluster-ä-ø-漢字-🔑"],
  ])(
    "a key with %s goes URI-encoded, as the app compares it, and the server's answer is read",
    async (_characters, key) => {
      appKey = key;

      const result = await runAgainstServer(
        healthyConfig([
          `HOST=127.0.0.1:${port}`,
          "HTTP_PROTOCOL=http",
          "PROVISION_SSL=false",
          `ONEUPTIME_HTTP_PORT=127.0.0.1:${port}`,
          `ONEUPTIME_SECRET=${key}`,
        ]),
      );

      expect(
        seen.filter((entry) => {
          return entry.url === DOCTOR_PATH;
        }),
      ).toEqual([
        Object.assign({}, DOCTORS_POST, {
          clusterkey: encodeURIComponent(key),
        }),
      ]);
      expect(result.output).toContain("✗ Email: Not set up yet");
      expect(result.output).not.toContain("did not accept ONEUPTIME_SECRET");
    },
  );

  test("a key the server refuses is said, not a crash", async () => {
    const result = await runAgainstServer(
      healthyConfig([
        `HOST=127.0.0.1:${port}`,
        "HTTP_PROTOCOL=http",
        "PROVISION_SSL=false",
        `ONEUPTIME_HTTP_PORT=127.0.0.1:${port}`,
        `ONEUPTIME_SECRET=${"9".repeat(64)}`,
      ]),
    );

    expect(result.output).toContain("did not accept ONEUPTIME_SECRET");
  });

  // #13114: the app reads its key from the file config.env names, so that file is said, with what to set.
  test("a key the server refuses while config.env names ONEUPTIME_SECRET_FILE: the file, not npm start alone", async () => {
    const result = await runAgainstServer(
      healthyConfig([
        `HOST=127.0.0.1:${port}`,
        "HTTP_PROTOCOL=http",
        "PROVISION_SSL=false",
        `ONEUPTIME_HTTP_PORT=127.0.0.1:${port}`,
        `ONEUPTIME_SECRET=${"9".repeat(64)}`,
        "ONEUPTIME_SECRET_FILE=/etc/oneuptime/oneuptime_secret",
      ]),
    );

    expect(result.output).toContain(
      "OneUptime reads its key from /etc/oneuptime/oneuptime_secret, the file ONEUPTIME_SECRET_FILE in config.env names",
    );
    expect(result.output).toContain(
      "Set ONEUPTIME_SECRET in config.env to the key in that file",
    );
    expect(result.output).not.toContain(
      "Run npm start, so OneUptime runs with the settings in config.env.",
    );
  });

  test("defaultRequest: a GET unless told otherwise, a status and JSON, and an error code for a closed port", async () => {
    const answer = await defaultRequest(
      `http://127.0.0.1:${port}${DOCTOR_PATH}`,
      {
        method: "POST",
        headers: { clusterkey: SECRET },
      },
    );
    const ready = await defaultRequest(
      `http://127.0.0.1:${port}${READY_PATH}`,
      {},
    );
    const closed = await defaultRequest("http://127.0.0.1:1/", {});

    expect(answer.status).toBe(200);
    expect(answer.json.findings[0].id).toBe("setup-email");
    expect(ready).toEqual({ status: 200, body: "ok", json: null });
    expect(seen).toEqual([
      DOCTORS_POST,
      {
        method: "GET",
        url: READY_PATH,
        clusterkey: undefined,
        contentLength: undefined,
        transferEncoding: undefined,
      },
    ]);
    expect(closed.error).toBe("ECONNREFUSED");
  });

  test("defaultRequest answers a redirect with its status, and asks no other server", async () => {
    redirectTo = `http://127.0.0.1:${elsewherePort}${DOCTOR_PATH}`;

    const answer = await defaultRequest(
      `http://127.0.0.1:${port}${DOCTOR_PATH}`,
      {
        method: "POST",
        headers: { clusterkey: SECRET },
      },
    );

    expect(answer.status).toBe(307);
    expect(seen).toEqual([DOCTORS_POST]);
    expect(seenElsewhere).toEqual([]);
  });
});

describe("the Docker Compose guide", () => {
  const guide = fs.readFileSync(
    path.join(
      REPO_ROOT,
      "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
    ),
    "utf8",
  );
  // The English page's sections, in order: every copy has its own words for them, in the same places.
  const englishSections = guide.split("\n").filter((line) => {
    return line.startsWith("## ");
  });

  test("every entry of its troubleshooting list is detected, partly, or not, with the reason", () => {
    const troubleshooting = guide.slice(
      guide.indexOf("\n## Troubleshooting\n"),
      guide.indexOf("\n## Next steps\n"),
    );
    const entries = Array.from(
      troubleshooting.matchAll(/^:::details (.+)$/gm),
    ).map((match) => {
      return match[1];
    });

    expect(entries.length).toBeGreaterThan(5);
    expect(Object.keys(TROUBLESHOOTING_COVERAGE).sort()).toEqual(
      entries.sort(),
    );

    for (const answer of Object.values(TROUBLESHOOTING_COVERAGE)) {
      expect(answer).toMatch(/^(Detected|Partly|Not)\b/);
    }
  });

  test("it documents the command, its errors option and its exit code, and Troubleshooting starts with it", () => {
    const check = guide.slice(
      guide.indexOf("\n## Check your installation\n"),
      guide.indexOf("\n## Troubleshooting\n"),
    );

    expect(check).toContain("```bash\nnpm run doctor\n```");
    expect(check).toContain("```bash\nnpm run doctor -- --logs\n```");
    expect(check).toContain("It exits with `1` when something marked ✗");
    expect(check).toContain("**Everything looks right.**");
    // A proxy in front (#7050), the products switched off (#7481), diagnose.sh's address check (#7051).
    expect(check).toContain(
      "a proxy in front of it passes on the host name and `X-Forwarded-Proto`",
    );
    expect(check).toContain(
      "Lines marked • are worth knowing but no fault, and are not counted: which products are switched off on this server",
    );
    expect(check).toContain("A name in `SERVER_PRODUCTS`");
    expect(check).toContain(
      "`HelmChart/Public/diagnose.sh` prints it, then checks the address people open and its certificate.",
    );
    // Asked inside the containers when OneUptime is not ready (#12808).
    expect(check).toContain(
      "When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container",
    );
    expect(check).toContain(
      "whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why",
    );
    // What --fix makes, on a yes, and what it never does (#12826).
    expect(check).toContain("```bash\nnpm run doctor -- --fix\n```");
    expect(check).toContain(
      "It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all",
    );
    expect(check).toContain(
      "- start a service that stopped, or has no container;",
    );
    expect(check).toContain(
      "In a script, `npm run doctor -- --fix --yes` makes them all without asking.",
    );
    expect(check).toContain(
      "`--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data",
    );
    // The disk each database's volume is on, and the fix that keeps volumes (#12825).
    expect(check).toContain(
      "Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on",
    );
    expect(check).toContain(
      "the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.",
    );
    // Each error's time, the window and a reference's lines (#12824).
    expect(check).toContain(
      "It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`",
    );
    expect(check).toContain(
      "```bash\nnpm run doctor -- --logs --reference 1a2b3c4d\n```",
    );
    expect(check).toContain(
      "from the last 24 hours unless `--since` says otherwise",
    );
    expect(
      guide.slice(guide.indexOf("\n## Troubleshooting\n")).split("\n")[3],
    ).toBe(
      "Start with `npm run doctor`: it names most of the problems below, with their fixes.",
    );
    // npm start runs it when a start fails, and still fails (#12806).
    expect(check).toContain(
      "When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops",
    );
    expect(check).toContain(
      "It still ends with an error, so a script that runs `npm start` stops too.",
    );
  });

  // The entry for the status check's "Maximum retries reached": npm run doctor first (#12806).
  const retriesEntryOf = (page) => {
    const entry = page.slice(
      page.search(/^:::details .*"Maximum retries reached"/m),
    );

    return entry.slice(0, entry.indexOf("\n:::\n"));
  };

  test('the "Maximum retries reached" entry names npm run doctor first, which npm start has just run', () => {
    const entry = retriesEntryOf(guide);
    const doctor = entry.indexOf("```bash\nnpm run doctor\n```");

    expect(entry.split("\n")[1]).toBe(
      "`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:",
    );
    expect(doctor).toBeGreaterThan(-1);
    expect(doctor).toBeLessThan(entry.indexOf("npm run ps"));
  });

  test.each([
    "da",
    "de",
    "es",
    "fa",
    "fr",
    "hi",
    "it",
    "ja",
    "ko",
    "nl",
    "no",
    "pt",
    "ru",
    "sv",
    "zh-CN",
    "zh-TW",
  ])(
    "%s documents it too, in the same place, with the same commands",
    (language) => {
      const page = fs.readFileSync(
        path.join(
          REPO_ROOT,
          `packages/App/FeatureSet/Docs/Content/${language}/installation/docker-compose.md`,
        ),
        "utf8",
      );
      const headings = page.split("\n").filter((line) => {
        return line.startsWith("## ");
      });
      const checkAt = englishSections.indexOf("## Check your installation");
      const troubleshootingAt = englishSections.indexOf("## Troubleshooting");

      expect(headings).toHaveLength(englishSections.length);

      const check = page.slice(
        page.indexOf(`\n${headings[checkAt]}\n`),
        page.indexOf(`\n${headings[checkAt + 1]}\n`),
      );

      expect(check).toContain("```bash\nnpm run doctor\n```");
      expect(check).toContain("```bash\nnpm run doctor -- --logs\n```");
      expect(check).toContain(
        "```bash\nnpm run doctor -- --logs --reference 1a2b3c4d\n```",
      );
      expect(check).toContain("`--since 6h`");
      // The free disk paragraph, by its command: its words are each language's own.
      expect(check).toContain("`npm run cleanup`");
      expect(check).toContain("npm run doctor -- --fix --yes");
      expect(check).toContain("`config.env.bak-<date>-<time>`");
      expect(check).toContain("`1`");
      expect(check).toContain("**Everything looks right.**");
      expect(check).toContain("HelmChart/Public/diagnose.sh");
      // The proxy check, the note's mark and SERVER_PRODUCTS, written as the doctor writes them.
      expect(check).toContain("`X-Forwarded-Proto`");
      expect(check).toContain("•");
      expect(check).toContain("`SERVER_PRODUCTS`");
      expect(
        page
          .slice(page.indexOf(`\n${headings[troubleshootingAt]}\n`))
          .split("\n")[3],
      ).toContain("`npm run doctor`");
      /*
       * npm start runs it when a start fails, and "Maximum retries reached"
       * names it first (#12806): the paragraph by its commands, `npm start`
       * then `npm run update`, as its words are each language's own.
       */
      expect(check).toMatch(/`npm start`[^\n]*`npm run update`/);
      const retries = retriesEntryOf(page);
      const doctor = retries.indexOf("```bash\nnpm run doctor\n```");

      expect(doctor).toBeGreaterThan(-1);
      expect(doctor).toBeLessThan(retries.indexOf("npm run ps"));
    },
  );
});

/*
 * npm run doctor -- --fix (#12826): config.env kept in a copy and written
 * whole or not at all, three secrets it never changes, and each other fix
 * named with its command and made only on a yes - or with --yes.
 */
describe("npm run doctor -- --fix: a copy of config.env, whole writes, and fixes made on a yes (#12826)", () => {
  const PLACEHOLDER = "please-change-this-to-random-value";
  const BACKUP = "config.env.bak-20261112-100000";
  // config.env as npm start leaves it, but with `keys` at the placeholder.
  const configWithPlaceholders = (keys) => {
    return healthyConfig()
      .split("\n")
      .map((line) => {
        const key = line.split("=")[0];

        return keys.indexOf(key) === -1 ? line : `${key}=${PLACEHOLDER}`;
      })
      .join("\n");
  };
  const lineOf = (config, key) => {
    return config.split("\n").find((line) => {
      return line.indexOf(`${key}=`) === 0;
    });
  };
  const STOPPED_RUNNER = SERVICES.map((service) => {
    return service === "global-runner"
      ? running(service, { State: "exited", ExitCode: 0 })
      : running(service);
  });
  const START = "docker compose up -d --no-recreate global-runner";
  const answering = (answer, asked) => {
    return (question, sofar) => {
      asked.push(Object.assign({ question: question }, sofar));

      return Promise.resolve(answer);
    };
  };

  test("config.env is kept as it was in a copy, then written whole with the fix", async () => {
    const config = configWithPlaceholders(["REGISTER_PROBE_KEY"]);
    const result = await runDoctor({ argv: ["--fix"], config: config });

    expect(Object.keys(result.files).sort()).toEqual(["config.env", BACKUP]);
    expect(result.files[BACKUP]).toBe(config);
    expect(lineOf(result.files["config.env"], "REGISTER_PROBE_KEY")).toMatch(
      /^REGISTER_PROBE_KEY=[0-9a-f]{64}$/,
    );
    expect(result.output).toContain(
      [
        "  ✓ Fixed: Generated values for REGISTER_PROBE_KEY in config.env.",
        `  • Kept config.env as it was in ${BACKUP}: copy it back to undo this.`,
        "  • Run npm start so running containers pick up the updated config.env.",
      ].join("\n"),
    );
    // The mark of a note, which StartOutput's MARKS has none of.
    expect(result.output).not.toContain("undefined");
  });

  test("on a full disk config.env is left whole as it was, with no copy or temporary file, and the doctor says so", async () => {
    const config = configWithPlaceholders(["REGISTER_PROBE_KEY"]);
    // Writing the new config.env stops halfway, as on a full disk.
    const fileSystem = Object.assign({}, fs, {
      writeFileSync: (target, contents) => {
        if (typeof target !== "number") {
          return fs.writeFileSync(target, contents);
        }

        fs.writeSync(target, String(contents).slice(0, 40));
        throw Object.assign(
          new Error("ENOSPC: no space left on device, write"),
          { code: "ENOSPC" },
        );
      },
    });
    const result = await runDoctor({
      argv: ["--fix"],
      config: config,
      fileSystem: fileSystem,
    });

    expect(result.files).toEqual({ "config.env": config });
    expect(result.code).toBe(1);
    expect(result.output).toContain(
      [
        "  ✗ config.env could not be changed, so it is as it was: the disk it is on is full (ENOSPC).",
        "      Fix: Free up space on that disk, then run npm run doctor -- --fix again.",
      ].join("\n"),
    );
    expect(result.output).not.toContain("Fixed:");
  });

  test("--fix --yes never changes DATABASE_PASSWORD, ENCRYPTION_SECRET or ONEUPTIME_SECRET of an install whose database exists", async () => {
    const kept = ["DATABASE_PASSWORD", "ENCRYPTION_SECRET", "ONEUPTIME_SECRET"];
    const config = configWithPlaceholders(kept.concat(["REGISTER_PROBE_KEY"]));
    // PostgreSQL runs, its database made long ago.
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      config: config,
    });
    const written = result.files["config.env"];

    for (const key of kept) {
      expect(lineOf(written, key)).toBe(`${key}=${PLACEHOLDER}`);
    }

    expect(lineOf(written, "REGISTER_PROBE_KEY")).not.toBe(
      `REGISTER_PROBE_KEY=${PLACEHOLDER}`,
    );
    // What is left is said, with who changes it.
    expect(result.output).toContain(
      "ONEUPTIME_SECRET in config.env is still the placeholder config.example.env ships",
    );
    expect(result.output).toContain(
      "DATABASE_PASSWORD in config.env is still the placeholder config.example.env ships",
    );
  });

  test("a stopped service is started only after it is named with its command, and a yes", async () => {
    const asked = [];
    const result = await runDoctor({
      argv: ["--fix"],
      docker: { containers: STOPPED_RUNNER },
      ask: answering("y", asked),
    });

    expect(asked).toHaveLength(1);
    expect(asked[0].question).toBe("  Start it? [y/N] ");
    // Named, with the command, before it is asked; started only after.
    expect(asked[0].output).toContain(
      [
        "What --fix can make now, each only when you say yes:",
        "  Start the global-runner service, which is stopped:",
        `      ${START}`,
      ].join("\n"),
    );
    expect(asked[0].calls).not.toContain(START);
    expect(result.docker.calls).toContain(START);
    expect(
      result.docker.options[result.docker.calls.indexOf(START)].timeout,
    ).toBe(10 * 60 * 1000);
    expect(result.output).toContain(
      [
        "  ✓ Started the global-runner service.",
        "Run npm run doctor again to see what is left.",
      ].join("\n"),
    );
    // What it found is said as before, and counted.
    expect(result.output).toContain(
      "  ✗ The global-runner service stopped (exit code 0).",
    );
    expect(result.code).toBe(1);
  });

  test("a no, or no answer, starts nothing", async () => {
    for (const answer of ["n", "", "maybe"]) {
      const result = await runDoctor({
        argv: ["--fix"],
        docker: { containers: STOPPED_RUNNER },
        ask: answering(answer, []),
      });

      expect(result.docker.calls).not.toContain(START);
      expect(result.output).toContain("  • Left as it is.");
      expect(result.output).not.toContain("Run npm run doctor again");
    }
  });

  test("--fix --yes starts it without asking", async () => {
    const ask = jest.fn();
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      docker: { containers: STOPPED_RUNNER },
      ask: ask,
    });

    expect(ask).not.toHaveBeenCalled();
    expect(result.docker.calls).toContain(START);
    expect(result.output).toContain(
      [
        "What --fix makes now, as --yes says:",
        "  Start the global-runner service, which is stopped:",
        `      ${START}`,
        "  ✓ Started the global-runner service.",
      ].join("\n"),
    );
  });

  test("where no one can answer, and without --yes, each fix is only named", async () => {
    const result = await runDoctor({
      argv: ["--fix"],
      docker: { containers: STOPPED_RUNNER },
    });

    expect(result.docker.calls).not.toContain(START);
    expect(result.output).toContain(
      [
        "  Start the global-runner service, which is stopped:",
        `      ${START}`,
        "No one can answer here, so none was made: run npm run doctor -- --fix --yes to make them.",
      ].join("\n"),
    );
  });

  test("without --fix nothing is offered, asked or run", async () => {
    const ask = jest.fn();
    const result = await runDoctor({
      argv: ["--yes"],
      docker: { containers: STOPPED_RUNNER },
      ask: ask,
    });

    expect(ask).not.toHaveBeenCalled();
    expect(result.docker.calls).not.toContain(START);
    expect(result.output).not.toContain("What --fix");
  });

  test("a start that fails says what Docker said", async () => {
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      docker: {
        containers: STOPPED_RUNNER,
        composeUp: {
          status: 1,
          stdout: "",
          stderr:
            " Container oneuptime-global-runner-1  Starting\nError response from daemon: driver failed programming external connectivity",
        },
      },
    });

    expect(result.output).toContain(
      "  ✗ It could not be started: Error response from daemon: driver failed programming external connectivity.",
    );
    expect(result.output).not.toContain("Run npm run doctor again");
  });

  test("a service with no container is started, and one killed for memory or restarting is not", async () => {
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      docker: {
        containers: SERVICES.filter((service) => {
          return service !== "global-runner";
        }).map((service) => {
          if (service === "probe-1") {
            return running(service, {
              State: "exited",
              ExitCode: 137,
              OOMKilled: true,
            });
          }

          return service === "ingress"
            ? running(service, { State: "restarting" })
            : running(service);
        }),
      },
    });
    const starts = result.docker.calls.filter((call) => {
      return call.indexOf("docker compose up") === 0;
    });

    expect(result.output).toContain(
      "  ✗ The global-runner service is not running: it has no container.",
    );
    expect(starts).toEqual([
      "docker compose up -d --no-recreate global-runner",
    ]);
    expect(result.output).toContain(
      "  Start the global-runner service, which has no container:",
    );
  });

  test("a service the others wait for is started with them", async () => {
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      docker: {
        containers: SERVICES.map((service) => {
          if (service === "app") {
            return running(service, { State: "exited", ExitCode: 1 });
          }

          return ["ingress", "probe-1", "global-runner"].indexOf(service) !== -1
            ? running(service, { State: "created" })
            : running(service);
        }),
      },
    });
    const starts = result.docker.calls.filter((call) => {
      return call.indexOf("docker compose up") === 0;
    });

    expect(starts).toHaveLength(1);
    expect(starts[0].split(" ").slice(5).sort()).toEqual(
      ["app", "global-runner", "ingress", "probe-1"].sort(),
    );
    expect(starts[0].split(" ")[5]).toBe("app");
  });

  test("the containers' Compose files are named, so a fix keeps the install on the low-RAM overlay", async () => {
    const labels =
      "com.docker.compose.config-hash=4c1b,com.docker.compose.project=oneuptime,com.docker.compose.project.config_files=/srv/oneuptime/docker-compose.yml,/srv/oneuptime/docker-compose.low-ram.yml,com.docker.compose.service=app";
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      docker: {
        containers: STOPPED_RUNNER.map((container) => {
          return Object.assign({}, container, { Labels: labels });
        }),
      },
    });

    expect(result.docker.calls).toContain(
      "docker compose -f /srv/oneuptime/docker-compose.yml -f /srv/oneuptime/docker-compose.low-ram.yml up -d --no-recreate global-runner",
    );
  });

  test("the services that use what --fix changed in config.env are offered a recreate", async () => {
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      config: configWithPlaceholders(["REGISTER_PROBE_KEY"]),
      docker: {
        rendered: {
          services: {
            app: { environment: { REGISTER_PROBE_KEY: "anything" } },
            ingress: { environment: { ONEUPTIME_HTTP_PORT: "80" } },
          },
        },
      },
    });

    expect(result.docker.calls).toContain("docker compose up -d --no-deps app");
    expect(result.output).toContain(
      [
        "  Recreate the app service, which uses what --fix changed in config.env, so it runs with it:",
        "      docker compose up -d --no-deps app",
        "  ✓ Recreated the app service.",
      ].join("\n"),
    );
  });

  describe("the bundled probes and the ingress's port", () => {
    const MOVED = healthyConfig([
      "ONEUPTIME_HTTP_PORT=8080",
      "GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost",
    ]);
    const ingressOn = (port) => {
      return SERVICES.map((service) => {
        return service === "ingress"
          ? running(service, {
              Publishers: [
                {
                  URL: "0.0.0.0",
                  TargetPort: 7849,
                  PublishedPort: port,
                  Protocol: "tcp",
                },
              ],
            })
          : running(service);
      });
    };

    test("a probe calling where the ingress is not is something to fix, and --fix points it there and recreates it", async () => {
      const result = await runDoctor({
        argv: ["--fix", "--yes"],
        config: MOVED,
        docker: { containers: ingressOn(8080) },
      });

      expect(result.output).toContain(
        [
          "  ✗ The bundled probe calls OneUptime where the ingress is not (GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost in config.env): ONEUPTIME_HTTP_PORT publishes the ingress at http://localhost:8080. It reaches nothing there, so it shows Disconnected and runs no monitor.",
          "      Fix: Run npm run doctor -- --fix to point it at the ingress, or npm start.",
        ].join("\n"),
      );
      expect(result.output).toContain(
        [
          "  Point the bundled probe at the ingress: GLOBAL_PROBE_1_ONEUPTIME_URL becomes http://localhost:8080 in config.env, and the probe-1 service is recreated with it:",
          "      GLOBAL_PROBE_1_ONEUPTIME_URL becomes http://localhost:8080 in config.env, then docker compose up -d --no-deps probe-1",
          "  ✓ Pointed the bundled probe at the ingress, at http://localhost:8080.",
        ].join("\n"),
      );
      expect(
        lineOf(result.files["config.env"], "GLOBAL_PROBE_1_ONEUPTIME_URL"),
      ).toBe("GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:8080");
      expect(result.files[BACKUP]).toBe(MOVED);
      expect(result.docker.calls).toContain(
        "docker compose up -d --no-deps probe-1",
      );
    });

    test("while the ingress still runs where it was, npm start moves both, and --fix offers nothing", async () => {
      const result = await runDoctor({
        argv: ["--fix", "--yes"],
        config: MOVED,
        docker: { containers: ingressOn(80) },
      });

      expect(result.output).toContain(
        [
          "  ! The bundled probe calls OneUptime where the ingress is not (GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost in config.env): ONEUPTIME_HTTP_PORT publishes the ingress at http://localhost:8080. Started with these settings, it would reach nothing there.",
          "      Fix: Run npm start: it publishes the ingress where ONEUPTIME_HTTP_PORT says, and points the probe at it.",
        ].join("\n"),
      );
      expect(result.output).not.toContain("Point the bundled probe");
      expect(result.files["config.env"]).toBe(MOVED);
    });

    // While the ingress takes the PROXY protocol, at 7848 (#12980).
    test("a probe calling where the ingress takes only the PROXY protocol is pointed at 7848", async () => {
      const config = healthyConfig([
        "INGRESS_PROXY_PROTOCOL=true",
        "INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8",
        "GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost",
      ]);
      const result = await runDoctor({
        argv: ["--fix", "--yes"],
        config: config,
        docker: { containers: ingressOn(80) },
      });

      expect(result.output).toContain(
        "  ✗ The bundled probe calls OneUptime where the ingress is not (GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost in config.env): with INGRESS_PROXY_PROTOCOL=true, the ingress takes this server's own requests at http://localhost:7848 alone. It reaches nothing there, so it shows Disconnected and runs no monitor.",
      );
      expect(
        lineOf(result.files["config.env"], "GLOBAL_PROBE_1_ONEUPTIME_URL"),
      ).toBe("GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:7848");
    });

    test("a probe npm start pointed at the ingress says nothing", async () => {
      const result = await runDoctor({
        config: healthyConfig([
          "ONEUPTIME_HTTP_PORT=8080",
          "GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:8080",
        ]),
        docker: { containers: ingressOn(8080) },
      });

      expect(result.output).not.toContain("The bundled probe");
    });
  });

  test("on a nearly full disk, --fix removes the images of earlier OneUptime versions no container uses", async () => {
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      docker: {
        free: 1000 * 1000 * 1000,
        images: [
          "aaaaaaaaaaaa oneuptime/app:release",
          "bbbbbbbbbbbb oneuptime/app:<none>",
          "cccccccccccc oneuptime/probe:9.1.0",
          "dddddddddddd oneuptime/probe:release",
          "eeeeeeeeeeee oneuptime/app:<none>",
        ].join("\n"),
        // A container made before an update pulled the new release: by its image's ID.
        imagesInUse: [
          "oneuptime/app:release",
          "oneuptime/probe:release",
          "eeeeeeeeeeee",
          "postgres:15",
        ].join("\n"),
      },
    });

    expect(result.docker.calls).toContain(
      "docker image ls --filter reference=oneuptime/* --format {{.ID}} {{.Repository}}:{{.Tag}}",
    );
    expect(result.docker.calls).toContain(
      "docker image rm bbbbbbbbbbbb oneuptime/probe:9.1.0",
    );
    expect(result.output).toContain(
      "  Remove the 2 images of earlier OneUptime versions that no container uses, to free up disk:",
    );
    // Never a volume.
    expect(
      result.docker.calls.filter((call) => {
        return call.indexOf("volume") !== -1 || call.indexOf("prune") !== -1;
      }),
    ).toEqual([]);
  });

  test("a disk with room offers no image removal", async () => {
    const result = await runDoctor({
      argv: ["--fix", "--yes"],
      docker: { images: "bbbbbbbbbbbb oneuptime/app:<none>" },
    });

    expect(
      result.docker.calls.filter((call) => {
        return call.indexOf("docker image") === 0;
      }),
    ).toEqual([]);
  });
});

describe("doctor --fix, new health checks, and low-RAM Compose hardening (#11687)", () => {
  const yaml = require("js-yaml");

  test("configFindings flags ENCRYPTION_SECRET placeholder, CNAME placeholder, and broken backup passwords", () => {
    const found = configFindings(
      settingsOf([
        "HOST=oneuptime.mycompany.io",
        "HTTP_PROTOCOL=https",
        "PROVISION_SSL=false",
        "ENCRYPTION_SECRET=please-change-this-to-random-value",
        "STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com",
        "DASHBOARD_CNAME_RECORD=oneuptime.yourcompany.com",
        "DATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}",
        "DATABASE_RESTORE_PASSWORD=${DATABASE_PASSWORD}",
      ]),
      {},
    );

    const text = found
      .map((entry) => {
        return `${entry.level}:${entry.message}`;
      })
      .join("\n");

    expect(text).toContain("warn:ENCRYPTION_SECRET in config.env is still");
    expect(text).toContain(
      "warn:STATUS_PAGE_CNAME_RECORD and DASHBOARD_CNAME_RECORD in config.env still point at the example placeholder oneuptime.yourcompany.com",
    );
    expect(text).toContain(
      "warn:DATABASE_BACKUP_PASSWORD and DATABASE_RESTORE_PASSWORD in config.env hold an unexpanded or placeholder password",
    );
  });

  test("serviceFindings diagnoses OOMKilled containers and probe passive-port collisions", () => {
    const oom = serviceFindings(
      ["app"],
      [running("app", { State: "exited", ExitCode: 137, OOMKilled: true })],
      () => {
        return ["Killed"];
      },
    );

    expect(oom[0].level).toBe("fix");
    expect(oom[0].message).toContain("OOMKilled");
    // The low-RAM profile as config.env keeps it, as npm start and the guide say (#12848).
    expect(oom[0].fix).toBe(
      "Give Docker more RAM, or turn on the low-RAM profile, which runs monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry: set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env, then run npm start.",
    );

    // With the profile on already, by the setting or by COMPOSE_FILE: the container's own limit.
    for (const line of [
      "ONEUPTIME_COMPOSE_OVERLAY=low-ram",
      "COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml",
    ]) {
      expect(
        serviceFindings(
          ["app"],
          [running("app", { State: "exited", ExitCode: 137, OOMKilled: true })],
          () => {
            return ["Killed"];
          },
          readSettings(`${line}\n`),
        )[0].fix,
      ).toBe(
        "Give Docker more RAM. The low-RAM profile is on, and holds each container to a memory limit of its own: to raise this one's, set its mem_limit in docker-compose.override.yml, which npm start reads after the profile, then run npm start.",
      );
    }

    const collision = serviceFindings(
      ["probe-1"],
      [running("probe-1", { State: "restarting" })],
      () => {
        return [
          "Error: listen EADDRINUSE: address already in use 0.0.0.0:5140",
        ];
      },
    );

    /*
     * probe-1's own settings in config.env, which docker-compose.base.yml
     * hands it: PROBE_SYSLOG_RECEIVER_ENABLED there would change nothing
     * (#12979, ProbeReceiverPorts.test.js).
     */
    expect(collision[0].level).toBe("fix");
    expect(collision[0].fix).toContain(
      "GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED=false",
    );
    expect(collision[0].fix).toContain("GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT");
    expect(collision[0].fix).not.toMatch(/(?<!GLOBAL_)PROBE_SYSLOG_RECEIVER/);
  });

  /*
   * What the app logs as it stops at start on a key check its
   * ENCRYPTION_SECRET does not read (#12874,
   * Common/Server/Utils/EncryptionKeyCheck.ts): the server cannot say it,
   * so the doctor finds it in the log of the services that stopped.
   */
  const ENCRYPTION_SECRET_MISMATCH_LOG = [
    "app-1  | ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match. Set ENCRYPTION_SECRET back to the value it had when the data was written (your config.env backup, the <release>-secrets Secret, or your secret store). OneUptime did not start, so nothing is written with the wrong key. To start it with this key anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH to true.",
    "app-1  | App Init Failed:",
    "app-1  | EncryptionSecretMismatchError: ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match. OneUptime did not start.",
  ];

  test("a service that stopped because ENCRYPTION_SECRET is not the database's key is named, with the value to set back (#12874)", () => {
    expect(ENCRYPTION_SECRET_MISMATCH_LOG[0]).toContain(
      ENCRYPTION_SECRET_MISMATCH_LINE,
    );

    const found = encryptionSecretMismatchFindings(
      ["app", "worker", "ingress"],
      [
        running("app", { State: "restarting" }),
        running("worker", { State: "exited", ExitCode: 1 }),
        running("ingress"),
      ],
      (service) => {
        return service === "ingress" ? [] : ENCRYPTION_SECRET_MISMATCH_LOG;
      },
    );

    expect(found).toEqual([
      finding(
        "encryption-secret-mismatch",
        "fix",
        "ENCRYPTION_SECRET in config.env is not the key this database was encrypted with, so app, worker stopped at start: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
        "Set ENCRYPTION_SECRET in config.env back to the value it had when the data was written (your config.env backup or your secret store), then run npm start. https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database",
      ),
    ]);
  });

  test("with the key read from the file ENCRYPTION_SECRET_FILE names, the finding names the file, and the fix is the file's (#12881)", () => {
    expect(
      encryptionSecretMismatchFindings(
        ["app"],
        [running("app", { State: "restarting" })],
        () => {
          return ENCRYPTION_SECRET_MISMATCH_LOG;
        },
        "/run/secrets/encryption_secret",
      ),
    ).toEqual([
      finding(
        "encryption-secret-mismatch",
        "fix",
        "ENCRYPTION_SECRET, read from /run/secrets/encryption_secret (ENCRYPTION_SECRET_FILE in config.env), is not the key this database was encrypted with, so app stopped at start: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
        "Put the value ENCRYPTION_SECRET had when the data was written (your config.env backup or your secret store) back in that file, then run npm start. https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database",
      ),
    ]);
  });

  test("a running service that logged it - started anyway with ALLOW_ENCRYPTION_SECRET_MISMATCH - is the server's to say, and a stopped one that did not is not this", () => {
    expect(
      encryptionSecretMismatchFindings(["app"], [running("app")], () => {
        return ENCRYPTION_SECRET_MISMATCH_LOG;
      }),
    ).toEqual([]);
    expect(
      encryptionSecretMismatchFindings(
        ["app"],
        [running("app", { State: "exited", ExitCode: 1 })],
        () => {
          return ["app-1  | Error: connect ECONNREFUSED 127.0.0.1:5432"];
        },
      ),
    ).toEqual([]);
    // A service with no container is serviceFindings' to say.
    expect(
      encryptionSecretMismatchFindings(["app"], [], () => {
        return ENCRYPTION_SECRET_MISMATCH_LOG;
      }),
    ).toEqual([]);
  });

  test("npm run doctor says it when the app stopped over ENCRYPTION_SECRET, with the stopped service's log", async () => {
    const result = await runDoctor({
      docker: {
        containers: SERVICES.map((service) => {
          return service === "app"
            ? running(service, { State: "restarting" })
            : running(service);
        }),
        logs: { app: `${ENCRYPTION_SECRET_MISMATCH_LOG.join("\n")}\n` },
      },
      network: { ready: { error: "ECONNREFUSED" } },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "ENCRYPTION_SECRET in config.env is not the key this database was encrypted with, so app stopped at start",
    );
    expect(result.output).toContain(
      "Set ENCRYPTION_SECRET in config.env back to the value it had when the data was written",
    );
  });

  test("npm run doctor names the file when config.env has the app read the key from one (#12881)", async () => {
    const result = await runDoctor({
      config: `${healthyConfig()}\nENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret\n`,
      docker: {
        containers: SERVICES.map((service) => {
          return service === "app"
            ? running(service, { State: "restarting" })
            : running(service);
        }),
        logs: { app: `${ENCRYPTION_SECRET_MISMATCH_LOG.join("\n")}\n` },
      },
      network: { ready: { error: "ECONNREFUSED" } },
    });

    expect(result.code).toBe(1);
    expect(result.output).toContain(
      "ENCRYPTION_SECRET, read from /run/secrets/encryption_secret (ENCRYPTION_SECRET_FILE in config.env), is not the key this database was encrypted with, so app stopped at start",
    );
    expect(result.output).not.toContain(
      "Set ENCRYPTION_SECRET in config.env back",
    );
  });

  /*
   * What node prints as it stops on a full heap. Under a memory limit of
   * its own (#12131), a Node.js service that needs more stops this way
   * rather than run the server out of memory, and restarts.
   */
  const HEAP_OUT_OF_MEMORY = [
    "<--- Last few GCs --->",
    "[7:0x6a1b2c0]   981234 ms: Mark-Compact 1915.2 (1952.6) -> 1911.8 (1953.1) MB, 1630.21 / 0.00 ms  (average mu = 0.093, current mu = 0.012) allocation failure; scavenge might not succeed",
    "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory",
  ];

  // OneUptime's services run no Node.js any more (#14756): a full heap's last lines name no heap to raise.
  test("serviceFindings: a service that keeps restarting, or stopped, on a Node.js heap out of memory names no heap to raise", () => {
    const logsOf = () => {
      return HEAP_OUT_OF_MEMORY;
    };
    const settings = settingsOf(["APP_NODE_MAX_HEAP_MB=1920"]);
    const restarting = serviceFindings(
      ["app"],
      [running("app", { State: "restarting" })],
      logsOf,
      settings,
    );
    const stopped = serviceFindings(
      ["app"],
      [running("app", { State: "exited", ExitCode: 134 })],
      logsOf,
      settings,
    );

    expect(restarting[0].message).toBe(
      "The app service keeps restarting, so it never stays up. Its last lines:",
    );
    expect(restarting[0].fix).toBe(
      "Read the lines above. For more, run npm run logs -- app.",
    );
    expect(restarting[0].details).toEqual(HEAP_OUT_OF_MEMORY);
    expect(stopped[0].message).toBe(
      "The app service stopped (exit code 134). Its last lines:",
    );
    expect(stopped[0].fix).toBe(
      "Read the lines above. For more, run npm run logs -- app. Then run npm start to start it again.",
    );
  });

  test("applySafeConfigFixes repairs placeholders, CNAME records, and backup passwords while leaving DATABASE_PASSWORD, ENCRYPTION_SECRET, ONEUPTIME_SECRET and an empty ACME key untouched", () => {
    const input = [
      "HOST=oneuptime.mycompany.io",
      "HTTP_PROTOCOL=https",
      "PROVISION_SSL=true",
      "LETS_ENCRYPT_ACCOUNT_KEY=",
      "ONEUPTIME_SECRET=please-change-this-to-random-value",
      "REGISTER_PROBE_KEY=please-change-this-to-random-value",
      "DATABASE_PASSWORD=please-change-this-to-random-value",
      "ENCRYPTION_SECRET=please-change-this-to-random-value",
      "STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com",
      "DASHBOARD_CNAME_RECORD=oneuptime.yourcompany.com",
      "DATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}",
      "DATABASE_RESTORE_PASSWORD=${DATABASE_PASSWORD}",
      "",
    ].join("\n");

    const fixed = applySafeConfigFixes(input, {
      makeSecret: () => {
        return "9".repeat(64);
      },
    });

    expect(fixed.fixes.length).toBe(3);
    expect(fixed.fixes[0]).toBe(
      "Generated values for REGISTER_PROBE_KEY in config.env.",
    );
    const updated = readSettings(fixed.contents);
    expect(updated.get("REGISTER_PROBE_KEY")).toBe("9".repeat(64));
    // Every service takes a new cluster key together: npm start's to give (#12826).
    expect(updated.get("ONEUPTIME_SECRET")).toBe(
      "please-change-this-to-random-value",
    );
    // The server makes its own account key and keeps it (#13274).
    expect(updated.get("LETS_ENCRYPT_ACCOUNT_KEY")).toBe("");
    expect(updated.get("STATUS_PAGE_CNAME_RECORD")).toBe(
      "oneuptime.mycompany.io",
    );
    expect(updated.get("DASHBOARD_CNAME_RECORD")).toBe(
      "oneuptime.mycompany.io",
    );
    expect(updated.get("DATABASE_BACKUP_PASSWORD")).toBe("");
    expect(updated.get("DATABASE_RESTORE_PASSWORD")).toBe("");
    // Must NEVER silently rotate DATABASE_PASSWORD or ENCRYPTION_SECRET.
    expect(updated.get("DATABASE_PASSWORD")).toBe(
      "please-change-this-to-random-value",
    );
    expect(updated.get("ENCRYPTION_SECRET")).toBe(
      "please-change-this-to-random-value",
    );

    // Idempotent on second run.
    const second = applySafeConfigFixes(fixed.contents);
    expect(second.fixes).toEqual([]);
  });

  test("run() with --fix writes safe config fixes before running checks", async () => {
    const result = await runDoctor({
      argv: ["--fix"],
      config: healthyConfig([
        "LETS_ENCRYPT_ACCOUNT_KEY=",
        "DATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}",
        "STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com",
      ]),
    });

    expect(result.code).toBe(0);
    expect(result.output).toContain(
      "Fixed: Cleared unexpanded ${DATABASE_PASSWORD}",
    );
    expect(result.output).toContain("Fixed: Updated STATUS_PAGE_CNAME_RECORD");
    expect(result.output).toContain("Everything looks right.");
  });

  /*
   * Where a Docker Compose install keeps its ACME account key (#13274): the
   * server makes it on first use and keeps it, encrypted, in PostgreSQL. A
   * key --fix wrote into an empty LETS_ENCRYPT_ACCOUNT_KEY took the place of
   * the one the server kept, and moved the install to a new ACME account
   * without a word, on every run with PROVISION_SSL=true.
   */
  describe("the Let's Encrypt account key, the server's to make and keep (#13274)", () => {
    const keyAfterFix = async (line) => {
      const result = await runDoctor({
        argv: ["--fix"],
        config: healthyConfig([line]),
      });

      return {
        result: result,
        key: readSettings(result.files["config.env"]).get(
          "LETS_ENCRYPT_ACCOUNT_KEY",
        ),
      };
    };

    test("--fix with PROVISION_SSL=true leaves an empty LETS_ENCRYPT_ACCOUNT_KEY empty, and says nothing of it", async () => {
      const fixed = await keyAfterFix("LETS_ENCRYPT_ACCOUNT_KEY=");

      expect(fixed.result.code).toBe(0);
      expect(fixed.key).toBe("");
      expect(fixed.result.output).not.toContain("LETS_ENCRYPT_ACCOUNT_KEY");
      expect(fixed.result.output).toContain("Everything looks right.");
    });

    test("--fix keeps a key config.env holds", async () => {
      const fixed = await keyAfterFix(
        `LETS_ENCRYPT_ACCOUNT_KEY=${VALID_ACME_KEY}`,
      );

      expect(fixed.key).toBe(VALID_ACME_KEY);
      expect(fixed.result.output).not.toContain("LETS_ENCRYPT_ACCOUNT_KEY");
    });

    test("--fix clears a shipped placeholder, which the server would use as its key, and says so", async () => {
      const fixed = await keyAfterFix(
        "LETS_ENCRYPT_ACCOUNT_KEY=please-change-this-to-random-value",
      );

      expect(fixed.result.code).toBe(0);
      expect(fixed.key).toBe("");
      expect(fixed.result.output).toContain(
        "Fixed: Cleared the placeholder in LETS_ENCRYPT_ACCOUNT_KEY in config.env: OneUptime makes its own Let's Encrypt account key and keeps it in its database.",
      );
      expect(fixed.result.output).toContain("Everything looks right.");
    });

    test("a malformed key is the operator's to clear: the doctor says how, and that OneUptime then makes its own", () => {
      const found = sslConfigFindings(
        settingsOf(
          healthyConfig(["LETS_ENCRYPT_ACCOUNT_KEY=bm90LWEta2V5"]).split("\n"),
        ),
      );

      expect(
        found.find((entry) => {
          return entry.id === "lets-encrypt-account-key-invalid";
        }).fix,
      ).toBe(
        "Clear it (LETS_ENCRYPT_ACCOUNT_KEY=) in config.env and run npm start: OneUptime then makes its own key and keeps it in its database. Or set it to your own, a private key made with openssl, encoded in base64.",
      );
    });
  });

  test("docker-compose.base.yml sets 50m x 3 log rotation and docker-compose.low-ram.yml is valid Compose YAML", () => {
    const base = yaml.load(
      fs.readFileSync(path.join(REPO_ROOT, "docker-compose.base.yml"), "utf8"),
    );

    for (const [name, definition] of Object.entries(base.services)) {
      if (definition.logging && definition.logging.options) {
        expect({
          service: name,
          options: definition.logging.options,
        }).toEqual({
          service: name,
          options: { "max-size": "50m", "max-file": "3" },
        });
      }
    }

    expect(base.services.app.environment).toHaveProperty(
      "SESSION_REPLAY_ENABLED_BY_DEFAULT",
    );

    const lowRam = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, "docker-compose.low-ram.yml"),
        "utf8",
      ),
    );
    expect(lowRam.services.app.environment.DISABLE_TELEMETRY_INGESTION).toBe(
      "true",
    );
    expect(lowRam.services.app.environment.GLOBAL_RUNNER_REPLICAS).toBe("0");
    expect(lowRam.services["global-runner"].profiles).toContain("full-stack");
  });
});

describe("day2ConfigFindings", () => {
  test("config.example.env produces zero Day 2 warnings", () => {
    expect(day2ConfigFindings(readSettings(TEMPLATE))).toEqual([]);
  });

  test("warns on inverted Probe classic-monitor batching (workers > 10 and fetch limit < 10)", () => {
    const findings = day2ConfigFindings(
      settingsOf([
        "GLOBAL_PROBE_1_MONITORING_WORKERS=20",
        "GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT=5",
        "GLOBAL_PROBE_2_MONITORING_WORKERS=5",
        "GLOBAL_PROBE_2_MONITOR_FETCH_LIMIT=10",
        "PROBE_MONITORING_WORKERS=16",
        "PROBE_MONITOR_FETCH_LIMIT=2",
      ]),
    );

    expect(findings.length).toBe(2);
    expect(findings[0].level).toBe("warn");
    expect(findings[0].message).toContain(
      "GLOBAL_PROBE_1_MONITORING_WORKERS=20 is paired with GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT=5",
    );
    expect(findings[0].fix).toContain("GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT");
    expect(findings[1].message).toContain(
      "PROBE_MONITORING_WORKERS=16 is paired with PROBE_MONITOR_FETCH_LIMIT=2",
    );
  });

  test("does not warn when Probe workers and fetch limits are balanced", () => {
    expect(
      day2ConfigFindings(
        settingsOf([
          "GLOBAL_PROBE_1_MONITORING_WORKERS=20",
          "GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT=50",
          "GLOBAL_PROBE_2_MONITORING_WORKERS=10",
          "GLOBAL_PROBE_2_MONITOR_FETCH_LIMIT=5",
        ]),
      ),
    ).toEqual([]);
  });

  /*
   * Docker Compose passes neither to a container, and the doctor's old fix
   * sent people to NODE_EXTRA_CA_CERTS in config.env, which did nothing
   * either (#12974).
   */
  test("NODE_TLS_REJECT_UNAUTHORIZED=0 in config.env: says it has no effect there, and names TRUSTED_CA_CERTIFICATES_FILE", () => {
    const findings = day2ConfigFindings(
      settingsOf(["NODE_TLS_REJECT_UNAUTHORIZED=0"]),
    );

    expect(findings.length).toBe(1);
    // The id it had before, the server's for TLS verification turned off (#12821).
    expect(findings[0].id).toBe("insecure-tls-bypass");
    expect(findings[0].level).toBe("warn");
    expect(findings[0].message).toContain(
      "NODE_TLS_REJECT_UNAUTHORIZED=0 in config.env has no effect",
    );
    expect(findings[0].fix).toContain("TRUSTED_CA_CERTIFICATES_FILE");
    expect(findings[0].fix).not.toContain("NODE_EXTRA_CA_CERTS");

    expect(
      day2ConfigFindings(settingsOf(["NODE_TLS_REJECT_UNAUTHORIZED=1"])),
    ).toEqual([]);
  });

  test("NODE_EXTRA_CA_CERTS in config.env: says it has no effect there, and to rename it TRUSTED_CA_CERTIFICATES_FILE", () => {
    const findings = day2ConfigFindings(
      settingsOf(["NODE_EXTRA_CA_CERTS=/etc/ssl/corp-ca.pem"]),
    );

    expect(findings.length).toBe(1);
    expect(findings[0].id).toBe("node-extra-ca-certs-in-config");
    expect(findings[0].level).toBe("warn");
    expect(findings[0].message).toContain(
      "NODE_EXTRA_CA_CERTS=/etc/ssl/corp-ca.pem in config.env has no effect",
    );
    expect(findings[0].fix).toContain(
      "Rename NODE_EXTRA_CA_CERTS to TRUSTED_CA_CERTIFICATES_FILE in config.env",
    );

    expect(day2ConfigFindings(settingsOf(["NODE_EXTRA_CA_CERTS="]))).toEqual(
      [],
    );
  });

  test.each([
    "localhost",
    "localhost:8443",
    "127.0.0.1",
    "127.0.1.1:8443",
    "[::1]",
    "app.localhost",
  ])(
    "warns when HTTP_PROTOCOL=https is paired with loopback HOST=%s",
    (host) => {
      const findings = day2ConfigFindings(
        settingsOf(["HTTP_PROTOCOL=https", `HOST=${host}`]),
      );

      expect(findings.length).toBe(1);
      expect(findings[0].level).toBe("warn");
      expect(findings[0].message).toContain(`loopback HOST=${host}`);
      expect(findings[0].fix).toContain("HTTP_PROTOCOL=http");
    },
  );

  test("does not warn for HTTP_PROTOCOL=http on localhost or https on a real domain", () => {
    expect(
      day2ConfigFindings(settingsOf(["HTTP_PROTOCOL=http", "HOST=localhost"])),
    ).toEqual([]);
    expect(
      day2ConfigFindings(
        settingsOf(["HTTP_PROTOCOL=https", "HOST=oneuptime.example.com"]),
      ),
    ).toEqual([]);
  });

  test("warns on non-integer numeric timeouts and pool limits (for example 30s)", () => {
    const findings = day2ConfigFindings(
      settingsOf([
        "DATABASE_CONNECTION_TIMEOUT_MS=30s",
        "DATABASE_MIGRATION_WAIT_TIMEOUT_MS=5000ms",
        "DATABASE_MAX_OPEN_CONNECTIONS=abc",
        "WORKFLOW_TIMEOUT_IN_MS=2m",
        "GLOBAL_PROBE_1_MONITORING_WORKERS=five",
        "VALKEY_PORT=6379",
      ]),
    );

    expect(findings.length).toBe(1);
    expect(findings[0].level).toBe("warn");
    expect(findings[0].message).toContain("DATABASE_CONNECTION_TIMEOUT_MS=30s");
    expect(findings[0].message).toContain(
      "DATABASE_MIGRATION_WAIT_TIMEOUT_MS=5000ms",
    );
    expect(findings[0].message).toContain("DATABASE_MAX_OPEN_CONNECTIONS=abc");
    expect(findings[0].message).toContain("WORKFLOW_TIMEOUT_IN_MS=2m");
    expect(findings[0].message).toContain(
      "GLOBAL_PROBE_1_MONITORING_WORKERS=five",
    );
    expect(findings[0].message).not.toContain("VALKEY_PORT");
  });

  test("leaves a setting nothing reads to the finding that says so (#14400)", () => {
    // Unread settings: ConfigSettings.js names them, and their values are nothing to check.
    const {
      notReadSettingOf,
    } = require("../../Scripts/Install/ConfigSettings");
    const notRead = [
      "DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS",
      "FLUENT_LOGS_CONCURRENCY",
    ].filter((name) => {
      return notReadSettingOf(name);
    });

    expect(notRead).toHaveLength(2);

    for (const name of notRead) {
      expect(day2ConfigFindings(settingsOf([`${name}=30s`]))).toEqual([]);
    }
  });

  test("configFindings surfaces day2ConfigFindings automatically", () => {
    const findings = configFindings(
      settingsOf([
        "HOST=oneuptime.example.com",
        "HTTP_PROTOCOL=https",
        "NODE_TLS_REJECT_UNAUTHORIZED=0",
        "DATABASE_CONNECTION_TIMEOUT_MS=30s",
      ]),
      {},
    );

    expect(
      findings.some((entry) => {
        return entry.message.includes("NODE_TLS_REJECT_UNAUTHORIZED=0");
      }),
    ).toBe(true);
    expect(
      findings.some((entry) => {
        return entry.message.includes("DATABASE_CONNECTION_TIMEOUT_MS=30s");
      }),
    ).toBe(true);
  });
});

/*
 * #12836: a setting still at a default a release changed on purpose, which
 * npm run update moved or named, is listed by npm run doctor. Not after npm
 * start: it is a choice to make, not a fault.
 */
describe("settings still at a default a release changed on purpose (#12836)", () => {
  const BESIDE = { "config.example.env": TEMPLATE };
  const OLD_DEFAULTS = CHANGED_DEFAULTS.map((entry) => {
    return `${entry.key}=${entry.oldShipped[0]}`;
  });
  const TELEMETRY_OFF_WORDS =
    "TELEMETRY_WAIT_FOR_ASYNC_INSERT is off, so OneUptime acknowledges telemetry, audit log entries and metrics before ClickHouse has stored them: a write ClickHouse refuses, or holds when it stops, is lost.";
  const TELEMETRY_OFF_FIX =
    "Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env and run npm start, or set telemetryWaitForAsyncInsert to true in your Helm values, so each write is acknowledged once ClickHouse has stored it.";
  // OneUptime Health's finding while the app runs with it off.
  const TELEMETRY_OFF = {
    id: "telemetry-fire-and-forget",
    level: "warn",
    title: "Telemetry writes",
    words: TELEMETRY_OFF_WORDS,
    fix: TELEMETRY_OFF_FIX,
    values: {},
    adminPath: null,
    guidePath: "/docs/installation/upgrading#settings-whose-default-changed",
    sentence: TELEMETRY_OFF_WORDS,
    fixSentence: TELEMETRY_OFF_FIX,
  };
  const TELEMETRY_STANDS =
    "  ! TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env is false, the default up to OneUptime 18.0.0. OneUptime ships true now: ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost.";

  const warned = (output) => {
    return output.split("\n").filter((line) => {
      return line.startsWith("  ! ");
    });
  };

  const answering = (answer) => {
    return {
      doctor: { status: 200, body: JSON.stringify(answer), json: answer },
    };
  };

  test("npm run doctor lists every setting still at an old default config.example.env no longer ships, as worth a look", async () => {
    const result = await runDoctor({
      config: healthyConfig(OLD_DEFAULTS),
      files: BESIDE,
    });
    const template = readSettings(TEMPLATE);
    const lines = warned(result.output);
    /*
     * Its warnings, and its notes: a check that names the old value already
     * (saidBy) may say it as a note, as LogLevel.js does LOG_LEVEL=ERROR.
     */
    const said = result.output.split("\n").filter((line) => {
      return line.startsWith("  ! ") || line.startsWith("  • ");
    });

    expect(result.code).toBe(0);

    for (const entry of CHANGED_DEFAULTS) {
      expect({
        key: entry.key,
        named: said.some((line) => {
          return line.indexOf(entry.key) !== -1;
        }),
      }).toEqual({
        key: entry.key,
        named: template.get(entry.renamedTo || entry.key) === entry.newDefault,
      });
    }

    expect(lines).toContain(TELEMETRY_STANDS);
    expect(result.output).toContain(
      "      Fix: Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env, then run npm start. To keep false, add ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT to config.env.",
    );
  });

  test("a value no release shipped, which OneUptime reads as the old default, is named too", async () => {
    const result = await runDoctor({
      config: healthyConfig(["TELEMETRY_WAIT_FOR_ASYNC_INSERT=0"]),
      files: BESIDE,
    });

    expect(warned(result.output)).toEqual([
      "  ! TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env is 0, which OneUptime reads as false, the default up to OneUptime 18.0.0. OneUptime ships true now: ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost.",
    ]);
    expect(result.output).toContain(
      "      Fix: Set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env, then run npm start. npm run update changes only a value a release shipped. To keep 0, add ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT to config.env.",
    );
  });

  test("after npm start it says none of them", async () => {
    const result = await runDoctor({
      argv: ["--after-start"],
      config: healthyConfig(
        OLD_DEFAULTS.filter((line) => {
          return line.indexOf("_PASSWORD=") === -1;
        }),
      ),
      files: BESIDE,
    });

    expect(result.output).toBe("✓ Everything looks right.");
  });

  test("what config.env's ONEUPTIME_KEEP_OLD_DEFAULTS keeps goes unsaid", async () => {
    const result = await runDoctor({
      config: healthyConfig(
        OLD_DEFAULTS.concat(["ONEUPTIME_KEEP_OLD_DEFAULTS=true"]),
      ),
      files: BESIDE,
    });

    expect(result.output).not.toContain("the default up to OneUptime");
  });

  test("OneUptime Health's finding on the same setting is said once, by the doctor's line", async () => {
    const result = await runDoctor({
      config: healthyConfig(["TELEMETRY_WAIT_FOR_ASYNC_INSERT=false"]),
      files: BESIDE,
      network: answering(serverAnswer([TELEMETRY_OFF, PROBES_NOT_REPORTING])),
    });

    expect(warned(result.output)).toEqual([
      TELEMETRY_STANDS,
      `  ! Probes: ${PROBES_NOT_REPORTING.sentence}`,
    ]);
    expect(result.output).toContain("Nothing to fix. 2 things worth a look.");
  });

  test("kept on purpose, or after npm start, OneUptime Health's finding says it: OneUptime runs with it", async () => {
    const kept = await runDoctor({
      config: healthyConfig([
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false",
        "ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT",
      ]),
      files: BESIDE,
      network: answering(serverAnswer([TELEMETRY_OFF])),
    });
    const afterStart = await runDoctor({
      argv: ["--after-start"],
      config: healthyConfig(["TELEMETRY_WAIT_FOR_ASYNC_INSERT=false"]),
      files: BESIDE,
      network: answering(serverAnswer([TELEMETRY_OFF])),
    });

    for (const result of [kept, afterStart]) {
      expect(warned(result.output)).toEqual([
        `  ! Telemetry writes: ${TELEMETRY_OFF_WORDS}`,
      ]);
    }
  });
});

/*
 * A running service that restarted in the last day, and one close to its
 * memory limit, are worth a look: their state now does not say (#12815).
 * Each case of what Docker answers has its suite in ContainerRuns.test.js;
 * here, the doctor asks it and says it.
 */
describe("npm run doctor, of a service that restarted", () => {
  // Every service runs, in a container named as Compose names it.
  const NAMED = SERVICES.map((service) => {
    return running(service, { Name: `oneuptime-${service}-1` });
  });
  const LAST_START = new Date(NOW.getTime() - 12 * 60 * 1000);
  const ok = (stdout) => {
    return { status: 0, stdout: stdout, stderr: "" };
  };

  /*
   * Docker's answers: `docker inspect` of every running container, each
   * with its restarts ({ service: count }) and memory limit ({ service:
   * bytes }); app's last run killed for memory, in its events; and
   * `docker stats` with how much of its limit each uses ({ service:
   * percent }).
   */
  const docker = (restarts, limits, percents) => {
    const serviceOf = (name) => {
      return name.replace(/^oneuptime-/, "").replace(/-1$/, "");
    };

    return {
      containers: NAMED,
      answer: (args) => {
        if (args[0] === "inspect" && args[1] !== "--format") {
          return ok(
            JSON.stringify(
              args.slice(1).map((name) => {
                const service = serviceOf(name);

                return {
                  Id: `${service}-id`,
                  Name: `/${name}`,
                  RestartCount: restarts[service] || 0,
                  State: {
                    Status: "running",
                    StartedAt: restarts[service]
                      ? LAST_START.toISOString()
                      : "2026-11-01T08:00:00.000Z",
                    OOMKilled: false,
                    ExitCode: 0,
                  },
                  HostConfig: { Memory: limits[service] || 0 },
                  Config: { Image: "oneuptime/app:release", Labels: {} },
                };
              }),
            ),
          );
        }

        if (args[0] === "events") {
          const at = (ms) => {
            return {
              time: Math.floor(ms / 1000),
              timeNano: ms * 1000000,
            };
          };

          return ok(
            [
              Object.assign(
                {
                  Type: "container",
                  Action: "oom",
                  Actor: {
                    ID: "app-id",
                    Attributes: { name: "oneuptime-app-1" },
                  },
                },
                at(LAST_START.getTime() - 3000),
              ),
              Object.assign(
                {
                  Type: "container",
                  Action: "die",
                  Actor: {
                    ID: "app-id",
                    Attributes: { exitCode: "137", name: "oneuptime-app-1" },
                  },
                },
                at(LAST_START.getTime() - 2000),
              ),
            ]
              .map((event) => {
                return JSON.stringify(event);
              })
              .join("\n"),
          );
        }

        if (args[0] === "logs") {
          return ok("Processing the telemetry of 40000 spans\n");
        }

        if (args[0] === "stats") {
          return ok(
            args
              .filter((arg) => {
                return arg.indexOf("oneuptime-") === 0;
              })
              .map((name) => {
                return JSON.stringify({
                  Name: name,
                  MemPerc: `${percents[serviceOf(name)] || 0}%`,
                });
              })
              .join("\n"),
          );
        }

        return undefined;
      },
    };
  };

  const warned = (output) => {
    return output.split("\n").filter((line) => {
      return line.startsWith("  ! ");
    });
  };

  test("a service killed for memory and started again 12 minutes ago is worth a look: how many times, how its last run ended, its last lines and the setting that sizes it", async () => {
    const result = await runDoctor({
      argv: ["--all"],
      docker: docker({ app: 3 }, {}, {}),
    });

    expect(result.code).toBe(0);
    expect(warned(result.output)).toEqual([
      "  ! The app service restarted 3 times: it last started 12 minutes ago, after it was killed for running out of memory (exit code 137). Its last lines before that:",
    ]);
    expect(result.output).toContain(
      "        Processing the telemetry of 40000 spans",
    );
    expect(result.output).toContain(
      "      Fix: The server ran out of memory: give it more.",
    );
    // It runs now, as the line of every service says.
    expect(result.output).toContain("✓ Every service is running");
    expect(result.output).toContain("Nothing to fix. 1 thing worth a look.");
    // Its lines from the minute before it started again.
    expect(result.docker.calls).toContain(
      `docker logs --since 2026-11-12T09:47:00.000Z --until 2026-11-12T09:48:00.000Z --tail 200 oneuptime-app-1`,
    );
  });

  test("a service above 90% of its memory limit is worth a look, with the setting that sizes the limit", async () => {
    const result = await runDoctor({
      docker: docker(
        {},
        { "probe-1": 2 * 1024 * 1024 * 1024 },
        { "probe-1": 95.4 },
      ),
    });

    expect(warned(result.output)).toEqual([
      "  ! The probe-1 service uses 95% of its 2 GiB memory limit, so it is close to being killed for memory.",
    ]);
    expect(result.output).toContain(
      "      Fix: Its container may use 2 GiB: raise GLOBAL_PROBE_1_MEMORY_LIMIT in config.env, then run npm start.",
    );
  });

  test("nothing restarted: one docker inspect of every running service, and every service is running", async () => {
    const result = await runDoctor({
      argv: ["--all"],
      docker: docker({}, {}, {}),
    });

    expect(warned(result.output)).toEqual([]);
    expect(result.output).toContain("✓ Every service is running");
    expect(result.output).toContain("Everything looks right.");
    expect(
      result.docker.calls.filter((call) => {
        return /^docker (inspect|events|logs|stats) /.test(call);
      }),
    ).toEqual([
      `docker inspect ${NAMED.map((container) => {
        return container.Name;
      }).join(" ")}`,
    ]);
  });

  test("Docker does not answer docker inspect: a note says the restarts could not be read, and why, never counted", async () => {
    const result = await runDoctor({ docker: { containers: NAMED } });

    expect(result.output).toBe(
      [
        "Checking this OneUptime:",
        "  • Whether a service restarted, runs close to its memory limit, or runs another release, could not be read (docker inspect: unexpected docker).",
        "",
        "Everything looks right.",
      ].join("\n"),
    );
  });
});

/*
 * OneUptime's services on different releases, or on another image than
 * Compose would start them on now, are worth a look (#12822): the doctor
 * printed the one release the app answered with, whatever the probe beside
 * it ran. Each case of what Docker answers has its suite in
 * ContainerRuns.test.js; here, the doctor asks it and says it.
 */
describe("npm run doctor, of the images OneUptime's services run", () => {
  // Every service runs, in a container named as Compose names it.
  const NAMED = SERVICES.map((service) => {
    return running(service, { Name: `oneuptime-${service}-1` });
  });
  const ok = (stdout) => {
    return { status: 0, stdout: stdout, stderr: "" };
  };

  // What each service runs on 18.4.0: its image, the image's ID, its release.
  const RELEASED = {
    postgres: {
      image: "postgres:15",
      id: "sha256:ee150000000000",
      release: "",
    },
    valkey: {
      image: "valkey/valkey:9.1-alpine",
      id: "sha256:ee910000000000",
      release: "",
    },
    clickhouse: {
      image: "clickhouse/clickhouse-server:26.7.38.18",
      id: "sha256:ee267000000000",
      release: "",
    },
    app: {
      image: "oneuptime/app:release",
      id: "sha256:aa18400000000000",
      release: "18.4.0",
    },
    "probe-1": {
      image: "oneuptime/probe:release",
      id: "sha256:bb18400000000000",
      release: "18.4.0",
    },
    "global-runner": {
      image: "oneuptime/runner:release",
      id: "sha256:cc18400000000000",
      release: "18.4.0",
    },
    ingress: {
      image: "oneuptime/nginx:release",
      id: "sha256:dd18400000000000",
      release: "18.4.0",
    },
  };

  const serviceOf = (name) => {
    return name.replace(/^oneuptime-/, "").replace(/-1$/, "");
  };

  // An image as `docker image inspect` describes one.
  const heldAs = (runs) => {
    return {
      Id: runs.id,
      RepoTags: [runs.image],
      Config: { Env: [`APP_VERSION=${runs.release}`], Labels: {} },
    };
  };

  /*
   * Docker's answers: each service runs `runs[service]`, Compose would
   * start it on the image it runs, and Docker holds those images, or
   * `held`.
   */
  const docker = (runs, held) => {
    return {
      containers: NAMED,
      rendered: {
        services: Object.fromEntries(
          SERVICES.map((service) => {
            return [
              service,
              Object.assign({}, RENDERED_DEPENDS_ON.services[service], {
                image: runs[service].image,
              }),
            ];
          }),
        ),
      },
      answer: (args) => {
        if (args[0] === "inspect" && args[1] !== "--format") {
          return ok(
            JSON.stringify(
              args.slice(1).map((name) => {
                const given = runs[serviceOf(name)];

                return {
                  Id: `${name}-id`,
                  Name: `/${name}`,
                  RestartCount: 0,
                  Image: given.id,
                  State: {
                    Status: "running",
                    StartedAt: "2026-11-01T08:00:00.000Z",
                    OOMKilled: false,
                    ExitCode: 0,
                  },
                  HostConfig: { Memory: 0 },
                  Config: {
                    Image: given.image,
                    Env: given.release ? [`APP_VERSION=${given.release}`] : [],
                    Labels: {},
                  },
                };
              }),
            ),
          );
        }

        if (args[0] === "image" && args[1] === "inspect") {
          return ok(
            JSON.stringify(
              held ||
                SERVICES.filter((service) => {
                  return runs[service].release;
                }).map((service) => {
                  return heldAs(runs[service]);
                }),
            ),
          );
        }

        return undefined;
      },
    };
  };

  const warned = (output) => {
    return output.split("\n").filter((line) => {
      return line.startsWith("  ! ");
    });
  };

  test("the probe on another OneUptime image than the app is worth a look: each service's image, release and image ID, and the image of its own that holds it there", async () => {
    const runs = Object.assign({}, RELEASED, {
      "probe-1": {
        image: "oneuptime/probe:18.3.2",
        id: "sha256:bb18320000000000",
        release: "18.3.2",
      },
    });
    const result = await runDoctor({
      config: healthyConfig(["APP_TAG=release"]),
      docker: docker(runs),
    });

    expect(result.code).toBe(0);
    expect(warned(result.output)).toEqual([
      "  ! OneUptime's services run different releases: app, global-runner and ingress run 18.4.0; probe-1 runs 18.3.2. What each runs:",
    ]);
    expect(result.output).toContain(
      [
        "        app: oneuptime/app:release, 18.4.0, image aa1840000000",
        "        probe-1: oneuptime/probe:18.3.2, 18.3.2, image bb1832000000",
        "        global-runner: oneuptime/runner:release, 18.4.0, image cc1840000000",
        "        ingress: oneuptime/nginx:release, 18.4.0, image dd1840000000",
        "      Fix: Run npm run pull, then npm start, so every service runs the image of APP_TAG=release in config.env. If one still runs another release, a docker-compose.override.yml, or another file COMPOSE_FILE names, gives it an image of its own: docker compose config --images lists the image of each service.",
      ].join("\n"),
    );
  });

  test("a probe left on the image from before a pull: npm start recreates it on the one Compose would start it on now", async () => {
    const runs = Object.assign({}, RELEASED, {
      "probe-1": {
        image: "oneuptime/probe:release",
        id: "sha256:bb18320000000000",
        release: "18.3.2",
      },
    });
    const held = ["app", "probe-1", "global-runner", "ingress"].map(
      (service) => {
        return heldAs(RELEASED[service]);
      },
    );
    const result = await runDoctor({ docker: docker(runs, held) });

    expect(warned(result.output)).toEqual([
      "  ! OneUptime's services run different releases: app, global-runner and ingress run 18.4.0; probe-1 runs 18.3.2. Compose would start probe-1 on another image now, so it still runs the one from before. What each runs:",
    ]);
    expect(result.output).toContain(
      "        probe-1: oneuptime/probe:release, 18.3.2, image bb1832000000; Compose would start it on oneuptime/probe:release now: 18.4.0, image bb1840000000",
    );
    expect(result.output).toContain(
      "      Fix: Run npm start: Compose recreates probe-1 on the image it would start it on now.",
    );
  });

  test("one release, on the images Compose would start them on: nothing said, after one look at what Compose renders and Docker holds", async () => {
    const result = await runDoctor({ docker: docker(RELEASED) });

    expect(result.output).toBe(
      ["Checking this OneUptime:", "", "Everything looks right."].join("\n"),
    );
    expect(
      result.docker.calls.filter((call) => {
        return /^docker (inspect|image inspect|compose config --format)/.test(
          call,
        );
      }),
    ).toEqual([
      `docker inspect ${NAMED.map((container) => {
        return container.Name;
      }).join(" ")}`,
      "docker compose config --format json",
      "docker image inspect oneuptime/app:release oneuptime/probe:release oneuptime/runner:release oneuptime/nginx:release",
    ]);
  });
});

describe("a name in config.env that reaches no part of OneUptime (#12878)", () => {
  const CHECKOUT = {
    "config.example.env": TEMPLATE,
    "docker-compose.base.yml": fs.readFileSync(
      path.join(REPO_ROOT, "docker-compose.base.yml"),
      "utf8",
    ),
  };

  test("is said with the setting it was likely meant to be, and how to fix it", async () => {
    const result = await runDoctor({
      config: healthyConfig(["PORT=4000", "PROVISON_SSL=true"]),
      files: CHECKOUT,
    });

    expect(result.output).toContain(
      "PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?",
    );
    expect(result.output).toContain(
      "Rename PORT to ONEUPTIME_HTTP_PORT in config.env, then run npm start.",
    );
    expect(result.output).toContain(
      "PROVISON_SSL in config.env is not a setting OneUptime reads, so it does nothing. Did you mean PROVISION_SSL?",
    );
  });

  test("a setting only the probes read is said to be theirs, not unknown", async () => {
    const result = await runDoctor({
      config: healthyConfig(["PROBE_MONITOR_RETRY_LIMIT=5"]),
      files: CHECKOUT,
    });

    expect(result.output).toContain(
      "PROBE_MONITOR_RETRY_LIMIT in config.env does not reach the probes Docker Compose runs",
    );
  });

  test("the doctor's own healthy config.env has no such name", async () => {
    const result = await runDoctor({ files: CHECKOUT });

    expect(result.output).not.toContain("is not a setting OneUptime reads");
  });
});

/*
 * OTLP over gRPC without TLS, on the port ONEUPTIME_OTLP_GRPC_PORT publishes
 * (#12977): asked once the ingress answers, as an exporter with TLS off
 * asks it (OtlpGrpcCheck.test.js has the call itself).
 */
describe("OTLP over gRPC", () => {
  const asking = (answer) => {
    const asked = [];

    return {
      asked: asked,
      askOtlpGrpc: (target) => {
        asked.push(`${target.address}:${target.port}`);
        return Promise.resolve(answer);
      },
    };
  };

  test("the port config.env publishes is asked, and an answer with a grpc-status is ok", async () => {
    const grpc = asking({ httpStatus: 200, grpcStatus: "16" });
    const result = await runDoctor({
      config: healthyConfig(["ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317"]),
      askOtlpGrpc: grpc.askOtlpGrpc,
      argv: ["--all"],
    });

    expect(grpc.asked).toEqual(["127.0.0.1:4317"]);
    expect(result.output).toContain(
      "OneUptime takes OTLP over gRPC without TLS at 127.0.0.1:4317 (ONEUPTIME_OTLP_GRPC_PORT): its telemetry ingest answered a call there with grpc-status 16 UNAUTHENTICATED.",
    );
    expect(result.code).toBe(0);
  });

  test("nothing answering there is a warning, with the fix", async () => {
    const grpc = asking({ error: "ECONNREFUSED" });
    const result = await runDoctor({
      config: healthyConfig(["ONEUPTIME_OTLP_GRPC_PORT=4317"]),
      askOtlpGrpc: grpc.askOtlpGrpc,
    });

    expect(result.output).toContain(
      "Nothing answers OTLP over gRPC at 127.0.0.1:4317, which ONEUPTIME_OTLP_GRPC_PORT publishes (ECONNREFUSED)",
    );
    expect(result.output).toContain(
      "To close the port instead, leave ONEUPTIME_OTLP_GRPC_PORT empty in config.env.",
    );
  });

  test("a closed port, and a config.env from before the setting, are not asked", async () => {
    for (const config of [
      healthyConfig(["ONEUPTIME_OTLP_GRPC_PORT="]),
      healthyConfig(),
    ]) {
      const grpc = asking({ error: "ECONNREFUSED" });
      const result = await runDoctor({
        config: config,
        askOtlpGrpc: grpc.askOtlpGrpc,
        argv: ["--all"],
      });

      expect(grpc.asked).toEqual([]);
      expect(result.output).not.toContain("OTLP over gRPC");
    }
  });

  test("nor is it asked while the ingress does not answer: that is said first", async () => {
    const grpc = asking({ error: "ECONNREFUSED" });

    await runDoctor({
      config: healthyConfig(["ONEUPTIME_OTLP_GRPC_PORT=4317"]),
      askOtlpGrpc: grpc.askOtlpGrpc,
      network: { ready: { error: "ECONNREFUSED" } },
    });

    expect(grpc.asked).toEqual([]);
  });
});

/*
 * The PROXY protocol from a load balancer in front (#12980): the ingress
 * drops a connection that does not open with it where config.env publishes
 * it, so the doctor asks it at 127.0.0.1:7848, where it takes this server's
 * own requests without it, and opens its OTLP over gRPC call with it.
 */
describe("the PROXY protocol", () => {
  const PROXY_PROTOCOL_ON = [
    "INGRESS_PROXY_PROTOCOL=true",
    "INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8",
  ];
  const ingressRequestsOf = (result) => {
    return result.network.requests.filter((entry) => {
      return entry.url.endsWith(READY_PATH) || entry.url.endsWith(DOCTOR_PATH);
    });
  };
  const askingWith = () => {
    const asked = [];

    return {
      asked: asked,
      askOtlpGrpc: (target, options) => {
        asked.push(options);
        return Promise.resolve({ httpStatus: 200, grpcStatus: "16" });
      },
    };
  };

  test("while it is on, the ingress is asked at 127.0.0.1:7848, under localhost:7848", async () => {
    const result = await runDoctor({
      config: healthyConfig(PROXY_PROTOCOL_ON),
      argv: ["--all"],
    });
    const asked = ingressRequestsOf(result);

    expect(asked.length).toBeGreaterThan(0);
    for (const entry of asked) {
      expect(entry.url.startsWith("http://127.0.0.1:7848/")).toBe(true);
      expect(entry.headers.Host).toBe("localhost:7848");
    }
    expect(result.output).toContain(
      "OneUptime answers at http://127.0.0.1:7848.",
    );
    expect(result.code).toBe(0);
  });

  test("while it is on, the OTLP over gRPC call opens with it; off, it does not", async () => {
    const on = askingWith();

    await runDoctor({
      config: healthyConfig(
        PROXY_PROTOCOL_ON.concat(["ONEUPTIME_OTLP_GRPC_PORT=4317"]),
      ),
      askOtlpGrpc: on.askOtlpGrpc,
    });
    expect(on.asked).toEqual([{ proxyProtocol: true }]);

    for (const value of ["", "false", "TRUE"]) {
      const off = askingWith();
      const result = await runDoctor({
        config: healthyConfig([
          `INGRESS_PROXY_PROTOCOL=${value}`,
          "ONEUPTIME_OTLP_GRPC_PORT=4317",
        ]),
        askOtlpGrpc: off.askOtlpGrpc,
      });

      expect(off.asked).toEqual([{ proxyProtocol: false }]);
      for (const entry of ingressRequestsOf(result)) {
        expect(entry.url.startsWith("http://localhost/")).toBe(true);
      }
    }
  });

  test("on without an address to trust is something to fix, as npm start stops on it", async () => {
    const result = await runDoctor({
      config: healthyConfig(["INGRESS_PROXY_PROTOCOL=true"]),
    });

    expect(result.output).toContain(
      "INGRESS_PROXY_PROTOCOL=true in config.env, but INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES names no address to take visitors' addresses from",
    );
    expect(result.code).toBe(1);
  });
});

/*
 * --json and --quiet (#12821): the run as one JSON document, of the shape
 * Scripts/Install/DoctorReport.schema.json gives, each finding with its
 * stable id and the server's with their own; or, with --quiet, nothing on
 * a healthy install. Either way the exit code is the one the run ends with
 * without them.
 */
describe("npm run doctor -- --json and --quiet (#12821)", () => {
  // The server of the issue in the whole run's tests: HOST at localhost, no email, a stopped probe.
  const issuesServer = () => {
    const answer = serverAnswer([EMAIL_NOT_SET_UP, PROBES_NOT_REPORTING]);

    return {
      config: healthyConfig(["HOST=localhost", "PROVISION_SSL=true"]),
      docker: {
        containers: SERVICES.map((service) => {
          return service === "probe-1"
            ? running(service, { State: "exited", ExitCode: 1 })
            : running(service);
        }),
        logs: {
          "probe-1": "probe-1-1  | Error: cannot reach http://localhost:8080\n",
        },
      },
      network: {
        doctor: { status: 200, json: answer, body: JSON.stringify(answer) },
      },
    };
  };

  // A healthy server whose check of who works the queues could not run.
  const uncheckedServer = () => {
    const answer = serverAnswer([], {
      checked: ["postgres", "clickhouse", "valkey"],
      unchecked: [
        {
          check: "queue-workers",
          title: "Queue workers",
          sentence: UNLISTED_CONNECTIONS,
        },
      ],
    });

    return { network: { doctor: { status: 200, json: answer } } };
  };

  // The run with --json, its report held to the schema, and the code of the run without it.
  const reportOfRun = async (options) => {
    const given = options || {};
    const plain = await runDoctor(given);
    const result = await runDoctor(
      Object.assign({}, given, {
        argv: ["--json"].concat(given.argv || []),
      }),
    );
    const report = JSON.parse(result.output);

    expect(reportProblemsOf(report)).toEqual([]);
    expect(result.code).toBe(plain.code);
    expect(report.exitCode).toBe(result.code);

    return { report: report, code: result.code, result: result };
  };

  const idsOf = (report) => {
    return report.findings.map((entry) => {
      return entry.id;
    });
  };

  test("on a healthy server: one JSON document, what passed with its id, and exit 0", async () => {
    const { report, code, result } = await reportOfRun();

    expect(code).toBe(0);
    expect(report).toEqual(
      expect.objectContaining({
        schemaVersion: 1,
        tool: "npm-run-doctor",
        version: "14.0.108",
        checkedAt: NOW.toISOString(),
        skipped: [],
        summary: "Everything looks right.",
        exitCode: 0,
      }),
    );
    expect(report.target).toEqual({
      kind: "docker-compose",
      context: null,
      namespace: null,
      release: null,
      folder: result.cwd,
      host: "oneuptime.example.com",
    });
    expect(
      report.findings.filter((entry) => {
        return entry.level !== "ok";
      }),
    ).toEqual([]);
    expect(idsOf(report)).toEqual(
      expect.arrayContaining([
        "docker-ok",
        "services-running",
        "disk-ok",
        "ingress-ready",
        "server-healthy",
        "version-current",
        "address-reaches",
        "certificate-valid",
      ]),
    );
  });

  test("on the server of the issue: exit 1, the server's findings with their own ids, and this host's with theirs", async () => {
    const { report, code } = await reportOfRun(issuesServer());

    expect(code).toBe(1);
    expect(
      report.findings.filter((entry) => {
        return entry.source === "server";
      }),
    ).toEqual([
      {
        id: "setup-email",
        level: "fix",
        source: "server",
        component: "Email",
        title: EMAIL_NOT_SET_UP.sentence,
        fix: "Set it up at https://localhost/admin/settings/smtp",
        details: [],
      },
      {
        id: "setup-probes",
        level: "warn",
        source: "server",
        component: "Probes",
        title: PROBES_NOT_REPORTING.sentence,
        fix: "Set it up at https://localhost/admin/settings/probes",
        details: [],
      },
    ]);
    expect(
      report.findings.filter((entry) => {
        return entry.id === "service-stopped";
      }),
    ).toEqual([
      expect.objectContaining({
        level: "fix",
        source: "host",
        component: "probe-1",
        details: expect.arrayContaining([
          expect.stringContaining("Error: cannot reach http://localhost:8080"),
        ]),
      }),
    ]);
    expect(idsOf(report)).toContain("host-loopback");
    expect(report.target.host).toBe("localhost");
    expect(report.summary).toMatch(
      /^\d+ things to fix, and \d+ worth a look\.$/,
    );
  });

  test("the server asked inside the app's container is reported the same way", async () => {
    const { report } = await reportOfRun({
      network: { ready: { error: "ECONNREFUSED" } },
      docker: {
        exec: { app: appAnswered(200, serverAnswer([EMAIL_NOT_SET_UP])) },
      },
    });

    expect(report.version).toBe("14.0.108");
    expect(idsOf(report)).toEqual(
      expect.arrayContaining(["ingress-not-ready", "setup-email"]),
    );
  });

  test("checks of the server's that could not run are skipped, each with its id, and it never says everything looks right", async () => {
    const { report, code } = await reportOfRun(uncheckedServer());

    expect(code).toBe(0);
    expect(report.skipped).toEqual([
      {
        id: "queue-workers",
        source: "server",
        component: "Queue workers",
        title: UNLISTED_CONNECTIONS,
        fix: null,
      },
    ]);
    expect(idsOf(report)).not.toContain("server-checks-not-run");
    expect(report.summary).toBe(
      "Nothing wrong found in 3 of the server's 4 checks; 1 could not run.",
    );
  });

  test.each([
    [
      "a --since it cannot read",
      { argv: ["--since", "soon"] },
      2,
      "doctor-option-invalid",
    ],
    [
      "--reference with no reference",
      { argv: ["--reference"] },
      2,
      "doctor-option-invalid",
    ],
    ["no config.env", { config: null }, 1, "config-missing"],
  ])(
    "a run that stops at its start, on %s, is one document too, with the code it stops with",
    async (_label, options, exitCode, id) => {
      const { report } = await reportOfRun(options);

      expect(report.exitCode).toBe(exitCode);
      expect(idsOf(report)).toEqual([id]);
      expect(report.version).toBeNull();
    },
  );

  test.each([["--json"], ["--quiet"]])(
    "--fix does not run with %s: it asks before each fix it makes",
    async (flag) => {
      const result = await runDoctor({ argv: ["--fix", flag, "--yes"] });

      expect(result.code).toBe(2);
      expect(result.docker.calls).toEqual([]);
      expect(result.files["config.env"]).toBe(healthyConfig());
      expect(
        flag === "--json"
          ? JSON.parse(result.output).findings[0].title
          : result.output,
      ).toContain(
        `--fix asks before each fix it makes, and says what it changed, so it does not run with ${flag}.`,
      );
    },
  );

  test("--quiet prints nothing on a healthy server, and exits 0", async () => {
    const result = await runDoctor({ argv: ["--quiet"] });

    expect(result.output).toBe("");
    expect(result.code).toBe(0);
  });

  test("--quiet on the server of the issue: what needs attention and the summary, nothing that passed, and exit 1", async () => {
    const plain = await runDoctor(issuesServer());
    const result = await runDoctor(
      Object.assign(issuesServer(), { argv: ["--quiet"] }),
    );
    const lines = result.output.split("\n");
    const summary = plain.output.split("\n").find((line) => {
      return /things to fix/.test(line);
    });

    expect(plain.code).toBe(1);
    expect(result.code).toBe(1);
    expect(lines[0]).toBe("What needs attention on this server:");
    expect(result.output).toContain("Email: Not set up yet");
    expect(result.output).toContain(
      "The probe-1 service stopped (exit code 1).",
    );
    expect(result.output).not.toContain("Checking this OneUptime:");
    expect(result.output).not.toContain("✓");
    expect(lines[lines.length - 1]).toBe(summary);
  });

  test("--quiet while a check of the server's could not run says so: not all is well", async () => {
    const result = await runDoctor(
      Object.assign(uncheckedServer(), { argv: ["--quiet"] }),
    );

    expect(result.code).toBe(0);
    expect(result.output).toBe(
      [
        "What needs attention on this server:",
        `  • Queue workers: ${UNLISTED_CONNECTIONS}`,
        "",
        "Nothing wrong found in 3 of the server's 4 checks; 1 could not run.",
      ].join("\n"),
    );
  });

  test("every finding of a run has its id: healthy, broken, and in trouble everywhere", async () => {
    const seen = new Set();

    for (const options of [
      {},
      issuesServer(),
      uncheckedServer(),
      { config: TEMPLATE },
      { docker: { dockerFails: true } },
      { docker: { free: 500 * 1000 * 1000 } },
      { network: { ready: { error: "ECONNREFUSED" } } },
      {
        config: healthyConfig(["NGINX_HTTP2=off", "LOG_LEVEL=ERROR"]),
        certificate: { error: "ECONNREFUSED" },
      },
      // A Docker that does not start at boot, and one it cannot tell of (#12846).
      ...[
        "ActiveState=active\nUnitFileState=disabled\n",
        "ActiveState=inactive\nUnitFileState=\n",
      ].map((dockerUnit) => {
        return {
          docker: { dockerName: "server-1", dockerUnit: dockerUnit },
          host: { platform: "linux", hostname: "server-1", systemd: true },
        };
      }),
    ]) {
      const result = await runDoctor(
        Object.assign({}, options, { argv: ["--json"] }),
      );
      const report = JSON.parse(result.output);

      expect(reportProblemsOf(report)).toEqual([]);
      expect(idsOf(report)).not.toContain("unidentified");

      for (const id of idsOf(report)) {
        seen.add(id);
      }
    }

    expect(seen.size).toBeGreaterThan(25);
    expect(Array.from(seen)).toEqual(
      expect.arrayContaining(["docker-boot-disabled", "docker-boot-unknown"]),
    );
  });

  /*
   * Your own certificate authority's (#12974), OTLP over gRPC's (#12977) and
   * the PROXY protocol's (#12980), merged in with the ids: each has its own.
   */
  test("the findings of your own certificate authority, OTLP over gRPC and the PROXY protocol have their ids", async () => {
    const runs = [
      {
        options: {
          config: healthyConfig([
            "TRUSTED_CA_CERTIFICATES_FILE=certs/missing.pem",
            "NODE_TLS_REJECT_UNAUTHORIZED=0",
            "NODE_EXTRA_CA_CERTS=/etc/ssl/corp-ca.pem",
          ]),
        },
        ids: [
          "trusted-ca-file-missing",
          "insecure-tls-bypass",
          "node-extra-ca-certs-in-config",
        ],
      },
      {
        options: {
          config: healthyConfig(["ONEUPTIME_OTLP_GRPC_PORT=4317"]),
          askOtlpGrpc: () => {
            return Promise.resolve({ error: "ECONNREFUSED" });
          },
        },
        ids: ["otlp-grpc-unreachable"],
      },
      {
        options: { config: healthyConfig(["INGRESS_PROXY_PROTOCOL=true"]) },
        ids: ["proxy-protocol-trusted-addresses-empty"],
      },
      // Your own certificate for HOST (#12971), beside PROVISION_SSL=true.
      {
        options: {
          config: healthyConfig([
            "SSL_CERTIFICATE_FILE=./certs/missing.crt",
            "SSL_CERTIFICATE_KEY_FILE=/etc/ssl/private/oneuptime.key",
          ]),
        },
        ids: [
          "own-certificate-with-provision-ssl",
          "own-certificate-file-missing",
          "own-certificate-outside-certs-folder",
        ],
      },
    ];

    for (const run of runs) {
      const { report } = await reportOfRun(run.options);

      expect(idsOf(report)).not.toContain("unidentified");
      expect(idsOf(report)).toEqual(expect.arrayContaining(run.ids));
    }
  });
});

describe("config.env lines Docker Compose reads differently when .env links to it (#14015)", () => {
  test("config.example.env has no lines Compose reads differently", () => {
    const template = fs.readFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      "utf8",
    );

    expect(composeEnvFileFindings(template)).toEqual([]);
  });

  test("flags // comments, inner single quotes, unclosed quotes, $, inline comments, escapes, and inner quote spaces without echoing values", () => {
    const raw = [
      "# safe comment",
      "// c-style note",
      "A='it''s'",
      "B='pa'ss'",
      "C='unclosed",
      "D=a${b",
      "E=${A:?}",
      'F="secret$var"',
      "G=value # trailing",
      'H="line1\\nline2"',
      "I=' padded '",
      "J='safe $value with # hash'",
      "not-a-setting",
    ].join("\n");

    const findings = composeEnvFileFindings(raw);

    expect(findings).toHaveLength(1);
    expect(findings[0].id).toBe("config-compose-env-differs");
    expect(findings[0].level).toBe("warn");
    expect(findings[0].details).toHaveLength(11);
    expect(findings[0].details.join("\n")).toContain(
      'line 2: starts with "//"',
    );
    expect(findings[0].details.join("\n")).toContain("line 3 (A):");
    expect(findings[0].details.join("\n")).toContain("line 4 (B):");
    expect(findings[0].details.join("\n")).toContain(
      "line 5 (C): quote is not closed",
    );
    expect(findings[0].details.join("\n")).toContain("line 6 (D):");
    expect(findings[0].details.join("\n")).toContain("line 7 (E):");
    expect(findings[0].details.join("\n")).toContain("line 8 (F):");
    expect(findings[0].details.join("\n")).toContain("line 9 (G):");
    expect(findings[0].details.join("\n")).toContain("line 10 (H):");
    expect(findings[0].details.join("\n")).toContain("line 11 (I):");
    expect(findings[0].details.join("\n")).not.toContain("line 12 (J)");
    expect(findings[0].details.join("\n")).toContain("line 13: has no");
    // Secret values themselves must never be echoed.
    expect(findings[0].details.join("\n")).not.toContain("secret$var");
    expect(findings[0].details.join("\n")).not.toContain("pa'ss");
  });

  test("only emitted during a doctor run when .env symlinks to config.env", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-doc-14015-"));

    try {
      const config = healthyConfig(["// compose-incompatible comment"]);

      fs.writeFileSync(path.join(dir, "config.env"), config, { mode: 0o600 });

      const runIn = async () => {
        const lines = [];
        const docker = fakeDocker();
        const network = fakeNetwork();
        await run({
          cwd: dir,
          env: {},
          argv: ["--json"],
          runCommand: docker.runCommand,
          request: network.request,
          log: (line) => {
            lines.push(line);
          },
        });
        return JSON.parse(lines.join("\n")).findings.map((f) => {
          return f.id;
        });
      };

      expect(await runIn()).not.toContain("config-compose-env-differs");

      fs.symlinkSync("config.env", path.join(dir, ".env"));

      expect(await runIn()).toContain("config-compose-env-differs");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

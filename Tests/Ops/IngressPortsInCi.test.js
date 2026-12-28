"use strict";

/**
 * THE CI JOBS THAT START ONEUPTIME'S STACK KEEP ITS HTTPS OFF PORT 443, AND
 * SAY WHAT HOLDS ITS PORTS BEFORE THEY START IT.
 *
 * docker-compose.base.yml publishes the ingress's HTTPS (7850) where
 * STATUS_PAGE_HTTPS_PORT says: port 443 of every address, as
 * config.example.env has it. Twice on 2026-12-09 a job failed before any of
 * its tests ran, on "failed to bind host port 0.0.0.0:443/tcp: address
 * already in use": the Terraform Provider E2E Tests (run 48254436840, all
 * three bring-up attempts) and shard 3 of release.yml's test-e2e-release-saas
 * (run 48298908862). Jobs on the same runner image started fine: something on
 * some runner hosts holds port 443 (#13514).
 *
 * None of these jobs' tests use it. They reach OneUptime over plain HTTP, on
 * port 80 (HOST=localhost, HTTP_PROTOCOL=http) or where the DevStack jobs
 * move it; with PROVISION_SSL off, npm run status-check asks nothing over
 * HTTPS; and no spec, fixture or script they run opens https://localhost,
 * port 443, or a status page's custom domain over TLS. The passkey specs that
 * need an HTTPS server skip on http://localhost.
 *
 * So this holds every workflow job that starts the stack to
 *
 *   - setting STATUS_PAGE_HTTPS_PORT in its config.env, before it first
 *     starts the stack, to a port other than 443: 127.0.0.1:8443, this
 *     runner's loopback address alone, or 8843 beside DevStack, whose Apache
 *     holds 80 and 443. A job whose tests need 443 goes in NEEDS_PORT_443
 *     instead, with the reason;
 *   - a step before that start which prints what listens on 80 and 443, and
 *     on the ports the job publishes the ingress's HTTP and HTTPS on, with
 *     the process that holds each (ss -ltnp), and which cannot fail the job:
 *     the next time a port is taken, the log names what holds it.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const { stepCommand, stepWorkingDirectory } = require("./Utils/WorkflowStep");
const { configExampleSettings } = require("./Utils/ComposePorts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOWS = path.join(REPO_ROOT, ".github", "workflows");

const HTTP_SETTING = "ONEUPTIME_HTTP_PORT";
const HTTPS_SETTING = "STATUS_PAGE_HTTPS_PORT";

// config.example.env's settings, which a job's config.env starts from.
const TEMPLATE = configExampleSettings();

/*
 * The jobs whose tests need the ingress's HTTPS on port 443, as
 * "<workflow file>: <job id>", each with the reason: a status page's custom
 * domain served over TLS where a browser opens it, say. They keep it there,
 * and still show what holds the ports first. None does.
 */
const NEEDS_PORT_443 = {};

// Every job that starts the stack today: the reading below has to find them.
const KNOWN_STACK_JOBS = [
  "crossplane-provider.yml: crossplane-e2e",
  "release.yml: test-e2e-release-enterprise",
  "release.yml: test-e2e-release-saas",
  "release.yml: test-e2e-release-self-hosted",
  "release.yml: test-previous-release-on-new-schema",
  "release.yml: test-update-from-previous-release",
  "terraform-provider-e2e.yml: terraform-e2e-tests",
  "test-release.yaml: test-e2e-test-enterprise",
  "test-release.yaml: test-e2e-test-saas",
  "test-release.yaml: test-e2e-test-self-hosted",
  "test.openstack-e2e.yaml: live-oneuptime",
  "test.openstack-e2e.yaml: status-pages-live",
  "test.openstack-e2e.yaml: whole-path",
];

/*
 * A command line starts the stack when it runs npm run dev, npm start or npm
 * run update, each of which starts it through Compose, or Compose's `up`
 * detached, as the release jobs do. Their `docker compose ... up
 * --exit-code-from e2e ... e2e` runs the e2e container against the stack
 * they started: it starts no stack.
 */
const STARTS_THE_STACK = [
  /(?:^|[\s;&|(])npm run (?:dev|start|update)(?=$|[\s;&|)])/,
  /(?:^|[\s;&|(])npm start(?=$|[\s;&|)])/,
  /\bdocker[ -]compose\s(?:.*\s)?up\s(?:.*\s)?(?:-d|--detach)(?=$|\s)/,
];

// A step printing what listens on the ports its filter names, with its process.
const SHOWS_LISTENERS = /(?:^|[\s;&|(])ss\s+-ltnp\s/;
const FILTERED_PORT = /\bsport\s*=\s*:(\d+)/g;

// A step whose command appends to config.env, as `{ echo ...; } >>config.env`.
const APPENDS_TO_CONFIG_ENV = />>\s*config\.env\b/;

const PORT = /^\d{1,5}$/;

function workflowFiles() {
  return fs
    .readdirSync(WORKFLOWS)
    .filter((file) => {
      return /\.ya?ml$/.test(file);
    })
    .sort();
}

/*
 * A step's command lines: a line continued with a backslash joined to the
 * lines that continue it, comment lines left out.
 */
function commandLinesOf(step) {
  return stepCommand(step)
    .replace(/\\\n\s*/g, " ")
    .split("\n")
    .filter((line) => {
      return !/^\s*#/.test(line);
    });
}

function startsTheStack(line) {
  return STARTS_THE_STACK.some((pattern) => {
    return pattern.test(line);
  });
}

/*
 * The value a command line gives `setting` in config.env, or undefined when
 * it gives none: Scripts/Install/ReplaceValueInConfig.js <setting> <value>,
 * as npm run config-to-dev sets ENVIRONMENT, or `echo "<setting>=<value>"` in
 * a step that appends to config.env, as the DevStack jobs move their ports.
 * Not the job's env, nor an export: npm run dev hands Compose config.env's
 * values over the environment's (Scripts/Install/WithConfig.sh), and the jobs
 * that run Compose themselves export config.env over their environment first.
 */
function valueGivenIn(line, setting, stepText) {
  const replaced = new RegExp(
    `ReplaceValueInConfig\\.js\\s+${setting}\\s+(["']?)([^"'\\s]+)\\1(?=$|[\\s;&|)])`,
  ).exec(line);

  if (replaced) {
    return replaced[2];
  }

  const echoed = new RegExp(
    `^\\s*echo\\s+(["']?)${setting}=([^"'\\s]*)\\1(?:\\s*>>\\s*config\\.env)?\\s*$`,
  ).exec(line);

  if (echoed && APPENDS_TO_CONFIG_ENV.test(stepText)) {
    return echoed[2];
  }

  return undefined;
}

/*
 * The host port a port setting publishes, as Compose reads it: what follows
 * its last ":", or all of it. An empty one is config.example.env's, which
 * docker-compose.base.yml's default stands in for; null for anything else,
 * such as an address with no port after it, which leaves the port to Docker.
 */
function portOf(value, setting) {
  const text = String(value === undefined ? "" : value).trim();

  if (text === "") {
    return TEMPLATE.get(setting);
  }

  const port = text.slice(text.lastIndexOf(":") + 1);

  return PORT.test(port) ? port : null;
}

/*
 * Every job of every workflow that starts the stack, with where it first
 * does: the index of the step, and of the line in that step's command lines.
 */
function jobsThatStartTheStack() {
  return workflowFiles().flatMap((file) => {
    const workflow =
      yaml.load(fs.readFileSync(path.join(WORKFLOWS, file), "utf8")) || {};

    return Object.entries(workflow.jobs || {}).flatMap(([id, job]) => {
      const steps = job.steps || [];

      for (let step = 0; step < steps.length; step += 1) {
        const line = commandLinesOf(steps[step]).findIndex(startsTheStack);

        if (line !== -1) {
          return [{ key: `${file}: ${id}`, steps, start: { step, line } }];
        }
      }

      return [];
    });
  });
}

/*
 * What `setting` is in the config.env a job first starts the stack with: the
 * last value given it before the start, by a step that runs in the start's
 * directory or by the start's own lines before it, else config.example.env's.
 * A step with an `if` may not run, so what it gives does not count. Each
 * later start reuses that config.env (test-previous-release-on-new-schema
 * copies it from one checkout to the other).
 */
function settingAtStart(entry, setting) {
  const { steps, start } = entry;
  const directory = stepWorkingDirectory(steps[start.step]);
  let value = TEMPLATE.get(setting);

  steps.slice(0, start.step + 1).forEach((step, index) => {
    const isStart = index === start.step;

    if (
      (!isStart && step.if !== undefined) ||
      stepWorkingDirectory(step) !== directory
    ) {
      return;
    }

    const text = stepCommand(step);
    const lines = commandLinesOf(step);

    for (const line of isStart ? lines.slice(0, start.line) : lines) {
      const given = valueGivenIn(line, setting, text);

      if (given !== undefined) {
        value = given;
      }
    }
  });

  return value;
}

function publishedPort(entry, setting) {
  return portOf(settingAtStart(entry, setting), setting);
}

function showsListeners(step) {
  return SHOWS_LISTENERS.test(stepCommand(step));
}

function portsShownBy(step) {
  return [...stepCommand(step).matchAll(FILTERED_PORT)].map((match) => {
    return match[1];
  });
}

/*
 * A command run as Actions runs a `run` step's (bash --noprofile --norc -eo
 * pipefail), with each of `fakes`, a name and its script, first on PATH.
 */
function runWithFakes(command, fakes) {
  const bin = fs.mkdtempSync(path.join(os.tmpdir(), "ingress-ports-bin-"));

  try {
    for (const [name, script] of Object.entries(fakes)) {
      fs.writeFileSync(path.join(bin, name), script, { mode: 0o755 });
    }

    return spawnSync(
      "bash",
      ["--noprofile", "--norc", "-eo", "pipefail", "-c", command],
      {
        encoding: "utf8",
        env: {
          ...process.env,
          PATH: `${bin}${path.delimiter}${process.env.PATH}`,
        },
      },
    );
  } finally {
    fs.rmSync(bin, { recursive: true, force: true });
  }
}

const STACK_JOBS = jobsThatStartTheStack();
const STACK_JOB_KEYS = STACK_JOBS.map((entry) => {
  return [entry.key];
});

function jobNamed(key) {
  return STACK_JOBS.find((entry) => {
    return entry.key === key;
  });
}

describe("reading the workflows", () => {
  test("tells a start of the stack from Compose's other uses", () => {
    for (const line of [
      'npm run dev --services="app ingress" && npm run status-check',
      "npm start",
      "npm run update",
      "docker compose -f docker-compose.yml -f packages/E2E/docker-compose.e2e-clickhouse.yml up --remove-orphans -d",
      "docker compose -f docker-compose.yml up --remove-orphans -d $services",
      "docker compose -f docker-compose.yml up -d --no-deps ${SERVICES}",
    ]) {
      expect({ line, starts: startsTheStack(line) }).toEqual({
        line,
        starts: true,
      });
    }

    for (const line of [
      "npm run dev:api",
      "npm run config-to-dev",
      "docker compose -f docker-compose.yml -f packages/E2E/docker-compose.e2e.yml up --exit-code-from e2e --abort-on-container-exit e2e",
      "docker compose -f docker-compose.yml -f packages/E2E/docker-compose.e2e.yml run --rm e2e npm run test-label-rule-transfer",
      'retry_registry_read "Pulling the stack\'s images" docker compose -f docker-compose.yml pull',
      "docker compose -f docker-compose.yml config --services",
      "docker compose -f docker-compose.yml stop ${SERVICES}",
    ]) {
      expect({ line, starts: startsTheStack(line) }).toEqual({
        line,
        starts: false,
      });
    }
  });

  test("finds a port setting where a job writes it into config.env, and nowhere else", () => {
    const appended = `{\n  echo\n  echo "${HTTPS_SETTING}=8843"\n} >>config.env`;

    expect(
      valueGivenIn(
        `node ./Scripts/Install/ReplaceValueInConfig.js ${HTTPS_SETTING} 127.0.0.1:8443`,
        HTTPS_SETTING,
        "",
      ),
    ).toBe("127.0.0.1:8443");
    expect(
      valueGivenIn(
        `node ../Scripts/Install/ReplaceValueInConfig.js ${HTTPS_SETTING} "127.0.0.1:8443"`,
        HTTPS_SETTING,
        "",
      ),
    ).toBe("127.0.0.1:8443");
    expect(
      valueGivenIn(`  echo "${HTTPS_SETTING}=8843"`, HTTPS_SETTING, appended),
    ).toBe("8843");

    // Echoed nowhere near config.env, exported, read, or another setting.
    expect(
      valueGivenIn(
        `echo "${HTTPS_SETTING}=8843"`,
        HTTPS_SETTING,
        `echo "${HTTPS_SETTING}=8843"`,
      ),
    ).toBeUndefined();
    expect(
      valueGivenIn(
        `export ${HTTPS_SETTING}=127.0.0.1:8443`,
        HTTPS_SETTING,
        appended,
      ),
    ).toBeUndefined();
    expect(
      valueGivenIn(`test "$${HTTPS_SETTING}" = 8843`, HTTPS_SETTING, appended),
    ).toBeUndefined();
    expect(
      valueGivenIn(
        `node ./Scripts/Install/ReplaceValueInConfig.js ${HTTPS_SETTING}_OTHER 8443`,
        HTTPS_SETTING,
        "",
      ),
    ).toBeUndefined();
    expect(
      valueGivenIn(`  echo "${HTTP_SETTING}=8880"`, HTTPS_SETTING, appended),
    ).toBeUndefined();
  });

  test("reads the port a setting publishes as Compose does", () => {
    expect(portOf("127.0.0.1:8443", HTTPS_SETTING)).toBe("8443");
    expect(portOf("[::1]:8443", HTTPS_SETTING)).toBe("8443");
    expect(portOf("8843", HTTPS_SETTING)).toBe("8843");
    expect(portOf("", HTTPS_SETTING)).toBe("443");
    expect(portOf("127.0.0.1:", HTTPS_SETTING)).toBeNull();
  });

  test("finds every job that starts the stack", () => {
    expect(
      STACK_JOBS.map((entry) => {
        return entry.key;
      }),
    ).toEqual(expect.arrayContaining(KNOWN_STACK_JOBS));
  });

  test("config.example.env publishes the ingress on ports 80 and 443, which a job starts with until it moves them", () => {
    expect(TEMPLATE.get(HTTP_SETTING)).toBe("80");
    expect(TEMPLATE.get(HTTPS_SETTING)).toBe("443");
  });
});

describe("every workflow job that starts the stack", () => {
  test.each(STACK_JOB_KEYS)(
    "%s publishes the ingress's HTTPS off port 443, or NEEDS_PORT_443 says why it needs it",
    (key) => {
      if (Object.prototype.hasOwnProperty.call(NEEDS_PORT_443, key)) {
        return;
      }

      const port = publishedPort(jobNamed(key), HTTPS_SETTING);

      expect({
        job: key,
        port,
        offPort443: PORT.test(String(port)) && !["0", "443"].includes(port),
      }).toEqual({ job: key, port, offPort443: true });
    },
  );

  test.each(STACK_JOB_KEYS)(
    "%s shows what listens on ports 80 and 443, and where it publishes the ingress, before it starts the stack",
    (key) => {
      const entry = jobNamed(key);
      const shows = entry.steps.slice(0, entry.start.step).filter((step) => {
        return step.if === undefined && showsListeners(step);
      });
      const shown = new Set(shows.flatMap(portsShownBy));
      const needed = [
        ...new Set([
          "80",
          "443",
          publishedPort(entry, HTTP_SETTING),
          publishedPort(entry, HTTPS_SETTING),
        ]),
      ];

      expect({
        job: key,
        showsListeners: shows.length > 0,
        notShown: needed.filter((port) => {
          return !shown.has(port);
        }),
      }).toEqual({ job: key, showsListeners: true, notShown: [] });
    },
  );

  /*
   * Actions fails a `run` step whose last command fails (bash -e), and not
   * seeing what holds a port is no reason to stop a job: a sudo that asks
   * for a password, or an ss that fails, still ends the step well. And what
   * ss prints reaches the log.
   */
  test("shows them with a step that prints what ss prints, and cannot fail", () => {
    const commands = [
      ...new Set(
        STACK_JOBS.flatMap((entry) => {
          return entry.steps.filter(showsListeners).map(stepCommand);
        }),
      ),
    ];
    const holder =
      'LISTEN 0 4096 0.0.0.0:443 0.0.0.0:* users:(("holder",pid=4242,fd=6))';
    const working = {
      sudo: '#!/bin/sh\nif [ "$1" = "-n" ]; then shift; fi\nexec "$@"\n',
      ss: `#!/bin/sh\necho '${holder}'\n`,
    };
    const failures = {
      "sudo asks for a password": {
        sudo: '#!/bin/sh\necho "sudo: a password is required" >&2\nexit 1\n',
      },
      "ss fails": { ss: "#!/bin/sh\nexit 1\n" },
    };

    expect(commands.length).toBeGreaterThan(0);

    for (const command of commands) {
      const printed = runWithFakes(command, working);

      expect({
        command,
        status: printed.status,
        printsTheHolder: printed.stdout.includes(holder),
      }).toEqual({ command, status: 0, printsTheHolder: true });

      for (const [failure, fakes] of Object.entries(failures)) {
        const ran = runWithFakes(command, { ...working, ...fakes });

        expect({ command, failure, status: ran.status }).toEqual({
          command,
          failure,
          status: 0,
        });
      }
    }
  });

  test("NEEDS_PORT_443 names only jobs that start the stack and keep its HTTPS on 443, each with its reason", () => {
    for (const [key, reason] of Object.entries(NEEDS_PORT_443)) {
      const entry = jobNamed(key);

      expect({
        job: key,
        startsTheStack: entry !== undefined,
        hasReason: typeof reason === "string" && reason.trim() !== "",
        port: entry ? publishedPort(entry, HTTPS_SETTING) : undefined,
      }).toEqual({
        job: key,
        startsTheStack: true,
        hasReason: true,
        port: "443",
      });
    }
  });
});

/*
 * The Terraform job's own step, run on a config.env as npm run prerun writes
 * it. npm run dev then runs prerun's merge again, which keeps a value
 * config.env has, and hands Compose config.env through WithConfig.sh, over
 * the environment; the release jobs export config.env over theirs. So the
 * setting the step writes is the one Compose gets, whatever the environment
 * says, and the same setting in the job's env would be lost to config.env's
 * 443.
 */
describe("the setting a job writes reaches Compose", () => {
  const RUNS_AS_ACTIONS = ["--noprofile", "--norc", "-eo", "pipefail", "-c"];
  const PRINT_SETTING = `printf '%s' "$${HTTPS_SETTING}"`;
  const THROUGH_WITH_CONFIG = [
    "sh",
    ["Scripts/Install/WithConfig.sh", "sh", "-c", PRINT_SETTING],
  ];
  const THROUGH_EXPORT = [
    "bash",
    [
      ...RUNS_AS_ACTIONS,
      `export $(grep -v '^#' config.env | xargs); ${PRINT_SETTING}`,
    ],
  ];

  let folder = "";

  // Runs a command in the folder, with `environment`'s HTTPS setting, if any.
  const run = (command, args, environment) => {
    const env = { ...process.env };

    delete env[HTTPS_SETTING];

    const result = spawnSync(command, args, {
      cwd: folder,
      encoding: "utf8",
      env: { ...env, ...(environment || {}) },
    });
    const ran = [command, ...args].join(" ");

    expect({
      ran,
      status: result.status,
      stderr: result.status === 0 ? "" : result.stderr,
    }).toEqual({ ran, status: 0, stderr: "" });

    return result.stdout;
  };

  beforeEach(() => {
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "ingress-ports-env-"));
    fs.copyFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      path.join(folder, "config.example.env"),
    );
    fs.writeFileSync(path.join(folder, "config.env"), "");
    fs.symlinkSync(
      path.join(REPO_ROOT, "Scripts"),
      path.join(folder, "Scripts"),
    );
    // npm run prerun's merge, which writes config.env from the template.
    run("node", ["Scripts/Install/MergeEnvTemplate.js"]);
  });

  afterEach(() => {
    fs.rmSync(folder, { recursive: true, force: true });
  });

  test("set in the job's env, it would lose to config.env's", () => {
    const jobEnv = { [HTTPS_SETTING]: "127.0.0.1:8443" };
    const template = TEMPLATE.get(HTTPS_SETTING);

    expect(run(...THROUGH_WITH_CONFIG, jobEnv)).toBe(template);
    expect(run(...THROUGH_EXPORT, jobEnv)).toBe(template);
  });

  test("written by the Terraform job's step, it reaches Compose through npm run dev's own merge and WithConfig.sh, and through the release jobs' export of config.env", () => {
    const entry = jobNamed("terraform-provider-e2e.yml: terraform-e2e-tests");
    const step = entry.steps.find((candidate) => {
      return (
        typeof candidate.run === "string" &&
        commandLinesOf(candidate).some((line) => {
          return valueGivenIn(line, HTTPS_SETTING, candidate.run) !== undefined;
        })
      );
    });
    const written = settingAtStart(entry, HTTPS_SETTING);
    const environment = { [HTTPS_SETTING]: "443" };

    expect(step).toBeDefined();
    expect(written).not.toBe(TEMPLATE.get(HTTPS_SETTING));

    run("bash", [...RUNS_AS_ACTIONS, step.run]);
    // npm run dev's prerun, again.
    run("node", ["Scripts/Install/MergeEnvTemplate.js"]);

    expect(run(...THROUGH_WITH_CONFIG, environment)).toBe(written);
    expect(run(...THROUGH_EXPORT, environment)).toBe(written);
  });
});

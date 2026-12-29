"use strict";

/**
 * The README's Docker Compose install and `npm start`'s secret-generation flow.
 *
 * The README stays simple: it shows the one-line installer and points to the
 * Self-Hosting and Docker Compose guides for manual setup. Those guides clone
 * the release branch, copy config.example.env to config.env and run
 * `npm start`, which gives each placeholder secret its own random value before
 * starting anything: GenerateDatabasePassword.js sets DATABASE_PASSWORD and
 * ENCRYPTION_SECRET while the bundled PostgreSQL has no database yet, and
 * ReplacePlaceholderSecrets.js sets every other one and makes the browser push
 * key pair (#12843).
 *
 * These tests hold all 17 READMEs to the one-line installer (keeping manual
 * config.env / sed / placeholder steps in the docs), hold `npm start` to its
 * secret and status-check steps, and run `cp config.example.env config.env`
 * followed by those secret steps for real on config.example.env, with Docker
 * answering that PostgreSQL has no volume yet, as on a new install.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const GenerateDatabasePassword = require("../../Scripts/Install/GenerateDatabasePassword");
const ReplacePlaceholderSecrets = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const VapidKeys = require("../../Scripts/Install/VapidKeys");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TRANSLATIONS_DIR = "Docs/translations";
const PLACEHOLDER = "please-change-this-to-random-value";
const PLACEHOLDER_MARK = "please-change-this";
const INSTALLER = "curl -fsSL https://oneuptime.com/install.sh | bash";
const COPY_LINE = "cp config.example.env config.env";
const UP_LINE = "OneUptime is up!";
const RANDOM_VALUE = /^[0-9a-f]{64}$/;
const README_TRANSLATION = /^README\.[\w-]+\.md$/;
// The template's browser push keys, empty, and the half of the pair each is.
const VAPID_LINES = {
  "VAPID_PUBLIC_KEY=": "publicKey",
  "VAPID_PRIVATE_KEY=": "privateKey",
};

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function readmes() {
  return [
    "README.md",
    ...fs
      .readdirSync(path.join(REPO_ROOT, TRANSLATIONS_DIR))
      .filter((file) => {
        return README_TRANSLATION.test(file);
      })
      .sort()
      .map((file) => {
        return `${TRANSLATIONS_DIR}/${file}`;
      }),
  ];
}

// The lines of every fenced block of a Markdown file, in order.
function codeBlocks(markdown) {
  const blocks = [];
  let current = null;

  for (const line of markdown.split("\n")) {
    if (line.startsWith("```")) {
      if (current === null) {
        current = [];
      } else {
        blocks.push(current);
        current = null;
      }
      continue;
    }

    if (current !== null) {
      current.push(line);
    }
  }

  return blocks;
}

function startScript() {
  return JSON.parse(read("package.json")).scripts.start;
}

// `npm start`'s commands, in the order it runs them.
function startSteps() {
  return startScript()
    .split("&&")
    .map((step) => {
      return step.trim();
    });
}

function stepIndex(fragment) {
  return startSteps().findIndex((step) => {
    return step.includes(fragment);
  });
}

describe("the README quick start", () => {
  test("there are 17 READMEs: English and 16 translations", () => {
    expect(readmes()).toHaveLength(17);
  });

  test.each(readmes())(
    "%s shows the one-line installer and leaves manual config steps to the guides",
    (readme) => {
      const text = read(readme);

      expect(codeBlocks(text)[0]).toEqual([INSTALLER]);
      expect(text).not.toContain(COPY_LINE);
      expect(text).not.toContain("sed -i");
      expect(text).not.toContain("<your-address>");
      expect(text).not.toContain(PLACEHOLDER_MARK);
      expect(text).toContain("installation/self-hosting-guide");
      expect(text).toContain("installation/docker-compose");
    },
  );

  test("the status check prints that line once OneUptime answers", () => {
    expect(read("Tests/Scripts/status-check.sh")).toContain(
      `echo "🚀 ${UP_LINE} 🚀"`,
    );
    // Then the containers of services turned off, and the doctor's quiet run, which says what needs attention (#6826); its full run when the check fails (#12806).
    expect(startSteps().slice(-3)).toEqual([
      "sh ./Scripts/Install/DoctorOnFailure.sh npm run status-check",
      "node ./Scripts/Install/StopTurnedOffServices.js --after-start",
      "node ./Scripts/Install/Doctor.js --after-start",
    ]);
  });

  test("npm start checks the server, then makes the secrets, then starts Compose", () => {
    const preflight = stepIndex("Scripts/Install/Preflight.js");
    const databasePassword = stepIndex(
      "Scripts/Install/GenerateDatabasePassword.js",
    );
    const placeholders = stepIndex(
      "Scripts/Install/ReplacePlaceholderSecrets.js",
    );
    // Compose starts with config.env's settings, loaded by WithConfig.sh.
    const compose = stepIndex(
      "sh ./Scripts/Install/WithConfig.sh sh ./Scripts/Install/StartBeside.sh docker compose up",
    );

    expect(preflight).toBe(0);
    expect(databasePassword).toBe(1);
    expect(placeholders).toBe(2);
    expect(compose).toBeGreaterThan(placeholders);
  });
});

describe("running the quick start on config.example.env, up to npm start's secret steps", () => {
  let template;
  let copy;
  let config;
  let logs;
  let warnings;
  let dockerCalls;
  let replaced;
  let second;

  // The volume the bundled PostgreSQL keeps its data in, as Compose names it.
  const DATA_VOLUME = "oneuptime_postgres";
  const RENDERED = JSON.stringify({
    services: {
      postgres: {
        volumes: [
          {
            type: "volume",
            source: "postgres",
            target: "/var/lib/postgresql/data",
          },
        ],
      },
    },
    volumes: { postgres: { name: DATA_VOLUME } },
  });

  /*
   * A Docker whose PostgreSQL volume exists only once the database does
   * (`answer`), and that answers `answer` to the check run in it.
   */
  function stubDocker(answer) {
    return (args) => {
      dockerCalls.push(args);
      const command = args.join(" ");

      if (
        command === GenerateDatabasePassword.COMPOSE_CONFIG_COMMAND.join(" ")
      ) {
        return { status: 0, stdout: RENDERED };
      }
      if (
        command ===
        GenerateDatabasePassword.volumeListCommand(DATA_VOLUME).join(" ")
      ) {
        return {
          status: 0,
          stdout:
            answer === GenerateDatabasePassword.DATABASE_STATE.CREATED
              ? `${DATA_VOLUME}\n`
              : "",
        };
      }
      return { status: 0, stdout: `oneuptime-database:${answer}\n` };
    };
  }

  // npm start's two secret steps, as it runs them, in `directory`.
  function runSecretSteps(directory, databaseState) {
    const output = { logs: [], warnings: [] };
    const log = (line) => {
      output.logs.push(line);
    };
    const warn = (line) => {
      output.warnings.push(line);
    };

    GenerateDatabasePassword.run({
      cwd: directory,
      env: {},
      runDocker: stubDocker(databaseState),
      log,
      warn,
    });
    output.replaced = ReplacePlaceholderSecrets.init({
      path: path.join(directory, "config.env"),
      log,
      warn,
    });
    output.config = fs.readFileSync(path.join(directory, "config.env"), "utf8");

    return output;
  }

  beforeAll(() => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-readme-"),
    );

    dockerCalls = [];

    try {
      fs.copyFileSync(
        path.join(REPO_ROOT, "config.example.env"),
        path.join(directory, "config.example.env"),
      );
      copy = spawnSync("bash", ["--norc", "-e", "-c", COPY_LINE], {
        cwd: directory,
        encoding: "utf8",
      });
      template = read("config.example.env");

      const first = runSecretSteps(
        directory,
        GenerateDatabasePassword.DATABASE_STATE.NOT_CREATED,
      );

      config = first.config;
      logs = first.logs;
      warnings = first.warnings;
      replaced = first.replaced;

      // The next start finds PostgreSQL created, with the new password.
      second = runSecretSteps(
        directory,
        GenerateDatabasePassword.DATABASE_STATE.CREATED,
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("the config step copies config.example.env as it is", () => {
    expect(copy.stderr).toBe("");
    expect(copy.status).toBe(0);
    expect(template).toContain(PLACEHOLDER);
  });

  test("leaves no placeholder", () => {
    expect(config).not.toContain(PLACEHOLDER_MARK);
  });

  test("gives every placeholder its own random value, the browser push keys a pair, and changes no other line", () => {
    const before = template.split("\n");
    const after = config.split("\n");
    const values = [];
    const keyPair = {};

    expect(after).toHaveLength(before.length);
    for (let index = 0; index < before.length; index++) {
      if (Object.prototype.hasOwnProperty.call(VAPID_LINES, before[index])) {
        expect(after[index].startsWith(before[index])).toBe(true);
        keyPair[VAPID_LINES[before[index]]] = after[index].slice(
          before[index].length,
        );
        continue;
      }

      if (!before[index].includes(PLACEHOLDER)) {
        expect(after[index]).toBe(before[index]);
        continue;
      }

      const key = before[index].slice(0, before[index].indexOf("="));

      expect(after[index].startsWith(`${key}=`)).toBe(true);
      values.push(after[index].slice(key.length + 1));
    }

    expect(values.length).toBeGreaterThanOrEqual(9);
    for (const value of values) {
      expect(value).toMatch(RANDOM_VALUE);
    }
    expect(new Set(values).size).toBe(values.length);
    expect(Object.keys(keyPair).sort()).toEqual(["privateKey", "publicKey"]);
    expect(VapidKeys.isVapidKeyPair(keyPair)).toBe(true);
  });

  test("asks Docker whether PostgreSQL has a database, before setting its password, without its image (#12850)", () => {
    expect(dockerCalls).toEqual([
      GenerateDatabasePassword.COMPOSE_CONFIG_COMMAND,
      GenerateDatabasePassword.volumeListCommand(DATA_VOLUME),
    ]);
  });

  test("says what it set in three lines, and warns about nothing", () => {
    expect(warnings).toEqual([]);
    expect(logs).toEqual([
      GenerateDatabasePassword.ENCRYPTION_SECRET_MESSAGES["with-password"],
      ReplacePlaceholderSecrets.describeReplacedSecrets(replaced),
      ReplacePlaceholderSecrets.describeMadeVapidKeys(),
    ]);
    expect(replaced).toEqual(
      expect.arrayContaining([
        "ONEUPTIME_SECRET",
        "REGISTER_PROBE_KEY",
        "CLICKHOUSE_PASSWORD",
        "VALKEY_PASSWORD",
        "GLOBAL_PROBE_1_KEY",
        "GLOBAL_PROBE_2_KEY",
        "GLOBAL_RUNNER_KEY",
      ]),
    );
  });

  test("the next start changes nothing, says nothing and does not ask Docker again", () => {
    expect(second.config).toBe(config);
    expect(second.logs).toEqual([]);
    expect(second.warnings).toEqual([]);
    expect(second.replaced).toEqual([]);
    expect(dockerCalls).toHaveLength(2);
  });
});

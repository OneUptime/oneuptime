"use strict";

/**
 * Scripts/Install/GenerateDatabasePassword.js, a step of npm start before
 * Compose starts anything (after Preflight.js).
 *
 * The rule: a Docker Compose install never has PostgreSQL create its database
 * with the DATABASE_PASSWORD config.example.env ships. While the bundled
 * PostgreSQL has not created its database, a placeholder DATABASE_PASSWORD
 * gets a random value; once it has, config.env is left exactly as it is (the
 * database keeps the password it was created with) and the start says how to
 * change both. ENCRYPTION_SECRET follows the same check: a placeholder gets a
 * random value on a new install, before anything can have been encrypted
 * with it, and is never touched once the database exists. These tests run
 * every branch with the Docker check stubbed; ComposeDatabaseRuntime.test.js
 * runs the check against real Docker.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  SETTING,
  ENCRYPTION_SECRET_SETTING,
  ENCRYPTION_SECRET_MESSAGES,
  DATABASE_STATE,
  DATABASE_STATE_COMMAND,
  DATABASE_STATE_SCRIPT,
  COMPOSE_CONFIG_COMMAND,
  VOLUME_STATE,
  ALLOW_PLACEHOLDER_SECRETS_SETTING,
  CHANGE_PASSWORD_DOCS_URL,
  MESSAGES,
  isShippedValue,
  readSettings,
  generatePassword,
  replaceDatabasePassword,
  replaceShippedValue,
  decide,
  decideEncryptionSecret,
  decideStart,
  needsDatabaseState,
  placeholdersLeft,
  dataVolumeOf,
  volumeListCommand,
  parseVolumeList,
  parseDatabaseState,
  bundledDatabaseVolumeState,
  bundledDatabaseState,
  stopMessage,
  run,
} = require("../../Scripts/Install/GenerateDatabasePassword");
const { hasDockerCompose, renderCompose } = require("./Utils/ComposePorts");
const {
  installModulesRequiredBy,
  copyInstallModule,
} = require("./Utils/InstallModules");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT_PATH = "./Scripts/Install/GenerateDatabasePassword.js";
const PLACEHOLDER = "please-change-this-to-random-value";
const RANDOM_PASSWORD = /^[0-9a-f]{64}$/;
// One `node ./Scripts/Install/<Name>.js` command of an npm script.
const INSTALL_STEP = /^node \.\/Scripts\/Install\/[\w.-]+\.js$/;
// The Scripts/Install files a script runs: its Node.js steps, and the shell
// script that loads config.env for Compose (WithConfig.sh).
const INSTALL_STEP_IN_SCRIPT =
  /(?:node|sh) (\.\/Scripts\/Install\/[\w.-]+\.(?:js|sh))/g;

const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);

function settingsOf(lines) {
  return readSettings(lines.join("\n"));
}

// What `docker compose config --format json` says of docker-compose.yml's PostgreSQL.
const RENDERED_POSTGRES = {
  name: "oneuptime",
  services: {
    postgres: {
      volumes: [
        {
          type: "volume",
          source: "postgres",
          target: "/var/lib/postgresql/data",
          volume: {},
        },
      ],
    },
  },
  volumes: { postgres: { name: "oneuptime_postgres" } },
};

/*
 * A docker stub that records its calls and answers like Docker would:
 * Compose names the bundled PostgreSQL's volume (RENDERED_POSTGRES, or
 * `rendered`), `docker volume ls` lists it when `volume` is true, and the
 * check in the image answers `state`. "throws" throws at every call; an
 * UNKNOWN state fails every call, as a Docker that cannot be reached does.
 */
function dockerAnswering(state, given) {
  const { volume = true, rendered = RENDERED_POSTGRES } = given || {};
  const calls = [];
  const runDocker = (args, options) => {
    calls.push({ args, options });

    if (state === "throws") {
      throw new Error("spawn docker ENOENT");
    }

    if (state === DATABASE_STATE.UNKNOWN) {
      return {
        status: 1,
        stdout: "",
        stderr: "Cannot connect to the Docker daemon",
      };
    }

    if (args === COMPOSE_CONFIG_COMMAND) {
      return { status: 0, stdout: JSON.stringify(rendered), stderr: "" };
    }

    if (args[0] === "volume") {
      return {
        status: 0,
        stdout: volume ? "oneuptime_postgres\n" : "",
        stderr: "",
      };
    }

    return { status: 0, stdout: `oneuptime-database:${state}\n`, stderr: "" };
  };

  return { calls, runDocker };
}

// The commands a stub was asked, in order.
function commandsOf(docker) {
  return docker.calls.map((call) => {
    return call.args;
  });
}

/** Runs the script's run() in a throwaway directory holding `config`. */
function runIn(config, options) {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-database-password-"),
  );
  const logged = [];
  const warned = [];

  try {
    if (config !== null) {
      fs.writeFileSync(path.join(directory, "config.env"), config);
    }

    const decision = run(
      Object.assign(
        {
          cwd: directory,
          env: { PATH: process.env.PATH, COMPOSE_PROJECT_NAME: "from-shell" },
          log: (message) => {
            logged.push(message);
          },
          warn: (message) => {
            warned.push(message);
          },
        },
        options || {},
      ),
    );

    return {
      decision,
      logged,
      warned,
      config:
        config === null
          ? null
          : fs.readFileSync(path.join(directory, "config.env"), "utf8"),
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

function changedLines(before, after) {
  const beforeLines = before.split("\n");
  const afterLines = after.split("\n");

  expect(afterLines).toHaveLength(beforeLines.length);

  return afterLines
    .map((line, index) => {
      return { index, before: beforeLines[index], after: line };
    })
    .filter((line) => {
      return line.before !== line.after;
    });
}

describe("what counts as a shipped DATABASE_PASSWORD", () => {
  test.each([
    [PLACEHOLDER, true],
    [` ${PLACEHOLDER} `, true],
    [`${PLACEHOLDER}-2`, true],
    ["please-change-this", true],
    ["probe-1-please-change-this-to-random-value", true],
    ["secret", true],
    [" secret ", true],
    ["Secret", false],
    ["PLEASE-CHANGE-THIS-TO-RANDOM-VALUE", false],
    ["a3f1c2d4e5b6a7980f1e2d3c4b5a69788f7e6d5c4b3a29180f1e2d3c4b5a6978", false],
    ["my-own-password", false],
    ["", false],
    [undefined, false],
    [null, false],
  ])("%j -> %s", (value, shipped) => {
    expect(isShippedValue(value)).toBe(shipped);
  });

  test("config.example.env still ships DATABASE_PASSWORD as the placeholder, so the step matters", () => {
    expect(readSettings(TEMPLATE).get(SETTING)).toBe(PLACEHOLDER);
  });
});

describe("reading config.env the way npm start exports it", () => {
  test("comments are skipped, quotes removed, and the last assignment wins", () => {
    const settings = settingsOf([
      "#!/usr/bin/env bash",
      `# DATABASE_PASSWORD=commented-out`,
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      `DATABASE_HOST="postgres"`,
      "COMPOSE_PROJECT_NAME='oneuptime'",
      "DATABASE_PASSWORD=chosen-by-the-operator\r",
      "not a setting",
    ]);

    expect(settings.get(SETTING)).toBe("chosen-by-the-operator");
    expect(settings.get("DATABASE_HOST")).toBe("postgres");
    expect(settings.get("COMPOSE_PROJECT_NAME")).toBe("oneuptime");
    expect(settings.has("not a setting")).toBe(false);
  });

  test("config.example.env runs the bundled PostgreSQL in the oneuptime project", () => {
    const settings = readSettings(TEMPLATE);

    expect(settings.get("DATABASE_HOST")).toBe("postgres");
    expect(settings.get("COMPOSE_PROJECT_NAME")).toBe("oneuptime");
  });
});

describe("a generated password", () => {
  test("is 64 hex characters from the CSPRNG, different every time", () => {
    const passwords = new Set();

    for (let index = 0; index < 50; index++) {
      const password = generatePassword();
      expect(password).toMatch(RANDOM_PASSWORD);
      passwords.add(password);
    }

    expect(passwords.size).toBe(50);
  });
});

describe("replacing a shipped DATABASE_PASSWORD in config.env", () => {
  const NEW_PASSWORD = "0123456789abcdef".repeat(4);

  test("changes the DATABASE_PASSWORD line of config.example.env and nothing else", () => {
    const result = replaceDatabasePassword(TEMPLATE, NEW_PASSWORD);

    expect(result.replaced).toBe(true);
    expect(changedLines(TEMPLATE, result.contents)).toEqual([
      expect.objectContaining({
        before: `DATABASE_PASSWORD=${PLACEHOLDER}`,
        after: `DATABASE_PASSWORD=${NEW_PASSWORD}`,
      }),
    ]);
    // The backup password stays empty so backups fall back to DATABASE_PASSWORD.
    expect(result.contents).toContain("DATABASE_BACKUP_PASSWORD=\n");
    // Every other secret keeps its placeholder: this step owns one setting.
    expect(result.contents).toContain(`ENCRYPTION_SECRET=${PLACEHOLDER}`);
    expect(result.contents).toContain(`CLICKHOUSE_PASSWORD=${PLACEHOLDER}`);
  });

  test("keeps line endings, quotes the value never needs, and leaves look-alike names and comments alone", () => {
    const before = [
      `# DATABASE_PASSWORD=${PLACEHOLDER}`,
      `DATABASE_PASSWORD_FILE=${PLACEHOLDER}`,
      `DATABASE_PASSWORD="${PLACEHOLDER}"\r`,
      `  DATABASE_PASSWORD = ${PLACEHOLDER}`,
      "DATABASE_PASSWORD=",
      "",
    ].join("\n");
    const result = replaceDatabasePassword(before, NEW_PASSWORD);

    expect(result.contents.split("\n")).toEqual([
      `# DATABASE_PASSWORD=${PLACEHOLDER}`,
      `DATABASE_PASSWORD_FILE=${PLACEHOLDER}`,
      `DATABASE_PASSWORD=${NEW_PASSWORD}\r`,
      `  DATABASE_PASSWORD =${NEW_PASSWORD}`,
      "DATABASE_PASSWORD=",
      "",
    ]);
  });

  // Compose gets `export DATABASE_PASSWORD=...` as DATABASE_PASSWORD (WithConfig.sh).
  test("an export before the name is read as that setting, and kept", () => {
    const before = `export DATABASE_PASSWORD=${PLACEHOLDER}\nexport\tHOST=localhost\n`;
    const result = replaceDatabasePassword(before, NEW_PASSWORD);

    expect(result).toEqual({
      contents: `export DATABASE_PASSWORD=${NEW_PASSWORD}\nexport\tHOST=localhost\n`,
      replaced: true,
    });
    expect(readSettings(result.contents).get("DATABASE_PASSWORD")).toBe(
      NEW_PASSWORD,
    );
    expect(readSettings(before).get("HOST")).toBe("localhost");
  });

  test("leaves a password the operator chose, and a second run changes nothing", () => {
    const chosen = "DATABASE_PASSWORD=my-own-password\n";
    expect(replaceDatabasePassword(chosen, NEW_PASSWORD)).toEqual({
      contents: chosen,
      replaced: false,
    });

    const once = replaceDatabasePassword(TEMPLATE, NEW_PASSWORD).contents;
    expect(replaceDatabasePassword(once, "f".repeat(64))).toEqual({
      contents: once,
      replaced: false,
    });
  });
});

describe("what the step decides", () => {
  const bundled = (password) => {
    return settingsOf([
      `DATABASE_PASSWORD=${password}`,
      "DATABASE_HOST=postgres",
    ]);
  };

  test.each([
    [DATABASE_STATE.NOT_CREATED, "generate"],
    [DATABASE_STATE.CREATED, "warn-created"],
    [DATABASE_STATE.UNKNOWN, "warn-unknown"],
  ])(
    "a placeholder, the bundled PostgreSQL, database %s -> %s",
    (state, decision) => {
      expect(decide(bundled(PLACEHOLDER), state)).toBe(decision);
      expect(needsDatabaseState(bundled(PLACEHOLDER))).toBe(true);
    },
  );

  test.each([
    DATABASE_STATE.NOT_CREATED,
    DATABASE_STATE.CREATED,
    DATABASE_STATE.UNKNOWN,
  ])("a password the operator chose -> nothing (database %s)", (state) => {
    expect(decide(bundled("my-own-password"), state)).toBe("nothing");
    expect(needsDatabaseState(bundled("my-own-password"))).toBe(false);
  });

  test("a placeholder for a database OneUptime does not run is never replaced, only reported", () => {
    const external = settingsOf([
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      "DATABASE_HOST=db.internal.example.com",
    ]);

    expect(needsDatabaseState(external)).toBe(false);
    for (const state of Object.values(DATABASE_STATE)) {
      expect(decide(external, state)).toBe("warn-external");
    }
  });

  test("no DATABASE_HOST at all is not the bundled PostgreSQL", () => {
    expect(
      decide(settingsOf([`DATABASE_PASSWORD=${PLACEHOLDER}`]), "not-created"),
    ).toBe("warn-external");
  });
});

describe("asking Docker whether the bundled PostgreSQL has created its database", () => {
  test("runs the postgres service once, with no dependencies and no published port, and reads PG_VERSION", () => {
    expect(DATABASE_STATE_COMMAND).toEqual([
      "compose",
      "run",
      "--rm",
      "--no-deps",
      "-T",
      "--entrypoint",
      "sh",
      "postgres",
      "-c",
      DATABASE_STATE_SCRIPT,
    ]);
    expect(DATABASE_STATE_COMMAND).not.toContain("--service-ports");
    expect(DATABASE_STATE_SCRIPT).toContain('"$PGDATA/PG_VERSION"');
  });

  test.each([
    [{ status: 0, stdout: "oneuptime-database:created\n" }, "created"],
    [{ status: 0, stdout: "oneuptime-database:not-created\n" }, "not-created"],
    [
      {
        status: 0,
        stdout: "Pulling postgres\n  oneuptime-database:created  \n",
      },
      "created",
    ],
    [{ status: 0, stdout: "" }, "unknown"],
    [{ status: 0, stdout: "oneuptime-database:maybe\n" }, "unknown"],
    [{ status: 1, stdout: "oneuptime-database:not-created\n" }, "unknown"],
    [{ status: null, error: new Error("ETIMEDOUT"), stdout: "" }, "unknown"],
    [undefined, "unknown"],
  ])("%j -> %s", (result, state) => {
    expect(parseDatabaseState(result)).toBe(state);
  });

  test("Compose gets config.env's settings over the shell's, so it picks the project npm start would", () => {
    const docker = dockerAnswering(DATABASE_STATE.CREATED);
    const settings = settingsOf([
      "COMPOSE_PROJECT_NAME=oneuptime",
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
    ]);

    expect(
      bundledDatabaseState(settings, {
        cwd: "/srv/oneuptime",
        env: { PATH: "/usr/bin", COMPOSE_PROJECT_NAME: "from-shell" },
        runDocker: docker.runDocker,
      }),
    ).toBe(DATABASE_STATE.CREATED);
    // The volume exists, so the image looks in it.
    expect(commandsOf(docker)).toEqual([
      COMPOSE_CONFIG_COMMAND,
      volumeListCommand("oneuptime_postgres"),
      DATABASE_STATE_COMMAND,
    ]);
    for (const call of docker.calls) {
      expect(call.options.cwd).toBe("/srv/oneuptime");
      expect(call.options.env).toEqual(
        expect.objectContaining({
          PATH: "/usr/bin",
          COMPOSE_PROJECT_NAME: "oneuptime",
        }),
      );
    }
  });

  test("with COMPOSE_FILE set, Compose reads docker-compose.override.yml too, as npm start hands it (#12841): an override that moves PostgreSQL's data is the volume asked", () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-db-"));

    try {
      fs.writeFileSync(
        path.join(directory, "docker-compose.override.yml"),
        "services:\n  postgres:\n    volumes:\n      - /data/postgres:/var/lib/postgresql/data\n",
      );
      const docker = dockerAnswering(DATABASE_STATE.CREATED);

      bundledDatabaseState(
        settingsOf([
          "COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml",
          `DATABASE_PASSWORD=${PLACEHOLDER}`,
        ]),
        {
          cwd: directory,
          env: { PATH: "/usr/bin" },
          runDocker: docker.runDocker,
        },
      );

      expect(docker.calls[0].options.env.COMPOSE_FILE).toBe(
        "docker-compose.yml:docker-compose.low-ram.yml:docker-compose.override.yml",
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("a docker that cannot be run is an unknown state, not an error", () => {
    expect(
      bundledDatabaseState(settingsOf([]), {
        runDocker: dockerAnswering("throws").runDocker,
      }),
    ).toBe(DATABASE_STATE.UNKNOWN);
  });
});

/*
 * #12850: the check ran the PostgreSQL image, which a first start pulls, and
 * gave up after ten minutes or on a registry error. Both placeholders then
 * stayed, and npm start went straight on to create PostgreSQL with them.
 * Now it asks for the volume first, which needs no image.
 */
describe("asking for PostgreSQL's volume first, without its image (#12850)", () => {
  const withMounts = (volumes, extra) => {
    return Object.assign(
      {
        name: "oneuptime",
        services: { postgres: { volumes } },
        volumes: { postgres: { name: "oneuptime_postgres" } },
      },
      extra || {},
    );
  };

  test("Compose names it: the named volume at PostgreSQL's data directory, under the name Compose gives it", () => {
    expect(dataVolumeOf(RENDERED_POSTGRES)).toBe("oneuptime_postgres");
    // Another project, or an external volume of the operator's.
    expect(
      dataVolumeOf(
        withMounts([RENDERED_POSTGRES.services.postgres.volumes[0]], {
          volumes: { postgres: { name: "pgdata", external: true } },
        }),
      ),
    ).toBe("pgdata");
    // The deepest mount that holds the data directory, PGDATA's when it is set.
    expect(
      dataVolumeOf({
        name: "oneuptime",
        services: {
          postgres: {
            environment: { PGDATA: "/var/lib/postgresql/data/pgdata/" },
            volumes: [
              { type: "volume", source: "outer", target: "/var/lib" },
              {
                type: "volume",
                source: "postgres",
                target: "/var/lib/postgresql/data",
              },
              { type: "volume", source: "logs", target: "/var/log" },
            ],
          },
        },
        volumes: {
          outer: { name: "oneuptime_outer" },
          postgres: { name: "oneuptime_postgres" },
          logs: { name: "oneuptime_logs" },
        },
      }),
    ).toBe("oneuptime_postgres");
  });

  test.each([
    [
      "a folder of the server",
      withMounts([
        {
          type: "bind",
          source: "/srv/pgdata",
          target: "/var/lib/postgresql/data",
        },
      ]),
    ],
    [
      "an anonymous volume",
      withMounts([{ type: "volume", target: "/var/lib/postgresql/data" }]),
    ],
    [
      "no mount at the data directory",
      withMounts([{ type: "volume", source: "postgres", target: "/backups" }]),
    ],
    [
      "a volume Compose gave no name",
      withMounts([RENDERED_POSTGRES.services.postgres.volumes[0]], {
        volumes: {},
      }),
    ],
    ["no postgres service", { name: "oneuptime", services: {} }],
    ["nothing", null],
  ])("not a volume it can ask for: %s", (_case, config) => {
    expect(dataVolumeOf(config)).toBe(null);
  });

  test("Docker's list is read for the volume itself: it matches part of a name", () => {
    expect(volumeListCommand("oneuptime_postgres")).toEqual([
      "volume",
      "ls",
      "--quiet",
      "--filter",
      "name=oneuptime_postgres",
    ]);
    expect(
      parseVolumeList(
        { status: 0, stdout: "oneuptime_postgres\n" },
        "oneuptime_postgres",
      ),
    ).toBe(VOLUME_STATE.PRESENT);
    expect(
      parseVolumeList(
        {
          status: 0,
          stdout: "my_oneuptime_postgres\noneuptime_postgres_old\n",
        },
        "oneuptime_postgres",
      ),
    ).toBe(VOLUME_STATE.ABSENT);
    expect(
      parseVolumeList({ status: 0, stdout: "" }, "oneuptime_postgres"),
    ).toBe(VOLUME_STATE.ABSENT);
    expect(
      parseVolumeList(
        { status: 1, stdout: "", stderr: "Cannot connect" },
        "oneuptime_postgres",
      ),
    ).toBe(VOLUME_STATE.UNKNOWN);
    expect(
      parseVolumeList(
        { status: null, error: new Error("ETIMEDOUT") },
        "oneuptime_postgres",
      ),
    ).toBe(VOLUME_STATE.UNKNOWN);
  });

  test("no volume: no database, without running the image or reaching a registry", () => {
    const docker = { calls: [] };
    // Compose and Docker answer; the image would not (no registry).
    const runDocker = (args, options) => {
      docker.calls.push({ args, options });

      if (args === COMPOSE_CONFIG_COMMAND) {
        return { status: 0, stdout: JSON.stringify(RENDERED_POSTGRES) };
      }

      if (args[0] === "volume") {
        return { status: 0, stdout: "" };
      }

      return { status: 1, stdout: "", stderr: "registry unreachable" };
    };

    expect(
      bundledDatabaseState(settingsOf(TEMPLATE.split("\n")), { runDocker }),
    ).toBe(DATABASE_STATE.NOT_CREATED);
    expect(commandsOf(docker)).toEqual([
      COMPOSE_CONFIG_COMMAND,
      volumeListCommand("oneuptime_postgres"),
    ]);
    // Both quick checks keep Compose's warnings off the terminal, with a short timeout.
    for (const call of docker.calls) {
      expect(call.options).toEqual(
        expect.objectContaining({ quiet: true, timeout: 60 * 1000 }),
      );
    }
  });

  test.each([
    ["Compose cannot render the files", { status: 1, stdout: "" }],
    ["Compose prints no JSON", { status: 0, stdout: "not json" }],
    [
      "the data is in a folder of the server",
      {
        status: 0,
        stdout: JSON.stringify(
          withMounts([
            {
              type: "bind",
              source: "/srv/pgdata",
              target: "/var/lib/postgresql/data",
            },
          ]),
        ),
      },
    ],
  ])(
    "when %s, the image looks in the data directory, as before",
    (_case, rendered) => {
      const calls = [];
      const runDocker = (args) => {
        calls.push(args);

        if (args === COMPOSE_CONFIG_COMMAND) {
          return rendered;
        }

        return { status: 0, stdout: "oneuptime-database:created\n" };
      };

      expect(
        bundledDatabaseVolumeState(runDocker, { cwd: "/srv/oneuptime" }),
      ).toBe(VOLUME_STATE.UNKNOWN);
      expect(
        bundledDatabaseState(settingsOf([]), { runDocker, cwd: "/srv" }),
      ).toBe(DATABASE_STATE.CREATED);
      expect(calls[calls.length - 1]).toBe(DATABASE_STATE_COMMAND);
    },
  );

  test("a Docker that answers Compose but not the volume list is unknown, and the image is asked", () => {
    const calls = [];
    const runDocker = (args) => {
      calls.push(args);

      if (args === COMPOSE_CONFIG_COMMAND) {
        return { status: 0, stdout: JSON.stringify(RENDERED_POSTGRES) };
      }

      return { status: 1, stdout: "", stderr: "Cannot connect" };
    };

    expect(bundledDatabaseVolumeState(runDocker, {})).toBe(
      VOLUME_STATE.UNKNOWN,
    );
    expect(bundledDatabaseState(settingsOf([]), { runDocker })).toBe(
      DATABASE_STATE.UNKNOWN,
    );
    expect(calls).toEqual([
      COMPOSE_CONFIG_COMMAND,
      volumeListCommand("oneuptime_postgres"),
      COMPOSE_CONFIG_COMMAND,
      volumeListCommand("oneuptime_postgres"),
      DATABASE_STATE_COMMAND,
    ]);
  });

  (hasDockerCompose() ? test : test.skip)(
    "docker-compose.yml's PostgreSQL keeps its data in <project>_postgres, as Compose renders it",
    () => {
      expect(dataVolumeOf(renderCompose(["docker-compose.yml"]))).toBe(
        "oneuptime_postgres",
      );
      expect(
        dataVolumeOf(
          renderCompose(["docker-compose.yml"], {
            COMPOSE_PROJECT_NAME: "another",
          }),
        ),
      ).toBe("another_postgres");
    },
  );
});

describe("a start that cannot tell, with a placeholder left, stops (#12850)", () => {
  const bundled = (password, encryptionSecret) => {
    return settingsOf([
      `DATABASE_PASSWORD=${password}`,
      `ENCRYPTION_SECRET=${encryptionSecret}`,
      "DATABASE_HOST=postgres",
    ]);
  };

  test.each([
    [PLACEHOLDER, PLACEHOLDER, DATABASE_STATE.UNKNOWN, {}, "stop"],
    ["my-own-password", PLACEHOLDER, DATABASE_STATE.UNKNOWN, {}, "stop"],
    [PLACEHOLDER, "my-own-key", DATABASE_STATE.UNKNOWN, {}, "stop"],
    [PLACEHOLDER, PLACEHOLDER, DATABASE_STATE.NOT_CREATED, {}, "start"],
    [PLACEHOLDER, PLACEHOLDER, DATABASE_STATE.CREATED, {}, "start"],
    ["my-own-password", "my-own-key", DATABASE_STATE.UNKNOWN, {}, "start"],
    [
      PLACEHOLDER,
      PLACEHOLDER,
      DATABASE_STATE.UNKNOWN,
      { [ALLOW_PLACEHOLDER_SECRETS_SETTING]: "true" },
      "start",
    ],
    [
      PLACEHOLDER,
      PLACEHOLDER,
      DATABASE_STATE.UNKNOWN,
      { [ALLOW_PLACEHOLDER_SECRETS_SETTING]: " YES " },
      "start",
    ],
    [
      PLACEHOLDER,
      PLACEHOLDER,
      DATABASE_STATE.UNKNOWN,
      { [ALLOW_PLACEHOLDER_SECRETS_SETTING]: "1" },
      "start",
    ],
    [
      PLACEHOLDER,
      PLACEHOLDER,
      DATABASE_STATE.UNKNOWN,
      { [ALLOW_PLACEHOLDER_SECRETS_SETTING]: "false" },
      "stop",
    ],
  ])(
    "password %s, key %s, database %s, environment %j -> %s",
    (password, key, state, env, expected) => {
      expect(decideStart(bundled(password, key), state, env)).toBe(expected);
    },
  );

  test("a database OneUptime does not run is never a reason to stop: nothing about it is asked", () => {
    const external = settingsOf([
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      `ENCRYPTION_SECRET=${PLACEHOLDER}`,
      "DATABASE_HOST=db.internal.example.com",
    ]);

    expect(decideStart(external, DATABASE_STATE.UNKNOWN, {})).toBe("start");
  });

  test("the stop names what is left, as a ✗ line of npm start's list, and never a value", () => {
    expect(placeholdersLeft(bundled(PLACEHOLDER, PLACEHOLDER))).toEqual([
      SETTING,
      ENCRYPTION_SECRET_SETTING,
    ]);
    expect(placeholdersLeft(bundled("mine", PLACEHOLDER))).toEqual([
      ENCRYPTION_SECRET_SETTING,
    ]);

    const both = stopMessage([SETTING, ENCRYPTION_SECRET_SETTING]);

    expect(
      both.startsWith(
        "  ✗ DATABASE_PASSWORD and ENCRYPTION_SECRET in config.env are still the placeholder",
      ),
    ).toBe(true);
    expect(both).toContain("OneUptime did not start");
    expect(both).toContain(
      `${ALLOW_PLACEHOLDER_SECRETS_SETTING}=true npm start`,
    );
    expect(both).toContain("openssl rand -hex 32");
    expect(both).toContain(CHANGE_PASSWORD_DOCS_URL);
    expect(both).not.toContain(PLACEHOLDER);
    expect(stopMessage([ENCRYPTION_SECRET_SETTING])).toMatch(
      /^ {2}✗ ENCRYPTION_SECRET in config\.env is still the placeholder/,
    );
  });

  test("run as a script, it exits 1 on a stop, before Compose starts anything, and 0 when told to start anyway", () => {
    const { spawnSync } = require("child_process");
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-database-password-"),
    );
    const calls = path.join(directory, "docker-calls.log");

    try {
      fs.writeFileSync(path.join(directory, "config.env"), TEMPLATE);
      fs.mkdirSync(path.join(directory, "bin"));
      // A Docker that cannot be reached.
      fs.writeFileSync(
        path.join(directory, "bin", "docker"),
        `#!/bin/sh\necho "$*" >> "${calls}"\necho "Cannot connect to the Docker daemon" >&2\nexit 1\n`,
        { mode: 0o755 },
      );
      const runScript = (extra) => {
        return spawnSync(
          process.execPath,
          [path.join(REPO_ROOT, SCRIPT_PATH)],
          {
            cwd: directory,
            encoding: "utf8",
            env: Object.assign(
              {
                PATH: `${path.join(directory, "bin")}${path.delimiter}${process.env.PATH}`,
              },
              extra || {},
            ),
          },
        );
      };

      const stopped = runScript();

      expect(stopped.status).toBe(1);
      expect(stopped.stderr).toContain(
        stopMessage([SETTING, ENCRYPTION_SECRET_SETTING]),
      );
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        TEMPLATE,
      );
      // Only the checks were asked: nothing was created or started.
      for (const call of fs.readFileSync(calls, "utf8").trim().split("\n")) {
        expect(call).not.toMatch(/^compose (?:up|create|start)\b/);
      }

      const allowed = runScript({
        [ALLOW_PLACEHOLDER_SECRETS_SETTING]: "true",
      });

      expect(allowed.status).toBe(0);
      expect(allowed.stderr).toContain(MESSAGES["warn-unknown"]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

describe("npm start on a new install: config.env copied from config.example.env", () => {
  test("gives DATABASE_PASSWORD and ENCRYPTION_SECRET random values before PostgreSQL creates its database, and says so", () => {
    // A new install: Compose has made no volume yet.
    const docker = dockerAnswering(DATABASE_STATE.NOT_CREATED, {
      volume: false,
    });
    const result = runIn(TEMPLATE, { runDocker: docker.runDocker });
    const settings = readSettings(result.config);
    const password = settings.get(SETTING);
    const encryptionSecret = settings.get(ENCRYPTION_SECRET_SETTING);

    expect(result.decision).toBe("generate");
    expect(password).toMatch(RANDOM_PASSWORD);
    expect(encryptionSecret).toMatch(RANDOM_PASSWORD);
    expect(encryptionSecret).not.toBe(password);
    expect(
      changedLines(TEMPLATE, result.config).map((line) => {
        return line.before;
      }),
    ).toEqual([
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      `ENCRYPTION_SECRET=${PLACEHOLDER}`,
    ]);
    expect(result.logged).toEqual([
      ENCRYPTION_SECRET_MESSAGES["with-password"],
    ]);
    expect(result.warned).toEqual([]);
    // The new values are never printed.
    expect(result.logged.join("\n")).not.toContain(password);
    expect(result.logged.join("\n")).not.toContain(encryptionSecret);
    // One check of the volume answers for both, and the image is never run.
    expect(commandsOf(docker)).toEqual([
      COMPOSE_CONFIG_COMMAND,
      volumeListCommand("oneuptime_postgres"),
    ]);
    expect(docker.calls[0].options.env.COMPOSE_PROJECT_NAME).toBe("oneuptime");
  });

  test("a volume left with no database in it, as a first start stopped early leaves it, still gets both values", () => {
    const docker = dockerAnswering(DATABASE_STATE.NOT_CREATED, {
      volume: true,
    });
    const result = runIn(TEMPLATE, { runDocker: docker.runDocker });
    const settings = readSettings(result.config);

    expect(result.decision).toBe("generate");
    expect(settings.get(SETTING)).toMatch(RANDOM_PASSWORD);
    expect(settings.get(ENCRYPTION_SECRET_SETTING)).toMatch(RANDOM_PASSWORD);
    // The image looked in the volume, once, for both.
    expect(commandsOf(docker)).toEqual([
      COMPOSE_CONFIG_COMMAND,
      volumeListCommand("oneuptime_postgres"),
      DATABASE_STATE_COMMAND,
    ]);
  });

  test("a new install whose operator set the password still gets its own ENCRYPTION_SECRET, and the password is never touched", () => {
    const config = TEMPLATE.replace(
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      "DATABASE_PASSWORD=my-own-password",
    );
    const docker = dockerAnswering(DATABASE_STATE.NOT_CREATED, {
      volume: false,
    });
    const result = runIn(config, { runDocker: docker.runDocker });
    const settings = readSettings(result.config);

    expect(result.decision).toBe("nothing");
    expect(settings.get(SETTING)).toBe("my-own-password");
    expect(settings.get(ENCRYPTION_SECRET_SETTING)).toMatch(RANDOM_PASSWORD);
    expect(changedLines(config, result.config)).toHaveLength(1);
    expect(result.logged).toEqual([ENCRYPTION_SECRET_MESSAGES.alone]);
    expect(result.warned).toEqual([]);
    expect(commandsOf(docker)).toEqual([
      COMPOSE_CONFIG_COMMAND,
      volumeListCommand("oneuptime_postgres"),
    ]);
  });

  test("the next npm start leaves config.env alone, and does not even ask Docker", () => {
    const first = runIn(TEMPLATE, {
      runDocker: dockerAnswering(DATABASE_STATE.NOT_CREATED).runDocker,
    });
    const docker = dockerAnswering(DATABASE_STATE.CREATED);
    const second = runIn(first.config, { runDocker: docker.runDocker });

    expect(second.decision).toBe("nothing");
    expect(second.config).toBe(first.config);
    expect(second.logged).toEqual([]);
    expect(second.warned).toEqual([]);
    expect(docker.calls).toEqual([]);
  });

  test("two new installs get two different passwords and encryption secrets", () => {
    const one = runIn(TEMPLATE, {
      runDocker: dockerAnswering(DATABASE_STATE.NOT_CREATED).runDocker,
    });
    const two = runIn(TEMPLATE, {
      runDocker: dockerAnswering(DATABASE_STATE.NOT_CREATED).runDocker,
    });

    expect(readSettings(one.config).get(SETTING)).not.toBe(
      readSettings(two.config).get(SETTING),
    );
    expect(readSettings(one.config).get(ENCRYPTION_SECRET_SETTING)).not.toBe(
      readSettings(two.config).get(ENCRYPTION_SECRET_SETTING),
    );
  });
});

describe("ENCRYPTION_SECRET", () => {
  const withPassword = (password) => {
    return TEMPLATE.replace(
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      `DATABASE_PASSWORD=${password}`,
    );
  };

  test.each([
    [DATABASE_STATE.NOT_CREATED, "generate"],
    [DATABASE_STATE.CREATED, "nothing"],
    [DATABASE_STATE.UNKNOWN, "nothing"],
  ])("a placeholder with the bundled database %s: %s", (state, expected) => {
    expect(
      decideEncryptionSecret(settingsOf(TEMPLATE.split("\n")), state),
    ).toBe(expected);
  });

  test("a placeholder for an external database is never replaced: nothing can say what it has encrypted", () => {
    const settings = settingsOf(
      TEMPLATE.replace(
        "DATABASE_HOST=postgres",
        "DATABASE_HOST=db.internal.example.com",
      ).split("\n"),
    );

    expect(decideEncryptionSecret(settings, DATABASE_STATE.NOT_CREATED)).toBe(
      "nothing",
    );
  });

  test.each(["secret", `"${PLACEHOLDER}"`, `${PLACEHOLDER}-2`])(
    "the shipped value %s counts as a placeholder",
    (value) => {
      const settings = settingsOf([
        "DATABASE_HOST=postgres",
        `ENCRYPTION_SECRET=${value}`,
      ]);

      expect(decideEncryptionSecret(settings, DATABASE_STATE.NOT_CREATED)).toBe(
        "generate",
      );
    },
  );

  test.each(["", "an-operators-own-key"])(
    "a value the operator set (%p) is left alone",
    (value) => {
      const settings = settingsOf([
        "DATABASE_HOST=postgres",
        `ENCRYPTION_SECRET=${value}`,
      ]);

      expect(decideEncryptionSecret(settings, DATABASE_STATE.NOT_CREATED)).toBe(
        "nothing",
      );
    },
  );

  test("a placeholder OneUptime does not use, as ENCRYPTION_SECRET_FILE names its key's file, is left alone, and Docker is not asked (#12881)", () => {
    const settings = settingsOf([
      "DATABASE_HOST=postgres",
      `DATABASE_PASSWORD=my-own-password`,
      `ENCRYPTION_SECRET=${PLACEHOLDER}`,
      "ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret",
    ]);

    expect(decideEncryptionSecret(settings, DATABASE_STATE.NOT_CREATED)).toBe(
      "nothing",
    );
    expect(needsDatabaseState(settings)).toBe(false);

    const config = `${withPassword("my-own-password")}\nENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret\n`;
    const docker = dockerAnswering(DATABASE_STATE.NOT_CREATED);
    const result = runIn(config, { runDocker: docker.runDocker });

    expect(result.config).toBe(config);
    expect(result.logged).toEqual([]);
    expect(docker.calls).toEqual([]);
  });

  test("an install whose database exists keeps its ENCRYPTION_SECRET, placeholder or not, and the start says nothing of it", () => {
    const config = withPassword("my-own-password");
    const result = runIn(config, {
      runDocker: dockerAnswering(DATABASE_STATE.CREATED).runDocker,
    });

    expect(result.config).toBe(config);
    expect(result.logged).toEqual([]);
    expect(result.warned).toEqual([]);
  });

  test("a check that cannot tell leaves it as it is, and stops the start on it (#12850)", () => {
    const config = withPassword("my-own-password");

    for (const state of [DATABASE_STATE.UNKNOWN, "throws"]) {
      const result = runIn(config, {
        runDocker: dockerAnswering(state).runDocker,
      });

      expect(result.decision).toBe("stop");
      expect(result.config).toBe(config);
      expect(result.logged).toEqual([]);
      expect(result.warned).toEqual([stopMessage([ENCRYPTION_SECRET_SETTING])]);
    }
  });

  test("with both set by the operator, Docker is not asked and nothing is written", () => {
    const config = withPassword("my-own-password").replace(
      `ENCRYPTION_SECRET=${PLACEHOLDER}`,
      "ENCRYPTION_SECRET=my-own-key",
    );
    const docker = dockerAnswering(DATABASE_STATE.NOT_CREATED);
    const result = runIn(config, { runDocker: docker.runDocker });

    expect(result.config).toBe(config);
    expect(result.logged).toEqual([]);
    expect(docker.calls).toEqual([]);
  });

  test("replaceShippedValue changes that setting's placeholder lines only", () => {
    const before = [
      `# ENCRYPTION_SECRET=${PLACEHOLDER}`,
      `ENCRYPTION_SECRET="${PLACEHOLDER}"\r`,
      `ENCRYPTION_SECRET_OLD=${PLACEHOLDER}`,
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      "",
    ].join("\n");
    const result = replaceShippedValue(before, ENCRYPTION_SECRET_SETTING, "k");

    expect(result.replaced).toBe(true);
    expect(result.contents.split("\n")).toEqual([
      `# ENCRYPTION_SECRET=${PLACEHOLDER}`,
      "ENCRYPTION_SECRET=k\r",
      `ENCRYPTION_SECRET_OLD=${PLACEHOLDER}`,
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      "",
    ]);
  });

  test("the messages name the settings, as lines of npm start's list, and never a value", () => {
    expect(ENCRYPTION_SECRET_MESSAGES["with-password"]).toBe(
      "  ✓ Gave DATABASE_PASSWORD and ENCRYPTION_SECRET their own random values in config.env, before PostgreSQL creates its database.",
    );
    expect(ENCRYPTION_SECRET_MESSAGES.alone).toBe(
      "  ✓ Gave ENCRYPTION_SECRET its own random value in config.env, before OneUptime stores anything encrypted with it.",
    );
    expect(MESSAGES.generate).toBe(
      "  ✓ Gave DATABASE_PASSWORD its own random value in config.env, before PostgreSQL creates its database.",
    );
  });
});

describe("npm start on an install whose database already exists", () => {
  test("a database created with the placeholder keeps it: config.env is unchanged and the start says how to change both", () => {
    const result = runIn(TEMPLATE, {
      runDocker: dockerAnswering(DATABASE_STATE.CREATED).runDocker,
    });

    expect(result.decision).toBe("warn-created");
    expect(result.config).toBe(TEMPLATE);
    expect(result.logged).toEqual([]);
    expect(result.warned).toEqual([MESSAGES["warn-created"]]);
    expect(MESSAGES["warn-created"]).toContain(CHANGE_PASSWORD_DOCS_URL);
  });

  test("a check that cannot tell changes nothing, and stops the start, saying what to do before and after the first start (#12850)", () => {
    for (const state of [DATABASE_STATE.UNKNOWN, "throws"]) {
      const result = runIn(TEMPLATE, {
        runDocker: dockerAnswering(state).runDocker,
      });

      expect(result.decision).toBe("stop");
      expect(result.config).toBe(TEMPLATE);
      expect(result.logged).toEqual([]);
      expect(result.warned).toEqual([
        stopMessage([SETTING, ENCRYPTION_SECRET_SETTING]),
      ]);
    }

    expect(stopMessage([SETTING])).toContain(CHANGE_PASSWORD_DOCS_URL);
  });

  test(`${ALLOW_PLACEHOLDER_SECRETS_SETTING}=true starts anyway, with the warning a start gave before it stopped`, () => {
    for (const state of [DATABASE_STATE.UNKNOWN, "throws"]) {
      const result = runIn(TEMPLATE, {
        runDocker: dockerAnswering(state).runDocker,
        env: {
          PATH: process.env.PATH,
          [ALLOW_PLACEHOLDER_SECRETS_SETTING]: "true",
        },
      });

      expect(result.decision).toBe("warn-unknown");
      expect(result.config).toBe(TEMPLATE);
      expect(result.warned).toEqual([MESSAGES["warn-unknown"]]);
    }

    expect(MESSAGES["warn-unknown"]).toContain(CHANGE_PASSWORD_DOCS_URL);
  });

  test("a placeholder for an external database is reported, never replaced, and Docker is not asked", () => {
    const config = TEMPLATE.replace(
      "DATABASE_HOST=postgres",
      "DATABASE_HOST=db.internal.example.com",
    );
    const docker = dockerAnswering(DATABASE_STATE.NOT_CREATED);
    const result = runIn(config, { runDocker: docker.runDocker });

    expect(result.decision).toBe("warn-external");
    expect(result.config).toBe(config);
    expect(result.warned).toEqual([MESSAGES["warn-external"]]);
    expect(docker.calls).toEqual([]);
  });

  test("a password the operator chose is never touched", () => {
    const config = TEMPLATE.replace(
      `DATABASE_PASSWORD=${PLACEHOLDER}`,
      "DATABASE_PASSWORD=my-own-password",
    );
    const docker = dockerAnswering(DATABASE_STATE.CREATED);
    const result = runIn(config, { runDocker: docker.runDocker });

    expect(result.decision).toBe("nothing");
    expect(result.config).toBe(config);
    expect(result.logged).toEqual([]);
    expect(result.warned).toEqual([]);
  });

  test("no config.env: nothing to do (npm start reports the missing file itself)", () => {
    const docker = dockerAnswering(DATABASE_STATE.NOT_CREATED);
    const result = runIn(null, { runDocker: docker.runDocker });

    expect(result.decision).toBe("nothing");
    expect(docker.calls).toEqual([]);
  });
});

describe("the messages", () => {
  test("name the setting, never a password, and point at the guide", () => {
    for (const message of Object.values(MESSAGES)) {
      expect(message).toContain(SETTING);
      expect(message).not.toContain(PLACEHOLDER);
    }

    expect(new URL(CHANGE_PASSWORD_DOCS_URL).origin).toBe(
      "https://oneuptime.com",
    );
    expect(new URL(CHANGE_PASSWORD_DOCS_URL).pathname).toBe(
      "/docs/installation/docker-compose",
    );
    expect(new URL(CHANGE_PASSWORD_DOCS_URL).hash).toBe(
      "#change-the-database-password",
    );
  });
});

describe("wiring", () => {
  const STEP = `node ${SCRIPT_PATH} && `;

  // The install steps npm start's script begins with, before it reads config.env.
  function leadingInstallSteps(start) {
    const commands = start.split(" && ");
    const firstOther = commands.findIndex((command) => {
      return !INSTALL_STEP.test(command);
    });

    return commands.slice(0, firstOther);
  }

  test("npm start runs it as a command of its own script, before it reads config.env and Compose starts anything, and npm run update ends with npm run start", () => {
    const start = ROOT_PACKAGE.scripts.start;
    const leading = leadingInstallSteps(start);
    const rest = start.split(" && ").slice(leading.length);

    expect(leading).toContain(`node ${SCRIPT_PATH}`);
    // Compose starts next, with config.env's settings (WithConfig.sh), and the doctor when it fails (DoctorOnFailure.sh).
    expect(
      rest[0].startsWith(
        "sh ./Scripts/Install/DoctorOnFailure.sh sh ./Scripts/Install/WithConfig.sh sh ./Scripts/Install/StartBeside.sh docker compose up ",
      ),
    ).toBe(true);
    expect(start.split(SCRIPT_PATH)).toHaveLength(2);
    expect(ROOT_PACKAGE.scripts.update.split(" && ")).toContain(
      "npm run start",
    );
    expect(fs.existsSync(path.join(REPO_ROOT, SCRIPT_PATH))).toBe(true);
  });

  test("no npm hook runs it: npm skips pre- and post-scripts when ignore-scripts is set", () => {
    for (const [name, command] of Object.entries(ROOT_PACKAGE.scripts)) {
      if (name === "start") {
        continue;
      }

      expect({ name, runsIt: command.includes(SCRIPT_PATH) }).toEqual({
        name,
        runsIt: false,
      });
    }
  });

  // npm start stops the containers of services config.env turns off (StopTurnedOffServices.js, #13069).
  const STOP_TURNED_OFF_SERVICES_CALLS = [
    "compose config --format json",
    'ps --all --no-trunc --filter label=com.docker.compose.project=oneuptime --filter label=com.docker.compose.oneoff=False --format {{.ID}} {{.Label "com.docker.compose.service"}}',
  ];

  // Where no app was ever started, Compose starts everything at once (StartBeside.sh, #20787).
  const START_CALLS = [
    "compose ps --all --quiet app",
    "compose up --remove-orphans -d",
  ];

  /*
   * What npm start asks Docker once Compose has started everything: the app
   * container, by Compose and then by the label Compose gives this folder's
   * containers, whose release it records (Scripts/Install/RunningVersion.js).
   */
  const RECORD_RUNNING_VERSION_CALLS = [
    "compose ps --all --quiet app",
    expect.stringMatching(
      /^ps --all --quiet --filter label=com\.docker\.compose\.project\.working_dir=\S+ --filter label=com\.docker\.compose\.service=app$/,
    ),
  ];

  /*
   * The `docker` a new install's server has when its registry cannot be
   * reached: Compose renders the files, Docker lists no PostgreSQL volume,
   * and running the PostgreSQL image fails, as pulling it would (#12850).
   * Everything else answers as a stack that starts.
   */
  const NEW_INSTALL_WITHOUT_REGISTRY = [
    `  "compose config --format json") echo '${JSON.stringify(RENDERED_POSTGRES)}' ;;`,
    '  "volume ls "*) ;;',
    '  "compose run "*) echo "pull access denied for postgres" >&2; exit 1 ;;',
  ];

  /*
   * npm itself runs the root package's start script in a throwaway copy of
   * the repository's layout: the script and config.example.env as
   * config.env, and a `docker` on PATH that records what it was asked and
   * answers each command as `dockerCases` say (shell case branches), by
   * default as NEW_INSTALL_WITHOUT_REGISTRY. The environment carries none of
   * the outer npm's settings, and the copy lives outside the repository, so
   * this npm can only find the copy's package.json.
   */
  function npmStartIn(scripts, ignoreScripts, dockerCases) {
    const { spawnSync } = require("child_process");
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-npm-start-"),
    );
    const calls = path.join(directory, "docker-calls.log");

    try {
      fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
        recursive: true,
      });
      // Every install step the scripts run, this one among them.
      for (const command of Object.values(scripts)) {
        for (const match of command.matchAll(INSTALL_STEP_IN_SCRIPT)) {
          fs.copyFileSync(
            path.join(REPO_ROOT, match[1]),
            path.join(directory, match[1]),
          );
        }
      }
      /*
       * The modules the steps require besides one another: the one every
       * step marks its lines with, the one that sizes the memory limits, and
       * those npm run doctor reads the log with (Utils/InstallModules.js).
       */
      for (const file of installModulesRequiredBy(
        fs.readdirSync(path.join(directory, "Scripts", "Install")),
      )) {
        copyInstallModule(directory, file);
      }
      fs.writeFileSync(path.join(directory, "config.env"), TEMPLATE);
      fs.writeFileSync(
        path.join(directory, "package.json"),
        JSON.stringify({
          name: "npm-start-wiring",
          version: "1.0.0",
          private: true,
          scripts: Object.assign(
            { "status-check": "echo status-check >> docker-calls.log" },
            scripts,
          ),
        }),
      );
      fs.mkdirSync(path.join(directory, "bin"));
      fs.writeFileSync(
        path.join(directory, "bin", "docker"),
        [
          "#!/bin/sh",
          `echo "$*" >> "${calls}"`,
          'case "$*" in',
          ...(dockerCases || NEW_INSTALL_WITHOUT_REGISTRY),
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
      env.npm_config_ignore_scripts = ignoreScripts ? "true" : "false";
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
        output: `${result.stdout || ""}${result.stderr || ""}`,
        calls: fs.existsSync(calls)
          ? fs.readFileSync(calls, "utf8").trim().split("\n")
          : [],
        password: readSettings(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).get(SETTING),
        encryptionSecret: readSettings(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).get(ENCRYPTION_SECRET_SETTING),
      };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  }

  // npm start as the repository ships it: its start script and any hook.
  function shippedStart() {
    const shipped = {};
    for (const name of ["prestart", "start", "poststart"]) {
      if (ROOT_PACKAGE.scripts[name]) {
        shipped[name] = ROOT_PACKAGE.scripts[name];
      }
    }
    return shipped;
  }

  test.each([false, true])(
    "npm start (ignore-scripts=%s) gives a new install its own password and encryption secret before docker compose up, with no PostgreSQL volume and no registry (#12850)",
    (ignoreScripts) => {
      const result = npmStartIn(shippedStart(), ignoreScripts);

      expect({ status: result.status, output: result.output }).toEqual({
        status: 0,
        output: expect.any(String),
      });
      expect(result.password).toMatch(RANDOM_PASSWORD);
      expect(result.encryptionSecret).toMatch(RANDOM_PASSWORD);
      expect(result.calls).toEqual([
        // Compose names the volume, Docker has none: the image is never run.
        COMPOSE_CONFIG_COMMAND.join(" "),
        volumeListCommand("oneuptime_postgres").join(" "),
        ...STOP_TURNED_OFF_SERVICES_CALLS,
        ...START_CALLS,
        // npm start records the release the app container runs (RunningVersion.js).
        ...RECORD_RUNNING_VERSION_CALLS,
        "status-check",
        // The bundled Valkey goes once OneUptime runs without it (#18704).
        ...STOP_TURNED_OFF_SERVICES_CALLS,
      ]);
    },
  );

  test("npm start that cannot tell whether PostgreSQL has its database stops with a placeholder left, before docker compose up (#12850)", () => {
    // A Docker that answers nothing, as one that cannot be reached.
    const result = npmStartIn(shippedStart(), false, [
      '  *) echo "Cannot connect to the Docker daemon" >&2; exit 1 ;;',
    ]);

    expect(result.status).not.toBe(0);
    expect(result.output).toContain(
      stopMessage([SETTING, ENCRYPTION_SECRET_SETTING]),
    );
    expect(result.password).toBe(PLACEHOLDER);
    expect(result.encryptionSecret).toBe(PLACEHOLDER);
    expect(result.calls).toEqual([
      COMPOSE_CONFIG_COMMAND.join(" "),
      DATABASE_STATE_COMMAND.join(" "),
    ]);
  });

  test("a prestart hook would not do: under ignore-scripts npm skips it and Compose creates the database with the placeholder", () => {
    const result = npmStartIn(
      {
        prestart: `node ${SCRIPT_PATH}`,
        start: ROOT_PACKAGE.scripts.start.split(STEP).join(""),
      },
      true,
    );

    expect(result.status).toBe(0);
    expect(result.password).toBe(PLACEHOLDER);
    expect(result.encryptionSecret).toBe(PLACEHOLDER);
    expect(result.calls).toEqual([
      ...STOP_TURNED_OFF_SERVICES_CALLS,
      ...START_CALLS,
      ...RECORD_RUNNING_VERSION_CALLS,
      "status-check",
      ...STOP_TURNED_OFF_SERVICES_CALLS,
    ]);
  });

  test("run as a script, a fault of its own never stops npm start, even on a config.env it cannot read", () => {
    const { spawnSync } = require("child_process");
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-database-password-"),
    );

    try {
      // A directory where config.env should be: reading it throws EISDIR.
      fs.mkdirSync(path.join(directory, "config.env"));
      const result = spawnSync(
        process.execPath,
        [path.join(REPO_ROOT, SCRIPT_PATH)],
        { cwd: directory, encoding: "utf8" },
      );

      expect(result.status).toBe(0);
      expect(result.stderr).toContain(`Could not check ${SETTING}`);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

"use strict";

/**
 * Scripts/Install/MissingValkey.js, a step of `npm start` before Compose
 * starts anything (#17210).
 *
 * config.example.env shipped VALKEY_HOST=valkey up to 18.7.6, and
 * REDIS_HOST=redis before 13.0.0, and Compose started that Valkey. It does
 * no longer, so an older config.env on a new server made OneUptime wait for
 * a Valkey that never came. npm start now empties the setting, or turns on
 * the profile that starts Valkey where config.env says it is wanted.
 *
 * Docker is a fake here, which answers as Compose renders this repository's
 * files. Where Compose is installed, the last tests ask it to render them.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  bundledValkeySettingsOf,
  startWithoutMissingValkey,
  checkForMissingValkey,
} = require("../../Scripts/Install/MissingValkey");
const {
  bundledValkeyUsersOf,
} = require("../../Scripts/Install/StopTurnedOffServices");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { startStepsOf } = require("../../Scripts/Install/Upgrade");
const { fullDisk } = require("./Utils/ConfigFileSystems");
const {
  installModulesRequiredBy,
  copyInstallModule,
} = require("./Utils/InstallModules");
const { hasDockerCompose, renderCompose } = require("./Utils/ComposePorts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const STEP = "node ./Scripts/Install/MissingValkey.js";
const LIST_VALKEY =
  "docker ps --quiet --filter label=com.docker.compose.project=oneuptime --filter label=com.docker.compose.service=valkey";

const fixtureOf = (release) => {
  return fs.readFileSync(
    path.join(__dirname, "Fixtures", `config.env.${release}`),
    "utf8",
  );
};

/*
 * A Docker that renders the stack as docker-compose.yml does: the app with
 * VALKEY_HOST, or REDIS_HOST when that is empty, and the valkey service with
 * the ha profile alone. `running`: the valkey container's id, if one runs;
 * `services`: more services, or more of one; `fails`: a command that fails.
 */
const fakeDocker = (given) => {
  const world = given || {};
  const calls = [];
  const runCommand = (command, args, options) => {
    const line = [command].concat(args).join(" ");
    const env = options.env;

    calls.push(line);

    if (world.fails && line.startsWith(world.fails)) {
      return { status: 1, stdout: "", stderr: "Cannot connect to Docker" };
    }

    if (line === "docker compose config --format json") {
      const services = Object.assign(
        {
          app: {
            environment: { VALKEY_HOST: env.VALKEY_HOST || env.REDIS_HOST },
          },
          postgres: {},
        },
        String(env.COMPOSE_PROFILES || "")
          .split(",")
          .indexOf("ha") === -1
          ? {}
          : { valkey: { networks: { oneuptime: { aliases: ["redis"] } } } },
      );

      for (const name of Object.keys(world.services || {})) {
        services[name] = Object.assign(
          {},
          services[name],
          world.services[name],
        );
      }

      return {
        status: 0,
        stdout: JSON.stringify({ name: "oneuptime", services: services }),
      };
    }

    if (line === LIST_VALKEY) {
      return { status: 0, stdout: `${world.running || ""}\n` };
    }

    return { status: 1, stdout: "", stderr: `unknown command: ${line}` };
  };

  return { calls: calls, runCommand: runCommand };
};

const startWith = (config, docker, options) => {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-missing-valkey-"),
  );
  const configPath = path.join(directory, "config.env");
  const lines = [];

  try {
    if (config !== null) {
      fs.writeFileSync(configPath, config);
    }

    const changed = checkForMissingValkey(
      Object.assign(
        {
          cwd: directory,
          env: {},
          log: (line) => {
            lines.push(line);
          },
          runCommand: docker.runCommand,
        },
        options || {},
      ),
    );

    return {
      changed: changed,
      lines: lines,
      config: config === null ? null : fs.readFileSync(configPath, "utf8"),
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

describe("a config.env of an older release on a server with no containers", () => {
  test.each([
    ["12.0.0", "REDIS_HOST", "redis"],
    ["18.7.6", "VALKEY_HOST", "valkey"],
  ])(
    "%s's %s=%s is emptied, and said, and nothing else changes",
    (release, setting, host) => {
      const before = fixtureOf(release);

      expect(readSettings(before).get(setting)).toBe(host);

      const { changed, lines, config } = startWith(before, fakeDocker());

      expect(changed).toBe(true);
      expect(config).toBe(
        before.replace(`\n${setting}=${host}\n`, `\n${setting}=\n`),
      );
      expect(config).not.toBe(before);
      expect(lines).toEqual([
        `  ✓ Emptied ${setting} in config.env: ${setting}=${host} made OneUptime wait for a Valkey that Compose no longer starts by itself and that does not run here. OneUptime keeps its cache in its own process instead. To run Valkey, set VALKEY_HOST=valkey and add ha to COMPOSE_PROFILES in config.env.`,
      ]);

      // Nothing is left to do, or to ask Docker, at the next npm start.
      const docker = fakeDocker();

      expect(startWith(config, docker).changed).toBe(false);
      expect(docker.calls).toEqual([]);
    },
  );

  test("both names set are both emptied, as the one left would be read", () => {
    const { config, lines } = startWith(
      'VALKEY_HOST="valkey"\r\nREDIS_HOST=Redis\r\n',
      fakeDocker(),
    );

    expect(config).toBe('VALKEY_HOST=""\r\nREDIS_HOST=\r\n');
    expect(lines[0]).toContain(
      "Emptied VALKEY_HOST and REDIS_HOST in config.env: VALKEY_HOST=valkey and REDIS_HOST=Redis made OneUptime wait",
    );
  });
});

describe("where config.env says that Valkey is wanted, npm start turns its profile on", () => {
  test.each([
    [
      "ONEUPTIME_KEEP_OLD_DEFAULTS names it",
      "VALKEY_HOST=valkey\nONEUPTIME_KEEP_OLD_DEFAULTS=VALKEY_HOST\n",
      "ONEUPTIME_KEEP_OLD_DEFAULTS keeps VALKEY_HOST",
      "VALKEY_HOST=valkey",
      "ha",
    ],
    [
      "every old default is kept",
      "REDIS_HOST=redis\nCOMPOSE_PROFILES=clamav\nONEUPTIME_KEEP_OLD_DEFAULTS=true\n",
      "ONEUPTIME_KEEP_OLD_DEFAULTS keeps REDIS_HOST",
      "REDIS_HOST=redis",
      "clamav,ha",
    ],
    [
      "workers on another server share it",
      "VALKEY_HOST=valkey\nONEUPTIME_TIERS_ON_OTHER_HOSTS=worker\n",
      "a scale tier config.env names shares it",
      "VALKEY_HOST=valkey",
      "ha",
    ],
  ])("%s", (_name, before, because, pair, profiles) => {
    const { changed, config, lines } = startWith(before, fakeDocker());
    const settings = readSettings(config);

    expect(changed).toBe(true);
    expect(settings.get("COMPOSE_PROFILES")).toBe(profiles);
    expect(config).toContain(pair);
    expect(lines).toEqual([
      `  ✓ Added ha to COMPOSE_PROFILES in config.env, so that Compose starts Valkey: ${pair} makes OneUptime wait for it, and nothing started it. It is not emptied, as ${because}.`,
    ]);
  });

  test("the shell's profiles stay beside it", () => {
    const { config } = startWith(
      "VALKEY_HOST=valkey\nONEUPTIME_KEEP_OLD_DEFAULTS=VALKEY_HOST\n",
      fakeDocker(),
      { env: { COMPOSE_PROFILES: "clamav" } },
    );

    expect(readSettings(config).get("COMPOSE_PROFILES")).toBe("clamav,ha");
  });
});

describe("nothing changes, and nothing is said", () => {
  test.each([
    ["with no Valkey, as config.example.env ships it", "VALKEY_HOST=\n"],
    ["with a Valkey elsewhere", "VALKEY_HOST=cache.example.com\n"],
    [
      "with a Valkey elsewhere beside the older name",
      "VALKEY_HOST=cache.example.com\nREDIS_HOST=redis\n",
    ],
    ["with the ha profile on", "VALKEY_HOST=valkey\nCOMPOSE_PROFILES=ha\n"],
    [
      "with the ha profile on and the older name",
      "REDIS_HOST=redis\nCOMPOSE_PROFILES=ha\n",
    ],
  ])("%s", (_name, before) => {
    const { changed, config, lines } = startWith(before, fakeDocker());

    expect({ changed, config, lines }).toEqual({
      changed: false,
      config: before,
      lines: [],
    });
  });

  test("while the valkey container an older release left still runs", () => {
    const docker = fakeDocker({ running: "a".repeat(12) });
    const { changed, lines } = startWith("VALKEY_HOST=valkey\n", docker);

    expect(changed).toBe(false);
    expect(lines).toEqual([]);
    expect(docker.calls[1]).toBe(LIST_VALKEY);
  });

  test.each([
    ["a service of their own", { valkey: { image: "valkey/valkey" } }],
    ["a container's name", { cache: { container_name: "valkey" } }],
    [
      "a network alias",
      { cache: { networks: { oneuptime: { aliases: ["valkey"] } } } },
    ],
    [
      "an extra_hosts line of the app's",
      { app: { extra_hosts: ["valkey=192.0.2.10"] } },
    ],
  ])("with a Valkey of the operator's own, by %s", (_name, services) => {
    expect(
      startWith("VALKEY_HOST=valkey\n", fakeDocker({ services: services }))
        .changed,
    ).toBe(false);
  });

  test.each([["docker compose config"], ["docker ps"]])(
    "when %s does not answer",
    (fails) => {
      const { changed, lines } = startWith(
        "VALKEY_HOST=valkey\n",
        fakeDocker({ fails: fails }),
      );

      expect(changed).toBe(false);
      expect(lines).toEqual([]);
    },
  );

  test("with no config.env", () => {
    expect(startWith(null, fakeDocker()).changed).toBe(false);
  });
});

test("a config.env that cannot be written is as it was, and what to change in it is said", () => {
  const { changed, config, lines } = startWith(
    "VALKEY_HOST=valkey\n",
    fakeDocker(),
    { fileSystem: fullDisk() },
  );

  expect(changed).toBe(false);
  expect(config).toBe("VALKEY_HOST=valkey\n");
  expect(lines).toHaveLength(1);
  expect(lines[0]).toMatch(
    /^ {2}! VALKEY_HOST=valkey in config\.env makes OneUptime wait for a Valkey that Compose does not start and that does not run here, and config\.env could not be changed: .+\. Empty VALKEY_HOST in it to run without Valkey, or add ha to COMPOSE_PROFILES to start it\.$/,
  );
});

test("pure: the settings that name the bundled Valkey", () => {
  expect(
    bundledValkeySettingsOf(
      readSettings("VALKEY_HOST=cache.example.com\nREDIS_HOST=redis\n"),
    ),
  ).toEqual([{ setting: "REDIS_HOST", host: "redis" }]);
  expect(bundledValkeySettingsOf(new Map())).toEqual([]);
});

describe("npm start runs it", () => {
  const start = JSON.parse(
    fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
  ).scripts.start;

  test("before the step that decides about a valkey container that runs, and in npm run upgrade too", () => {
    const steps = start.split(" && ");

    expect(steps.indexOf(STEP)).toBeGreaterThan(-1);
    expect(steps.indexOf(STEP)).toBeLessThan(
      steps.indexOf("node ./Scripts/Install/StopTurnedOffServices.js"),
    );
    expect(startStepsOf(REPO_ROOT, fs).before).toContain(STEP);
  });

  test("as a script with no Docker at all, it says nothing and exits 0", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-missing-valkey-script-"),
    );

    try {
      for (const module of ["MissingValkey.js"].concat(
        installModulesRequiredBy(["MissingValkey.js"]),
      )) {
        copyInstallModule(directory, module);
      }

      fs.writeFileSync(
        path.join(directory, "config.env"),
        "VALKEY_HOST=valkey\n",
      );

      const result = spawnSync(
        process.execPath,
        ["./Scripts/Install/MissingValkey.js"],
        { cwd: directory, env: { PATH: "" }, encoding: "utf8" },
      );

      expect({
        status: result.status,
        stdout: result.stdout,
        stderr: result.stderr,
      }).toEqual({ status: 0, stdout: "", stderr: "" });
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

describeWithCompose("rendered by Docker Compose", () => {
  test.each([["12.0.0"], ["18.7.6"]])(
    "the config.env of %s points the app at a Valkey nothing starts, and after npm start's step at none",
    (release) => {
      const rendered = (contents) => {
        const settings = Object.fromEntries(readSettings(contents));

        return renderCompose(
          ["docker-compose.yml"],
          Object.assign({ VALKEY_HOST: undefined }, settings),
        );
      };
      const before = fixtureOf(release);

      expect(rendered(before).services.valkey).toBeUndefined();
      expect(
        bundledValkeyUsersOf(rendered(before)).map((user) => {
          return user.service;
        }),
      ).toContain("app");

      const { contents } = startWithoutMissingValkey(before, "");

      expect(bundledValkeyUsersOf(rendered(contents))).toEqual([]);
    },
  );

  test("with ha added, the valkey service the app reaches starts", () => {
    const { contents } = startWithoutMissingValkey(
      "REDIS_HOST=redis\nONEUPTIME_KEEP_OLD_DEFAULTS=true\n",
      "",
    );
    const config = renderCompose(
      ["docker-compose.yml"],
      Object.assign(
        { VALKEY_HOST: undefined },
        Object.fromEntries(readSettings(contents)),
      ),
    );

    expect(config.services.app.environment.VALKEY_HOST).toBe("redis");
    expect(config.services.valkey.networks.oneuptime.aliases).toContain(
      "redis",
    );
  });
});

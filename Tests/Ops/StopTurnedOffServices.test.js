"use strict";

/**
 * Scripts/Install/StopTurnedOffServices.js, a step of `npm start` before
 * Compose starts anything (#13069).
 *
 * docker-compose.low-ram.yml turns the bundled global Runner off by putting
 * its service under a profile nothing turns on. Turned on for a server that
 * ran the full stack, it left the global-runner container running: `docker
 * compose up` acts only on the services of the profiles that are on, and
 * --remove-orphans only on services the files no longer define. It held the
 * memory the overlay is there to free. npm start now stops and removes the
 * containers of this install's services that Compose no longer starts.
 *
 * The bundled Valkey's goes in a step of its own once OneUptime has started,
 * and only when OneUptime says that it has taken over what that Valkey held
 * (#18704).
 *
 * Docker is a fake here: these tests never ask the Docker of the computer
 * they run on to change anything. Where Compose is installed, one test asks
 * it to render the compose files, which changes nothing.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  BUNDLED_VALKEY_HOSTS,
  turnedOffContainersOf,
  bundledValkeyUsersOf,
  valkeySettingOf,
  leftInValkeyOf,
  describeRemoved,
  describeNotRemoved,
  stopTurnedOffServices,
  stopTurnedOffValkey,
} = require("../../Scripts/Install/StopTurnedOffServices");
const {
  applyChangedDefaults,
} = require("../../Scripts/Install/ChangedDefaults");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { startStepsOf } = require("../../Scripts/Install/Upgrade");
const {
  installModulesRequiredBy,
  copyInstallModule,
} = require("./Utils/InstallModules");
const { hasDockerCompose, renderCompose } = require("./Utils/ComposePorts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT_PATH = "./Scripts/Install/StopTurnedOffServices.js";
const STEP = `node ${SCRIPT_PATH}`;
const STEP_AFTER_START = `${STEP} --after-start`;
const COMPOSE_UP_STEP =
  "sh ./Scripts/Install/DoctorOnFailure.sh sh ./Scripts/Install/WithConfig.sh sh ./Scripts/Install/StartBeside.sh docker compose up ";
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);

const PROJECT = "oneuptime";
const LIST_CONTAINERS = `docker ps --all --no-trunc --filter label=com.docker.compose.project=${PROJECT} --filter label=com.docker.compose.oneoff=False --format {{.ID}} {{.Label "com.docker.compose.service"}}`;

// The question to the app what only the Valkey before still holds.
const ASK_THE_APP = "docker compose exec -T app oneuptime in-container doctor";

const containerId = (digit) => {
  return digit.repeat(64);
};

// The services Compose starts with the low-RAM overlay on: no global-runner.
const LOW_RAM_SERVICES = {
  app: {},
  clickhouse: {},
  ingress: {},
  postgres: {},
  "probe-1": {},
  valkey: {},
};

// This install's containers, from the full stack it ran before.
const FULL_STACK_CONTAINERS = [
  { id: containerId("a"), service: "app" },
  { id: containerId("b"), service: "postgres" },
  { id: containerId("c"), service: "global-runner" },
  { id: containerId("d"), service: "ingress" },
];

/*
 * A Docker that answers from `given`: the services Compose renders (null:
 * it fails) and the project name it renders (null: none), this project's
 * containers ({ id, service }), whether docker ps fails, what docker
 * stop and docker rm say (`stopFails`, `rmFails`), and what the app answers
 * the doctor (`answer`; none: it does not answer). It records each call and
 * its options, and removes what docker rm is given.
 */
function fakeDocker(given) {
  const world = {
    services: given.services === undefined ? LOW_RAM_SERVICES : given.services,
    project: given.project === undefined ? PROJECT : given.project,
    containers: (given.containers || FULL_STACK_CONTAINERS).slice(),
    psFails: Boolean(given.psFails),
    stopFails: given.stopFails || null,
    rmFails: given.rmFails || null,
    answer: given.answer || null,
  };
  const calls = [];
  const options = {};
  const answer = (stdout, status, stderr) => {
    return {
      status: status === undefined ? 0 : status,
      stdout: stdout || "",
      stderr: stderr || "",
    };
  };

  const runCommand = (command, args, extra) => {
    const line = [command].concat(args).join(" ");

    calls.push(line);
    options[line] = extra;

    if (line === "docker compose config --format json") {
      return world.services === null
        ? answer("", 1, "no configuration file provided: not found")
        : answer(
            JSON.stringify(
              Object.assign(
                world.project === null ? {} : { name: world.project },
                { services: world.services },
              ),
            ),
          );
    }

    if (line === LIST_CONTAINERS) {
      return world.psFails
        ? answer("", 1, "Cannot connect to the Docker daemon")
        : answer(
            world.containers
              .map((container) => {
                return `${container.id} ${container.service}\n`;
              })
              .join(""),
          );
    }

    if (line === ASK_THE_APP) {
      return world.answer === null
        ? answer("", 1, 'service "app" is not running')
        : answer(
            `oneuptime-doctor-answer:${JSON.stringify({ status: 200, body: JSON.stringify(world.answer) })}\n`,
          );
    }

    if (args[0] === "stop") {
      return world.stopFails ? answer("", 1, world.stopFails) : answer("");
    }

    if (args[0] === "rm") {
      if (world.rmFails) {
        return answer("", 1, world.rmFails);
      }

      world.containers = world.containers.filter((container) => {
        return args.indexOf(container.id) === -1;
      });

      return answer(args.slice(1).join("\n"));
    }

    return answer("", 1, `unknown command: ${line}`);
  };

  return { world: world, calls: calls, options: options, runCommand };
}

// A folder with `config` as config.env (null: none).
function workspace(config) {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-turned-off-"),
  );

  if (config !== null) {
    fs.writeFileSync(
      path.join(directory, "config.env"),
      config === undefined
        ? "HOST=oneuptime.example.com\nONEUPTIME_COMPOSE_OVERLAY=low-ram\n"
        : config,
    );
  }

  return directory;
}

const stopIn = (directory, docker, step) => {
  const lines = [];
  const result = (step || stopTurnedOffServices)({
    cwd: directory,
    env: {},
    log: (line) => {
      lines.push(line);
    },
    runCommand: docker.runCommand,
  });

  return { result: result, lines: lines };
};

const changes = (calls) => {
  return calls.filter((call) => {
    return /^docker (stop|rm|compose rm|compose down|kill) /.test(call);
  });
};

describe("switching a running install to the low-RAM overlay (#13069)", () => {
  test("leaves no global-runner container: it is stopped, then removed, and said", () => {
    const directory = workspace();
    const docker = fakeDocker({});

    try {
      const { result, lines } = stopIn(directory, docker);

      expect(changes(docker.calls)).toEqual([
        `docker stop ${containerId("c")}`,
        `docker rm ${containerId("c")}`,
      ]);
      expect(
        docker.world.containers.map((container) => {
          return container.service;
        }),
      ).toEqual(["app", "postgres", "ingress"]);
      expect(result.removed).toEqual([
        { id: containerId("c"), service: "global-runner" },
      ]);
      expect(lines).toEqual([
        "  ✓ Stopped and removed the global-runner container: with config.env's settings, Compose no longer starts that service, and would have left it running. Its volumes stay.",
      ]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("Compose is asked as npm start asks it: in the oneuptime folder, with config.env's settings and the overlay's file", () => {
    const directory = workspace();
    const docker = fakeDocker({});

    try {
      stopIn(directory, docker);

      for (const line of [
        "docker compose config --format json",
        LIST_CONTAINERS,
      ]) {
        expect(docker.options[line].cwd).toBe(directory);
        expect(docker.options[line].env.COMPOSE_FILE).toBe(
          "docker-compose.yml:docker-compose.low-ram.yml",
        );
      }
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("every container of a service Compose no longer starts goes, ClamAV's and each replica's too; a one-off container is never listed", () => {
    const directory = workspace();
    const docker = fakeDocker({
      containers: FULL_STACK_CONTAINERS.concat([
        { id: containerId("e"), service: "global-runner" },
        { id: containerId("f"), service: "clamav" },
      ]),
    });

    try {
      const { lines } = stopIn(directory, docker);

      expect(changes(docker.calls)).toEqual([
        `docker stop ${containerId("c")} ${containerId("e")} ${containerId("f")}`,
        `docker rm ${containerId("c")} ${containerId("e")} ${containerId("f")}`,
      ]);
      expect(lines).toEqual([
        "  ✓ Stopped and removed the clamav and global-runner containers: with config.env's settings, Compose no longer starts those services, and would have left them running. Their volumes stay.",
      ]);
      // Compose's one-off containers (docker compose run) are filtered out by their label.
      expect(LIST_CONTAINERS).toContain(
        "--filter label=com.docker.compose.oneoff=False",
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("the full stack: every container's service starts, so nothing is stopped, and nothing said", () => {
    const directory = workspace("HOST=oneuptime.example.com\n");
    const docker = fakeDocker({
      services: Object.assign({}, LOW_RAM_SERVICES, { "global-runner": {} }),
    });

    try {
      const { result, lines } = stopIn(directory, docker);

      expect(changes(docker.calls)).toEqual([]);
      expect(result).toEqual({ removed: [], failed: [], kept: [] });
      expect(lines).toEqual([]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test.each([
    ["Compose cannot render the files", { services: null }],
    ["Compose names no project", { project: null }],
    ["Compose renders no service", { services: {} }],
    ["docker ps does not answer", { psFails: true }],
  ])("%s: nothing is stopped, and nothing said", (_case, given) => {
    const directory = workspace();
    const docker = fakeDocker(given);

    try {
      const { result, lines } = stopIn(directory, docker);

      expect(changes(docker.calls)).toEqual([]);
      expect(result).toEqual({ removed: [], failed: [], kept: [] });
      expect(lines).toEqual([]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test.each([
    [
      "docker stop",
      { stopFails: "Error response from daemon: permission denied" },
      [`docker stop ${containerId("c")}`],
    ],
    [
      "docker rm",
      { rmFails: "Error response from daemon: removal already in progress" },
      [`docker stop ${containerId("c")}`, `docker rm ${containerId("c")}`],
    ],
  ])("%s fails: it says so, with Docker's reason", (_case, given, calls) => {
    const directory = workspace();
    const docker = fakeDocker(given);

    try {
      const { result, lines } = stopIn(directory, docker);

      expect(changes(docker.calls)).toEqual(calls);
      expect(result.failed).toEqual([
        { id: containerId("c"), service: "global-runner" },
      ]);
      expect(lines).toEqual([
        `  ! Could not stop and remove the global-runner container, whose service Compose no longer starts with config.env's settings: ${given.stopFails || given.rmFails}. It goes on running beside OneUptime; npm start tries again.`,
      ]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("pure: the containers whose service the rendered files do not start", () => {
    const lines = FULL_STACK_CONTAINERS.map((container) => {
      return `${container.id} ${container.service}`;
    }).concat(["not-a-container global-runner", `${containerId("9")} `]);

    expect(
      turnedOffContainersOf(lines, { services: LOW_RAM_SERVICES }),
    ).toEqual([{ id: containerId("c"), service: "global-runner" }]);
    // A config with no service says nothing of what Compose starts.
    expect(turnedOffContainersOf(lines, { services: {} })).toEqual([]);
    expect(turnedOffContainersOf(lines, null)).toEqual([]);
    expect(
      describeRemoved([{ id: containerId("c"), service: "global-runner" }]),
    ).toMatch(/^ {2}✓ /);
    expect(
      describeNotRemoved(
        [{ id: containerId("c"), service: "global-runner" }],
        "no answer",
      ),
    ).toMatch(/^ {2}! /);
  });
});

/*
 * The services the Rust release's docker-compose.yml starts, as Compose
 * renders them with no profile on: no valkey. The app and the ingress reach
 * the Valkey their VALKEY_HOST and REDIS_HOST name (`host`), as
 * docker-compose.base.yml hands config.env's on; "" is none.
 */
const stockServices = (host) => {
  const environment = { VALKEY_HOST: host, REDIS_HOST: host };

  return {
    app: { environment: environment },
    clickhouse: {},
    "global-runner": {},
    ingress: { environment: environment },
    postgres: {},
    "probe-1": {},
  };
};

// The containers of a server a Node.js release ran: the bundled Valkey's too,
// and ClamAV's, whose profile config.env has since turned off.
const NODE_RELEASE_CONTAINERS = [
  { id: containerId("a"), service: "app" },
  { id: containerId("b"), service: "postgres" },
  { id: containerId("d"), service: "ingress" },
  { id: containerId("e"), service: "valkey" },
  { id: containerId("f"), service: "clamav" },
];

const VALKEY_CONTAINER = { id: containerId("e"), service: "valkey" };
const CLAMAV_CONTAINER = { id: containerId("f"), service: "clamav" };

const REMOVED_CLAMAV =
  "  ✓ Stopped and removed the clamav container: with config.env's settings, Compose no longer starts that service, and would have left it running. Its volumes stay.";

// config.env after npm run update's changed defaults (ChangedDefaults.js), with `keep`.
const updated = (contents, keep) => {
  const template = fs.readFileSync(
    path.join(REPO_ROOT, "config.example.env"),
    "utf8",
  );

  return applyChangedDefaults({
    contents: contents,
    templateSettings: readSettings(template),
    release: "19.0.0",
    keep: keep,
  }).contents;
};

// The app's answer once nothing is left in the Valkey before.
const ALL_TAKEN_OVER = { leftInValkey: [] };

describe("the valkey container a release before left running (#14400, #18704)", () => {
  test("npm run update empties VALKEY_HOST, and npm start stops and removes the valkey container once OneUptime runs and has taken over what it held, and says so", () => {
    const config = updated("HOST=oneuptime.example.com\nVALKEY_HOST=valkey\n");
    const directory = workspace(config);
    const docker = fakeDocker({
      services: stockServices(""),
      containers: NODE_RELEASE_CONTAINERS,
      answer: ALL_TAKEN_OVER,
    });

    try {
      expect(readSettings(config).get("VALKEY_HOST")).toBe("");

      // Before Compose starts anything, only the others go: nobody asks the app that is about to be replaced.
      const before = stopIn(directory, docker);

      expect(before.result).toEqual({
        removed: [CLAMAV_CONTAINER],
        failed: [],
        kept: [],
      });
      expect(before.lines).toEqual([REMOVED_CLAMAV]);
      expect(docker.calls).not.toContain(ASK_THE_APP);
      docker.calls.length = 0;

      const { result, lines } = stopIn(directory, docker, stopTurnedOffValkey);

      expect(docker.calls.slice(2)).toEqual([
        ASK_THE_APP,
        `docker stop ${containerId("e")}`,
        `docker rm ${containerId("e")}`,
      ]);
      expect(result).toEqual({
        removed: [VALKEY_CONTAINER],
        failed: [],
        kept: [],
      });
      expect(
        docker.world.containers.map((container) => {
          return container.service;
        }),
      ).toEqual(["app", "postgres", "ingress"]);
      expect(lines).toEqual([
        "  ✓ Stopped and removed the valkey container: OneUptime runs without Valkey now, and has taken over what it held. Its volumes stay.",
      ]);
      // The next npm start finds nothing to do.
      docker.calls.length = 0;
      expect(stopIn(directory, docker, stopTurnedOffValkey).lines).toEqual([]);
      expect(docker.calls).not.toContain(ASK_THE_APP);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test.each([
    [
      "OneUptime has read nothing of it",
      { leftInValkey: ["values", "queues"] },
      "has not taken over all it holds yet (records such as approvals and webhooks, and queued jobs)",
    ],
    [
      "jobs are left in its queues",
      { leftInValkey: ["queues"] },
      "has not taken over all it holds yet (queued jobs)",
    ],
    [
      "OneUptime cannot read what is left, as while PostgreSQL does not answer",
      { leftInValkey: null },
      "did not say whether it has taken over what it holds",
    ],
    [
      "an earlier release runs, which does not say",
      { findings: [] },
      "did not say whether it has taken over what it holds",
    ],
    [
      "the app does not answer",
      null,
      "did not say whether it has taken over what it holds",
    ],
  ])(
    "%s: the valkey container stays, and npm start says why",
    (_case, answer, why) => {
      const directory = workspace("HOST=oneuptime.example.com\nVALKEY_HOST=\n");
      const docker = fakeDocker({
        services: stockServices(""),
        containers: NODE_RELEASE_CONTAINERS,
        answer: answer,
      });

      try {
        const { result, lines } = stopIn(
          directory,
          docker,
          stopTurnedOffValkey,
        );

        expect(changes(docker.calls)).toEqual([]);
        expect(result).toEqual({
          removed: [],
          failed: [],
          kept: [VALKEY_CONTAINER],
        });
        expect(lines).toEqual([
          `  ! Left the valkey container as it is: OneUptime runs without Valkey now, but ${why}. Do not remove it: run npm start again in a few minutes, which removes it once OneUptime has.`,
        ]);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
  );

  test("pure: what the app says is left", () => {
    expect(leftInValkeyOf({ json: { leftInValkey: ["values"] } })).toEqual([
      "values",
    ]);
    expect(leftInValkeyOf({ json: { leftInValkey: "values" } })).toBe(null);
    expect(leftInValkeyOf({ json: null, status: 503 })).toBe(null);
    expect(leftInValkeyOf({ error: "no answer" })).toBe(null);
    expect(leftInValkeyOf(null)).toBe(null);
  });

  test.each([
    [
      "VALKEY_HOST kept at valkey for the update (ONEUPTIME_KEEP_OLD_DEFAULTS), as after the update from a Node.js release",
      updated(
        "HOST=oneuptime.example.com\nVALKEY_HOST=valkey\n",
        "VALKEY_HOST",
      ),
      "valkey",
      "VALKEY_HOST=valkey",
      "VALKEY_HOST",
    ],
    [
      "REDIS_HOST=redis, from before the rename",
      "HOST=oneuptime.example.com\nREDIS_HOST=redis\n",
      "redis",
      "VALKEY_HOST=redis",
      "REDIS_HOST",
    ],
  ])(
    "%s: the valkey container the app still reaches is left running, and said",
    (_case, config, host, reached, setting) => {
      const directory = workspace(config);
      const docker = fakeDocker({
        services: stockServices(host),
        containers: NODE_RELEASE_CONTAINERS,
        answer: ALL_TAKEN_OVER,
      });

      try {
        const { result, lines } = stopIn(
          directory,
          docker,
          stopTurnedOffValkey,
        );

        expect(changes(docker.calls)).toEqual([]);
        expect(result).toEqual({
          removed: [],
          failed: [],
          kept: [VALKEY_CONTAINER],
        });
        expect(lines).toEqual([
          `  ! Left the valkey container running: Compose no longer starts it with config.env's settings, but the app and ingress services still reach Valkey there (${reached}), and would be left with none. To keep Valkey, add ha to COMPOSE_PROFILES in config.env. To run without Valkey, as OneUptime then keeps its cache in its own process, empty ${setting} in config.env: npm start removes it once OneUptime runs without it.`,
        ]);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
  );

  test("docker-compose.scale.yml with no profile, which starts no Valkey: npm run update empties VALKEY_HOST there too, and npm start then removes the valkey container (#14660)", () => {
    const config = updated(
      "HOST=oneuptime.example.com\nCOMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\nVALKEY_HOST=valkey\n",
    );
    const directory = workspace(config);
    const docker = fakeDocker({
      services: stockServices(""),
      containers: NODE_RELEASE_CONTAINERS,
      answer: ALL_TAKEN_OVER,
    });

    try {
      expect(readSettings(config).get("VALKEY_HOST")).toBe("");

      const { result } = stopIn(directory, docker, stopTurnedOffValkey);

      expect(result.removed).toEqual([VALKEY_CONTAINER]);
      expect(result.kept).toEqual([]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("VALKEY_HOST kept for workers on another server that share this one's Valkey (ONEUPTIME_TIERS_ON_OTHER_HOSTS): the container is left running, and keeping Valkey is said", () => {
    const config = updated(
      "HOST=oneuptime.example.com\nCOMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\nONEUPTIME_TIERS_ON_OTHER_HOSTS=worker\nVALKEY_HOST=valkey\n",
    );
    const directory = workspace(config);
    const services = stockServices("");

    services.app = {
      environment: { VALKEY_HOST: "valkey", REDIS_HOST: "valkey" },
    };

    const docker = fakeDocker({
      services: services,
      containers: NODE_RELEASE_CONTAINERS,
      answer: ALL_TAKEN_OVER,
    });

    try {
      expect(readSettings(config).get("VALKEY_HOST")).toBe("valkey");

      const { result, lines } = stopIn(directory, docker, stopTurnedOffValkey);

      expect(result.kept).toEqual([VALKEY_CONTAINER]);
      expect(lines).toEqual([
        "  ! Left the valkey container running: Compose no longer starts it with config.env's settings, but the app service still reaches Valkey there (VALKEY_HOST=valkey), and would be left with none. To keep Valkey, add ha to COMPOSE_PROFILES in config.env. To run without Valkey, as OneUptime then keeps its cache in its own process, empty VALKEY_HOST in config.env: npm start removes it once OneUptime runs without it.",
      ]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("VALKEY_HOST naming a Valkey of the operator's own: the bundled one goes", () => {
    const directory = workspace(
      "HOST=oneuptime.example.com\nVALKEY_HOST=cache.internal.example\n",
    );
    const docker = fakeDocker({
      services: stockServices("cache.internal.example"),
      containers: NODE_RELEASE_CONTAINERS,
      answer: ALL_TAKEN_OVER,
    });

    try {
      const { result } = stopIn(directory, docker, stopTurnedOffValkey);

      expect(result.removed).toEqual([VALKEY_CONTAINER]);
      expect(result.kept).toEqual([]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("with the ha profile on, Compose starts valkey: its container stays, and nothing is said", () => {
    const directory = workspace(
      "HOST=oneuptime.example.com\nCOMPOSE_PROFILES=ha\nVALKEY_HOST=valkey\n",
    );
    const docker = fakeDocker({
      services: Object.assign(stockServices("valkey"), {
        clamav: {},
        valkey: {},
      }),
      containers: NODE_RELEASE_CONTAINERS,
    });

    try {
      for (const step of [stopTurnedOffServices, stopTurnedOffValkey]) {
        const { result, lines } = stopIn(directory, docker, step);

        expect(changes(docker.calls)).toEqual([]);
        expect(result).toEqual({ removed: [], failed: [], kept: [] });
        expect(lines).toEqual([]);
      }
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("pure: which services reach the bundled Valkey, and which setting of config.env points them there", () => {
    expect(
      bundledValkeyUsersOf({
        services: {
          app: { environment: { VALKEY_HOST: " Valkey ", REDIS_HOST: "" } },
          ingress: { environment: { VALKEY_HOST: "", REDIS_HOST: "redis" } },
          worker: { environment: { VALKEY_HOST: "cache.example" } },
          listed: { environment: ["VALKEY_HOST=valkey"] },
          postgres: {},
        },
      }),
    ).toEqual([
      { service: "app", setting: "VALKEY_HOST", host: "Valkey" },
      { service: "ingress", setting: "REDIS_HOST", host: "redis" },
    ]);
    expect(bundledValkeyUsersOf(null)).toEqual([]);
    expect(bundledValkeyUsersOf({ services: { app: null } })).toEqual([]);

    expect(valkeySettingOf({ VALKEY_HOST: "valkey" })).toBe("VALKEY_HOST");
    expect(valkeySettingOf({ VALKEY_HOST: " ", REDIS_HOST: "redis" })).toBe(
      "REDIS_HOST",
    );
    expect(valkeySettingOf({ VALKEY_HOST: "", REDIS_HOST: "" })).toBe(null);
    expect(valkeySettingOf(undefined)).toBe(null);
  });
});

describe("npm start runs it", () => {
  test("as a step of its own before Compose starts anything, after the steps that may write config.env", () => {
    const steps = ROOT_PACKAGE.scripts.start.split(" && ");
    const at = steps.indexOf(STEP);
    const up = steps.findIndex((step) => {
      return step.startsWith(COMPOSE_UP_STEP);
    });

    expect(at).toBeGreaterThan(-1);
    expect(steps.filter((step) => step === STEP)).toHaveLength(1);
    expect(at).toBeLessThan(up);
    for (const writer of [
      "node ./Scripts/Install/Preflight.js",
      "node ./Scripts/Install/ReplacePlaceholderSecrets.js",
    ]) {
      expect(steps.indexOf(writer)).toBeLessThan(at);
    }
    // npm run update and npm run rollback run npm start; npm run upgrade runs its steps before the migrations.
    expect(ROOT_PACKAGE.scripts.update.split(" && ")).toContain(
      "npm run start",
    );
    expect(ROOT_PACKAGE.scripts.rollback.split(" && ")).toContain(
      "npm run start",
    );
    expect(startStepsOf(REPO_ROOT, fs).before).toContain(STEP);
  });

  test("and for the bundled Valkey once OneUptime is up, before the doctor looks", () => {
    const { from } = startStepsOf(REPO_ROOT, fs);
    const at = from.indexOf(STEP_AFTER_START);

    expect(at).toBeGreaterThan(
      from.findIndex((step) => {
        return step.endsWith("npm run status-check");
      }),
    );
    expect(at).toBeLessThan(
      from.indexOf("node ./Scripts/Install/Doctor.js --after-start"),
    );
  });

  test("run as a script with no Docker at all, it says nothing and exits 0", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-turned-off-script-"),
    );
    const emptyPath = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-nopath-"),
    );

    try {
      fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
        recursive: true,
      });
      for (const file of [
        "StopTurnedOffServices.js",
        ...installModulesRequiredBy(["StopTurnedOffServices.js"]),
      ]) {
        copyInstallModule(directory, file);
      }
      fs.writeFileSync(
        path.join(directory, "config.env"),
        "HOST=oneuptime.example.com\nONEUPTIME_COMPOSE_OVERLAY=low-ram\n",
      );

      for (const args of [[], ["--after-start"]]) {
        const result = spawnSync(process.execPath, [SCRIPT_PATH].concat(args), {
          cwd: directory,
          env: { PATH: emptyPath, HOME: directory },
          encoding: "utf8",
        });

        expect(result.status).toBe(0);
        expect(result.stdout).toBe("");
      }
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
      fs.rmSync(emptyPath, { recursive: true, force: true });
    }
  });
});

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

/*
 * What the step goes by: `docker compose config` leaves out a service whose
 * profiles are all off, and names the project. Compose renders the files
 * here; nothing starts or stops.
 */
describeWithCompose("what Compose renders (#13069)", () => {
  test("with the low-RAM overlay, no global-runner service; with its profile on, the global-runner service again", () => {
    const lowRam = renderCompose([
      "docker-compose.yml",
      "docker-compose.low-ram.yml",
    ]);
    const backOn = renderCompose(
      ["docker-compose.yml", "docker-compose.low-ram.yml"],
      { COMPOSE_PROFILES: "full-stack" },
    );
    const full = renderCompose(["docker-compose.yml"]);

    expect(lowRam.name).toBe(PROJECT);
    expect(Object.keys(lowRam.services)).not.toContain("global-runner");
    expect(Object.keys(lowRam.services)).toContain("app");
    expect(Object.keys(backOn.services)).toContain("global-runner");
    expect(Object.keys(full.services)).toContain("global-runner");
    // ClamAV is behind its own profile, off as config.example.env ships.
    expect(Object.keys(full.services)).not.toContain("clamav");
  });

  test("no valkey service, and nothing reaching one, as config.example.env ships; with VALKEY_HOST or REDIS_HOST at its old value, the app reaches the valkey Compose no longer starts (#14400)", () => {
    const users = (config) => {
      return bundledValkeyUsersOf(config).map((user) => {
        return `${user.service} ${user.setting}=${user.host}`;
      });
    };
    const stock = renderCompose(["docker-compose.yml"]);
    const kept = renderCompose(["docker-compose.yml"], {
      VALKEY_HOST: "valkey",
    });
    const renamed = renderCompose(["docker-compose.yml"], {
      VALKEY_HOST: undefined,
      REDIS_HOST: "redis",
    });

    expect(Object.keys(stock.services)).not.toContain("valkey");
    expect(users(stock)).toEqual([]);
    expect(Object.keys(kept.services)).not.toContain("valkey");
    expect(users(kept)).toContain("app VALKEY_HOST=valkey");
    expect(Object.keys(renamed.services)).not.toContain("valkey");
    expect(users(renamed)).toContain("app VALKEY_HOST=redis");
  });

  test("with the ha profile, the valkey service, reached by its name and its network alias; with the scale overlay and none of its profiles, no valkey service, and none reaches one (#14400, #14660)", () => {
    const ha = renderCompose(["docker-compose.yml"], {
      COMPOSE_PROFILES: "ha",
      VALKEY_HOST: "valkey",
    });
    const scale = renderCompose(
      ["docker-compose.yml", "docker-compose.scale.yml"],
      { COMPOSE_PROFILES: undefined },
    );
    const aliases = [];

    for (const network of Object.values(ha.services.valkey.networks || {})) {
      for (const alias of (network && network.aliases) || []) {
        aliases.push(alias);
      }
    }

    expect(Object.keys(ha.services)).toContain("valkey");
    expect(["valkey"].concat(aliases).sort()).toEqual(
      BUNDLED_VALKEY_HOSTS.slice().sort(),
    );
    expect(Object.keys(scale.services)).not.toContain("valkey");
    expect(bundledValkeyUsersOf(scale)).toEqual([]);
  });
});

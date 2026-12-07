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
 * Docker is a fake here: these tests never ask the Docker of the computer
 * they run on to change anything. Where Compose is installed, one test asks
 * it to render the compose files, which changes nothing.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  turnedOffContainersOf,
  describeRemoved,
  describeNotRemoved,
  stopTurnedOffServices,
} = require("../../Scripts/Install/StopTurnedOffServices");
const { startStepsOf } = require("../../Scripts/Install/Upgrade");
const {
  installModulesRequiredBy,
  copyInstallModule,
} = require("./Utils/InstallModules");
const { hasDockerCompose, renderCompose } = require("./Utils/ComposePorts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT_PATH = "./Scripts/Install/StopTurnedOffServices.js";
const STEP = `node ${SCRIPT_PATH}`;
const COMPOSE_UP_STEP =
  "sh ./Scripts/Install/DoctorOnFailure.sh sh ./Scripts/Install/WithConfig.sh docker compose up ";
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);

const PROJECT = "oneuptime";
const LIST_CONTAINERS = `docker ps --all --no-trunc --filter label=com.docker.compose.project=${PROJECT} --filter label=com.docker.compose.oneoff=False --format {{.ID}} {{.Label "com.docker.compose.service"}}`;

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
 * containers ({ id, service }), whether docker ps fails, and what docker
 * stop and docker rm say (`stopFails`, `rmFails`). It records each call and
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

const stopIn = (directory, docker) => {
  const lines = [];
  const result = stopTurnedOffServices({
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
      expect(result).toEqual({ removed: [], failed: [] });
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
      expect(result).toEqual({ removed: [], failed: [] });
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

      const result = spawnSync(process.execPath, [SCRIPT_PATH], {
        cwd: directory,
        env: { PATH: emptyPath, HOME: directory },
        encoding: "utf8",
      });

      expect(result.status).toBe(0);
      expect(result.stdout).toBe("");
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
});

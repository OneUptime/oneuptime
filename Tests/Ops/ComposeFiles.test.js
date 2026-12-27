"use strict";

/**
 * The files Docker Compose reads under npm start: Scripts/Install/WithConfig.sh
 * hands them to Compose, and Scripts/Install/ComposeFiles.js gives the same
 * list to the scripts that run Compose themselves (#12841).
 *
 * Compose reads docker-compose.override.yml by itself only while
 * COMPOSE_FILE is unset. npm start, the doctor and the guide told a small
 * server to name the low-RAM overlay in COMPOSE_FILE, and the scale overlay
 * is named there too, so each dropped the override the guide puts IPv6, a
 * private PostgreSQL port and an email provider's credentials in, without a
 * word. Now the loader adds the override last whenever COMPOSE_FILE leaves
 * it out. These tests run the loader in every POSIX shell on the machine,
 * hold ComposeFiles.js to what it does, and render the stack with a real
 * Docker Compose where one is installed.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  OVERRIDE_FILES,
  OVERLAYS,
  composeFilesOf,
  composeEnvOf,
  isEnvLinkTo,
  isFileIn,
  overrideFindings,
  overlayFindings,
} = require("../../Scripts/Install/ComposeFiles");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { REPO_ROOT, hasDockerCompose } = require("./Utils/ComposePorts");

const LOADER = path.join(REPO_ROOT, "Scripts", "Install", "WithConfig.sh");
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const LOW_RAM = "docker-compose.yml:docker-compose.low-ram.yml";

const REQUIRE_DOCKER = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeWithCompose =
  REQUIRE_DOCKER || hasDockerCompose() ? describe : describe.skip;

// A shell this machine can run the loader with, by the command that runs it.
const SHELLS = [
  ["sh", ["sh"]],
  ["dash", ["dash"]],
  ["bash", ["bash"]],
  ["busybox sh", ["busybox", "sh"]],
].filter(([, command]) => {
  return (
    spawnSync(command[0], [...command.slice(1), "-c", "exit 0"], {
      encoding: "utf8",
    }).status === 0
  );
});

/*
 * Runs the loader in a throwaway folder holding `config` as config.env (none
 * when null), the files `files` (a name ending in "/" is a folder) and the
 * shell scripts `scripts` ({ <name>: <text> }), with the environment `env`
 * adds, the shell `shell`, and a `docker` on PATH that prints the COMPOSE_FILE
 * it is given. `command` is what the loader runs ("docker compose config" by
 * default). Returns { compose, stderr, status }: compose is the COMPOSE_FILE
 * the command got, or null when none.
 */
function throughLoader({ config, files, scripts, env, shell, command }) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-files-"));
  const bin = path.join(directory, ".bin");

  try {
    fs.mkdirSync(bin);
    fs.writeFileSync(
      path.join(bin, "docker"),
      '#!/bin/sh\nif [ -n "${COMPOSE_FILE+set}" ]; then printf "set:%s" "$COMPOSE_FILE"; else printf "unset"; fi\n',
      { mode: 0o755 },
    );
    if (config !== null && config !== undefined) {
      fs.writeFileSync(path.join(directory, "config.env"), config);
    }
    for (const file of files || []) {
      if (file.endsWith("/")) {
        fs.mkdirSync(path.join(directory, file));
      } else {
        fs.writeFileSync(path.join(directory, file), "services: {}\n");
      }
    }
    for (const [file, text] of Object.entries(scripts || {})) {
      fs.writeFileSync(path.join(directory, file), text);
    }

    const runner = shell || ["sh"];
    const result = spawnSync(
      runner[0],
      [
        ...runner.slice(1),
        LOADER,
        ...(command || ["docker", "compose", "config"]),
      ],
      {
        cwd: directory,
        encoding: "utf8",
        env: Object.assign(
          { PATH: `${bin}${path.delimiter}${process.env.PATH}` },
          env || {},
        ),
      },
    );
    const stdout = result.stdout || "";

    return {
      status: result.status,
      stderr: result.stderr || "",
      compose: stdout.startsWith("set:") ? stdout.slice("set:".length) : null,
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

// What ComposeFiles.js says the loader does with the same folder.
function mirrored({ config, files, env }) {
  const values = Object.assign(
    {},
    env || {},
    Object.fromEntries(readSettings(config || "")),
  );
  const present = (files || []).filter((file) => {
    return !file.endsWith("/");
  });

  return composeFilesOf(values, (name) => {
    return present.indexOf(name) !== -1;
  });
}

/*
 * The folders and settings the two are held to each other in:
 * [name, { config, files, env }].
 */
const CASES = [
  ["nothing set, no override", { config: "HOST=localhost\n" }],
  [
    "nothing set: Compose reads the override itself",
    { config: "HOST=localhost\n", files: ["docker-compose.override.yml"] },
  ],
  ["the low-RAM overlay, no override", { config: `COMPOSE_FILE=${LOW_RAM}\n` }],
  [
    "the low-RAM overlay with docker-compose.override.yml: it goes last",
    {
      config: `COMPOSE_FILE=${LOW_RAM}\n`,
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "the scale overlay with docker-compose.override.yaml",
    {
      config:
        "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\nCOMPOSE_PROFILES=worker\n",
      files: ["docker-compose.override.yaml"],
    },
  ],
  [
    "COMPOSE_FILE that names the override already",
    {
      config: `COMPOSE_FILE=${LOW_RAM}:docker-compose.override.yml\n`,
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "COMPOSE_FILE that names it in a folder",
    {
      config: `COMPOSE_FILE=./docker-compose.yml:./docker-compose.override.yml\n`,
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "COMPOSE_FILE that names another override: the one it names, alone",
    {
      config: "COMPOSE_FILE=docker-compose.yml:compose.override.yml\n",
      files: ["compose.override.yml", "docker-compose.override.yml"],
    },
  ],
  [
    "two overrides: the first Compose looks for",
    {
      config: `COMPOSE_FILE=${LOW_RAM}\n`,
      files: ["docker-compose.override.yml", "compose.override.yaml"],
    },
  ],
  [
    "another separator",
    {
      config:
        "COMPOSE_PATH_SEPARATOR=;\nCOMPOSE_FILE=docker-compose.yml;docker-compose.low-ram.yml\n",
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "a separator at the end: not doubled",
    {
      config: `COMPOSE_FILE=${LOW_RAM}:\n`,
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "an empty COMPOSE_FILE, which Compose refuses: unset",
    { config: "COMPOSE_FILE=\n", files: ["docker-compose.override.yml"] },
  ],
  [
    "a COMPOSE_FILE of spaces in the environment: unset",
    { config: "HOST=localhost\n", env: { COMPOSE_FILE: "   " } },
  ],
  [
    "COMPOSE_FILE from the environment",
    {
      config: "HOST=localhost\n",
      env: { COMPOSE_FILE: LOW_RAM },
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "config.env's COMPOSE_FILE over the environment's",
    {
      config: `COMPOSE_FILE=${LOW_RAM}\n`,
      env: { COMPOSE_FILE: "docker-compose.yml" },
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "a folder called docker-compose.override.yml is no file",
    {
      config: `COMPOSE_FILE=${LOW_RAM}\n`,
      files: ["docker-compose.override.yml/"],
    },
  ],
  ["no config.env", { config: null, env: { COMPOSE_FILE: LOW_RAM } }],
  // ONEUPTIME_COMPOSE_OVERLAY, the low-RAM profile as one setting (#12848).
  [
    "the low-RAM profile, COMPOSE_FILE unset",
    { config: "ONEUPTIME_COMPOSE_OVERLAY=low-ram\n" },
  ],
  [
    "the low-RAM profile with docker-compose.override.yml: it goes last, unsaid, as Compose would read it anyway",
    {
      config: "ONEUPTIME_COMPOSE_OVERLAY=low-ram\n",
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "the low-RAM profile, with COMPOSE_FILE naming the overlay already",
    {
      config: `ONEUPTIME_COMPOSE_OVERLAY=low-ram\nCOMPOSE_FILE=${LOW_RAM}\n`,
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "the low-RAM profile goes just after docker-compose.yml, before the files after it",
    {
      config:
        "ONEUPTIME_COMPOSE_OVERLAY=low-ram\nCOMPOSE_FILE=./docker-compose.yml:mine.yml\n",
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "the low-RAM profile with a COMPOSE_FILE without docker-compose.yml: last",
    {
      config: "ONEUPTIME_COMPOSE_OVERLAY=low-ram\nCOMPOSE_FILE=stack.yml:\n",
    },
  ],
  [
    "the low-RAM profile with another separator",
    {
      config:
        "COMPOSE_PATH_SEPARATOR=;\nONEUPTIME_COMPOSE_OVERLAY= low-ram \nCOMPOSE_FILE=docker-compose.yml;mine.yml;docker-compose.yml\n",
    },
  ],
  [
    "the low-RAM profile from the environment",
    {
      config: "HOST=localhost\n",
      env: { ONEUPTIME_COMPOSE_OVERLAY: "low-ram" },
    },
  ],
  [
    "config.env's none over the environment's low-ram",
    {
      config: "ONEUPTIME_COMPOSE_OVERLAY=none\n",
      env: { ONEUPTIME_COMPOSE_OVERLAY: "low-ram" },
      files: ["docker-compose.override.yml"],
    },
  ],
  [
    "an overlay that is not one: said, and none added",
    {
      config:
        "ONEUPTIME_COMPOSE_OVERLAY=Low-RAM\nCOMPOSE_FILE=docker-compose.yml\n",
      files: ["docker-compose.override.yml"],
    },
  ],
];

describe("the loader and ComposeFiles.js hand Compose the same files", () => {
  test("this machine has a POSIX sh to try it with", () => {
    expect(
      SHELLS.map(([name]) => {
        return name;
      }),
    ).toContain("sh");
  });

  describe.each(SHELLS)("%s", (_name, shell) => {
    test.each(CASES)("%s", (_case, folder) => {
      const run = throughLoader(Object.assign({ shell }, folder));
      const expected = mirrored(folder);

      expect(run.status).toBe(0);
      expect(run.compose).toBe(expected.composeFile);
      expect(run.stderr).toBe(
        expected.notes
          .map((note) => {
            return `${note}\n`;
          })
          .join(""),
      );
    });
  });
});

describe("the low-RAM profile as one setting (#12848)", () => {
  test("ONEUPTIME_COMPOSE_OVERLAY=low-ram adds the overlay after docker-compose.yml, and the override after both", () => {
    expect(
      throughLoader({
        config: "ONEUPTIME_COMPOSE_OVERLAY=low-ram\n",
        files: ["docker-compose.override.yml"],
      }),
    ).toEqual({
      status: 0,
      stderr: "",
      compose: `${LOW_RAM}:docker-compose.override.yml`,
    });
  });

  test("files COMPOSE_FILE names after docker-compose.yml keep their word over the overlay", () => {
    expect(
      throughLoader({
        config:
          "ONEUPTIME_COMPOSE_OVERLAY=low-ram\nCOMPOSE_FILE=docker-compose.yml:mine.yml\n",
      }).compose,
    ).toBe("docker-compose.yml:docker-compose.low-ram.yml:mine.yml");
  });

  test("none, empty and config.example.env's line add nothing", () => {
    for (const value of ["none", "", " none "]) {
      expect(
        throughLoader({ config: `ONEUPTIME_COMPOSE_OVERLAY=${value}\n` }),
      ).toEqual({ status: 0, stderr: "", compose: null });
    }
    expect(TEMPLATE).toMatch(/^ONEUPTIME_COMPOSE_OVERLAY=$/m);
  });

  test("a value that names no overlay is said to a docker compose command alone", () => {
    const config = "ONEUPTIME_COMPOSE_OVERLAY=lowram\n";

    expect(throughLoader({ config }).stderr).toBe(
      "ONEUPTIME_COMPOSE_OVERLAY=lowram names no overlay, so Compose runs without one: set it to low-ram, or to none.\n",
    );
    for (const command of [
      ["docker", "compose", "-f", "docker-compose.yml", "exec", "app", "true"],
      ["sh", "-c", "true"],
    ]) {
      expect(throughLoader({ config, command }).stderr).toBe("");
    }
    expect(
      overlayFindings(composeFilesOf({ ONEUPTIME_COMPOSE_OVERLAY: "lowram" })),
    ).toEqual([
      {
        level: "warn",
        message:
          "ONEUPTIME_COMPOSE_OVERLAY=lowram names no overlay, so OneUptime starts without one. Set it in config.env to low-ram, or to none.",
      },
    ]);
    for (const value of ["low-ram", "none", "", undefined]) {
      expect(
        overlayFindings(
          composeFilesOf({ ONEUPTIME_COMPOSE_OVERLAY: value }, () => false),
        ),
      ).toEqual([]);
    }
  });

  test("the overlays it knows are files in the repository", () => {
    expect(OVERLAYS).toEqual({ "low-ram": "docker-compose.low-ram.yml" });
    for (const file of Object.values(OVERLAYS)) {
      expect(fs.existsSync(path.join(REPO_ROOT, file))).toBe(true);
    }
  });
});

describe("what the loader does", () => {
  test("the override goes last, after the overlay, and a docker compose command says so", () => {
    const run = throughLoader({
      config: `COMPOSE_FILE=${LOW_RAM}\n`,
      files: ["docker-compose.override.yml"],
    });

    expect(run.compose).toBe(`${LOW_RAM}:docker-compose.override.yml`);
    expect(run.stderr).toBe(
      "docker-compose.override.yml is read too, after the files COMPOSE_FILE names.\n",
    );
  });

  test("a script that is given a docker compose command, as npm start's is, gets the same files and says the same", () => {
    const script = "with-a-script.sh";
    const run = throughLoader({
      config: `ONEUPTIME_COMPOSE_OVERLAY=lowram\nCOMPOSE_FILE=${LOW_RAM}\n`,
      files: ["docker-compose.override.yml"],
      scripts: { [script]: 'exec "$@"\n' },
      command: ["sh", `./${script}`, "docker", "compose", "up", "-d"],
    });

    expect(run.compose).toBe(`${LOW_RAM}:docker-compose.override.yml`);
    expect(run.stderr).toBe(
      "ONEUPTIME_COMPOSE_OVERLAY=lowram names no overlay, so Compose runs without one: set it to low-ram, or to none.\ndocker-compose.override.yml is read too, after the files COMPOSE_FILE names.\n",
    );
  });

  test("a command that names its files with -f, where Compose does not read COMPOSE_FILE, or that is not Compose, is not told", () => {
    for (const command of [
      ["docker", "compose", "-f", "docker-compose.yml", "exec", "app", "true"],
      ["docker", "compose", "--project-directory", ".", "config"],
      ["sh", "-c", "true"],
    ]) {
      const run = throughLoader({
        config: `COMPOSE_FILE=${LOW_RAM}\n`,
        files: ["docker-compose.override.yml"],
        command: command,
      });

      expect({ command, stderr: run.stderr }).toEqual({ command, stderr: "" });
    }
  });

  test("config.example.env names no file, so Compose picks them itself, as before", () => {
    const run = throughLoader({
      config: TEMPLATE,
      files: ["docker-compose.override.yml"],
    });

    expect(run.compose).toBeNull();
    expect(run.stderr).toBe("");
  });

  test("Compose's override names, in the order it looks for them", () => {
    expect(OVERRIDE_FILES).toEqual([
      "compose.override.yml",
      "compose.override.yaml",
      "docker-compose.override.yml",
      "docker-compose.override.yaml",
    ]);
  });
});

describe("what ComposeFiles.js gives the scripts that run Compose themselves", () => {
  test("composeEnvOf: COMPOSE_FILE as the loader sets it, and none where it sets none", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-files-"),
    );

    try {
      fs.writeFileSync(
        path.join(directory, "docker-compose.override.yml"),
        "services: {}\n",
      );

      expect(
        composeEnvOf({ PATH: "/usr/bin", COMPOSE_FILE: LOW_RAM }, directory),
      ).toEqual({
        PATH: "/usr/bin",
        COMPOSE_FILE: `${LOW_RAM}:docker-compose.override.yml`,
      });
      expect(
        composeEnvOf({ PATH: "/usr/bin", COMPOSE_FILE: "" }, directory),
      ).toEqual({ PATH: "/usr/bin" });
      expect(composeEnvOf({ PATH: "/usr/bin" }, directory)).toEqual({
        PATH: "/usr/bin",
      });
      expect(isFileIn(directory)("docker-compose.override.yml")).toBe(true);
      expect(isFileIn(directory)("compose.override.yml")).toBe(false);
      expect(isFileIn(path.join(directory, "missing"))("x")).toBe(false);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  /*
   * While .env is the link to config.env `oneuptime init` makes, Compose
   * is told not to read it, as WithConfig.sh tells it (#14015): every
   * setting is in the environment already, and Compose stopped on lines
   * of config.env it reads otherwise.
   */
  test("composeEnvOf: no .env for Compose while .env is the link to config.env", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-files-"),
    );

    try {
      fs.writeFileSync(path.join(directory, "config.env"), "X=1\n");
      expect(
        composeEnvOf({ PATH: "/usr/bin" }, directory).COMPOSE_DISABLE_ENV_FILE,
      ).toBeUndefined();

      fs.symlinkSync("config.env", path.join(directory, ".env"));
      expect(isEnvLinkTo(directory, "./config.env")).toBe(true);
      expect(composeEnvOf({ PATH: "/usr/bin" }, directory)).toEqual({
        PATH: "/usr/bin",
        COMPOSE_DISABLE_ENV_FILE: "true",
      });
      // ONEUPTIME_CONFIG_FILE names the file the link must lead to.
      fs.writeFileSync(path.join(directory, "other.env"), "X=2\n");
      expect(
        composeEnvOf(
          { PATH: "/usr/bin", ONEUPTIME_CONFIG_FILE: "./other.env" },
          directory,
        ).COMPOSE_DISABLE_ENV_FILE,
      ).toBeUndefined();

      fs.rmSync(path.join(directory, ".env"));
      fs.writeFileSync(path.join(directory, ".env"), "OWN=1\n");
      expect(isEnvLinkTo(directory, "./config.env")).toBe(false);
      expect(
        composeEnvOf({ PATH: "/usr/bin" }, directory).COMPOSE_DISABLE_ENV_FILE,
      ).toBeUndefined();
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("an override Compose leaves out is said, with where to move what it holds", () => {
    const isFile = (name) => {
      return (
        ["compose.override.yaml", "docker-compose.override.yml"].indexOf(
          name,
        ) !== -1
      );
    };

    expect(overrideFindings(composeFilesOf({}, isFile))).toEqual([
      {
        level: "warn",
        message:
          "docker-compose.override.yml is in this folder, but Compose does not read it: it reads one override file alone, compose.override.yaml. Move what it holds into compose.override.yaml, then remove it.",
      },
    ]);
    expect(
      overrideFindings(
        composeFilesOf(
          { COMPOSE_FILE: "docker-compose.yml:docker-compose.override.yml" },
          (name) => {
            return name !== "docker-compose.override.yaml";
          },
        ),
      ),
    ).toEqual([
      {
        level: "warn",
        message:
          "compose.override.yml and compose.override.yaml are in this folder, but Compose does not read them: COMPOSE_FILE names docker-compose.override.yml instead. Name them in COMPOSE_FILE too, or move what they hold into docker-compose.override.yml.",
      },
    ]);
  });

  test("one override, read whether COMPOSE_FILE is set or not: nothing to say", () => {
    const isFile = (name) => {
      return name === "docker-compose.override.yml";
    };

    expect(overrideFindings(composeFilesOf({}, isFile))).toEqual([]);
    expect(
      overrideFindings(composeFilesOf({ COMPOSE_FILE: LOW_RAM }, isFile)),
    ).toEqual([]);
    expect(overrideFindings(composeFilesOf({}, () => false))).toEqual([]);
  });
});

describeWithCompose("rendered by Docker Compose", () => {
  /*
   * The stack in a scratch folder: the compose files, config.env from the
   * template with `extra` after it, and an override that sets a variable of
   * the app's. Renders `docker compose config --format json` through the
   * loader (`throughLoader`), or with Compose alone.
   */
  function render(extra, viaLoader) {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-render-"),
    );

    try {
      for (const file of [
        "docker-compose.yml",
        "docker-compose.base.yml",
        "docker-compose.low-ram.yml",
      ]) {
        fs.copyFileSync(path.join(REPO_ROOT, file), path.join(directory, file));
      }
      fs.writeFileSync(
        path.join(directory, "config.env"),
        `${TEMPLATE}\n${extra}\n`,
      );
      fs.writeFileSync(
        path.join(directory, "docker-compose.override.yml"),
        'services:\n  app:\n    environment:\n      OVERRIDE_PROBE: "from the override"\n',
      );

      const env = { PATH: process.env.PATH, HOME: process.env.HOME || "" };
      const command = ["compose", "config", "--format", "json"];
      const result = viaLoader
        ? spawnSync("sh", [LOADER, "docker", ...command], {
            cwd: directory,
            env: env,
            encoding: "utf8",
            maxBuffer: 64 * 1024 * 1024,
          })
        : spawnSync("docker", command, {
            cwd: directory,
            env: Object.assign(
              {},
              env,
              Object.fromEntries(readSettings(`${TEMPLATE}\n${extra}\n`)),
            ),
            encoding: "utf8",
            maxBuffer: 64 * 1024 * 1024,
          });

      if (result.status !== 0) {
        throw new Error(`docker compose config failed: ${result.stderr}`);
      }

      return { config: JSON.parse(result.stdout), stderr: result.stderr };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  }

  test("with COMPOSE_FILE naming the low-RAM overlay in config.env, the loader renders the override's settings and the overlay's", () => {
    const { config, stderr } = render(`COMPOSE_FILE=${LOW_RAM}`, true);

    expect(config.services.app.environment.OVERRIDE_PROBE).toBe(
      "from the override",
    );
    // The overlay's own: the app's container limit, and no global Runner.
    expect(String(config.services.app.mem_limit)).toBe(
      String(2048 * 1024 * 1024),
    );
    expect(config.services["global-runner"]).toBeUndefined();
    expect(stderr).toContain(
      "docker-compose.override.yml is read too, after the files COMPOSE_FILE names.",
    );
  });

  test("with ONEUPTIME_COMPOSE_OVERLAY=low-ram in config.env, the loader renders the overlay's settings and the override's, unsaid (#12848)", () => {
    const { config, stderr } = render(
      "ONEUPTIME_COMPOSE_OVERLAY=low-ram",
      true,
    );

    expect(config.services.app.environment.OVERRIDE_PROBE).toBe(
      "from the override",
    );
    expect(String(config.services.app.mem_limit)).toBe(
      String(2048 * 1024 * 1024),
    );
    expect(config.services["global-runner"]).toBeUndefined();
    expect(stderr).not.toContain("is read too");
  });

  test("Compose alone drops the override as soon as COMPOSE_FILE names the files: what the loader makes up for", () => {
    const alone = render(`COMPOSE_FILE=${LOW_RAM}`, false).config;
    const plain = render("", false).config;

    expect(alone.services.app.environment.OVERRIDE_PROBE).toBeUndefined();
    expect(plain.services.app.environment.OVERRIDE_PROBE).toBe(
      "from the override",
    );
  });
});

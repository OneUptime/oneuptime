"use strict";

/**
 * Scripts/Install/RunningVersion.js: which release of OneUptime runs here,
 * read from what runs - the app container, OneUptime's /version, or what
 * npm start recorded - never from the checkout, which a `git pull` run by
 * hand may already have moved to the next release (#12882).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  STATE_FILE,
  PREVIOUS_FILE,
  parseVersion,
  compareVersions,
  versionOfContainer,
  containerVersion,
  readRunningVersion,
  recordRunningVersion,
  previousVersion,
} = require("../../Scripts/Install/RunningVersion");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const SCRIPT = path.join(REPO_ROOT, "Scripts", "Install", "RunningVersion.js");

// An app container as `docker inspect` describes it.
function container(version, options) {
  const given = options || {};

  return {
    State: { Running: given.running !== false },
    Config: {
      Env: given.env || [`APP_VERSION=${version}`, "NODE_ENV=production"],
      Labels: given.labels || {},
    },
  };
}

/*
 * A docker stub: `docker compose ps` lists `ids` (or fails), `docker ps`
 * lists `labelled`, and `docker inspect` describes `containers`.
 */
function fakeDocker(state) {
  const calls = [];
  const runCommand = (command, args, options) => {
    calls.push({ command: [command].concat(args).join(" "), env: options.env });

    if (args[0] === "compose" && args[1] === "ps") {
      return state.composeFails
        ? { status: 1, stdout: "", stderr: "no configuration file provided" }
        : { status: 0, stdout: (state.ids || []).join("\n") };
    }

    if (args[0] === "ps") {
      return state.dockerFails
        ? { status: 1, stdout: "" }
        : { status: 0, stdout: (state.labelled || []).join("\n") };
    }

    if (args[0] === "inspect") {
      return state.inspectFails
        ? { status: 1, stdout: "" }
        : { status: 0, stdout: JSON.stringify(state.containers || []) };
    }

    return { status: 1, stdout: "" };
  };

  return { calls: calls, runCommand: runCommand };
}

function scratch(config) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "running-version-"));

  if (config !== undefined) {
    fs.writeFileSync(path.join(directory, "config.env"), config);
  }

  return directory;
}

function inScratch(config, body) {
  const directory = scratch(config);

  return Promise.resolve()
    .then(() => {
      return body(directory);
    })
    .finally(() => {
      fs.rmSync(directory, { recursive: true, force: true });
    });
}

const noServer = () => {
  return Promise.resolve({ error: "ECONNREFUSED" });
};

describe("a release's version", () => {
  test.each([
    ["18.3.0", "18.3.0"],
    ["v18.3.0", "18.3.0"],
    ["enterprise-18.3.0", "18.3.0"],
    [" 14.0.108\n", "14.0.108"],
    ["18.3.1-rc.1", "18.3.1-rc.1"],
  ])("%j reads as %s", (value, version) => {
    expect(parseVersion(value)).toBe(version);
  });

  test.each([
    ["release"],
    ["enterprise-release"],
    ["unknown"],
    [""],
    [null],
    [undefined],
    ["0.1.0"],
    ["18.3"],
    ["18.3.0.1"],
  ])("%j names no release", (value) => {
    expect(parseVersion(value)).toBeNull();
  });

  test("versions sort by their numbers", () => {
    expect(
      ["18.3.0", "9.0.0", "18.10.0", "14.0.108", "14.0.9"].sort(
        compareVersions,
      ),
    ).toEqual(["9.0.0", "14.0.9", "14.0.108", "18.3.0", "18.10.0"]);
  });
});

describe("the app container", () => {
  test("says its release in APP_VERSION, which the image sets", () => {
    expect(versionOfContainer(container("18.3.0"))).toBe("18.3.0");
  });

  test("or in the image's version label, never in its tag", () => {
    expect(
      versionOfContainer(
        container(null, {
          env: ["APP_VERSION="],
          labels: { "org.opencontainers.image.version": "17.3.0" },
        }),
      ),
    ).toBe("17.3.0");
    expect(
      versionOfContainer(
        container(null, {
          env: ["APP_VERSION=unknown"],
          labels: { "com.docker.compose.image": "oneuptime/app:release" },
        }),
      ),
    ).toBeNull();
  });

  test("is found with docker compose ps in this folder, with config.env's settings, then inspected", () => {
    return inScratch(
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\nCOMPOSE_PROFILES=worker\n",
      async (directory) => {
        const docker = fakeDocker({
          ids: ["0123456789ab"],
          containers: [container("18.3.0")],
        });
        const found = await readRunningVersion({
          cwd: directory,
          env: { PATH: "/usr/bin" },
          runCommand: docker.runCommand,
          request: noServer,
        });

        expect(found).toEqual({
          version: "18.3.0",
          source: "container",
          answered: true,
          containers: 1,
        });
        expect(
          docker.calls.map((call) => {
            return call.command;
          }),
        ).toEqual([
          "docker compose ps --all --quiet app",
          "docker inspect 0123456789ab",
        ]);
        expect(docker.calls[0].env).toMatchObject({
          PATH: "/usr/bin",
          COMPOSE_FILE: "docker-compose.yml:docker-compose.scale.yml",
          COMPOSE_PROFILES: "worker",
        });
      },
    );
  });

  test("with docker-compose.override.yml beside a COMPOSE_FILE that leaves it out, Compose is asked with it last, as npm start hands it (#12841)", () => {
    return inScratch(
      "COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml\n",
      async (directory) => {
        fs.writeFileSync(
          path.join(directory, "docker-compose.override.yml"),
          "services: {}\n",
        );
        const docker = fakeDocker({
          ids: ["0123456789ab"],
          containers: [container("18.3.0")],
        });

        await readRunningVersion({
          cwd: directory,
          env: { PATH: "/usr/bin" },
          runCommand: docker.runCommand,
          request: noServer,
        });

        expect(docker.calls[0].env.COMPOSE_FILE).toBe(
          "docker-compose.yml:docker-compose.low-ram.yml:docker-compose.override.yml",
        );
      },
    );
  });

  test("a running container counts over a stopped one, and the oldest release of those running", () => {
    const docker = fakeDocker({
      ids: ["aaaaaaaaaaaa", "bbbbbbbbbbbb", "cccccccccccc"],
      containers: [
        container("14.0.108", { running: false }),
        container("18.3.0"),
        container("18.2.1"),
      ],
    });

    expect(
      containerVersion({
        cwd: "/srv/oneuptime",
        runCommand: docker.runCommand,
      }),
    ).toEqual({ answered: true, containers: 3, version: "18.2.1" });
  });

  test("a stopped container counts when none runs: its database is at that release", () => {
    const docker = fakeDocker({
      ids: ["aaaaaaaaaaaa"],
      containers: [container("17.3.0", { running: false })],
    });

    expect(
      containerVersion({ cwd: "/srv/oneuptime", runCommand: docker.runCommand })
        .version,
    ).toBe("17.3.0");
  });

  test("when Compose cannot read this checkout's files, the label Compose gives this folder's containers finds it", () => {
    const docker = fakeDocker({
      composeFails: true,
      labelled: ["0123456789ab"],
      containers: [container("14.0.108")],
    });

    expect(
      containerVersion({
        cwd: "/srv/oneuptime",
        runCommand: docker.runCommand,
      }),
    ).toEqual({ answered: true, containers: 1, version: "14.0.108" });
    expect(docker.calls[1].command).toBe(
      "docker ps --all --quiet --filter label=com.docker.compose.project.working_dir=/srv/oneuptime --filter label=com.docker.compose.service=app",
    );
  });

  test("no container: Docker answered, and nothing runs", () => {
    expect(
      containerVersion({
        cwd: "/srv/oneuptime",
        runCommand: fakeDocker({ ids: [] }).runCommand,
      }),
    ).toEqual({ answered: true, containers: 0, version: null });
  });

  test("Docker not answering is told apart from nothing running", () => {
    expect(
      containerVersion({
        cwd: "/srv/oneuptime",
        runCommand: fakeDocker({ composeFails: true, dockerFails: true })
          .runCommand,
      }),
    ).toEqual({ answered: false, containers: 0, version: null });
    expect(
      containerVersion({
        cwd: "/srv/oneuptime",
        runCommand: fakeDocker({ ids: ["0123456789ab"], inspectFails: true })
          .runCommand,
      }),
    ).toEqual({ answered: false, containers: 0, version: null });
  });
});

describe("the release that runs here", () => {
  test("without a container, OneUptime's /version is asked, where ONEUPTIME_HTTP_PORT publishes the ingress", () => {
    return inScratch(
      "ONEUPTIME_HTTP_PORT=127.0.0.1:8080\n",
      async (directory) => {
        const asked = [];
        const found = await readRunningVersion({
          cwd: directory,
          env: {},
          runCommand: fakeDocker({ ids: [] }).runCommand,
          request: (url, options) => {
            asked.push([url, options.headers.Host]);
            return Promise.resolve({
              status: 200,
              json: { version: "17.3.0", commit: "abc" },
            });
          },
        });

        expect(found).toMatchObject({ version: "17.3.0", source: "server" });
        expect(asked).toEqual([
          ["http://127.0.0.1:8080/version", "localhost:8080"],
        ]);
      },
    );
  });

  test("then what npm start recorded, after npm run down removed the containers", () => {
    return inScratch("", async (directory) => {
      fs.mkdirSync(path.join(directory, ".oneuptime"));
      fs.writeFileSync(path.join(directory, STATE_FILE), "16.0.0\n");

      const found = await readRunningVersion({
        cwd: directory,
        env: {},
        runCommand: fakeDocker({ ids: [] }).runCommand,
        request: () => {
          return Promise.resolve({ status: 200, json: { version: "unknown" } });
        },
      });

      expect(found).toMatchObject({ version: "16.0.0", source: "recorded" });
    });
  });

  test("the container comes first: neither the server nor the record is read", () => {
    return inScratch("", async (directory) => {
      fs.mkdirSync(path.join(directory, ".oneuptime"));
      fs.writeFileSync(path.join(directory, STATE_FILE), "16.0.0\n");

      const found = await readRunningVersion({
        cwd: directory,
        env: {},
        runCommand: fakeDocker({
          ids: ["0123456789ab"],
          containers: [container("18.3.0")],
        }).runCommand,
        request: () => {
          throw new Error("the server is not asked");
        },
      });

      expect(found.version).toBe("18.3.0");
    });
  });

  test("nothing says: no version, and whether Docker could be asked", () => {
    return inScratch(undefined, async (directory) => {
      expect(
        await readRunningVersion({
          cwd: directory,
          env: {},
          runCommand: fakeDocker({ composeFails: true, dockerFails: true })
            .runCommand,
          request: noServer,
        }),
      ).toEqual({
        version: null,
        source: null,
        answered: false,
        containers: 0,
      });
    });
  });

  test("never reads the checkout's package.json", () => {
    expect(fs.readFileSync(SCRIPT, "utf8")).not.toMatch(/["'`/]package\.json/);
  });
});

describe("what npm start records", () => {
  test("the release the app container runs, in .oneuptime/running-version", () => {
    return inScratch("", (directory) => {
      expect(
        recordRunningVersion({
          cwd: directory,
          env: {},
          runCommand: fakeDocker({
            ids: ["0123456789ab"],
            containers: [container("18.3.0")],
          }).runCommand,
        }),
      ).toBe("18.3.0");
      expect(
        fs.readFileSync(
          path.join(directory, ".oneuptime", "running-version"),
          "utf8",
        ),
      ).toBe("18.3.0\n");
    });
  });

  test("a build without a version removes the record, which no longer says what ran last", () => {
    return inScratch("", (directory) => {
      fs.mkdirSync(path.join(directory, ".oneuptime"));
      fs.writeFileSync(path.join(directory, STATE_FILE), "16.0.0\n");

      recordRunningVersion({
        cwd: directory,
        env: {},
        runCommand: fakeDocker({
          ids: ["0123456789ab"],
          containers: [container(null, { env: ["APP_VERSION="] })],
        }).runCommand,
      });

      expect(fs.existsSync(path.join(directory, STATE_FILE))).toBe(false);
    });
  });

  test("Docker not answering leaves the record as it was", () => {
    return inScratch("", (directory) => {
      fs.mkdirSync(path.join(directory, ".oneuptime"));
      fs.writeFileSync(path.join(directory, STATE_FILE), "16.0.0\n");

      recordRunningVersion({
        cwd: directory,
        env: {},
        runCommand: fakeDocker({ composeFails: true, dockerFails: true })
          .runCommand,
      });

      expect(fs.readFileSync(path.join(directory, STATE_FILE), "utf8")).toBe(
        "16.0.0\n",
      );
    });
  });

  test("a start of another release records the one before it in .oneuptime/previous-version, which npm run rollback goes back to (#12887)", () => {
    return inScratch("", (directory) => {
      const runs = (version) => {
        return fakeDocker({
          ids: ["0123456789ab"],
          containers: [container(version)],
        }).runCommand;
      };

      fs.mkdirSync(path.join(directory, ".oneuptime"));
      fs.writeFileSync(path.join(directory, STATE_FILE), "17.3.0\n");

      recordRunningVersion({
        cwd: directory,
        env: {},
        runCommand: runs("18.3.0"),
      });

      expect(fs.readFileSync(path.join(directory, PREVIOUS_FILE), "utf8")).toBe(
        "17.3.0\n",
      );
      expect(previousVersion(directory)).toBe("17.3.0");

      // Started again on the same release: the one before stays.
      recordRunningVersion({
        cwd: directory,
        env: {},
        runCommand: runs("18.3.0"),
      });

      expect(previousVersion(directory)).toBe("17.3.0");

      // Gone back: the one before is the newer release.
      recordRunningVersion({
        cwd: directory,
        env: {},
        runCommand: runs("17.3.0"),
      });

      expect(previousVersion(directory)).toBe("18.3.0");
      expect(fs.readFileSync(path.join(directory, STATE_FILE), "utf8")).toBe(
        "17.3.0\n",
      );
    });
  });

  test("the first record names no release before it, and a build without a version leaves the one before as it was", () => {
    return inScratch("", (directory) => {
      recordRunningVersion({
        cwd: directory,
        env: {},
        runCommand: fakeDocker({
          ids: ["0123456789ab"],
          containers: [container("18.3.0")],
        }).runCommand,
      });

      expect(fs.existsSync(path.join(directory, PREVIOUS_FILE))).toBe(false);
      expect(previousVersion(directory)).toBe(null);

      fs.writeFileSync(path.join(directory, PREVIOUS_FILE), "17.3.0\n");
      recordRunningVersion({
        cwd: directory,
        env: {},
        runCommand: fakeDocker({
          ids: ["0123456789ab"],
          containers: [container(null, { env: ["APP_VERSION="] })],
        }).runCommand,
      });

      expect(fs.existsSync(path.join(directory, STATE_FILE))).toBe(false);
      expect(previousVersion(directory)).toBe("17.3.0");
    });
  });

  test("npm start records it once Compose has started the app, before the status check, and git leaves the record alone", () => {
    const steps = ROOT_PACKAGE.scripts.start.split(" && ");
    const up = steps.findIndex((step) => {
      return step.startsWith(
        "sh ./Scripts/Install/DoctorOnFailure.sh sh ./Scripts/Install/WithConfig.sh sh ./Scripts/Install/StartBeside.sh docker compose up ",
      );
    });

    expect(steps[up + 1]).toBe(
      "node ./Scripts/Install/RunningVersion.js --record",
    );
    expect(steps[up + 2]).toBe(
      "sh ./Scripts/Install/DoctorOnFailure.sh npm run status-check",
    );
    expect(
      fs.readFileSync(path.join(REPO_ROOT, ".gitignore"), "utf8").split("\n"),
    ).toContain("/.oneuptime/");
  });

  test("as npm start's step it prints nothing and never fails the start, even without Docker", () => {
    return inScratch("", (directory) => {
      const result = spawnSync(process.execPath, [SCRIPT, "--record"], {
        cwd: directory,
        env: Object.assign({}, process.env, { PATH: directory }),
        encoding: "utf8",
      });

      expect(result).toMatchObject({ status: 0, stdout: "", stderr: "" });
      expect(fs.existsSync(path.join(directory, STATE_FILE))).toBe(false);
    });
  });
});

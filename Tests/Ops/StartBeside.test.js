"use strict";

/**
 * Scripts/Install/StartBeside.sh, which npm start and the oneuptime program
 * start OneUptime with: a new release starts beside the one that serves, and
 * takes over once it is ready, so that OneUptime goes on answering during an
 * update (#20787).
 *
 * The tests run the script itself on a server that is a stand-in
 * (Utils/FakeDockerServer.js), and look at who would have answered a visitor
 * of the status page after each of its commands. The release workflow updates
 * a real server.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  configExampleSettings,
  hasDockerCompose,
  readCompose,
} = require("./Utils/ComposePorts");
const { makeServer, Server } = require("./Utils/FakeDockerServer");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.join(REPO_ROOT, "Scripts", "Install", "StartBeside.sh");
const UP = ["docker", "compose", "up", "--remove-orphans", "-d"];
// How it ends where the doctor of npm start has nothing to add (DoctorOnFailure.sh).
const SAID_AND_SERVED = 75;

const OLD = "oneuptime-app-1 (old-app)";
// The container for the time being: called "app" while it serves, and before it goes.
const NEXT = "app (new-app)";
const NEXT_GOES = "oneuptime-app-next (new-app)";
const NEW = "oneuptime-app-1 (new-app)";

// What docker compose up alone leaves of an update.
const UPDATED = [
  "oneuptime-app-1 new-app running",
  "oneuptime-clickhouse-1 clickhouse running",
  "oneuptime-ingress-1 new-ingress running",
  "oneuptime-postgres-1 postgres running",
  "oneuptime-probe-1-1 new-probe running",
];

let directory;

beforeEach(() => {
  directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-beside-"));
});

afterEach(() => {
  fs.rmSync(directory, { recursive: true, force: true });
});

// Runs `command` on a server of makeServer()'s, and reads what became of the server.
function run(command, { facts, change, env } = {}) {
  const before = makeServer(directory, { facts, change });
  const { status, stdout, stderr } = spawnSync(
    "sh",
    ["-c", 'echo $$ > pid && exec "$@"', "sh", ...command],
    {
      cwd: directory,
      encoding: "utf8",
      env: Object.assign(
        { PATH: `${path.join(directory, "bin")}:${process.env.PATH}` },
        env,
      ),
    },
  );
  const after = new Server(directory);

  return {
    status,
    stdout,
    stderr,
    before,
    after,
    containers: after.containers
      .map(({ name, image, state }) => {
        return `${name} ${image} ${state}`;
      })
      .sort(),
    // The commands that change something.
    commands: after.events
      .map((event) => {
        return event.command;
      })
      .filter((line) => {
        return !/^docker (inspect|image|container|exec|logs|compose (ps|config)) /.test(
          line,
        );
      }),
    // Who answered after each command, each change once.
    answering: after.events
      .map((event) => {
        return event.answering.join(" and ") || "nobody";
      })
      .filter((who, index, all) => {
        return who !== all[index - 1];
      }),
  };
}

function start(options = {}) {
  return run(["sh", SCRIPT, ...(options.command || UP)], options);
}

// What the command changed when the script ran it alone.
function expectOnly(result, command = UP) {
  expect(result.commands).toEqual([command.join(" ")]);
}

function release(behaviour) {
  return { facts: { releases: { "new-app": behaviour } } };
}

// An update that replaces ClickHouse's container too, with how the new one behaves.
function withNewClickHouse(behaviour) {
  return {
    facts: { releases: { "new-clickhouse": behaviour } },
    change: (server) => {
      server.images["clickhouse:26"] = "new-clickhouse";
    },
  };
}

describe("an update, while the release before serves", () => {
  test("by docker compose up alone, nobody is answered until the new app is ready", () => {
    const { after, containers } = run(UP, release({ readyAfter: 20 }));

    expect(after.gaps).toEqual([22]);
    expect(containers).toEqual(UPDATED);
  });

  test("by the script, nobody is answered while the ingress is replaced alone, and the containers are the same in the end", () => {
    const { status, stderr, answering, after, containers } = start(
      release({ readyAfter: 20 }),
    );

    expect({ status, stderr }).toEqual({ status: 0, stderr: "" });
    expect(answering).toEqual([
      OLD,
      `${OLD} and ${NEXT}`,
      NEXT,
      NEXT_GOES,
      NEW,
    ]);
    expect(after.gaps).toEqual([2]);
    expect(after.askedInVain).toEqual([]);
    expect(containers).toEqual(UPDATED);
  });

  test("the ingress is replaced on its own once the new app is ready, and only then does the old one stop", () => {
    const { commands, before } = start();
    const waited = "sleep 1";

    expect(
      commands.filter((command) => {
        return command !== waited;
      }),
    ).toEqual([
      "docker compose up -d clickhouse postgres",
      // Whether a second app can be made.
      "docker compose run --rm -T --no-deps app --version",
      "docker compose run --rm -T --no-deps -e ONEUPTIME_ALLOW_MAJOR_SKIP app migrate",
      "docker compose run -d -T --no-deps --name oneuptime-app-next app",
      "docker update --restart on-failure:3 oneuptime-app-next",
      // The ingress asks Docker for "app", and so finds it from now on.
      "docker rename oneuptime-app-next app",
      "docker compose up -d --no-deps --timeout 1 ingress",
      `docker stop ${before.usual("app").id}`,
      "docker compose up -d app",
      "docker compose up -d --timeout 1 ingress",
      "docker compose up --remove-orphans -d",
      // It serves until the ingress has noticed that it is called so no more.
      "docker rename app oneuptime-app-next",
      "sleep 11",
      "docker stop oneuptime-app-next",
      "docker rm oneuptime-app-next",
    ]);
    expect(commands.slice(5, 8)).toEqual([waited, waited, waited]);
  });

  test.each([
    [2.02, [2]],
    [2.17, [2]],
    // These make an ingress they started without its dependencies once more.
    [2.2, [2, 2]],
    [2.27, [2, 2]],
    [2.32, [2]],
  ])("Compose %f does it too", (compose, gaps) => {
    const { status, answering, after, containers } = start({
      facts: { compose },
    });

    expect({ status, gaps: after.gaps }).toEqual({ status: 0, gaps });
    expect(answering).not.toContain("nobody");
    expect(containers).toEqual(UPDATED);
  });

  test.each([2.06, 2.09])(
    "Compose %f makes the new ingress and does not start it, so Docker does",
    (compose) => {
      const { status, after, commands, containers } = start({
        facts: { compose },
      });
      const made = commands.indexOf(
        "docker compose up -d --no-deps --timeout 1 ingress",
      );

      expect(commands[made + 1]).toMatch(/^docker start ingress-\d+$/);
      expect({ status, gaps: after.gaps }).toEqual({ status: 0, gaps: [2] });
      expect(containers).toEqual(UPDATED);
    },
  );

  test("an ingress that stays is given time to ask the new app before the old one stops", () => {
    const { status, answering, after } = start({
      change: (server) => {
        server.images["oneuptime/nginx:release"] = "old-ingress";
      },
    });

    expect({ status, gaps: after.gaps }).toEqual({ status: 0, gaps: [] });
    expect(answering).not.toContain("nobody");
  });

  test("where another container of the server is called app, it has the name as an alias, which it cannot give back", () => {
    const { status, stderr, commands, after, containers } = start({
      facts: { others: ["app"] },
    });

    expect({ status, stderr }).toEqual({ status: 0, stderr: "" });
    expect(commands).toContain(
      "docker compose run -d -T --no-deps --use-aliases --name oneuptime-app-next app",
    );
    expect(commands.join()).not.toContain("docker rename");
    // nginx leaves the app's own container alone for ten seconds after it was ready.
    expect(commands.slice(-3)).toEqual([
      "sleep 11",
      "docker stop oneuptime-app-next",
      "docker rm oneuptime-app-next",
    ]);
    expect(after).toMatchObject({
      gaps: [2],
      askedInVain: ["oneuptime-app-next"],
    });
    expect(containers).toEqual(UPDATED);
  });

  // Docker calls an app unhealthy that is not ready after 20 minutes.
  test("migrations that take half an hour are waited for, while the release before serves", () => {
    const { status, answering, after } = start({
      facts: { migrations: { take: 1800 } },
    });

    expect({ status, gaps: after.gaps }).toEqual({ status: 0, gaps: [2] });
    expect(answering[0]).toBe(OLD);
  });

  /*
   * Compose is done with a database once its container runs. In the release run
   * of 19.0.0 the migrations asked for ClickHouse 1.7 seconds after that, got
   * "Connection refused", and the update from 18.7.6 ended there.
   */
  test("a database that is replaced too is waited for until it answers, before the migrations run", () => {
    const { status, stdout, stderr, answering, after, containers } = start(
      withNewClickHouse({ readyAfter: 12 }),
    );

    expect({ status, stderr }).toEqual({ status: 0, stderr: "" });
    expect(stdout).not.toContain("still starting");
    expect(answering[0]).toBe(OLD);
    expect(after.gaps).toEqual([2]);
    expect(containers).toEqual(
      UPDATED.map((line) => {
        return line.replace(" clickhouse ", " new-clickhouse ");
      }),
    );
  });

  // Docker calls ClickHouse unhealthy after 65 seconds; a large one reads its data for longer.
  test("a large database is waited for beyond its health check, with a word at 30 seconds and then after twice the time", () => {
    const { status, stdout, after } = start(
      withNewClickHouse({ readyAfter: 130, unhealthyAfter: 65 }),
    );

    expect({ status, gaps: after.gaps }).toEqual({ status: 0, gaps: [2] });
    expect(
      stdout.match(
        /^oneuptime-clickhouse-1 is still starting, after \d+ seconds\. .*docker logs --follow oneuptime-clickhouse-1$/gm,
      ),
    ).toHaveLength(3);
  });

  test("a release that takes long to start is waited for, with a word at 30 seconds and then after twice the time", () => {
    const { status, stdout, after } = start(release({ readyAfter: 65 }));

    expect({ status, gaps: after.gaps }).toEqual({ status: 0, gaps: [2] });
    expect(
      stdout.match(
        /still starting, after \d+ seconds\. .*docker logs --follow oneuptime-app-next/g,
      ),
    ).toHaveLength(2);
  });

  test("images that are not here yet are those of another release", () => {
    const { status, answering } = start({ facts: { isPulled: false } });

    expect(status).toBe(0);
    expect(answering).toContain(NEXT);
  });

  test("a container somebody made with docker compose run is left alone", () => {
    const { containers, after } = start({
      change: (server) => {
        server.start(
          server.create("oneuptime-app-run-1f2e", "app", { isTemporary: true }),
        );
        server.usual("app");
      },
    });

    expect(containers).toContain("oneuptime-app-run-1f2e new-app running");
    expect(
      after.containers.find(({ name }) => {
        return name === "oneuptime-app-run-1f2e";
      }).isToldToStop,
    ).toBeUndefined();
  });
});

describe("a new release that does not get ready", () => {
  test.each([
    [
      "ends each time it is started",
      { ends: 1, log: "ENCRYPTION_SECRET is not the database's" },
      "it ended with exit code 1 each time it was started",
      "ENCRYPTION_SECRET is not the database's",
    ],
    [
      "is unhealthy",
      { readyAfter: 9999, unhealthyAfter: 20, log: "migrating" },
      "its health check fails",
      "migrating",
    ],
  ])(
    "and %s leaves the old one serving, says so and what to do, and fails",
    (_how, behaviour, reason, log) => {
      const { status, stderr, before, after, answering } = start(
        release(behaviour),
      );

      expect(status).toBe(SAID_AND_SERVED);
      expect(stderr).toBe(
        `This release did not get ready in the container oneuptime-app-next: ${reason}. The last lines of its log:
    ${log}
The release that ran before goes on serving. Once that is corrected, run npm start. To go back to that release: npm run rollback
`,
      );
      expect(answering).toEqual([OLD]);
      expect(after.gaps).toEqual([]);
      // Not one container is another than before.
      expect(after.containers).toEqual(before.containers);
    },
  );

  test("one whose container Docker does not rename leaves it serving too", () => {
    const { status, stderr, before, after } = start({
      facts: { cannotRename: "driver failed" },
    });

    expect(status).toBe(SAID_AND_SERVED);
    expect(stderr).toMatch(
      /^driver failed\nThis release did not get ready in the container oneuptime-app-next: Docker did not rename it, as said above\. /,
    );
    expect(after.gaps).toEqual([]);
    expect(after.containers).toEqual(before.containers);
  });

  test.each([
    ["./oneuptime", "./oneuptime start", "./oneuptime rollback"],
    ["oneuptime", "oneuptime update", "oneuptime rollback"],
  ])("run by %s, it names that one's commands", (command, again, back) => {
    const { stderr } = start(
      Object.assign(release({ ends: 1 }), {
        env: { ONEUPTIME_COMMAND: command },
      }),
    );

    expect(stderr).toContain(
      `is corrected, run ${again}. To go back to that release: ${back}\n`,
    );
  });

  test("one that does not run on this server at all is not started, and the old one serves", () => {
    const words = "Unsupported system page size";
    const { status, stderr, before, after, answering, commands } = start({
      facts: { imageFails: words },
    });

    expect({ status, stderr }).toEqual({
      status: SAID_AND_SERVED,
      stderr: `${words}
${words}
This release does not run on this server, as said above, so it was not started. The release that ran before goes on serving. Once that is corrected, run npm start. To go back to that release: npm run rollback
`,
    });
    expect(answering).toEqual([OLD]);
    expect(after.containers).toEqual(before.containers);
    expect(commands.slice(-1)).toEqual([
      "docker run --rm --network none oneuptime/app:release --version",
    ]);
  });

  test("a database it needs that does not start stops the start with Docker's words, before a second app is made", () => {
    const { status, stderr, commands } = start({
      change: (server) => {
        server.images["postgres:17"] = "new-postgres";
        server.cannotStart.postgres = "no space left on device";
      },
    });

    expect({ status, stderr }).toEqual({
      status: 1,
      stderr: "no space left on device\n",
    });
    expect(commands).toEqual(["docker compose up -d clickhouse postgres"]);
  });

  test("migrations that fail keep it from starting, and the old one serves", () => {
    const { status, stderr, before, after, answering, commands } = start({
      facts: {
        migrations: {
          take: 5,
          fail: 'column "color" of relation "Monitor" already exists',
        },
      },
    });

    expect(status).toBe(SAID_AND_SERVED);
    expect(stderr).toBe(`column "color" of relation "Monitor" already exists
They did not finish, as said above, so this release was not started. The release that ran before goes on serving. Once that is corrected, run npm start. To go back to that release: npm run rollback
`);
    expect(answering).toEqual([OLD]);
    expect(after.containers).toEqual(before.containers);
    expect(commands.slice(-1)[0]).toMatch(/ app migrate$/);
  });

  test.each([
    [
      "does not answer within five minutes",
      withNewClickHouse({ readyAfter: 9999, unhealthyAfter: 65 }),
      300,
    ],
    ["ends each time it is started", withNewClickHouse({ ends: 1 }), 4],
    [
      "failed its health check before the start",
      {
        facts: {
          releases: { clickhouse: { readyAfter: 9999, unhealthyAfter: 65 } },
        },
        change: (server) => {
          server.wait(10);
        },
      },
      0,
    ],
  ])(
    "a database that %s is not waited for any longer: the migrations say what is missing, and the old one serves",
    (_how, options, seconds) => {
      const { status, stderr, answering, commands } = start(options);

      expect({ status, stderr }).toEqual({
        status: SAID_AND_SERVED,
        stderr: `clickhouse: Connection refused
They did not finish, as said above, so this release was not started. The release that ran before goes on serving. Once that is corrected, run npm start. To go back to that release: npm run rollback
`,
      });
      expect(answering).toEqual([OLD]);
      expect(
        commands.filter((command) => {
          return command === "sleep 1";
        }),
      ).toHaveLength(seconds);
    },
  );

  test.each([
    ["while its migrations run", "docker compose run --rm -T --no-deps -e"],
    ["while it starts", "sleep"],
  ])("a start stopped %s leaves the old one serving", (_when, interruptAt) => {
    const { status, stderr, before, after, answering } = start(
      Object.assign(release({ readyAfter: 60 }), {
        change: (server) => {
          server.interruptAt = interruptAt;
        },
      }),
    );

    expect(status).toBe(130);
    expect(stderr).toBe(
      "Stopped before this release was ready. The one that ran before goes on serving.\n",
    );
    expect(answering).toEqual([OLD]);
    expect(after.containers).toEqual(before.containers);
  });
});

describe("a new release that took over", () => {
  test("serves from the container for the time being when its own cannot start, and the next start finishes", () => {
    const { status, stderr, after, answering } = start({
      change: (server) => {
        server.cannotStart.app = "Bind for 0.0.0.0:1883 failed";
      },
    });

    expect(status).toBe(SAID_AND_SERVED);
    expect(stderr).toBe(`Bind for 0.0.0.0:1883 failed
OneUptime is served from the container app meanwhile. Once the app's own container starts, run npm start to finish.
`);
    expect(answering[answering.length - 1]).toBe(NEXT);

    after.cannotStart = {};
    after.events = [];
    after.gaps = [];
    after.save();
    const finished = spawnSync("sh", [SCRIPT, ...UP], {
      encoding: "utf8",
      env: { PATH: `${path.join(directory, "bin")}:${process.env.PATH}` },
    });
    const { containers, events, gaps } = new Server(directory);

    expect(finished).toMatchObject({ status: 0, stderr: "" });
    expect(gaps).toEqual([]);
    expect(
      containers
        .map(({ name, image, state }) => {
          return `${name} ${image} ${state}`;
        })
        .sort(),
    ).toEqual(UPDATED);
    expect(
      events.filter(({ answering: who }) => {
        return who.length === 0;
      }),
    ).toEqual([]);
  });

  test("goes on serving when the start is stopped then, and says how to finish", () => {
    const { status, stderr, answering } = start({
      change: (server) => {
        server.interruptAt = "docker compose up --remove-orphans";
      },
    });

    expect(status).toBe(130);
    expect(stderr).toBe(
      "Stopped in the middle. OneUptime is served from the container app: run npm start to finish.\n",
    );
    expect(answering).not.toContain("nobody");
  });

  test("the command's own failure is the script's", () => {
    const { status, containers } = start({
      change: (server) => {
        server.commandFails = 17;
      },
    });

    expect(status).toBe(17);
    expect(containers).toEqual(UPDATED);
  });
});

describe("the command runs alone", () => {
  test("when the server has no memory for a second app, which it says before anything changes", () => {
    const result = start({ facts: { freeMemory: 511 } });

    expect(result.stdout).toBe(
      "A second app needs 512 MB of memory for a minute, and this server has 511 MB free. So the release that serves stops before this one starts, and OneUptime does not answer until this one is ready.\n",
    );
    expect(result.status).toBe(0);
    expect(result.containers).toEqual(UPDATED);
    expectOnly(result);
  });

  test("not when it has just enough", () => {
    expect(start({ facts: { freeMemory: 512 } }).answering).toContain(NEXT);
  });

  test("when the server's memory cannot be read", () => {
    const result = start({ facts: { freeMemory: null } });

    expect(result.stdout).toContain(
      "this server has an unknown number of MB free",
    );
    expectOnly(result);
  });

  test.each(["host", "container:4f1c"])(
    "when the app's network is not its own (%s), as a second one would find its port taken",
    (networkMode) => {
      const result = start({ facts: { networkMode } });

      expect(result.stdout).toBe(
        "The app shares the network of the server or of another container, where a second one finds its port taken. So the release that serves stops before this one starts, and OneUptime does not answer until this one is ready.\n",
      );
      expect(result.containers).toEqual(UPDATED);
      expectOnly(result);
    },
  );

  test("when a second app cannot be made, which it says before anything changes", () => {
    const { status, stderr, stdout, containers } = start({
      facts: { runFails: "Address already in use" },
    });

    expect(status).toBe(0);
    expect(stderr).toBe("Address already in use\n");
    expect(stdout).toContain(
      "A second app cannot be started, as said above. So the release that serves stops before this one starts,",
    );
    expect(containers).toEqual(UPDATED);
  });

  test.each([
    [
      "for this release with other settings, as two apps with other settings could write to two databases",
      (server) => {
        server.images["oneuptime/app:release"] = "old-app";
      },
    ],
    [
      "when nothing runs yet",
      (server) => {
        server.containers = [];
      },
    ],
    [
      "when the app does not answer",
      (server) => {
        server.usual("app").startedAt = server.clock;
      },
    ],
    [
      "when the ingress does not run",
      (server) => {
        server.usual("ingress").state = "exited";
      },
    ],
    [
      "when Compose cannot read its files, which it says itself",
      (server) => {
        server.filesAreWrong = true;
      },
    ],
  ])("%s", (_when, change) => {
    const result = start({ change });

    expect(result.stdout).toBe("");
    expectOnly(result);
  });

  test("for services without the app", () => {
    const command = [...UP, "probe-1", "ingress"];

    expectOnly(start({ command }), command);
  });

  test("for anything but docker compose up it says how it is used", () => {
    const { status, stderr, commands } = start({
      command: ["docker", "compose", "down"],
    });

    expect(status).toBe(64);
    expect(stderr).toMatch(/^Usage: sh Scripts\/Install\/StartBeside\.sh /);
    expect(commands).toEqual([]);
  });
});

describe("a container for the time being that an earlier start left", () => {
  // As it is called before it takes over, and while it serves.
  const NAMES = ["oneuptime-app-next", "app"];
  const left = (name) => {
    return (server) => {
      server.start(server.create(name, "app", { isTemporary: true }));
      server.wait(20);
      server.gaps = [];
    };
  };

  test.each(NAMES)(
    "goes before the new one starts, while the app serves (%s)",
    (name) => {
      const { status, after, answering, containers } = start({
        change: left(name),
      });

      expect({ status, gaps: after.gaps }).toEqual({ status: 0, gaps: [2] });
      expect(after.askedInVain).toEqual([]);
      expect(answering).not.toContain("nobody");
      expect(containers).toEqual(UPDATED);
    },
  );

  test.each(NAMES)(
    "is asked until the app is ready again when it is the only one that serves (%s)",
    (name) => {
      const { status, after, answering, containers, commands } = start({
        change: (server) => {
          left(name)(server);
          server.remove(server.usual("app"));
        },
      });

      expect(status).toBe(0);
      expect(commands.slice(0, name === "app" ? 1 : 2)).toEqual(
        name === "app"
          ? ["docker compose up -d app"]
          : [`docker rename ${name} app`, "docker compose up -d app"],
      );
      expect(answering.join()).toContain(NEXT);
      expect(answering[answering.length - 1]).toBe(NEW);
      expect(after.askedInVain).toEqual([]);
      expect(containers).toEqual(UPDATED);
    },
  );
});

test("services by name: with the app alone, the ingress stays as it is", () => {
  const { status, after, answering, containers } = start({
    command: [...UP, "app"],
  });

  expect({ status, gaps: after.gaps }).toEqual({ status: 0, gaps: [] });
  expect(answering).not.toContain("nobody");
  expect(containers).toContain("oneuptime-app-1 new-app running");
  expect(containers).toContain("oneuptime-ingress-1 old-ingress running");
});

(hasDockerCompose() ? test : test.skip)(
  "the app's image and what it needs are read as Docker Compose prints this repository's files",
  () => {
    const app = readCompose("docker-compose.yml").services.app;
    const { stdout } = spawnSync("docker", ["compose", "config", "app"], {
      cwd: REPO_ROOT,
      encoding: "utf8",
      env: Object.assign(
        {},
        process.env,
        Object.fromEntries(configExampleSettings()),
      ),
    });
    const { commands, after } = start({ facts: { config: stdout } });

    expect(commands[0]).toBe(
      `docker compose up -d ${Object.keys(app.depends_on).sort().join(" ")}`,
    );
    expect(
      after.events.map(({ command }) => {
        return command;
      }),
    ).toContain("docker image inspect --format {{.Id}} oneuptime/app:release");
  },
);

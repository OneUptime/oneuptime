"use strict";

/**
 * npm run doctor says when a running container restarted in the last day,
 * and how its last run ended, and when one runs close to its memory limit
 * (#12815), and when OneUptime's services do not all run one release or
 * the image Compose would start them on now (#12822,
 * Scripts/Install/ContainerRuns.js):
 *
 * - a running container whose RestartCount is above 0 and that started in
 *   the last 24 hours: a warning with the count, when it last started and
 *   its last exit code, from Docker's events - a restart policy's restart
 *   clears them from `docker inspect` - and what it printed in the minute
 *   before;
 * - killed for memory (an oom event, or OOMKilled): said, with the setting
 *   that sizes its memory;
 * - a container above 90% of its memory limit (`docker stats`): a warning
 *   with that setting;
 * - OneUptime's own images on different releases, or on another image than
 *   Compose would start them on now: one warning naming each service's
 *   image, release and image ID;
 * - every command may fail: a note then says what could not be read, and
 *   why.
 */

const {
  MEMORY_WARN_PERCENT,
  containerRunFindings,
  eventsOf,
  imageFindings,
  inspectedOf,
  localImagesOf,
  memoryFindings,
  memoryPercentsOf,
  renderedImagesOf,
  restartFindings,
} = require("../../Scripts/Install/ContainerRuns");

const NOW = new Date("2026-12-04T12:00:00.000Z");
const MINUTE = 60 * 1000;
const GIB = 1024 * 1024 * 1024;

const ago = (minutes) => {
  return new Date(NOW.getTime() - minutes * MINUTE).toISOString();
};

// A container as `docker inspect` describes it.
const inspected = (name, data) => {
  const given = data || {};

  return {
    Id: `${name}-id`,
    Name: `/${name}`,
    RestartCount: given.restartCount || 0,
    Image: given.imageId || "sha256:app",
    State: {
      Status: "running",
      StartedAt: given.startedAt || ago(3 * 24 * 60),
      // A restart policy's restart clears them.
      OOMKilled: Boolean(given.oomKilled),
      ExitCode: 0,
    },
    HostConfig: { Memory: given.memoryLimit || 0 },
    Config: {
      Image: given.image || "oneuptime/app:release",
      Labels: {
        "org.opencontainers.image.version": given.version || "18.4.0",
      },
    },
  };
};

// A container as `docker compose ps --format json` lists it.
const listed = (service, name) => {
  return { Service: service, Name: name, State: "running", Health: "" };
};

// Docker's event, as `docker events --format {{json .}}` prints it.
const event = (action, name, minutesAgo, exitCode) => {
  const attributes = { name: name, image: "oneuptime/app:release" };

  if (exitCode !== undefined) {
    attributes.exitCode = String(exitCode);
  }

  const time = NOW.getTime() - minutesAgo * MINUTE;

  return JSON.stringify({
    status: action,
    id: `${name}-id`,
    Type: "container",
    Action: action,
    Actor: { ID: `${name}-id`, Attributes: attributes },
    scope: "local",
    time: Math.floor(time / 1000),
    timeNano: time * 1000000,
  });
};

const heapHint = (service) => {
  return ` Its Node.js heap ran out of memory: raise the heap of ${service}.`;
};

const restartsOf = (data) => {
  return restartFindings(
    Object.assign(
      {
        services: ["app"],
        containers: [listed("app", "oneuptime-app-1")],
        inspected: inspectedOf(JSON.stringify(data.inspected)),
        events: eventsOf((data.events || []).join("\n")),
        linesBefore: () => {
          return data.lines || [];
        },
        settings: new Map(),
        now: NOW,
        composeFile: data.composeFile || "",
        heapHint: heapHint,
      },
      data.extra || {},
    ),
  );
};

describe("what Docker says of each container", () => {
  test("docker inspect: the restarts, when it started, its memory limit and its image", () => {
    expect(
      inspectedOf(
        JSON.stringify([
          inspected("oneuptime-app-1", {
            restartCount: 3,
            startedAt: ago(12),
            memoryLimit: 2 * GIB,
          }),
        ]),
      ),
    ).toEqual([
      {
        name: "oneuptime-app-1",
        id: "oneuptime-app-1-id",
        restartCount: 3,
        startedAt: ago(12),
        oomKilled: false,
        exitCode: 0,
        memoryLimit: 2 * GIB,
        image: "oneuptime/app:release",
        imageId: "sha256:app",
        version: "18.4.0",
        revision: "",
      },
    ]);
    expect(inspectedOf("Error: No such object: x")).toEqual([]);
    expect(inspectedOf("")).toEqual([]);
  });

  test("docker events: each die with its exit code, and each oom", () => {
    expect(
      eventsOf(
        [
          event("oom", "oneuptime-app-1", 13),
          event("die", "oneuptime-app-1", 13, 137),
          "not json",
        ].join("\n"),
      ),
    ).toEqual([
      {
        action: "oom",
        id: "oneuptime-app-1-id",
        name: "oneuptime-app-1",
        exitCode: null,
        timeMs: NOW.getTime() - 13 * MINUTE,
      },
      {
        action: "die",
        id: "oneuptime-app-1-id",
        name: "oneuptime-app-1",
        exitCode: 137,
        timeMs: NOW.getTime() - 13 * MINUTE,
      },
    ]);
  });

  test("docker stats: how much of its limit each uses", () => {
    expect(
      memoryPercentsOf(
        [
          JSON.stringify({ Name: "oneuptime-probe-1-1", MemPerc: "93.52%" }),
          JSON.stringify({ Name: "oneuptime-app-1", MemPerc: "--" }),
          "",
        ].join("\n"),
      ),
    ).toEqual({ "oneuptime-probe-1-1": 93.52 });
  });
});

describe("a running container that restarted in the last day", () => {
  test("killed for memory: the count, when it last started, the exit code, and the setting that sizes it", () => {
    const findings = restartsOf({
      inspected: [
        inspected("oneuptime-app-1", { restartCount: 3, startedAt: ago(12) }),
      ],
      events: [
        event("oom", "oneuptime-app-1", 12.1),
        event("die", "oneuptime-app-1", 12.1, 137),
      ],
      lines: ["Ingesting a batch of 5000 spans"],
    });

    expect(findings).toEqual([
      {
        id: "service-restarted",
        component: "app",
        level: "warn",
        message:
          "The app service restarted 3 times: it last started 12 minutes ago, after it was killed for running out of memory (exit code 137). Its last lines before that:",
        fix: "The server ran out of memory: give it more, or lower APP_NODE_MAX_HEAP_MB in config.env and run npm start. On a small server, turn on the low-RAM profile: set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env, then run npm start.",
        details: ["Ingesting a batch of 5000 spans"],
      },
    ]);
  });

  test("killed for memory while the low-RAM profile runs: it is not offered again", () => {
    const findings = restartsOf({
      inspected: [
        inspected("oneuptime-app-1", { restartCount: 1, startedAt: ago(12) }),
      ],
      events: [
        event("oom", "oneuptime-app-1", 12.1),
        event("die", "oneuptime-app-1", 12.1, 137),
      ],
      composeFile: "docker-compose.yml:docker-compose.low-ram.yml",
    });

    expect(findings[0].fix).toBe(
      "The server ran out of memory: give it more, or lower APP_NODE_MAX_HEAP_MB in config.env and run npm start.",
    );
  });

  test("a container with a limit of its own names the setting of that limit", () => {
    const findings = restartsOf({
      inspected: [
        inspected("oneuptime-probe-1-1", {
          restartCount: 1,
          startedAt: ago(90),
          memoryLimit: 2 * GIB,
          oomKilled: true,
        }),
      ],
      extra: {
        services: ["probe-1"],
        containers: [listed("probe-1", "oneuptime-probe-1-1")],
      },
    });

    expect(findings.map((entry) => [entry.message, entry.fix])).toEqual([
      [
        "The probe-1 service restarted 1 time: it last started 1 hour ago, after it was killed for running out of memory (exit code 137).",
        "Its container may use 2 GiB: raise GLOBAL_PROBE_1_MEMORY_LIMIT in config.env, then run npm start.",
      ],
    ]);
  });

  // npm scripts add the overlay to COMPOSE_FILE while config.env names it (ComposeFiles.composeEnvOf).
  const underLowRamProfile = (settings) => {
    return restartsOf({
      inspected: [
        inspected("oneuptime-app-1", {
          restartCount: 2,
          startedAt: ago(30),
          memoryLimit: 2 * GIB,
        }),
      ],
      events: [
        event("oom", "oneuptime-app-1", 30),
        event("die", "oneuptime-app-1", 30, 137),
      ],
      composeFile: "docker-compose.yml:docker-compose.low-ram.yml",
      extra: { settings: new Map(settings) },
    });
  };

  test("under the low-RAM profile, its limit is the profile's, turned off in config.env as it was turned on", () => {
    expect(
      underLowRamProfile([
        ["ONEUPTIME_COMPOSE_OVERLAY", "low-ram"],
        ["SERVER_PRODUCTS", "monitoring-and-status-pages"],
      ])[0].fix,
    ).toBe(
      "The low-RAM profile (docker-compose.low-ram.yml) holds its container to 2 GiB. On a server with more memory, set ONEUPTIME_COMPOSE_OVERLAY=none, and SERVER_PRODUCTS to the products you want, in config.env, then run npm start.",
    );
  });

  test("under the low-RAM profile config.env names in COMPOSE_FILE, as the guide used to say, it is taken out of COMPOSE_FILE", () => {
    expect(
      underLowRamProfile([
        ["COMPOSE_FILE", "docker-compose.yml:docker-compose.low-ram.yml"],
      ])[0].fix,
    ).toBe(
      "The low-RAM profile (docker-compose.low-ram.yml) holds its container to 2 GiB. On a server with more memory, take docker-compose.low-ram.yml out of COMPOSE_FILE in config.env, then run npm start.",
    );
  });

  test("its last run's exit code, when it was not killed for memory", () => {
    const findings = restartsOf({
      inspected: [
        inspected("oneuptime-app-1", { restartCount: 4, startedAt: ago(200) }),
      ],
      events: [
        event("die", "oneuptime-app-1", 500, 1),
        event("die", "oneuptime-app-1", 200, 2),
      ],
    });

    expect(findings.map((entry) => [entry.message, entry.fix])).toEqual([
      [
        "The app service restarted 4 times: it last started 3 hours ago, after its last run ended with exit code 2.",
        "Read the lines above. For more, run npm run logs --services=app.",
      ],
    ]);
  });

  test("a Node.js heap that ran out says so, with what to raise", () => {
    const findings = restartsOf({
      inspected: [
        inspected("oneuptime-app-1", { restartCount: 1, startedAt: ago(5) }),
      ],
      events: [event("die", "oneuptime-app-1", 5, 134)],
      lines: [
        "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory",
      ],
    });

    expect(findings[0].message).toBe(
      "The app service restarted 1 time: it last started 5 minutes ago, after its Node.js heap ran out of memory (exit code 134). Its last lines before that:",
    );
    expect(findings[0].fix).toBe(
      "Read the lines above. For more, run npm run logs --services=app. Its Node.js heap ran out of memory: raise the heap of app.",
    );
  });

  test("with Docker's events gone, the restarts are still said", () => {
    expect(
      restartsOf({
        inspected: [
          inspected("oneuptime-app-1", { restartCount: 2, startedAt: ago(45) }),
        ],
      }).map((entry) => {
        return entry.message;
      }),
    ).toEqual([
      "The app service restarted 2 times: it last started 45 minutes ago.",
    ]);
  });

  test("a container that never restarted, or last restarted more than a day ago, is no finding", () => {
    expect(
      restartsOf({
        inspected: [
          inspected("oneuptime-app-1", { restartCount: 0, startedAt: ago(5) }),
        ],
      }),
    ).toEqual([]);
    expect(
      restartsOf({
        inspected: [
          inspected("oneuptime-app-1", {
            restartCount: 7,
            startedAt: ago(25 * 60),
          }),
        ],
      }),
    ).toEqual([]);
  });
});

describe("a container close to its memory limit", () => {
  const memoryOf = (percent, limit) => {
    return memoryFindings({
      services: ["probe-1"],
      containers: [listed("probe-1", "oneuptime-probe-1-1")],
      inspected: inspectedOf(
        JSON.stringify([
          inspected("oneuptime-probe-1-1", { memoryLimit: limit }),
        ]),
      ),
      percents: { "oneuptime-probe-1-1": percent },
      composeFile: "",
    });
  };

  test(`above ${MEMORY_WARN_PERCENT}% of its limit: a warning with the setting that sizes it`, () => {
    expect(memoryOf(93.52, 2 * GIB)).toEqual([
      {
        id: "service-memory-near-limit",
        component: "probe-1",
        level: "warn",
        message:
          "The probe-1 service uses 94% of its 2 GiB memory limit, so it is close to being killed for memory.",
        fix: "Its container may use 2 GiB: raise GLOBAL_PROBE_1_MEMORY_LIMIT in config.env, then run npm start.",
        details: [],
      },
    ]);
  });

  test("at or below it, or with no limit, nothing", () => {
    expect(memoryOf(90, 2 * GIB)).toEqual([]);
    expect(memoryOf(99, 0)).toEqual([]);
  });
});

describe("asked of Docker", () => {
  const answered = (stdout) => {
    return { status: 0, stdout: JSON.stringify(stdout), stderr: "" };
  };

  /*
   * A fake docker: what each command answers, and every call. Compose
   * renders each service on the image it runs, and Docker holds that image
   * (#12822), unless a test says otherwise.
   */
  const fakeDocker = (given) => {
    const calls = [];
    const answers = Object.assign(
      {
        compose: answered({
          services: {
            app: { image: "oneuptime/app:release" },
            "probe-1": { image: "oneuptime/app:release" },
          },
        }),
        image: answered([
          {
            Id: "sha256:app",
            RepoTags: ["oneuptime/app:release"],
            Config: { Env: ["APP_VERSION=18.4.0"] },
          },
        ]),
      },
      given,
    );

    return {
      calls: calls,
      runCommand: (command, args) => {
        calls.push(args.slice(0, 2).join(" "));
        const answer = answers[args[0]];

        if (answer === undefined) {
          return { status: 1, stdout: "", stderr: `unexpected ${args[0]}` };
        }

        return typeof answer === "function" ? answer(args) : answer;
      },
    };
  };

  const run = (docker, containers) => {
    return containerRunFindings({
      runCommand: docker.runCommand,
      services: ["app", "probe-1"],
      containers: containers || [
        listed("app", "oneuptime-app-1"),
        listed("probe-1", "oneuptime-probe-1-1"),
      ],
      settings: new Map(),
      now: NOW,
      composeFile: "",
      heapHint: heapHint,
      linesOf: (output) => {
        return output.split("\n").filter(Boolean);
      },
    });
  };

  test("one docker inspect for every running container, then the events, the lines before the restart and the memory", () => {
    const docker = fakeDocker({
      inspect: (args) => {
        expect(args.slice(1)).toEqual([
          "oneuptime-app-1",
          "oneuptime-probe-1-1",
        ]);

        return {
          status: 0,
          stdout: JSON.stringify([
            inspected("oneuptime-app-1", {
              restartCount: 3,
              startedAt: ago(12),
            }),
            inspected("oneuptime-probe-1-1", { memoryLimit: 2 * GIB }),
          ]),
          stderr: "",
        };
      },
      events: (args) => {
        expect(args).toEqual(
          expect.arrayContaining([
            "--filter",
            "container=oneuptime-app-1",
            "event=die",
            "event=oom",
          ]),
        );
        expect(args).not.toContain("container=oneuptime-probe-1-1");

        return {
          status: 0,
          stdout: [
            event("oom", "oneuptime-app-1", 12),
            event("die", "oneuptime-app-1", 12, 137),
          ].join("\n"),
          stderr: "",
        };
      },
      logs: (args) => {
        expect(args).toEqual([
          "logs",
          "--since",
          ago(13),
          "--until",
          ago(12),
          "--tail",
          "200",
          "oneuptime-app-1",
        ]);

        return {
          status: 0,
          stdout: "Ingesting\n",
          stderr: "<--- Last few GCs --->\n",
        };
      },
      stats: (args) => {
        expect(args.slice(-1)).toEqual(["oneuptime-probe-1-1"]);

        return {
          status: 0,
          stdout: JSON.stringify({
            Name: "oneuptime-probe-1-1",
            MemPerc: "95.00%",
          }),
          stderr: "",
        };
      },
    });

    expect(
      run(docker).map((entry) => {
        return [entry.message, entry.details];
      }),
    ).toEqual([
      [
        "The app service restarted 3 times: it last started 12 minutes ago, after it was killed for running out of memory (exit code 137). Its last lines before that:",
        ["Ingesting", "<--- Last few GCs --->"],
      ],
      [
        "The probe-1 service uses 95% of its 2 GiB memory limit, so it is close to being killed for memory.",
        [],
      ],
    ]);
    expect(docker.calls).toEqual([
      "inspect oneuptime-app-1",
      "events --since",
      "logs --since",
      "stats --no-stream",
      "compose config",
      "image inspect",
    ]);
  });

  test("nothing restarted and no limit: one docker inspect, and nothing said", () => {
    const docker = fakeDocker({
      inspect: {
        status: 0,
        stdout: JSON.stringify([
          inspected("oneuptime-app-1"),
          inspected("oneuptime-probe-1-1"),
        ]),
        stderr: "",
      },
    });

    expect(run(docker)).toEqual([]);
    expect(docker.calls).toEqual([
      "inspect oneuptime-app-1",
      "compose config",
      "image inspect",
    ]);
  });

  test("Docker that does not answer docker inspect or docker stats: a note says what could not be read and why, never an error, and never a quiet doctor", () => {
    expect(
      run(
        fakeDocker({
          inspect: {
            status: 1,
            stdout: "",
            stderr:
              "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n",
          },
        }),
      ),
    ).toEqual([
      {
        id: "container-runs-unchecked",
        level: "note",
        message:
          "Whether a service restarted, runs close to its memory limit, or runs another release, could not be read (docker inspect: Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?).",
        fix: null,
        details: [],
      },
    ]);

    // Events, lines and stats it refuses: the restart is still said, without them.
    const restartedOnly = fakeDocker({
      inspect: {
        status: 0,
        stdout: JSON.stringify([
          inspected("oneuptime-app-1", { restartCount: 1, startedAt: ago(3) }),
          inspected("oneuptime-probe-1-1", { memoryLimit: 2 * GIB }),
        ]),
        stderr: "",
      },
    });

    expect(
      run(restartedOnly).map((entry) => {
        return [entry.level, entry.message];
      }),
    ).toEqual([
      [
        "warn",
        "The app service restarted 1 time: it last started 3 minutes ago.",
      ],
      [
        "note",
        "How close each service runs to its memory limit could not be read (docker stats: unexpected stats).",
      ],
    ]);
  });

  test("no running container: Docker is not asked", () => {
    const docker = fakeDocker({});

    expect(
      run(docker, [
        Object.assign(listed("app", "oneuptime-app-1"), { State: "exited" }),
      ]),
    ).toEqual([]);
    expect(docker.calls).toEqual([]);
  });
});

/*
 * WHICH IMAGE EACH OF ONEUPTIME'S SERVICES RUNS (#12822): one warning when
 * they do not all run one release, or Compose would start one of them on
 * another image now - pulled since it started, or another tag - naming each
 * with its image, release and image ID. The datastores' images are others'.
 */
describe("the images OneUptime's services run", () => {
  const SERVICES = ["postgres", "app", "probe-1", "ingress"];
  const CONTAINERS = SERVICES.map((service) => {
    return listed(service, `oneuptime-${service}-1`);
  });
  // Each service's image, as it runs and as Compose renders it: 18.4.0.
  const RUNS = {
    postgres: { image: "postgres:15", imageId: "sha256:postgres15" },
    app: { image: "oneuptime/app:release", imageId: "sha256:app18400aaaaaaaa" },
    "probe-1": {
      image: "oneuptime/probe:release",
      imageId: "sha256:probe18400bbbbbbbb",
    },
    ingress: {
      image: "oneuptime/nginx:release",
      imageId: "sha256:nginx18400cccccccc",
    },
  };

  // An image as `docker image inspect` describes one.
  const image = (id, tags, version) => {
    return {
      Id: id,
      RepoTags: tags,
      Config: {
        Env: [`APP_VERSION=${version}`, "NODE_ENV=production"],
        Labels: { "org.opencontainers.image.version": version },
      },
    };
  };

  // The images Docker holds under the tags the services run: those they run.
  const HELD = [
    image("sha256:app18400aaaaaaaa", ["oneuptime/app:release"], "18.4.0"),
    image("sha256:probe18400bbbbbbbb", ["oneuptime/probe:release"], "18.4.0"),
    image("sha256:nginx18400cccccccc", ["oneuptime/nginx:release"], "18.4.0"),
  ];

  // A container as `docker inspect` describes it, running `runs`.
  const inspectedAs = (service, runs) => {
    const entry = inspected(`oneuptime-${service}-1`, runs);

    // A development build's image says no release.
    if (runs.version === "") {
      entry.Config.Labels = {};
    }

    return entry;
  };

  const imagesOf = (runs, rendered, held, localIsAll) => {
    return imageFindings({
      services: SERVICES,
      containers: CONTAINERS,
      inspected: inspectedOf(
        JSON.stringify(
          SERVICES.map((service) => {
            return inspectedAs(service, runs[service]);
          }),
        ),
      ),
      rendered:
        rendered ||
        Object.fromEntries(
          SERVICES.map((service) => {
            return [service, runs[service].image];
          }),
        ),
      local: localImagesOf(JSON.stringify(held || HELD)),
      localIsAll: localIsAll !== false,
      appTag: "release",
    });
  };

  test("every service on one release, on the image Compose would start it on: nothing said", () => {
    expect(imagesOf(RUNS)).toEqual([]);
  });

  test("the probe on another release than the app, from an image of its own: a warning with each service's image and release, and what holds it there", () => {
    const runs = Object.assign({}, RUNS, {
      "probe-1": {
        image: "oneuptime/probe:18.3.2",
        imageId: "sha256:probe18320dddddddd",
        version: "18.3.2",
      },
    });

    expect(
      imagesOf(
        runs,
        null,
        HELD.concat([
          image(
            "sha256:probe18320dddddddd",
            ["oneuptime/probe:18.3.2"],
            "18.3.2",
          ),
        ]),
      ),
    ).toEqual([
      {
        id: "images-differ",
        level: "warn",
        message:
          "OneUptime's services run different releases: app and ingress run 18.4.0; probe-1 runs 18.3.2. What each runs:",
        fix: "Run npm run pull, then npm start, so every service runs the image of APP_TAG=release in config.env. If one still runs another release, a docker-compose.override.yml, or another file COMPOSE_FILE names, gives it an image of its own: docker compose config --images lists the image of each service.",
        details: [
          "app: oneuptime/app:release, 18.4.0, image app18400aaaa",
          "probe-1: oneuptime/probe:18.3.2, 18.3.2, image probe18320dd",
          "ingress: oneuptime/nginx:release, 18.4.0, image nginx18400cc",
        ],
      },
    ]);
  });

  test("a probe still on the image from before a pull: Compose would start it on the new one, and npm start recreates it", () => {
    const runs = Object.assign({}, RUNS, {
      "probe-1": {
        image: "oneuptime/probe:release",
        imageId: "sha256:probe18320dddddddd",
        version: "18.3.2",
      },
    });
    const findings = imagesOf(runs);

    expect(findings.length).toBe(1);
    expect(findings[0].message).toBe(
      "OneUptime's services run different releases: app and ingress run 18.4.0; probe-1 runs 18.3.2. Compose would start probe-1 on another image now, so it still runs the one from before. What each runs:",
    );
    expect(findings[0].details[1]).toBe(
      "probe-1: oneuptime/probe:release, 18.3.2, image probe18320dd; Compose would start it on oneuptime/probe:release now: 18.4.0, image probe18400bb",
    );
    expect(findings[0].fix).toBe(
      "Run npm start: Compose recreates probe-1 on the image it would start it on now.",
    );
  });

  test("every service on one release, with newer images pulled since: npm start recreates them", () => {
    const held = [
      image("sha256:app18410", ["oneuptime/app:release"], "18.4.1"),
      image("sha256:probe18410", ["oneuptime/probe:release"], "18.4.1"),
      image("sha256:nginx18410", ["oneuptime/nginx:release"], "18.4.1"),
    ];
    const findings = imagesOf(RUNS, null, held);

    expect(
      findings.map((entry) => {
        return entry.message;
      }),
    ).toEqual([
      "Compose would start app, probe-1 and ingress on another image now, so they still run the one from before. What each runs:",
    ]);
    expect(findings[0].fix).toBe(
      "Run npm start: Compose recreates app, probe-1 and ingress on the image it would start them on now.",
    );
  });

  test("another APP_TAG in config.env than the containers were started with: Compose would start them on its images, pulled or not", () => {
    const rendered = {
      postgres: "postgres:15",
      app: "docker.io/oneuptime/app:18.4.1",
      "probe-1": "docker.io/oneuptime/probe:18.4.1",
      ingress: "docker.io/oneuptime/nginx:18.4.1",
    };
    // Podman lists an image's tags with their registry.
    const held = HELD.concat([
      image("sha256:app18410", ["oneuptime/app:18.4.1"], "18.4.1"),
      image(
        "sha256:probe18410",
        ["docker.io/oneuptime/probe:18.4.1"],
        "18.4.1",
      ),
    ]);

    expect(
      imagesOf(RUNS, rendered, held).map((entry) => {
        return [entry.details, entry.fix];
      }),
    ).toEqual([
      [
        [
          "app: oneuptime/app:release, 18.4.0, image app18400aaaa; Compose would start it on docker.io/oneuptime/app:18.4.1 now: 18.4.1, image app18410",
          "probe-1: oneuptime/probe:release, 18.4.0, image probe18400bb; Compose would start it on docker.io/oneuptime/probe:18.4.1 now: 18.4.1, image probe18410",
          "ingress: oneuptime/nginx:release, 18.4.0, image nginx18400cc; Compose would start it on docker.io/oneuptime/nginx:18.4.1 now, which Docker has not pulled yet",
        ],
        "Run npm start: Compose recreates app, probe-1 and ingress on the image it would start them on now.",
      ],
    ]);
    // Without Docker's answer for each image, one it did not list is not said to be missing.
    expect(
      imagesOf(RUNS, rendered, HELD, false).map((entry) => {
        return entry.details;
      }),
    ).toEqual([]);
  });

  test("the datastores' images, an image with no release in it, and the tag it runs that Docker no longer holds, are no finding", () => {
    const runs = Object.assign({}, RUNS, {
      postgres: {
        image: "postgres:16",
        imageId: "sha256:postgres16",
        version: "16.4.0",
      },
      // A development build: no APP_VERSION, no label.
      "probe-1": {
        image: "oneuptime/probe:local",
        imageId: "sha256:probelocal",
        version: "",
      },
    });

    expect(imagesOf(runs)).toEqual([]);
    expect(
      imagesOf(RUNS, null, [
        image("sha256:probe18410", ["oneuptime/probe:18.4.1"], "18.4.1"),
      ]),
    ).toEqual([]);
  });

  test("the release a container runs: its image's APP_VERSION, else its label", () => {
    const entry = inspected("oneuptime-app-1", { version: "18.3.0" });

    entry.Config.Env = ["APP_VERSION=18.4.0"];

    expect(inspectedOf(JSON.stringify([entry]))[0].version).toBe("18.4.0");
    expect(
      inspectedOf(JSON.stringify([inspected("oneuptime-app-1")]))[0].version,
    ).toBe("18.4.0");
  });

  test("what Compose renders and Docker holds is read as they print it, and nothing else", () => {
    expect(
      renderedImagesOf(
        JSON.stringify({
          services: {
            app: { image: "oneuptime/app:release" },
            postgres: { image: "postgres:15" },
            built: { build: { context: "." } },
          },
        }),
      ),
    ).toEqual({ app: "oneuptime/app:release", postgres: "postgres:15" });
    expect(renderedImagesOf("not json")).toEqual({});
    expect(localImagesOf("")).toEqual([]);
    expect(localImagesOf("Error: No such image: oneuptime/app:9")).toEqual([]);
    expect(localImagesOf(JSON.stringify(HELD.slice(0, 1)))).toEqual([
      {
        id: "sha256:app18400aaaaaaaa",
        tags: ["oneuptime/app:release"],
        release: "18.4.0",
      },
    ]);
  });

  /*
   * Docker's answers: each service runs `runs[service]`, Compose renders
   * `rendered`, and `docker image inspect` answers `images`. Every call, as
   * its arguments.
   */
  const askDocker = (runs, rendered, images, calls) => {
    return containerRunFindings({
      runCommand: (command, args) => {
        calls.push(args.join(" "));

        if (args[0] === "inspect") {
          return {
            status: 0,
            stdout: JSON.stringify(
              SERVICES.map((service) => {
                return inspectedAs(service, runs[service]);
              }),
            ),
            stderr: "",
          };
        }

        if (args[0] === "compose" && args[1] === "config") {
          return rendered;
        }

        if (args[0] === "image" && args[1] === "inspect") {
          return images;
        }

        return { status: 1, stdout: "", stderr: "unexpected" };
      },
      services: SERVICES,
      containers: CONTAINERS,
      settings: new Map(),
      now: NOW,
      composeFile: "",
      heapHint: heapHint,
      linesOf: (output) => {
        return output.split("\n").filter(Boolean);
      },
      appTag: "release",
    });
  };

  const RENDERED = {
    status: 0,
    stdout: JSON.stringify({
      services: {
        postgres: { image: "postgres:15" },
        app: { image: "oneuptime/app:release" },
        "probe-1": { image: "oneuptime/probe:release" },
        ingress: { image: "oneuptime/nginx:18.4.1" },
      },
    }),
    stderr: "",
  };

  test("asked of Docker: what Compose renders, then the images it renders for OneUptime's own services, in one docker image inspect that fails for the one not pulled", () => {
    const calls = [];
    const runs = Object.assign({}, RUNS, {
      "probe-1": {
        image: "oneuptime/probe:release",
        imageId: "sha256:probe18320dddddddd",
        version: "18.3.2",
      },
    });
    const findings = askDocker(
      runs,
      RENDERED,
      {
        status: 1,
        stdout: JSON.stringify(HELD.slice(0, 2)),
        stderr:
          "Error response from daemon: No such image: oneuptime/nginx:18.4.1\n",
      },
      calls,
    );

    expect(calls).toEqual([
      "inspect oneuptime-postgres-1 oneuptime-app-1 oneuptime-probe-1-1 oneuptime-ingress-1",
      "compose config --format json",
      "image inspect oneuptime/app:release oneuptime/probe:release oneuptime/nginx:18.4.1",
    ]);
    expect(findings).toEqual([
      {
        id: "images-differ",
        level: "warn",
        message:
          "OneUptime's services run different releases: app and ingress run 18.4.0; probe-1 runs 18.3.2. Compose would start probe-1 and ingress on another image now, so they still run the one from before. What each runs:",
        fix: "Run npm start: Compose recreates probe-1 and ingress on the image it would start them on now.",
        details: [
          "app: oneuptime/app:release, 18.4.0, image app18400aaaa",
          "probe-1: oneuptime/probe:release, 18.3.2, image probe18320dd; Compose would start it on oneuptime/probe:release now: 18.4.0, image probe18400bb",
          "ingress: oneuptime/nginx:release, 18.4.0, image nginx18400cc; Compose would start it on oneuptime/nginx:18.4.1 now, which Docker has not pulled yet",
        ],
      },
    ]);
  });

  test("Compose or Docker that does not answer of images: the releases are still compared, and a note says what could not be read", () => {
    const runs = Object.assign({}, RUNS, {
      "probe-1": {
        image: "oneuptime/probe:18.3.2",
        imageId: "sha256:probe18320dddddddd",
        version: "18.3.2",
      },
    });
    const levelsOf = (findings) => {
      return findings.map((entry) => {
        return [entry.level, entry.level === "note" ? entry.message : ""];
      });
    };
    const calls = [];

    expect(
      levelsOf(
        askDocker(
          runs,
          {
            status: 1,
            stdout: "",
            stderr: "no configuration file provided: not found\n",
          },
          undefined,
          calls,
        ),
      ),
    ).toEqual([
      ["warn", ""],
      [
        "note",
        "Which image Compose would start each service on now could not be read (docker compose config: no configuration file provided: not found).",
      ],
    ]);
    // With nothing rendered, no image is asked of Docker.
    expect(calls.length).toBe(2);

    expect(
      levelsOf(
        askDocker(
          RUNS,
          RENDERED,
          {
            status: 1,
            stdout: "",
            stderr:
              "Error response from daemon: client version 1.52 is too new\n",
          },
          [],
        ),
      ),
    ).toEqual([
      [
        "note",
        "Which image Compose would start each service on now could not be read (docker image inspect: Error response from daemon: client version 1.52 is too new).",
      ],
    ]);
  });

  test("no container of OneUptime's images: Compose and Docker are not asked of images", () => {
    const calls = [];

    containerRunFindings({
      runCommand: (command, args) => {
        calls.push(args.join(" "));

        return args[0] === "inspect"
          ? {
              status: 0,
              stdout: JSON.stringify([
                inspected("oneuptime-postgres-1", RUNS.postgres),
              ]),
              stderr: "",
            }
          : { status: 1, stdout: "", stderr: "unexpected" };
      },
      services: ["postgres"],
      containers: [listed("postgres", "oneuptime-postgres-1")],
      settings: new Map(),
      now: NOW,
      composeFile: "",
      heapHint: heapHint,
      linesOf: (output) => {
        return output.split("\n");
      },
    });

    expect(calls).toEqual(["inspect oneuptime-postgres-1"]);
  });
});

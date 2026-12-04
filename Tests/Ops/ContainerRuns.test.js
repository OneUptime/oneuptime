"use strict";

/**
 * npm run doctor says when a running container restarted in the last day,
 * and how its last run ended, and when one runs close to its memory limit
 * (#12815, Scripts/Install/ContainerRuns.js):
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
 * - every command may fail, and then nothing is said of it.
 */

const {
  MEMORY_WARN_PERCENT,
  containerRunFindings,
  eventsOf,
  inspectedOf,
  memoryFindings,
  memoryPercentsOf,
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
        level: "warn",
        message:
          "The app service restarted 3 times: it last started 12 minutes ago, after it was killed for running out of memory (exit code 137). Its last lines before that:",
        fix: "The server ran out of memory: give it more, or lower APP_NODE_MAX_HEAP_MB in config.env and run npm start. On a small server, run the low-RAM override: COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml npm start.",
        details: ["Ingesting a batch of 5000 spans"],
      },
    ]);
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

  test("under the low-RAM override, its limit is the override's", () => {
    const findings = restartsOf({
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
    });

    expect(findings[0].fix).toBe(
      "docker-compose.low-ram.yml holds its container to 2 GiB. On a server with more memory, take docker-compose.low-ram.yml out of COMPOSE_FILE in config.env, then run npm start.",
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
  // A fake docker: what each command answers, and every call.
  const fakeDocker = (answers) => {
    const calls = [];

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
    expect(docker.calls).toEqual(["inspect oneuptime-app-1"]);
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
        level: "note",
        message:
          "Whether a service restarted, or runs close to its memory limit, could not be read (docker inspect: Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?).",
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

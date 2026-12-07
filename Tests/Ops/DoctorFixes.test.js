"use strict";

/**
 * The parts of `npm run doctor -- --fix` that decide what it may change
 * (Scripts/Install/DoctorFixes.js, #12826): the settings it never changes,
 * the services a change in config.env reaches, the services it may start,
 * and the Compose files it names. Tests/Ops/Doctor.test.js runs the doctor
 * with --fix as a whole.
 */

const {
  NEVER_CHANGED_BY_FIX,
  withLinesKept,
  changedSettingsOf,
  labelsOf,
  composeFileArgsOf,
  publishedPortOf,
  servicesUsingOf,
  servicesToStartOf,
  makeFixes,
  defaultAsk,
} = require("../../Scripts/Install/DoctorFixes");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const PLACEHOLDER = "please-change-this-to-random-value";

describe("what --fix never changes", () => {
  test("the secrets data depends on, the cluster key, and the settings that say what the server is", () => {
    expect(NEVER_CHANGED_BY_FIX).toEqual([
      "DATABASE_PASSWORD",
      "ENCRYPTION_SECRET",
      "ONEUPTIME_SECRET",
      "HOST",
      "PROVISION_SSL",
      "SERVER_PRODUCTS",
    ]);
  });

  test("withLinesKept puts back each line that sets one of them, exactly as it was", () => {
    const before = [
      `ONEUPTIME_SECRET=${PLACEHOLDER}`,
      `export DATABASE_PASSWORD = "${PLACEHOLDER}"\r`,
      `REGISTER_PROBE_KEY=${PLACEHOLDER}`,
      "HOST=oneuptime.example.com",
      "",
    ].join("\n");
    const after = [
      `ONEUPTIME_SECRET=${"9".repeat(64)}`,
      `export DATABASE_PASSWORD = "${"8".repeat(64)}"\r`,
      `REGISTER_PROBE_KEY=${"7".repeat(64)}`,
      "HOST=elsewhere.example.com",
      "",
    ].join("\n");

    expect(withLinesKept(before, after, NEVER_CHANGED_BY_FIX)).toBe(
      [
        `ONEUPTIME_SECRET=${PLACEHOLDER}`,
        `export DATABASE_PASSWORD = "${PLACEHOLDER}"\r`,
        `REGISTER_PROBE_KEY=${"7".repeat(64)}`,
        "HOST=oneuptime.example.com",
        "",
      ].join("\n"),
    );
  });

  test("a line added at the end, as the ACME key is, stays", () => {
    expect(
      withLinesKept("HOST=a\n", "HOST=a\nLETS_ENCRYPT_ACCOUNT_KEY=b\n", [
        "HOST",
      ]),
    ).toBe("HOST=a\nLETS_ENCRYPT_ACCOUNT_KEY=b\n");
  });

  test("changedSettingsOf names each setting given another value", () => {
    expect(
      changedSettingsOf("A=1\nB=2\nC=3\n", "A=1\nB=two\nC=3\nD=4\n"),
    ).toEqual([
      { key: "B", value: "two" },
      { key: "D", value: "4" },
    ]);
  });
});

describe("the services a change in config.env reaches", () => {
  const SECRET = "0123456789abcdef".repeat(4);
  const rendered = JSON.stringify({
    services: {
      app: {
        environment: {
          REGISTER_PROBE_KEY: SECRET,
          VALKEY_PASSWORD: "v".repeat(64),
          STATUS_PAGE_CNAME_RECORD: "oneuptime.example.com",
        },
      },
      "probe-1": { environment: { PROBE_KEY: "p".repeat(64) } },
      valkey: {
        command: ["valkey-server", "--requirepass", "v".repeat(64)],
      },
      ingress: {
        environment: { HOST: "oneuptime.example.com" },
      },
      postgres: { environment: ["POSTGRES_PASSWORD=x"] },
    },
  });

  test("a service whose environment sets the setting", () => {
    const settings = readSettings(`REGISTER_PROBE_KEY=${SECRET}\n`);

    expect(
      servicesUsingOf(
        rendered,
        [{ key: "REGISTER_PROBE_KEY", value: SECRET }],
        settings,
      ),
    ).toEqual(["app"]);
  });

  test("a new value only the changed settings hold, under another name or on a command line", () => {
    const password = "v".repeat(64);
    const settings = readSettings(
      `VALKEY_PASSWORD=${password}\nREDIS_PASSWORD=${password}\nGLOBAL_PROBE_1_KEY=${"p".repeat(64)}\n`,
    );

    expect(
      servicesUsingOf(
        rendered,
        [
          { key: "VALKEY_PASSWORD", value: password },
          { key: "REDIS_PASSWORD", value: password },
        ],
        settings,
      ),
    ).toEqual(["app", "valkey"]);
    expect(
      servicesUsingOf(
        rendered,
        [{ key: "GLOBAL_PROBE_1_KEY", value: "p".repeat(64) }],
        settings,
      ),
    ).toEqual(["probe-1"]);
  });

  test("a value another setting holds too, as a CNAME record holds HOST's name, goes by its name alone", () => {
    const settings = readSettings(
      "HOST=oneuptime.example.com\nSTATUS_PAGE_CNAME_RECORD=oneuptime.example.com\n",
    );

    expect(
      servicesUsingOf(
        rendered,
        [{ key: "STATUS_PAGE_CNAME_RECORD", value: "oneuptime.example.com" }],
        settings,
      ),
    ).toEqual(["app"]);
  });

  test("an empty value, or what Compose could not render, reaches none", () => {
    const settings = readSettings("DATABASE_BACKUP_PASSWORD=\n");

    expect(
      servicesUsingOf(
        rendered,
        [{ key: "DATABASE_BACKUP_PASSWORD", value: "" }],
        settings,
      ),
    ).toEqual([]);
    expect(
      servicesUsingOf(
        "not json",
        [{ key: "REGISTER_PROBE_KEY", value: SECRET }],
        settings,
      ),
    ).toEqual([]);
  });
});

describe("the services --fix may start", () => {
  const container = (service, extra) => {
    return Object.assign({ Service: service, State: "running" }, extra);
  };
  const startOf = (containers, waiting, recreated) => {
    return servicesToStartOf(
      {
        serviceNames: ["postgres", "app", "ingress", "probe-1", "worker"],
        containers: containers,
        waiting: waiting || {},
      },
      recreated || [],
    );
  };

  test("one that stopped, or was created and never started, or has no container", () => {
    expect(
      startOf([
        container("postgres"),
        container("app", { State: "exited", ExitCode: 0 }),
        container("ingress", { State: "created" }),
        container("probe-1"),
      ]),
    ).toEqual(["app", "ingress", "worker"]);
  });

  test("not one killed for memory, restarting, paused, or dead: starting it again changes nothing", () => {
    expect(
      startOf([
        container("postgres", { State: "exited", OOMKilled: true }),
        container("app", { State: "restarting" }),
        container("ingress", { State: "paused" }),
        container("probe-1", { State: "dead" }),
        container("worker", { State: "exited", OOMKilled: "true" }),
      ]),
    ).toEqual([]);
  });

  test("one that waits for another starts with it, and not before", () => {
    const waiting = { app: ["ingress", "probe-1"] };

    expect(
      startOf(
        [
          container("postgres"),
          container("app", { State: "exited" }),
          container("ingress", { State: "created" }),
          container("worker"),
        ],
        waiting,
      ),
    ).toEqual(["app", "ingress", "probe-1"]);
    // While what they wait for keeps restarting, none of them.
    expect(
      startOf(
        [
          container("postgres"),
          container("app", { State: "restarting" }),
          container("ingress", { State: "created" }),
          container("worker"),
        ],
        waiting,
      ),
    ).toEqual([]);
  });

  test("not one recreated anyway", () => {
    expect(
      startOf(
        [
          container("postgres"),
          container("app", { State: "exited" }),
          container("ingress"),
          container("probe-1"),
          container("worker"),
        ],
        {},
        ["app"],
      ),
    ).toEqual([]);
  });
});

describe("the Compose files a fix names", () => {
  const LOW_RAM =
    "com.docker.compose.project=oneuptime,com.docker.compose.project.config_files=/srv/oneuptime/docker-compose.yml,/srv/oneuptime/docker-compose.low-ram.yml,com.docker.compose.project.working_dir=/srv/oneuptime";

  test("labels, with a value that holds commas of its own", () => {
    expect(labelsOf({ Labels: LOW_RAM })).toEqual({
      "com.docker.compose.project": "oneuptime",
      "com.docker.compose.project.config_files":
        "/srv/oneuptime/docker-compose.yml,/srv/oneuptime/docker-compose.low-ram.yml",
      "com.docker.compose.project.working_dir": "/srv/oneuptime",
    });
    expect(labelsOf({ Labels: { a: "1" } })).toEqual({ a: "1" });
    expect(labelsOf({})).toEqual({});
  });

  test("the files most containers were created from, relative to the folder", () => {
    expect(
      composeFileArgsOf(
        [{ Labels: LOW_RAM }, { Labels: LOW_RAM }, {}],
        "/srv/oneuptime",
        {},
      ),
    ).toEqual(["-f", "docker-compose.yml", "-f", "docker-compose.low-ram.yml"]);
  });

  test("none for docker-compose.yml alone, which Compose reads here anyway, or when no container says", () => {
    const plain = {
      Labels:
        "com.docker.compose.project.config_files=/srv/oneuptime/docker-compose.yml",
    };

    expect(composeFileArgsOf([plain], "/srv/oneuptime", {})).toEqual([]);
    expect(composeFileArgsOf([{}], "/srv/oneuptime", {})).toEqual([]);
    // Unless this shell's COMPOSE_FILE would read others.
    expect(
      composeFileArgsOf([plain], "/srv/oneuptime", {
        COMPOSE_FILE: "docker-compose.yml:docker-compose.low-ram.yml",
      }),
    ).toEqual(["-f", "docker-compose.yml"]);
  });

  test("the port the ingress is published on", () => {
    const ingress = {
      Publishers: [
        { URL: "", TargetPort: 7850, PublishedPort: 443, Protocol: "tcp" },
        {
          URL: "0.0.0.0",
          TargetPort: 7849,
          PublishedPort: 8080,
          Protocol: "tcp",
        },
      ],
    };

    expect(publishedPortOf(ingress, 7849)).toBe(8080);
    expect(publishedPortOf({ Publishers: [] }, 7849)).toBe(null);
    expect(publishedPortOf(undefined, 7849)).toBe(null);
  });
});

describe("asking", () => {
  const fix = (made) => {
    return {
      words: "Start the app service",
      shown: "docker compose up -d --no-recreate app",
      question: "Start it?",
      done: "Started the app service.",
      failed: "It could not be started",
      apply: () => {
        made.push("app");

        return { ok: true };
      },
    };
  };

  test.each([
    ["y", 1],
    ["Y", 1],
    [" yes ", 1],
    ["YES", 1],
    ["n", 0],
    ["", 0],
    ["yep", 0],
  ])("%j makes it %i times", async (answer, times) => {
    const made = [];
    const lines = [];

    await makeFixes([fix(made)], {
      ask: () => {
        return Promise.resolve(answer);
      },
      yes: false,
      log: (line) => {
        lines.push(line);
      },
      run: () => {
        throw new Error("a fix runs its own command");
      },
    });

    expect(made).toHaveLength(times);
  });

  test("nothing to fix says nothing", async () => {
    const lines = [];

    expect(
      await makeFixes([], {
        ask: () => {
          throw new Error("nothing to ask");
        },
        yes: false,
        log: (line) => {
          lines.push(line);
        },
      }),
    ).toBe(0);
    expect(lines).toEqual([]);
  });

  test("with no terminal, no one can answer", async () => {
    const isTTY = process.stdin.isTTY;

    process.stdin.isTTY = false;

    try {
      expect(await defaultAsk("Start it? [y/N] ")).toBe(null);
    } finally {
      process.stdin.isTTY = isTTY;
    }
  });
});

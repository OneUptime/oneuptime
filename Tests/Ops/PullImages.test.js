"use strict";

/**
 * Scripts/Install/PullImages.js (#13109): the pull of a new release's images
 * for npm run update, npm run rollback and npm run upgrade, npm start's own
 * checks of what it needs - run before anything changes - and what a pull
 * that fails says: where things stand, and what to run once Docker can pull.
 *
 * npm run update's chain used to run the pull after Update.js, and a pull
 * that failed ended the update with Docker's words alone, though the
 * checkout and config.env were the new release's by then and the old
 * release still ran. NpmUpdate.test.js and NpmRollback.test.js run it
 * through Update.js, and with npm.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  PULL_COMMAND,
  checkBeforePull,
  pullFailedLines,
  pullImages,
} = require("../../Scripts/Install/PullImages");
const Upgrade = require("../../Scripts/Install/Upgrade");
const {
  DOCS_URL: PROXY_DOCS,
} = require("../../Scripts/Install/OutboundProxyPreflight");
const {
  DOCS_URL: REGISTRY_DOCS,
} = require("../../Scripts/Install/ImageRegistry");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const DAEMON_PROXY = "docker info --format {{.HTTPProxy}}|{{.HTTPSProxy}}";
const PROXY = "http://proxy.corp.example:3128";

function logger() {
  const lines = [];

  return {
    lines: lines,
    log: (line) => {
      lines.push(line);
    },
  };
}

// A folder with this config.env, or none given null.
function inFolder(config, body) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-pull-"));

  if (config !== null) {
    fs.writeFileSync(path.join(directory, "config.env"), config);
  }

  try {
    return body(directory);
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

/*
 * docker info as a Docker daemon answers it: its proxies ("|" for none), or,
 * given null, no answer at all. What it was asked, with where and how.
 */
function dockerAnswering(proxies) {
  const asked = [];

  return {
    asked: asked,
    runCommand: (command, args, options) => {
      asked.push({
        line: [command].concat(args).join(" "),
        cwd: options.cwd,
        env: options.env,
      });

      return proxies === null
        ? { status: 1, stdout: "", stderr: "Cannot connect to the daemon." }
        : { status: 0, stdout: `${proxies}\n`, stderr: "" };
    },
  };
}

describe("the pull", () => {
  test("is docker compose pull with config.env's settings, as npm run pull and npm run upgrade run it", () => {
    expect(PULL_COMMAND).toEqual([
      "./Scripts/Install/WithConfig.sh",
      "docker",
      "compose",
      "pull",
    ]);
    expect(`sh ${PULL_COMMAND.join(" ")}`).toBe(ROOT_PACKAGE.scripts.pull);
    // npm run upgrade's step 3 is the same pull.
    expect(Upgrade.PULL_COMMAND).toBe(PULL_COMMAND);
  });

  test("runs on the terminal, in the folder and environment it is given, and says nothing when it works", () => {
    const out = logger();
    const ran = [];

    expect(
      pullImages({
        cwd: "/srv/oneuptime",
        env: { APP_TAG: "release" },
        log: out.log,
        from: "18.3.0",
        runs: true,
        to: "18.4.0",
        command: "npm run update",
        runCommand: dockerAnswering(null).runCommand,
        runOnTerminal: (command, args, options) => {
          ran.push({ command: command, args: args, options: options });
          return { status: 0 };
        },
      }),
    ).toBe(true);
    expect(ran).toEqual([
      {
        command: "sh",
        args: PULL_COMMAND,
        options: { cwd: "/srv/oneuptime", env: { APP_TAG: "release" } },
      },
    ]);
    expect(out.lines).toEqual([]);
  });

  test("one that fails says where things stand, once Docker has said why", () => {
    const out = logger();

    expect(
      pullImages({
        cwd: "/srv/oneuptime",
        env: {},
        log: out.log,
        from: "18.3.0",
        runs: true,
        to: "18.4.0",
        command: "npm run update",
        runCommand: dockerAnswering(null).runCommand,
        runOnTerminal: () => {
          return { status: 18 };
        },
      }),
    ).toBe(false);
    expect(out.lines).toEqual([
      "  ✗ 18.4.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; this checkout and config.env are 18.4.0's now. Once Docker can pull them (it says why above), run npm run update again.",
    ]);
  });

  test("one that could not run at all, with nothing from Docker, says why first", () => {
    const out = logger();

    expect(
      pullImages({
        cwd: "/srv/oneuptime",
        env: {},
        log: out.log,
        from: "18.3.0",
        runs: true,
        to: "18.4.0",
        command: "npm run update",
        runCommand: dockerAnswering(null).runCommand,
        runOnTerminal: () => {
          return { status: null, error: new Error("spawn sh ENOENT") };
        },
      }),
    ).toBe(false);
    expect(out.lines).toEqual([
      "  ! sh ./Scripts/Install/WithConfig.sh docker compose pull did not run: spawn sh ENOENT",
      "  ✗ 18.4.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; this checkout and config.env are 18.4.0's now. Once Docker can pull them (it says why above), run npm run update again.",
    ]);
  });
});

// Docker where an app image of 2.5 GB runs, on a disk with 3 GB free.
const almostFull = (command, args) => {
  const line = [command].concat(args).join(" ");
  const id = "a".repeat(64);
  const answers = [
    ["docker compose ps", `${id}\n`],
    ["docker inspect", `sha256:${id}\n`],
    [
      "docker image inspect",
      JSON.stringify([
        { Id: id, Size: 2.5e9, RepoTags: ["oneuptime/app:release"] },
      ]),
    ],
    ["docker info", "/var/lib/docker\n"],
    [
      "df",
      `Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/root 1 1 ${Math.floor(3e9 / 1024)} 60% /\n`,
    ],
  ];

  return {
    status: 0,
    stdout: answers.find(([asked]) => {
      return line.indexOf(asked) === 0;
    })[1],
  };
};

describe("a disk the backup has filled since the update looked at it first (#20761)", () => {
  const pull = (more) => {
    const out = logger();
    const ran = [];

    return {
      pulled: pullImages(
        Object.assign(
          {
            cwd: "/srv/oneuptime",
            env: {},
            log: out.log,
            from: "18.8.0",
            runs: true,
            to: "18.9.0",
            command: "npm run update",
            runCommand: almostFull,
            runOnTerminal: (command, args) => {
              ran.push([command].concat(args).join(" "));
              return { status: 0 };
            },
          },
          more,
        ),
      ),
      ran: ran,
      lines: out.lines,
    };
  };

  test("nothing is pulled onto it: how much to free is said, and what runs", () => {
    const { pulled, ran, lines } = pull();

    expect(pulled).toBe(false);
    expect(ran).toEqual([]);
    expect(lines[0]).toContain(
      "✗ Only 3 GB is free at /var/lib/docker, where Docker keeps its images.",
    );
    expect(lines[0]).toContain("free up 1.5 GB, then run npm run update again");
    expect(lines[0]).toMatch(
      / OneUptime 18\.8\.0 still runs as it was; this checkout and config\.env are 18\.9\.0's now\.$/,
    );
  });

  test("a rollback is not stopped on an estimate: the older release's images may still be here", () => {
    expect(pull({ isRollback: true })).toMatchObject({
      pulled: true,
      lines: [],
    });
  });
});

describe("what a pull that fails says", () => {
  test.each([
    [
      "npm run update, with the release before still running",
      { from: "18.3.0", runs: true, to: "18.4.0", command: "npm run update" },
      [
        "  ✗ 18.4.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; this checkout and config.env are 18.4.0's now. Once Docker can pull them (it says why above), run npm run update again.",
      ],
    ],
    [
      "npm run upgrade, as it said it before #13109",
      { from: "18.3.0", runs: true, to: "18.4.0", command: "npm run upgrade" },
      [
        "  ✗ 18.4.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; this checkout and config.env are 18.4.0's now. Once Docker can pull them (it says why above), run npm run upgrade again.",
      ],
    ],
    [
      "npm run rollback, going back with nothing restored",
      {
        from: "18.4.0",
        runs: true,
        to: "17.3.0",
        command: "npm run rollback",
      },
      [
        "  ✗ 17.3.0's images could not be pulled, so OneUptime 18.4.0 still runs as it was; this checkout and config.env are 17.3.0's now. Once Docker can pull them (it says why above), run npm run rollback again.",
      ],
    ],
    [
      "npm run rollback, to a release older than npm run rollback: npm start starts it",
      {
        from: "18.4.0",
        runs: true,
        to: "17.3.0",
        command: "npm run rollback",
        canRunAgain: false,
      },
      [
        "  ✗ 17.3.0's images could not be pulled, so OneUptime 18.4.0 still runs as it was; this checkout and config.env are 17.3.0's now. Once Docker can pull them (it says why above), start 17.3.0 with npm start.",
      ],
    ],
    [
      "npm run rollback, once restore.sh has stopped OneUptime on the backup: npm start starts the release on it",
      {
        from: "18.4.0",
        runs: true,
        to: "17.3.0",
        command: "npm run rollback",
        restored: "db-2026-12-01T0215Z-v17.3.0.backup",
      },
      [
        "  ✗ 17.3.0's images could not be pulled, so 17.3.0 was not started; this checkout and config.env are 17.3.0's now.",
        "    The database is the backup db-2026-12-01T0215Z-v17.3.0.backup now, and OneUptime is stopped. Once Docker can pull them (it says why above), start 17.3.0 on it: npm start",
      ],
    ],
    [
      "with nothing running",
      { from: "18.3.0", runs: false, to: "18.4.0", command: "npm run update" },
      [
        "  ✗ 18.4.0's images could not be pulled, so nothing was started or restarted; this checkout and config.env are 18.4.0's now. Once Docker can pull them (it says why above), run npm run update again.",
      ],
    ],
    [
      "for the release that runs: nothing else moved",
      { from: "18.4.0", runs: true, to: "18.4.0", command: "npm run update" },
      [
        "  ✗ 18.4.0's images could not be pulled, so OneUptime 18.4.0 still runs as it was. Once Docker can pull them (it says why above), run npm run update again.",
      ],
    ],
    [
      "in a folder that is no git checkout",
      {
        from: "18.3.0",
        runs: true,
        to: "18.4.0",
        command: "npm run update",
        isCheckout: false,
      },
      [
        "  ✗ 18.4.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; the files in this folder and config.env are 18.4.0's now. Once Docker can pull them (it says why above), run npm run update again.",
      ],
    ],
    [
      "with neither release known",
      { from: null, runs: false, to: null, command: "npm run upgrade" },
      [
        "  ✗ The new release's images could not be pulled, so nothing was started or restarted; this checkout and config.env are the new release's now. Once Docker can pull them (it says why above), run npm run upgrade again.",
      ],
    ],
  ])("%s", (_case, options, lines) => {
    expect(pullFailedLines(options)).toEqual(lines);
  });
});

describe("what the pull needs, checked before anything changes", () => {
  test("with no proxy and Docker Hub's images, Docker is not asked, nothing is said, and it goes on", () => {
    inFolder("HOST=oneuptime.example.com\nIMAGE_REGISTRY=\n", (directory) => {
      const out = logger();
      const docker = dockerAnswering("|");

      expect(
        checkBeforePull({
          cwd: directory,
          env: {},
          log: out.log,
          command: "npm run update",
          runCommand: docker.runCommand,
        }),
      ).toBe(true);
      expect(docker.asked).toEqual([]);
      expect(out.lines).toEqual([]);
    });
  });

  test("a proxy the Docker daemon lacks is said, naming the command to run again, and it goes on", () => {
    inFolder("HOST=oneuptime.example.com\n", (directory) => {
      const out = logger();
      const docker = dockerAnswering("|");

      expect(
        checkBeforePull({
          cwd: directory,
          env: { HTTPS_PROXY: PROXY },
          log: out.log,
          command: "npm run rollback",
          runCommand: docker.runCommand,
        }),
      ).toBe(true);
      // Docker as the pull reaches it: in this folder, with config.env's settings over the shell's.
      expect(docker.asked).toEqual([
        {
          line: DAEMON_PROXY,
          cwd: directory,
          env: expect.objectContaining({
            HTTPS_PROXY: PROXY,
            HOST: "oneuptime.example.com",
          }),
        },
      ]);
      expect(out.lines).toEqual([
        `  ! This server sends through a proxy (proxy.corp.example:3128), but the Docker daemon has none (docker info), and it is the daemon that pulls OneUptime's images: the pulls will time out. Give the daemon your proxy (sudo systemctl edit docker, as ${PROXY_DOCS} shows), restart Docker, then run npm run rollback again. If Docker reaches its registry another way, such as a registry mirror, ignore this.`,
      ]);
    });
  });

  test("a daemon with the proxy, or one that cannot be asked: nothing said of the first, the second said as such", () => {
    inFolder(`HTTPS_PROXY=${PROXY}\n`, (directory) => {
      const withProxy = logger();
      const unanswered = logger();

      expect(
        checkBeforePull({
          cwd: directory,
          env: {},
          log: withProxy.log,
          command: "npm run update",
          runCommand: dockerAnswering(`${PROXY}|${PROXY}`).runCommand,
        }),
      ).toBe(true);
      expect(withProxy.lines).toEqual([]);
      expect(
        checkBeforePull({
          cwd: directory,
          env: {},
          log: unanswered.log,
          command: "npm run update",
          runCommand: dockerAnswering(null).runCommand,
        }),
      ).toBe(true);
      expect(unanswered.lines).toEqual([
        `  ! Could not read the Docker daemon's proxy (docker info). If pulling OneUptime's images times out, give the daemon your proxy as ${PROXY_DOCS} shows, restart Docker, then run npm run update again.`,
      ]);
    });
  });

  test("an IMAGE_REGISTRY no image's name can start with stops it, with the fix, the command to run again and the way past the checks", () => {
    inFolder(
      "HOST=oneuptime.example.com\nIMAGE_REGISTRY=https://registry.example.com\n",
      (directory) => {
        const out = logger();

        expect(
          checkBeforePull({
            cwd: directory,
            env: {},
            log: out.log,
            command: "npm run update",
            runCommand: dockerAnswering("|").runCommand,
          }),
        ).toBe(false);
        expect(out.lines).toEqual([
          `  ✗ IMAGE_REGISTRY in config.env is https://registry.example.com. Write the registry alone, without https://, as images name it: IMAGE_REGISTRY=registry.example.com. ${REGISTRY_DOCS}`,
          "    Nothing was updated or restarted, and the checkout is where it was. Fix what is marked ✗, then run npm run update again. To run it without these checks: ONEUPTIME_SKIP_PREFLIGHT=true npm run update",
        ]);
      },
    );
  });

  test("an IMAGE_REGISTRY Docker reads as a Docker Hub account is said, and it goes on", () => {
    inFolder("IMAGE_REGISTRY=harbor\n", (directory) => {
      const out = logger();

      expect(
        checkBeforePull({
          cwd: directory,
          env: {},
          log: out.log,
          command: "npm run update",
          runCommand: dockerAnswering("|").runCommand,
        }),
      ).toBe(true);
      expect(out.lines).toHaveLength(1);
      expect(out.lines[0]).toMatch(
        /^ {2}! IMAGE_REGISTRY in config\.env is harbor, which Docker reads as an account on Docker Hub/,
      );
    });
  });

  test("with no config.env, it checks the shell's proxy alone", () => {
    inFolder(null, (directory) => {
      const out = logger();
      const docker = dockerAnswering("|");

      expect(
        checkBeforePull({
          cwd: directory,
          env: { https_proxy: PROXY },
          log: out.log,
          command: "npm run update",
          runCommand: docker.runCommand,
        }),
      ).toBe(true);
      expect(docker.asked.map((call) => call.line)).toEqual([DAEMON_PROXY]);
      expect(out.lines).toHaveLength(1);
    });
  });

  test.each([
    ["in the shell, for this run", { ONEUPTIME_SKIP_PREFLIGHT: "true" }, ""],
    ["in config.env, for every run", {}, "ONEUPTIME_SKIP_PREFLIGHT=1\n"],
    // As npm start reads it (Preflight.js's isTruthy).
    ["as on", {}, "ONEUPTIME_SKIP_PREFLIGHT=on\n"],
  ])(
    "ONEUPTIME_SKIP_PREFLIGHT %s skips them, as it skips npm start's: nothing asked, nothing said",
    (_case, env, setting) => {
      inFolder(
        `IMAGE_REGISTRY=https://registry.example.com\n${setting}`,
        (directory) => {
          const out = logger();
          const docker = dockerAnswering("|");

          expect(
            checkBeforePull({
              cwd: directory,
              env: Object.assign({ HTTPS_PROXY: PROXY }, env),
              log: out.log,
              command: "npm run update",
              runCommand: docker.runCommand,
            }),
          ).toBe(true);
          expect(docker.asked).toEqual([]);
          expect(out.lines).toEqual([]);
        },
      );
    },
  );
});

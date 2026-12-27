"use strict";

/**
 * ./oneuptime (#12840): OneUptime's everyday operations on Docker Compose
 * in one command, which acts on the installation's own Compose project
 * alone, reads a service's log with no npm, changes the address, HTTPS and
 * products of an installation that has a config.env, and makes the doctor
 * name its commands.
 *
 * The command is run as an operator runs it, with a stand-in docker that
 * notes what it was asked; nothing reaches Docker.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  COMMAND_ENV,
  operatorWordsOf,
} = require("../../Scripts/Install/OneUptimeCommand");
const Configure = require("../../Scripts/Install/Configure");
const Config = require("../../Scripts/Install/Config");
const {
  USERS,
  othersConfig,
  onFullDisk,
} = require("./Utils/ConfigFileSystems");

const REPO_ROOT = path.resolve(__dirname, "../..");
const COMMAND = path.join(REPO_ROOT, "oneuptime");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);

// The utilities the command and WithConfig.sh may use, and no npm or node.
const UTILITIES = ["sh", "dirname", "cat", "readlink", "id", "ls", "printf"];

let work;

beforeEach(() => {
  work = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-command-"));
});

afterEach(() => {
  fs.rmSync(work, { recursive: true, force: true });
});

/*
 * A folder of the utilities, a docker that writes what it was asked to
 * calls.txt, and neither npm nor node: the PATH of a server with Docker
 * alone.
 */
const dockerOnlyPath = () => {
  const bin = path.join(work, "bin");

  fs.mkdirSync(bin);

  for (const name of UTILITIES) {
    const found = spawnSync("sh", ["-c", `command -v ${name}`], {
      encoding: "utf8",
    }).stdout.trim();

    if (found.indexOf("/") === 0) {
      fs.symlinkSync(found, path.join(bin, name));
    }
  }

  fs.writeFileSync(
    path.join(bin, "docker"),
    `#!/bin/sh\nfor argument in "$@"; do printf '%s\\n' "$argument"; done > "${path.join(work, "calls.txt")}"\n`,
    { mode: 0o755 },
  );

  return bin;
};

// Runs ./oneuptime with the arguments, on a server with Docker alone; what docker was asked, or null.
const runWithDockerOnly = (args) => {
  const result = spawnSync(COMMAND, args, {
    cwd: work,
    encoding: "utf8",
    env: { PATH: dockerOnlyPath(), HOME: work },
    input: "",
  });
  const calls = path.join(work, "calls.txt");

  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    docker: fs.existsSync(calls)
      ? fs.readFileSync(calls, "utf8").trim().split("\n")
      : null,
  };
};

describe("./oneuptime", () => {
  test("is POSIX sh, and executable", () => {
    expect(spawnSync("sh", ["-n", COMMAND]).status).toBe(0);
    expect(fs.statSync(COMMAND).mode & 0o111).not.toBe(0);
    expect(fs.readFileSync(COMMAND, "utf8").split("\n")[0]).toBe("#!/bin/sh");
  });

  describe("on a server with Docker and neither npm nor Node.js", () => {
    test.each([
      [
        ["logs", "app"],
        ["compose", "logs", "--tail=100", "app"],
      ],
      [
        ["logs", "app", "worker", "-f"],
        ["compose", "logs", "--tail=100", "app", "worker", "-f"],
      ],
      [
        ["follow-logs", "app"],
        ["compose", "logs", "-f", "--tail=100", "app"],
      ],
      [["ps"], ["compose", "ps"]],
      [["stop"], ["compose", "down", "--remove-orphans"]],
      [
        ["stop", "worker"],
        ["compose", "stop", "worker"],
      ],
      [
        ["restart", "app"],
        ["compose", "restart", "app"],
      ],
      [["uninstall"], ["compose", "down", "--remove-orphans"]],
    ])(
      "%j asks Docker Compose for this project alone: %j",
      (args, expected) => {
        const result = runWithDockerOnly(args);

        expect(result.stderr).toBe("");
        expect(result.status).toBe(0);
        expect(result.docker).toEqual(expected);
      },
    );

    test("an operation that needs Node.js says so, and how to get it", () => {
      const result = runWithDockerOnly(["doctor"]);

      expect(result.status).toBe(1);
      expect(result.stderr).toContain("needs Node.js");
      expect(result.docker).toBeNull();
    });

    // npm run upgrade runs npm start's steps itself, npm run status-check among them (#12894).
    test("upgrade says it needs npm, and that update does not, before it changes anything", () => {
      const result = runWithDockerOnly(["upgrade"]);

      expect(result.status).toBe(1);
      expect(result.stderr).toContain(
        "upgrade runs npm start's steps with npm, which is not installed",
      );
      expect(result.stderr).toContain("update, which needs Node.js alone");
      expect(result.docker).toBeNull();
    });

    test("uninstall --delete-data removes nothing unless delete is typed at a terminal", () => {
      const result = runWithDockerOnly(["uninstall", "--delete-data"]);

      expect(result.status).toBe(2);
      expect(result.stderr).toContain("nothing was removed");
      expect(result.docker).toBeNull();
    });
  });

  test("help lists the operations, and none of the maintainers' or host-wide scripts", () => {
    const result = spawnSync(COMMAND, ["help"], { encoding: "utf8" });

    expect(result.status).toBe(0);

    for (const operation of [
      "start",
      "stop",
      "restart",
      "status",
      "logs",
      "configure",
      "config set",
      "doctor",
      "update",
      "upgrade",
      "backup",
      "cleanup",
      "enable-boot",
      "uninstall",
    ]) {
      expect(result.stdout).toContain(`  ${operation}`);
    }

    for (const never of ["prune", "deploy", "lint", "remove-all"]) {
      expect(result.stdout).not.toContain(never);
    }
  });

  test("refuses a script of package.json that is not an operation", () => {
    const result = spawnSync(COMMAND, ["lint"], { encoding: "utf8" });

    expect(result.status).toBe(2);
    expect(result.stderr).toContain(
      "lint is not one of OneUptime's operations",
    );
  });

  /*
   * start, update and the rest run package.json's scripts as npm runs
   * them, with Node.js and without npm: the services as npm start
   * --services= gave them, each npm run in a script through ./oneuptime,
   * and the arguments after the script.
   */
  test("runs package.json's scripts as npm runs them, without npm", () => {
    const folder = path.join(work, "oneuptime");

    fs.mkdirSync(folder);
    fs.copyFileSync(COMMAND, path.join(folder, "oneuptime"));
    fs.writeFileSync(
      path.join(folder, "package.json"),
      JSON.stringify({
        scripts: {
          start: 'echo "services=$npm_config_services" && npm run status-check',
          "status-check": "echo checked",
          update: "echo update",
        },
      }),
    );

    const bin = path.join(work, "node-only");

    fs.mkdirSync(bin);
    fs.symlinkSync(process.execPath, path.join(bin, "node"));

    const env = {
      PATH: `${bin}${path.delimiter}${dockerOnlyPath()}`,
      HOME: work,
    };
    const started = spawnSync(
      "sh",
      [path.join(folder, "oneuptime"), "start", "app", "worker"],
      { cwd: work, encoding: "utf8", env: env },
    );
    const updated = spawnSync(
      "sh",
      [path.join(folder, "oneuptime"), "update", "--keep-old-images"],
      { cwd: work, encoding: "utf8", env: env },
    );

    expect(started.stderr).toBe("");
    expect(started.stdout).toBe("services=app worker\nchecked\n");
    expect(updated.stdout).toBe("update --keep-old-images\n");
  });

  test("stops and removes nothing outside OneUptime's Compose project", () => {
    const code = fs
      .readFileSync(COMMAND, "utf8")
      .split("\n")
      .filter((line) => {
        return !line.trim().startsWith("#");
      });

    // Docker only through WithConfig.sh's docker compose, in this folder; and Docker's own service.
    expect(
      code.filter((line) => {
        return /\bdocker\b/.test(line) && !/systemctl enable docker/.test(line);
      }),
    ).toEqual(['    sh ./Scripts/Install/WithConfig.sh docker compose "$@"']);

    for (const [name, script] of Object.entries(ROOT_PACKAGE.scripts)) {
      expect({
        name,
        hostWide:
          /docker (system|container|image|volume|network) prune|docker ps -a|docker (stop|rm|rmi) \$\(/.test(
            script,
          ),
      }).toEqual({ name, hostWide: false });
    }

    for (const gone of [
      "prune",
      "remove-all-containers",
      "auth-test",
      "auth-prod",
      "deploy-test",
      "deploy-prod",
      "template-deploy-test",
    ]) {
      expect(ROOT_PACKAGE.scripts[gone]).toBeUndefined();
    }
  });
});

describe("the commands the doctor names, run by ./oneuptime", () => {
  test.each([
    [
      "Read the lines above. For more, run npm run logs -- app.",
      "Read the lines above. For more, run ./oneuptime logs app.",
    ],
    [
      "Read the lines above. For more, run npm run logs -- app worker and npm run ps.",
      "Read the lines above. For more, run ./oneuptime logs app worker and ./oneuptime ps.",
    ],
    [
      "Follow it with npm run follow-logs -- app.",
      "Follow it with ./oneuptime follow-logs app.",
    ],
    // Older server text that still writes --services= (#13162).
    [
      "Read the lines above. For more, run npm run logs --services=app.",
      "Read the lines above. For more, run ./oneuptime logs app.",
    ],
    [
      "Read the lines above. For more, run npm run logs --services=app,worker.",
      "Read the lines above. For more, run ./oneuptime logs app worker.",
    ],
    [
      "Run npm run doctor -- --fix, then npm start.",
      "Run ./oneuptime doctor --fix, then ./oneuptime start.",
    ],
    [
      "ONEUPTIME_UPDATE_TO=18.4.0 npm run update",
      "ONEUPTIME_UPDATE_TO=18.4.0 ./oneuptime update",
    ],
    ["Run npm run backup -- --verify.", "Run ./oneuptime backup --verify."],
    // npm run upgrade (#12894), and npm run upgrade-postgres, each by its own name.
    [
      "Run npm run upgrade, or npm run upgrade-postgres first.",
      "Run ./oneuptime upgrade, or ./oneuptime upgrade-postgres first.",
    ],
    ["npm stop", "./oneuptime stop"],
    // Not an operation: as it is.
    ["npm run generate-settings", "npm run generate-settings"],
  ])("%s", (said, expected) => {
    expect(operatorWordsOf(said, "./oneuptime")).toBe(expected);
    // Run by npm: as it always was.
    expect(operatorWordsOf(said, null)).toBe(said);
  });

  test("npm run doctor names npm's, and ./oneuptime doctor its own", () => {
    const folder = path.join(work, "empty");

    fs.mkdirSync(folder);

    const doctorOf = (env) => {
      return spawnSync(
        process.execPath,
        [path.join(REPO_ROOT, "Scripts/Install/Doctor.js")],
        {
          cwd: folder,
          encoding: "utf8",
          env: Object.assign({ PATH: process.env.PATH, HOME: work }, env),
        },
      );
    };
    const byNpm = doctorOf({});
    const byCommand = doctorOf({ [COMMAND_ENV]: "./oneuptime" });

    expect(byNpm.stdout).toContain("npm run doctor");
    expect(byCommand.stdout).not.toMatch(/\bnpm (run|start)\b/);
    expect(byCommand.stdout).toContain("./oneuptime doctor");
    expect(byCommand.status).toBe(byNpm.status);
  });
});

// A config.env as the installer leaves it, at its defaults.
const CONFIG = [
  "# The address people open OneUptime at.",
  "HOST=localhost",
  "PROVISION_SSL=false",
  "HTTP_PROTOCOL=http",
  "LETS_ENCRYPT_NOTIFICATION_EMAIL=",
  "TRUSTED_PROXY_HOPS=1",
  "SERVER_PRODUCTS=everything",
  "",
].join("\n");

describe("./oneuptime configure", () => {
  const configure = async (given) => {
    const said = [];
    const started = [];

    fs.writeFileSync(path.join(work, "config.env"), given.config || CONFIG);

    const code = await Configure.run({
      cwd: work,
      env: { [COMMAND_ENV]: "./oneuptime" },
      argv: given.argv || [],
      log: (line) => {
        said.push(line);
      },
      interactive: Boolean(given.answers),
      ask: (question) => {
        said.push(question);
        return Promise.resolve(given.answers.shift());
      },
      start: (cwd) => {
        started.push(cwd);
        return given.startCode || 0;
      },
      // config.env as another user sees it (ConfigFileSystems.js).
      fileSystem: given.fileSystem,
      uid: given.uid,
    });

    return {
      code: code,
      said: said.join("\n"),
      started: started,
      config: fs.readFileSync(path.join(work, "config.env"), "utf8"),
    };
  };

  test("changes the address, HTTPS and products of an existing config.env, and starts OneUptime with them", async () => {
    const result = await configure({
      argv: [
        "--host",
        "https://oneuptime.example.com/",
        "--https",
        "letsencrypt",
        "--email",
        "ops@example.com",
        "--products",
        "monitoring-and-status-pages",
      ],
    });

    expect(result.code).toBe(0);
    expect(result.config).toBe(
      [
        "# The address people open OneUptime at.",
        "HOST=oneuptime.example.com",
        "PROVISION_SSL=true",
        "HTTP_PROTOCOL=https",
        "LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@example.com",
        "TRUSTED_PROXY_HOPS=1",
        "SERVER_PRODUCTS=monitoring-and-status-pages",
        "",
      ].join("\n"),
    );
    expect(result.said).toContain("  HOST=oneuptime.example.com in config.env");
    expect(result.started).toEqual([work]);
  });

  test("asks each question at a terminal, with what config.env says now as the answer to Enter", async () => {
    const result = await configure({
      config: CONFIG.replace("HOST=localhost", "HOST=status.example.com"),
      answers: ["", "3", "2"],
    });

    expect(result.said).toContain("Address [status.example.com]: ");
    expect(result.said).toContain("HTTPS mode [1]: ");
    expect(result.said).toContain("Products [1]: ");
    expect(result.config).toContain("HOST=status.example.com\n");
    // Your own reverse proxy, as the installer sets it.
    expect(result.config).toContain("HTTP_PROTOCOL=https\n");
    expect(result.config).toContain("PROVISION_SSL=false\n");
    expect(result.config).toContain("TRUSTED_PROXY_HOPS=2\n");
    expect(result.config).toContain(
      "SERVER_PRODUCTS=monitoring-and-status-pages\n",
    );
    expect(result.started).toEqual([work]);
  });

  test("nothing to change starts nothing", async () => {
    const result = await configure({
      argv: ["--host", "localhost", "--https", "http"],
    });

    expect(result.code).toBe(0);
    expect(result.config).toBe(CONFIG);
    expect(result.started).toEqual([]);
  });

  test("Enter keeps your own certificate's settings: it reads as your own proxy, and keeps TRUSTED_PROXY_HOPS=1 (#12971)", async () => {
    // HTTPS with your own certificate for HOST, served by the ingress with no proxy in front.
    const ownCertificate = CONFIG.replace(
      "HTTP_PROTOCOL=http",
      "HTTP_PROTOCOL=https",
    ).concat(
      "SSL_CERTIFICATE_FILE=./certs/oneuptime.crt\n",
      "SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key\n",
    );
    const result = await configure({
      config: ownCertificate,
      answers: ["", "", ""],
    });

    expect(result.said).toContain("HTTPS mode [3]: ");
    expect(result.code).toBe(0);
    expect(result.config).toBe(ownCertificate);
    expect(result.said).toContain("nothing changed");
    expect(result.started).toEqual([]);
  });

  test("--https with the mode config.env has keeps its settings, and still changes the email", async () => {
    // Let's Encrypt behind one more proxy than the installer sets.
    const letsEncrypt = CONFIG.replace(
      "PROVISION_SSL=false",
      "PROVISION_SSL=true",
    )
      .replace("HTTP_PROTOCOL=http", "HTTP_PROTOCOL=https")
      .replace("TRUSTED_PROXY_HOPS=1", "TRUSTED_PROXY_HOPS=2");
    const result = await configure({
      config: letsEncrypt,
      argv: ["--https", "letsencrypt", "--email", "ops@example.com"],
    });

    expect(result.code).toBe(0);
    expect(result.config).toBe(
      letsEncrypt.replace(
        "LETS_ENCRYPT_NOTIFICATION_EMAIL=",
        "LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@example.com",
      ),
    );
    expect(result.started).toEqual([work]);
  });

  test("--no-restart changes config.env only, and names the command that applies it", async () => {
    const result = await configure({
      argv: ["--products", "incident-response", "--no-restart"],
    });

    expect(result.config).toContain("SERVER_PRODUCTS=incident-response\n");
    expect(result.started).toEqual([]);
    expect(result.said).toContain("run ./oneuptime start");
  });

  test.each([
    [["--host", "2001:db8::1"], "in brackets"],
    [["--host", "oneuptime example"], "not an address people can open"],
    [["--https", "tls"], "--https takes http, letsencrypt or proxy"],
    [["--products", "logs"], "--products takes everything"],
  ])("%j cannot be used, and changes nothing", async (argv, why) => {
    const result = await configure({ argv: argv });

    expect(result.code).toBe(2);
    expect(result.said).toContain(why);
    expect(result.config).toBe(CONFIG);
    expect(result.started).toEqual([]);
  });

  test("a start that fails is exit code 1", async () => {
    const result = await configure({
      argv: ["--host", "oneuptime.example.com"],
      startCode: 3,
    });

    expect(result.code).toBe(1);
  });

  test("on a full disk, config.env is as it was, OneUptime is not restarted, and it says why and what to run (#13029)", async () => {
    // Room for the test's own config.env, and none for the change.
    const result = await onFullDisk(
      () => {
        return configure({ argv: ["--host", "oneuptime.example.com"] });
      },
      { room: 1 },
    );

    expect(result.code).toBe(1);
    expect(result.config).toBe(CONFIG);
    expect(result.started).toEqual([]);
    expect(result.said.split("\n").slice(-1)).toEqual([
      "config.env could not be changed, so it is as it was: the disk it is on is full (ENOSPC). Free up space on that disk, then run ./oneuptime configure again.",
    ]);
    expect(
      fs.readdirSync(work).filter((name) => {
        return name.startsWith("config.env.");
      }),
    ).toEqual([]);
  });

  /*
   * A config.env that is there is never called missing (#13237): one this
   * user may not read is said to be whose, with what to run, as npm start
   * and npm run doctor say it; any other error is named.
   */
  test("another user's config.env, private to them: says whose it is and to run ./oneuptime configure as them, and changes nothing", async () => {
    const result = await configure({
      argv: ["--host", "oneuptime.example.com"],
      fileSystem: othersConfig(work),
      uid: USERS.bob,
    });

    expect(result.code).toBe(2);
    expect(result.said).toBe(
      [
        "config.env is here, but bob cannot read it: it belongs to alice, with mode 600. It holds OneUptime's passwords and keys, so only its owner reads it.",
        "    Run ./oneuptime configure as alice, or make config.env yours: sudo chown bob config.env",
      ].join("\n"),
    );
    expect(result.config).toBe(CONFIG);
    expect(result.started).toEqual([]);
  });

  test.each([
    [
      "no config.env: says so, where it looked, and how a new installation gets one",
      () => {},
      (folder) => {
        return `There is no config.env in ${folder}: run this in the folder OneUptime is installed in. A new installation gets its config.env from the installer, or from config.example.env.`;
      },
    ],
    [
      "a folder by config.env's name: names the error",
      (folder) => {
        fs.mkdirSync(path.join(folder, "config.env"));
      },
      () => {
        return "config.env could not be read (EISDIR).";
      },
    ],
  ])("%s, and exit 2", async (_how, prepare, expected) => {
    const said = [];

    prepare(work);

    const code = await Configure.run({
      cwd: work,
      env: { [COMMAND_ENV]: "./oneuptime" },
      argv: ["--host", "oneuptime.example.com"],
      log: (line) => {
        said.push(line);
      },
      interactive: false,
      start: () => {
        throw new Error("nothing starts");
      },
    });

    expect(code).toBe(2);
    expect(said).toEqual([expected(work)]);
  });
});

describe("./oneuptime config get and set", () => {
  // What `docker compose config --format json` renders: the services that read HOST, and one that does not.
  const RENDERED = {
    services: {
      app: { environment: { HOST: "oneuptime.example.com" } },
      ingress: { environment: { HOST: "oneuptime.example.com" } },
      postgres: { environment: { POSTGRES_DB: "oneuptimedb" } },
    },
  };

  // rendered: what Docker Compose renders, or null when it cannot (no Docker).
  // access: config.env as another user sees it (ConfigFileSystems.js).
  const config = (argv, rendered, access) => {
    const said = [];
    const ran = [];

    fs.copyFileSync(
      path.join(REPO_ROOT, "config.example.env"),
      path.join(work, "config.example.env"),
    );
    fs.copyFileSync(
      path.join(REPO_ROOT, "docker-compose.base.yml"),
      path.join(work, "docker-compose.base.yml"),
    );

    if (!fs.existsSync(path.join(work, "config.env"))) {
      fs.writeFileSync(path.join(work, "config.env"), CONFIG);
    }

    const code = Config.run(
      argv,
      Object.assign(
        {
          cwd: work,
          env: { [COMMAND_ENV]: "./oneuptime" },
          log: (line) => {
            said.push(line);
          },
          runCommand: (command, args, options) => {
            ran.push([command].concat(args).join(" "));
            expect(options.cwd).toBe(work);

            return rendered
              ? { status: 0, stdout: JSON.stringify(rendered), stderr: "" }
              : { status: 127, stdout: "", stderr: "docker: not found" };
          },
        },
        access || {},
      ),
    );

    return { code: code, said: said.join("\n"), ran: ran };
  };

  test("get and set of another user's config.env, private to them: say whose it is and what to run, not that there is none, and change nothing (#13237)", () => {
    fs.writeFileSync(path.join(work, "config.env"), CONFIG);

    const access = { fileSystem: othersConfig(work), uid: USERS.bob };
    const whose =
      "config.env is here, but bob cannot read it: it belongs to alice, with mode 600. It holds OneUptime's passwords and keys, so only its owner reads it.";
    const get = config(["get", "HOST"], RENDERED, access);
    const set = config(
      ["set", "HOST", "oneuptime.example.com"],
      RENDERED,
      access,
    );

    expect(get).toEqual({
      code: 2,
      said: [
        whose,
        "    Run ./oneuptime config get as alice, or make config.env yours: sudo chown bob config.env",
      ].join("\n"),
      ran: [],
    });
    expect(set).toEqual({
      code: 2,
      said: [
        whose,
        "    Run ./oneuptime config set as alice, or make config.env yours: sudo chown bob config.env",
      ].join("\n"),
      ran: [],
    });
    expect(fs.readFileSync(path.join(work, "config.env"), "utf8")).toBe(CONFIG);
  });

  test("get with no config.env says there is none, and where it looked", () => {
    const said = [];

    expect(
      Config.run(["get", "HOST"], {
        cwd: work,
        env: { [COMMAND_ENV]: "./oneuptime" },
        log: (line) => {
          said.push(line);
        },
      }),
    ).toBe(2);
    expect(said).toEqual([
      `There is no config.env in ${work}. Run this in the folder OneUptime is installed in.`,
    ]);
  });

  test("set changes one setting as by hand, says which services start with it, and get reads it", () => {
    const set = config(["set", "HOST", "oneuptime.example.com"], RENDERED);

    expect(set.code).toBe(0);
    expect(set.said).toBe(
      "HOST=oneuptime.example.com in config.env. It applies once OneUptime starts with it: run ./oneuptime start, which recreates the app and ingress services, as they read it.",
    );
    expect(fs.readFileSync(path.join(work, "config.env"), "utf8")).toBe(
      CONFIG.replace("HOST=localhost", "HOST=oneuptime.example.com"),
    );
    // Rendered with the config.env it changed, as npm start renders it.
    expect(set.ran).toEqual([
      `sh ${path.join(REPO_ROOT, "Scripts", "Install", "WithConfig.sh")} docker compose config --format json`,
    ]);

    const get = config(["get", "HOST"], RENDERED);

    expect(get).toEqual({ code: 0, said: "oneuptime.example.com", ran: [] });
  });

  test("set on a full disk: config.env is as it was, and it says why and what to run (#13029)", () => {
    fs.writeFileSync(path.join(work, "config.env"), CONFIG);

    const set = onFullDisk(() => {
      return config(["set", "HOST", "oneuptime.example.com"], RENDERED);
    });

    expect(set.code).toBe(1);
    expect(set.said).toBe(
      "config.env could not be changed, so HOST is as it was: the disk it is on is full (ENOSPC). Free up space on that disk, then run ./oneuptime config set again.",
    );
    expect(set.ran).toEqual([]);
    expect(fs.readFileSync(path.join(work, "config.env"), "utf8")).toBe(CONFIG);
    expect(
      fs.readdirSync(work).filter((name) => {
        return name.startsWith("config.env.");
      }),
    ).toEqual([]);
  });

  test("set without Docker Compose to ask still says how the change applies", () => {
    const set = config(["set", "HOST", "oneuptime.example.com"], null);

    expect(set.code).toBe(0);
    expect(set.said).toContain(
      "run ./oneuptime start, which recreates the containers whose settings changed",
    );
  });

  test("set of a starting value says the Admin Dashboard's page changes it: once it is saved, or as soon as the server is no longer new (#20666)", () => {
    const signup = config(["set", "DISABLE_SIGNUP", "true"], RENDERED);

    expect(signup).toEqual({
      code: 0,
      said: "DISABLE_SIGNUP=true in config.env. Only a new server reads it, once: on one that has started before, change it in the Admin Dashboard, at /admin/settings/authentication.",
      ran: [],
    });
    expect(config(["get", "DISABLE_SIGNUP"])).toEqual({
      code: 0,
      said: "true",
      ran: [],
    });

    const products = config(["set", "SERVER_PRODUCTS", "monitors"], {
      services: { app: { environment: { SERVER_PRODUCTS: "monitors" } } },
    });

    expect(products.said).toBe(
      "SERVER_PRODUCTS=monitors in config.env. It applies once OneUptime starts with it: run ./oneuptime start, which recreates the app service, as it reads it. Once it is saved in the Admin Dashboard, at /admin/settings/products, change it there.",
    );
  });

  test("set refuses a name no part of OneUptime reads, with the one probably meant", () => {
    const result = config(["set", "PROVISON_SSL", "true"]);

    expect(result.code).toBe(2);
    expect(result.said).toContain("PROVISION_SSL");
    expect(fs.readFileSync(path.join(work, "config.env"), "utf8")).toBe(CONFIG);
  });

  test("get of a setting config.env does not set says OneUptime uses its default", () => {
    expect(config(["get", "SMTP_HOST"]).code).toBe(1);
  });
});

describe("npm run logs names services after --, never --services= (#13162)", () => {
  const DEPRECATED_LOGS_FLAG =
    /\bnpm run (?:logs|follow-logs|save-logs|write-logs)\s+--services=/;

  const filesUnder = (relativePath) => {
    const full = path.join(REPO_ROOT, relativePath);

    if (!fs.statSync(full).isDirectory()) {
      return [relativePath];
    }

    const found = [];
    const walk = (dir, prefix) => {
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const nextRelative = path.posix.join(prefix, entry.name);
        const nextFull = path.join(dir, entry.name);

        if (entry.isDirectory()) {
          walk(nextFull, nextRelative);
        } else if (entry.isFile()) {
          found.push(nextRelative);
        }
      }
    };

    walk(full, relativePath);

    return found.sort();
  };

  test("no health fix, locale, install script, diagnose.sh, status script or docs page writes npm run logs --services=", () => {
    const targets = [
      ...filesUnder("packages/Common/Types/InstallationHealth"),
      ...filesUnder("packages/App/FeatureSet/AdminDashboard/src/Pages/Health"),
      ...filesUnder("packages/App/FeatureSet/AdminDashboard/src/Locales"),
      ...filesUnder("rust/locales"),
      ...filesUnder("Scripts/Install").filter((file) => {
        // Keeps SERVICES_PATTERN to translate text from older servers.
        return file !== "Scripts/Install/OneUptimeCommand.js";
      }),
      "HelmChart/Public/diagnose.sh",
      "Tests/Scripts/endpoint-status.sh",
      ...filesUnder("packages/App/FeatureSet/Docs/Content"),
    ];
    const offenders = [];

    for (const file of targets) {
      const lines = fs
        .readFileSync(path.join(REPO_ROOT, file), "utf8")
        .split("\n");

      for (let i = 0; i < lines.length; i++) {
        if (DEPRECATED_LOGS_FLAG.test(lines[i])) {
          offenders.push(`${file}:${i + 1}: ${lines[i].trim()}`);
        }
      }
    }

    expect(offenders).toEqual([]);
  });

  test("npm run logs accepts positional services after -- while keeping $npm_config_services for older callers", () => {
    expect(ROOT_PACKAGE.scripts.logs).toBe(
      "sh ./Scripts/Install/WithConfig.sh docker compose logs --tail=100 $npm_config_services",
    );
    expect(ROOT_PACKAGE.scripts["follow-logs"]).toBe(
      "sh ./Scripts/Install/WithConfig.sh docker compose logs -f --tail=100 $npm_config_services",
    );
  });
});

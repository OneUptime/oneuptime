"use strict";

/**
 * The standalone quickstart's doctor (#12818).
 *
 * compose.quickstart.yml runs OneUptime with neither the repository nor
 * Node.js on the host, so its people had no npm run doctor: only
 * `docker compose ps` and `logs`. Its doctor service runs
 * Scripts/Install/QuickstartDoctor.js on the app's image, on the
 * quickstart's network:
 *
 *   docker compose -f compose.quickstart.yml run --rm doctor
 *
 * Here it runs as that service does, with this machine's node, against
 * stand-ins for the app, PostgreSQL, Valkey, ClickHouse and Docker: it
 * prints the server's findings on a healthy install and on a broken one,
 * says PostgreSQL does not answer when PostgreSQL is stopped, and prints
 * --json and --quiet as npm run doctor does. What OneUptime answers it
 * says with the doctors' one renderer (ServerFindings.js, #12819) - its
 * notes, guides and lines too - in its own words: the quickstart's
 * commands and .env, never npm's, config.env or kubectl. Then the compose
 * file, the App image, which must hold every module it requires, and the
 * docs that make it so.
 */

const fs = require("fs");
const http = require("http");
const net = require("net");
const os = require("os");
const path = require("path");
const { builtinModules } = require("module");
const { spawn, spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { finding } = require("../../Scripts/Install/DoctorFinding");
const DoctorOutput = require("../../Scripts/Install/DoctorOutput");
const ServerFindings = require("../../Scripts/Install/ServerFindings");
const npmRunDoctor = require("../../Scripts/Install/Doctor");
const quickstartDoctor = require("../../Scripts/Install/QuickstartDoctor");
const { reportProblemsOf } = require("./Utils/DoctorReportSchema");
const { parseStages } = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "../..");
const INSTALL_FOLDER = path.join(REPO_ROOT, "Scripts/Install");
const SCRIPT = path.join(INSTALL_FOLDER, "QuickstartDoctor.js");
const COMPOSE_FILE = path.join(REPO_ROOT, "compose.quickstart.yml");
const DOCTOR = "docker compose -f compose.quickstart.yml run --rm doctor";
const WITH_SOCKET =
  "docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor";
const KEY = "3b9f1c7e5a2d48f6b0e9c3a7d1f5b8e2c6a4d0f9e3b7c1a5d8f2e6b0c4a9d3f7";
const HOST = "oneuptime.example.com";

const EMAIL_NOT_SET_UP = {
  id: "setup-email",
  level: "fix",
  title: "Email",
  sentence: "Not set up yet: OneUptime cannot send invitations.",
  fixSentence: "Finish it on the Server Setup page.",
  adminPath: "/admin/settings/email",
};

const POSTGRES_NOT_ANSWERING = {
  id: "postgres-not-answering",
  level: "fix",
  title: "PostgreSQL",
  sentence: "Does not answer, so nothing can be read or saved.",
  fixSentence: "Start PostgreSQL.",
};

// OneUptime's answer when it finds nothing wrong with itself.
const HEALTHY = {
  findings: [],
  checked: ["postgres", "clickhouse", "valkey", "queue-workers"],
  unchecked: [],
  version: { current: "14.0.109", latest: "14.0.109" },
};

// ...and when it does.
const BROKEN = {
  findings: [EMAIL_NOT_SET_UP],
  checked: ["postgres", "clickhouse", "valkey", "queue-workers"],
  unchecked: [],
  version: { current: "14.0.109" },
};

/*
 * A newer release with nothing to read before taking it: worth knowing,
 * nothing to fix (#12885). Its fix is the server's own words, as it says
 * them where it is not told it runs on Docker Compose or Kubernetes.
 */
const UPDATE_WITH_NOTHING_TO_READ = {
  id: "update-available",
  level: "info",
  title: "Version",
  sentence:
    "This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
  fixSentence:
    "Back up, then update: npm run update on Docker Compose, helm upgrade on Kubernetes.",
  adminPath: null,
  guidePath: "/docs/installation/upgrading",
};

// ...and one with breaking changes in between, each a line under it.
const UPDATE_WITH_BREAKING_CHANGES = Object.assign(
  {},
  UPDATE_WITH_NOTHING_TO_READ,
  {
    level: "warn",
    sentence:
      "This server runs OneUptime 18.0.0. 18.4.0 is out, with 2 breaking changes in between. Read them before you update.",
    details: [
      "18.4.0: Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
      "18.1.0: Helm: The chart needs Helm 3.14 (#12300)",
    ],
  },
);

// A finding fixed on a page of the Admin Dashboard, and explained in a guide (#12794).
const CLICKHOUSE_DISK = {
  id: "clickhouse-disk",
  level: "warn",
  title: "ClickHouse disk",
  sentence: "ClickHouse's disk default has 9 GB free of 100 GB.",
  fixSentence: "Give the disk more space.",
  adminPath: "/admin/health/clickhouse",
  guidePath: "/docs/self-hosted/oneuptime-health#clickhouse-disk",
};

const NEWER_RELEASE = {
  current: "18.0.0",
  latest: "18.4.0",
  isUpdateAvailable: true,
};

// What the server says of its products (#7481) when SERVER_PRODUCTS in .env switched some off.
const PRODUCTS_SWITCHED_OFF = {
  source: "env",
  onCount: 4,
  switchableCount: 12,
  switchedOff: [{ title: "Logs" }, { title: "Traces" }],
  unknownNames: ["bogus"],
  isTelemetryIngestionStopped: false,
  offByIngestion: [],
  shouldSuggestStoppingIngestion: true,
};

// The quickstart's commands, and nothing of npm run doctor's, the full install's or Kubernetes'.
const NOT_THE_QUICKSTARTS = /\bnpm\b|config\.env|kubectl|\bhelm\b/;

const listen = (server, at) => {
  return new Promise((resolve) => {
    if (at) {
      server.listen(at, resolve);
    } else {
      server.listen(0, "127.0.0.1", () => {
        resolve(server.address().port);
      });
    }
  });
};

const close = (server) => {
  return new Promise((resolve) => {
    server.close(() => {
      resolve();
    });
  });
};

// A port nothing listens on: one a server had, and gave up.
const closedPort = async () => {
  const server = net.createServer();
  const port = await listen(server);

  await close(server);

  return port;
};

// Runs the doctor as its service does, with only this environment besides PATH.
const runDoctor = (args, env) => {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [SCRIPT].concat(args), {
      env: Object.assign({ PATH: process.env.PATH || "" }, env),
    });
    let stdout = "";
    let stderr = "";

    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.on("close", (code) => {
      resolve({ code: code, stdout: stdout, stderr: stderr });
    });
  });
};

describe("node Scripts/Install/QuickstartDoctor.js, as the doctor service runs it", () => {
  let work = "";
  let secrets = "";
  let ports = {};
  let servers = [];
  // What the app answers, whether it hangs up on the doctor's question instead, and what it was asked.
  const app = {
    ready: 200,
    answer: HEALTHY,
    hangsUp: false,
    presented: [],
    posts: 0,
  };

  beforeAll(async () => {
    work = fs.mkdtempSync(path.join(os.tmpdir(), "quickstart-doctor-"));
    secrets = path.join(work, "server-secrets");
    fs.mkdirSync(secrets);

    const appServer = http.createServer((req, res) => {
      if (req.method === "GET" && req.url === "/status/ready") {
        res.writeHead(app.ready);
        res.end(app.ready === 200 ? "ok" : "PostgreSQL is not ready");
        return;
      }

      if (req.method === "POST" && req.url === "/api/admin/health/doctor") {
        app.posts++;
        app.presented.push(req.headers["clusterkey"]);

        if (app.hangsUp) {
          req.socket.destroy();
          return;
        }

        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify(app.answer));
        return;
      }

      res.writeHead(404);
      res.end();
    });
    // Takes a connection, as PostgreSQL does, and waits for its client to speak.
    const postgres = net.createServer(() => {});
    const valkey = net.createServer((socket) => {
      socket.on("data", () => {
        socket.end("+PONG\r\n");
      });
    });
    const clickhouse = http.createServer((req, res) => {
      res.writeHead(req.url === "/ping" ? 200 : 404);
      res.end("Ok.\n");
    });

    servers = [appServer, postgres, valkey, clickhouse];
    ports = {
      app: await listen(appServer),
      postgres: await listen(postgres),
      valkey: await listen(valkey),
      clickhouse: await listen(clickhouse),
      closed: await closedPort(),
    };
  });

  afterAll(async () => {
    for (const server of servers) {
      await close(server);
    }

    fs.rmSync(work, { recursive: true, force: true });
  });

  beforeEach(() => {
    app.ready = 200;
    app.answer = HEALTHY;
    app.hangsUp = false;
    app.presented = [];
    app.posts = 0;
    fs.writeFileSync(path.join(secrets, "ONEUPTIME_SECRET"), KEY);
  });

  // The doctor service's environment, as compose.quickstart.yml gives it, with each service here.
  const envOf = (overrides) => {
    return Object.assign(
      {
        HOST: HOST,
        HTTP_PROTOCOL: "http",
        SERVER_APP_HOSTNAME: "127.0.0.1",
        APP_PORT: String(ports.app),
        DATABASE_HOST: "127.0.0.1",
        DATABASE_PORT: String(ports.postgres),
        VALKEY_HOST: "127.0.0.1",
        VALKEY_PORT: String(ports.valkey),
        CLICKHOUSE_HOST: "127.0.0.1",
        CLICKHOUSE_PORT: String(ports.clickhouse),
        DOCTOR_SECRETS_FOLDER: secrets,
        DOCTOR_DOCKER_SOCKET: path.join(work, "no-docker.sock"),
      },
      overrides || {},
    );
  };

  test("on a healthy install: each check, the server's own finding, and Everything looks right.", async () => {
    const { code, stdout, stderr } = await runDoctor([], envOf());

    expect(stderr).toBe("");
    expect(code).toBe(0);
    expect(stdout.split("\n")[0]).toBe(`Checking this OneUptime at ${HOST}:`);
    expect(stdout).toContain(
      `  ✓ PostgreSQL answers at 127.0.0.1:${ports.postgres}.`,
    );
    expect(stdout).toContain(
      `  ✓ Valkey answers at 127.0.0.1:${ports.valkey}.`,
    );
    expect(stdout).toContain(
      `  ✓ ClickHouse answers at 127.0.0.1:${ports.clickhouse}.`,
    );
    expect(stdout).toContain(`  ✓ The app is ready at 127.0.0.1:${ports.app}.`);
    // The server's finding on a healthy install.
    expect(stdout).toContain(
      "  ✓ PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up.",
    );
    expect(stdout).toContain("  ✓ OneUptime 14.0.109, the latest release.");
    // Without the socket, the command that shows the containers.
    expect(stdout).toContain(
      "  • The containers' states were not read: this doctor has no Docker socket.",
    );
    expect(stdout).toContain(
      `      Fix: Run docker compose -f compose.quickstart.yml ps to see them, or give the doctor the Docker socket, read-only: ${WITH_SOCKET}`,
    );
    expect(stdout.trimEnd().split("\n").pop()).toBe("Everything looks right.");
    // The key in the server-secrets volume, as the app compares it.
    expect(app.presented).toEqual([encodeURIComponent(KEY)]);
  });

  // compose.quickstart.yml starts no Valkey and leaves VALKEY_HOST empty (#17617).
  test("without Valkey, as the quickstart runs: one line says so, and nothing is wrong", async () => {
    const without = { VALKEY_HOST: "", REDIS_HOST: "" };
    app.answer = Object.assign({}, HEALTHY, {
      checked: ["postgres", "clickhouse", "queue-workers"],
      valkey: { configured: false },
    });

    const { code, stdout } = await runDoctor([], envOf(without));

    expect(code).toBe(0);
    expect(stdout).toContain(
      "  ✓ OneUptime runs without Valkey and keeps its cache itself.\n",
    );
    expect(stdout.split("Valkey")).toHaveLength(2);
    expect(stdout.trimEnd().split("\n").pop()).toBe("Everything looks right.");

    const json = await runDoctor(["--json"], envOf(without));

    expect(json.code).toBe(0);
    expect(
      JSON.parse(json.stdout)
        .findings.filter((entry) => {
          return entry.component === "valkey";
        })
        .map((entry) => {
          return entry.level;
        }),
    ).toEqual(["ok"]);
  });

  test("on a broken install: the server's findings, each with its fix, and exit 1", async () => {
    app.answer = BROKEN;

    const { code, stdout } = await runDoctor([], envOf());

    expect(code).toBe(1);
    expect(stdout).toContain(
      "  ✗ Email: Not set up yet: OneUptime cannot send invitations.\n      Fix: Set it up at http://oneuptime.example.com/admin/settings/email",
    );
    // What needs fixing comes first.
    expect(stdout.split("\n")[1]).toBe(
      "  ✗ Email: Not set up yet: OneUptime cannot send invitations.",
    );
    expect(stdout).toContain("\n1 thing to fix.\n");
    expect(stdout).toContain(
      "The Docker Compose guide has more: https://oneuptime.com/docs/installation/docker-compose",
    );
  });

  test("with PostgreSQL stopped: PostgreSQL does not answer, with how to start it, and what OneUptime says of it", async () => {
    app.ready = 503;
    app.answer = {
      findings: [POSTGRES_NOT_ANSWERING],
      checked: ["clickhouse", "valkey"],
      unchecked: [],
    };

    const { code, stdout } = await runDoctor(
      [],
      envOf({ DATABASE_PORT: String(ports.closed) }),
    );

    expect(code).toBe(1);
    expect(stdout).toContain(
      `  ✗ PostgreSQL does not answer at 127.0.0.1:${ports.closed} (nothing listens on port ${ports.closed}), so OneUptime can neither read nor save anything.`,
    );
    expect(stdout).toContain(
      `  ✗ The app answers at 127.0.0.1:${ports.app}, but is not ready (HTTP 503: PostgreSQL is not ready).`,
    );
    // Asked though not ready: OneUptime still says what it sees of itself.
    expect(stdout).toContain(
      "  ✗ PostgreSQL: Does not answer, so nothing can be read or saved.\n      Fix: Start PostgreSQL.",
    );
    expect(stdout).toContain("\n3 things to fix.\n");
  });

  test("with the app down: says so, and asks OneUptime nothing", async () => {
    const { code, stdout } = await runDoctor(
      [],
      envOf({ APP_PORT: String(ports.closed) }),
    );

    expect(code).toBe(1);
    expect(stdout).toContain(
      `  ✗ The app does not answer at 127.0.0.1:${ports.closed} (nothing listens on port ${ports.closed}), so nobody can use OneUptime.\n      Fix: Start it with docker compose -f compose.quickstart.yml up -d, and read its log: docker compose -f compose.quickstart.yml logs app --tail=200`,
    );
    expect(app.posts).toBe(0);
  });

  // fetch rejects with an Error, said in words as the other doctors say a request that failed (#12819).
  test("when the app hangs up on the doctor's question: OneUptime did not answer, said in words, with the quickstart's fix", async () => {
    app.hangsUp = true;

    const { code, stdout } = await runDoctor([], envOf());
    const said = stdout.split("\n").find((line) => {
      return (
        line.indexOf("  ✗ OneUptime did not answer its own health check") === 0
      );
    });

    expect(code).toBe(1);
    expect(app.posts).toBe(1);
    // What went wrong in words ("other side closed"), never a bare code such as UND_ERR_SOCKET.
    expect(said).toMatch(
      /^ {2}✗ OneUptime did not answer its own health check \([a-z][^A-Z)]*\), so the doctor could not tell how its databases, migrations, queues and setup are\.$/,
    );
    expect(stdout).toContain(
      `${said}\n      Fix: Read the app's log: docker compose -f compose.quickstart.yml logs app --tail=200, then run ${DOCTOR} again.\n`,
    );
  });

  // #12885: what OneUptime says is worth knowing is a note, as npm run doctor says it.
  test("a newer release with nothing to read: a note with its guide, counted as nothing, and exit 0", async () => {
    app.answer = Object.assign({}, HEALTHY, {
      findings: [UPDATE_WITH_NOTHING_TO_READ],
      version: NEWER_RELEASE,
    });

    const { code, stdout } = await runDoctor([], envOf());

    expect(code).toBe(0);
    expect(stdout).toContain(
      [
        "  • Version: This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
        // Where updating is explained (#12794); no fix, as nothing needs doing.
        "      Guide: https://oneuptime.com/docs/installation/upgrading",
        "",
      ].join("\n"),
    );
    // A note is no fault: the server is all right.
    expect(stdout).toContain(
      "  ✓ PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up.",
    );
    expect(stdout.trimEnd().split("\n").pop()).toBe("Everything looks right.");

    // --quiet says nothing of it.
    expect(await runDoctor(["--quiet"], envOf())).toEqual({
      code: 0,
      stdout: "",
      stderr: "",
    });
  });

  test("a newer release with breaking changes in between: each a line under it, then its fix", async () => {
    app.answer = Object.assign({}, HEALTHY, {
      findings: [UPDATE_WITH_BREAKING_CHANGES],
      version: NEWER_RELEASE,
    });

    const { code, stdout } = await runDoctor([], envOf());

    expect(code).toBe(0);
    expect(stdout).toContain(
      [
        "  ! Version: This server runs OneUptime 18.0.0. 18.4.0 is out, with 2 breaking changes in between. Read them before you update.",
        "        - 18.4.0: Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
        "        - 18.1.0: Helm: The chart needs Helm 3.14 (#12300)",
        // The server's own fix, ending with its guide.
        "      Fix: Back up, then update: npm run update on Docker Compose, helm upgrade on Kubernetes. https://oneuptime.com/docs/installation/upgrading",
        "",
      ].join("\n"),
    );
    // ...which is not said twice.
    expect(stdout).not.toContain(
      "Guide: https://oneuptime.com/docs/installation/upgrading",
    );
    expect(stdout).toContain("\nNothing to fix. 1 thing worth a look.\n");

    const report = JSON.parse((await runDoctor(["--json"], envOf())).stdout);

    expect(reportProblemsOf(report)).toEqual([]);
    expect(
      report.findings.find((entry) => {
        return entry.id === "update-available";
      }).details,
    ).toEqual([
      "- 18.4.0: Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
      "- 18.1.0: Helm: The chart needs Helm 3.14 (#12300)",
    ]);
  });

  test("a finding the Admin Dashboard fixes: its page in the fix, and its guide on a line of its own (#12794)", async () => {
    app.answer = Object.assign({}, HEALTHY, { findings: [CLICKHOUSE_DISK] });

    const lines = [
      "  ! ClickHouse disk: ClickHouse's disk default has 9 GB free of 100 GB.",
      "      Fix: Give the disk more space. http://oneuptime.example.com/admin/health/clickhouse",
      "      Guide: https://oneuptime.com/docs/self-hosted/oneuptime-health#clickhouse-disk",
    ];
    const { code, stdout } = await runDoctor([], envOf());

    expect(code).toBe(0);
    expect(stdout).toContain(`${lines.join("\n")}\n`);

    // --quiet, as npm run doctor -- --quiet prints it.
    expect((await runDoctor(["--quiet"], envOf())).stdout).toBe(
      [
        "What needs attention on this server:",
        ...lines,
        "",
        "Nothing to fix. 1 thing worth a look.",
        "",
      ].join("\n"),
    );
  });

  test("the products SERVER_PRODUCTS in .env switches off: a note, and a name OneUptime does not know worth a look, in the quickstart's words (#7481)", async () => {
    app.answer = Object.assign({}, HEALTHY, {
      products: PRODUCTS_SWITCHED_OFF,
    });

    const { code, stdout } = await runDoctor([], envOf());

    expect(code).toBe(0);
    expect(stdout).toContain(
      "  • Products: 4 of 12 on, set by SERVER_PRODUCTS in .env. Switched off: Logs and Traces.\n",
    );
    expect(stdout).toContain(
      [
        "  ! SERVER_PRODUCTS in .env names what OneUptime does not know, so it left it out: bogus.",
        "      Fix: Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run docker compose -f compose.quickstart.yml up -d. See https://oneuptime.com/docs/installation/docker-compose#run-only-what-you-need",
        "",
      ].join("\n"),
    );
    expect(stdout).toContain(
      "  • Every telemetry product is switched off, but telemetry ingestion still runs. You can also stop it to save memory: set DISABLE_TELEMETRY_INGESTION=true in .env, then run docker compose -f compose.quickstart.yml up -d.\n",
    );
    expect(stdout).not.toMatch(NOT_THE_QUICKSTARTS);
    expect(stdout).toContain("\nNothing to fix. 1 thing worth a look.\n");

    const report = JSON.parse((await runDoctor(["--json"], envOf())).stdout);

    expect(reportProblemsOf(report)).toEqual([]);
    expect(
      report.findings
        .filter((entry) => {
          return entry.id.indexOf("products-") === 0;
        })
        .map((entry) => {
          return [entry.id, entry.level];
        }),
    ).toEqual([
      ["products-unknown-names", "warn"],
      ["products-switched-off", "note"],
    ]);
  });

  test.each([
    ["no key in the volume", null],
    ["the key OneUptime ships", "please-change-this-to-random-value"],
    ["the old fallback", "secret"],
  ])(
    "with %s: presents nothing, and says why it did not ask",
    async (_label, value) => {
      const keyFile = path.join(secrets, "ONEUPTIME_SECRET");

      if (value === null) {
        fs.rmSync(keyFile);
      } else {
        fs.writeFileSync(keyFile, value);
      }

      const { code, stdout } = await runDoctor([], envOf());

      expect(app.posts).toBe(0);
      expect(code).toBe(0);
      expect(stdout).toContain(
        "  ! The cluster key is not in the server-secrets volume, or is a value OneUptime ships, so the doctor did not ask OneUptime how it is.",
      );
      expect(stdout).toContain("\nNothing to fix. 1 thing worth a look.\n");
    },
  );

  test("a key with spaces and characters a URL encodes is presented as the app reads it from the volume", async () => {
    const key = "  p@ss/w0rd?&=+%#;: with spaces  ";

    fs.writeFileSync(path.join(secrets, "ONEUPTIME_SECRET"), `${key}\n`);

    await runDoctor([], envOf());

    // "$(cat <file>)" drops the newline and keeps the spaces.
    expect(app.presented).toEqual([encodeURIComponent(key)]);
  });

  test("--json: one document of DoctorReport.schema.json, with the server's ids, and the code it exits with", async () => {
    app.answer = BROKEN;

    const { code, stdout } = await runDoctor(["--json"], envOf());
    const report = JSON.parse(stdout);

    expect(reportProblemsOf(report)).toEqual([]);
    expect(code).toBe(1);
    expect(report.exitCode).toBe(1);
    expect(report.tool).toBe("quickstart-doctor");
    expect(report.version).toBe("14.0.109");
    expect(report.target).toEqual({
      kind: "docker-compose-quickstart",
      context: null,
      namespace: null,
      release: null,
      folder: null,
      host: HOST,
    });
    expect(
      report.findings.map((entry) => {
        return [entry.id, entry.level, entry.source];
      }),
    ).toEqual([
      ["setup-email", "fix", "server"],
      ["containers-unchecked", "note", "host"],
      ["postgres-ok", "ok", "host"],
      ["valkey-ok", "ok", "host"],
      ["clickhouse-ok", "ok", "host"],
      ["app-ready", "ok", "host"],
      ["version-current", "ok", "host"],
    ]);
    expect(report.findings[0]).toEqual({
      id: "setup-email",
      level: "fix",
      source: "server",
      component: "Email",
      title: "Not set up yet: OneUptime cannot send invitations.",
      fix: "Set it up at http://oneuptime.example.com/admin/settings/email",
      details: [],
    });
    expect(report.summary).toBe("1 thing to fix.");
  });

  test("--json lists the server's checks that could not run under skipped", async () => {
    app.answer = {
      findings: [],
      checked: ["postgres", "valkey"],
      unchecked: [
        {
          check: "clickhouse-disk",
          title: "ClickHouse disk",
          sentence: "Could not be checked, as ClickHouse does not answer.",
        },
      ],
    };

    const { code, stdout } = await runDoctor(["--json"], envOf());
    const report = JSON.parse(stdout);

    expect(reportProblemsOf(report)).toEqual([]);
    expect(code).toBe(0);
    expect(report.skipped).toEqual([
      {
        id: "clickhouse-disk",
        source: "server",
        component: "ClickHouse disk",
        title: "Could not be checked, as ClickHouse does not answer.",
        fix: null,
      },
    ]);
    expect(report.summary).toBe(
      "Nothing wrong found in 2 of the server's 3 checks; 1 could not run.",
    );
  });

  test("--quiet: nothing when all is well, and only what needs attention when not", async () => {
    const healthy = await runDoctor(["--quiet"], envOf());

    expect(healthy).toEqual({ code: 0, stdout: "", stderr: "" });

    app.answer = BROKEN;

    const broken = await runDoctor(["--quiet"], envOf());

    expect(broken.code).toBe(1);
    expect(broken.stdout).toBe(
      [
        "What needs attention on this server:",
        "  ✗ Email: Not set up yet: OneUptime cannot send invitations.",
        "      Fix: Set it up at http://oneuptime.example.com/admin/settings/email",
        "",
        "1 thing to fix.",
        "",
      ].join("\n"),
    );
  });

  test("--exit-zero: exits 0 whatever it finds", async () => {
    app.answer = BROKEN;

    const { code, stdout } = await runDoctor(["--exit-zero"], envOf());

    expect(code).toBe(0);
    expect(stdout).toContain("1 thing to fix.");
  });

  test("an option it does not know: exit 2, with --json still one document", async () => {
    const said = await runDoctor(["--fix"], envOf());

    expect(said.code).toBe(2);
    expect(said.stdout).toBe(
      `--fix is not an option of the quickstart's doctor. Run ${DOCTOR} --help for its options.\n`,
    );

    const { code, stdout } = await runDoctor(["--json", "--fix"], envOf());
    const report = JSON.parse(stdout);

    expect(code).toBe(2);
    expect(reportProblemsOf(report)).toEqual([]);
    expect(report.exitCode).toBe(2);
    expect(
      report.findings.map((entry) => {
        return entry.id;
      }),
    ).toEqual(["doctor-option-invalid"]);
    expect(app.posts).toBe(0);
  });

  test("--help: how to run it, beside compose.quickstart.yml", async () => {
    const { code, stdout } = await runDoctor(["--help"], envOf());

    expect(code).toBe(0);
    expect(stdout).toContain(`  ${DOCTOR}  `);
    expect(stdout).toContain(`  ${DOCTOR} --json  `);
    expect(stdout).toContain(`  ${WITH_SOCKET}\n`);
  });

  describe("given the Docker socket", () => {
    let docker = null;
    let socket = "";
    const asked = [];
    let containers = [];

    beforeAll(async () => {
      socket = path.join(work, "docker.sock");
      docker = http.createServer((req, res) => {
        asked.push(req.url);
        res.writeHead(200, { "content-type": "application/json" });

        if (req.url.indexOf("/containers/json?") === 0) {
          res.end(JSON.stringify(containers));
          return;
        }

        // The doctor's own container, by its host name.
        res.end(
          JSON.stringify({
            Config: { Labels: { "com.docker.compose.project": "oneuptime" } },
          }),
        );
      });
      await listen(docker, socket);
    });

    afterAll(async () => {
      await close(docker);
    });

    const container = (service, state, status, oneOff) => {
      return {
        State: state,
        Status: status,
        Labels: Object.assign(
          {
            "com.docker.compose.project": "oneuptime",
            "com.docker.compose.service": service,
          },
          oneOff ? { "com.docker.compose.oneoff": "True" } : {},
        ),
      };
    };

    test("reads the containers of its own project: a stopped one is to fix, and its own run is left out", async () => {
      asked.length = 0;
      containers = [
        container("init-secrets", "exited", "Exited (0) 10 minutes ago"),
        container("app", "running", "Up 5 minutes (healthy)"),
        container("postgres", "exited", "Exited (0) 2 minutes ago"),
        container("doctor", "running", "Up 1 second", true),
      ];

      const { code, stdout } = await runDoctor(
        [],
        envOf({ DOCTOR_DOCKER_SOCKET: socket }),
      );

      expect(code).toBe(1);
      expect(stdout).toContain(
        "  ✗ postgres is not running (Exited (0) 2 minutes ago).\n      Fix: Start it with docker compose -f compose.quickstart.yml up -d, and read why it stopped: docker compose -f compose.quickstart.yml logs postgres --tail=100",
      );
      expect(stdout).not.toContain("containers' states were not read");
      expect(stdout).not.toContain("doctor is not running");
      expect(asked[0]).toBe(`/containers/${os.hostname()}/json`);

      const listed = new URL(`http://docker${asked[1]}`);

      expect(listed.pathname).toBe("/containers/json");
      expect(listed.searchParams.get("all")).toBe("1");
      expect(JSON.parse(listed.searchParams.get("filters"))).toEqual({
        label: ["com.docker.compose.project=oneuptime"],
      });
    });

    test("every container running: says so", async () => {
      containers = [
        container("init-secrets", "exited", "Exited (0) 10 minutes ago"),
        container("app", "running", "Up 5 minutes (healthy)"),
        container("postgres", "running", "Up 5 minutes (healthy)"),
      ];

      const { code, stdout } = await runDoctor(
        [],
        envOf({ DOCTOR_DOCKER_SOCKET: socket }),
      );

      expect(code).toBe(0);
      expect(stdout).toContain("  ✓ Every container runs: app, postgres.");
    });
  });
});

describe("what it says (QuickstartDoctor.js)", () => {
  const stores = quickstartDoctor.datastoresOf({});

  test("the datastores by their names on the quickstart's network, or where .env points", () => {
    expect(stores).toEqual({
      postgres: { host: "postgres", port: 5432 },
      valkey: null,
      clickhouse: { host: "clickhouse", port: 8123 },
    });
    expect(
      quickstartDoctor.datastoresOf({
        DATABASE_HOST: "db.internal",
        DATABASE_PORT: "6432",
      }).postgres,
    ).toEqual({ host: "db.internal", port: 6432 });
  });

  test("a stopped PostgreSQL has no name on the network: it does not answer, with how to start it and why it stopped", () => {
    const findings = quickstartDoctor.datastoreFindingsOf(stores, {
      postgres: { error: { code: "ENOTFOUND" } },
      valkey: null,
      clickhouse: { status: 200, body: "Ok.\n" },
    });

    expect(findings[0]).toEqual({
      id: "postgres",
      component: "postgres",
      level: "fix",
      message:
        "PostgreSQL does not answer at postgres:5432 (the name postgres does not resolve here: a stopped container has no address on the network), so OneUptime can neither read nor save anything.",
      fix: "Start it with docker compose -f compose.quickstart.yml up -d. If it stops again, read why: docker compose -f compose.quickstart.yml logs postgres --tail=100",
      details: [],
    });
    expect(
      findings.slice(1).map((entry) => {
        return [entry.id, entry.level];
      }),
    ).toEqual([
      ["valkey-not-used", "ok"],
      ["clickhouse-ok", "ok"],
    ]);
  });

  test("a datastore .env points elsewhere is checked there, and its fix says so", () => {
    const elsewhere = quickstartDoctor.datastoresOf({
      VALKEY_HOST: "cache.internal",
    });

    expect(
      quickstartDoctor
        .datastoreFindingsOf(elsewhere, {
          postgres: { answer: "" },
          valkey: { error: { code: "ETIMEDOUT" } },
          clickhouse: { status: 503, body: "" },
        })
        .filter((entry) => {
          return entry.level === "fix";
        })
        .map((entry) => {
          return [entry.message, entry.fix];
        }),
    ).toEqual([
      [
        "Valkey does not answer at cache.internal:6379 (no answer within 5 seconds), so nobody can sign in, and open pages no longer update by themselves.",
        "Check that it runs at cache.internal:6379, as VALKEY_HOST in .env says, and that this server reaches it.",
      ],
      [
        "ClickHouse answers its /ping at clickhouse:8123 with HTTP 503, not 200.",
        "Read its log: docker compose -f compose.quickstart.yml logs clickhouse --tail=100",
      ],
    ]);
  });

  test("what OneUptime did not say, and why", () => {
    const said = (response) => {
      return quickstartDoctor.serverFindingsOf(response, null).map((entry) => {
        return [entry.id, entry.level];
      });
    };

    expect(said({ keyMissing: true })).toEqual([
      ["server-key-unreadable", "warn"],
    ]);
    expect(said({ error: { code: "ECONNREFUSED" } })).toEqual([
      ["server-not-answering", "fix"],
    ]);
    expect(said({ status: 404, json: null })).toEqual([
      ["server-too-old", "warn"],
    ]);
    expect(said({ status: 401, json: null })).toEqual([
      ["server-key-refused", "warn"],
    ]);
    expect(said({ status: 500, json: null })).toEqual([
      ["server-answer-unreadable", "warn"],
    ]);
    // Its deadline, not npm run doctor's 10 seconds.
    expect(
      quickstartDoctor.serverFindingsOf({ error: { code: "ETIMEDOUT" } })[0]
        .message,
    ).toBe(
      "OneUptime did not answer its own health check within 20 seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.",
    );
    // An Error, as fetch rejects with, in words.
    expect(
      quickstartDoctor.serverFindingsOf({
        error: Object.assign(new Error("connect ECONNREFUSED 10.0.0.2:3002"), {
          code: "ECONNREFUSED",
        }),
      })[0].message,
    ).toBe(
      "OneUptime did not answer its own health check (connection refused), so the doctor could not tell how its databases, migrations, queues and setup are.",
    );
    // A key OneUptime refuses: the one in the volume, which the app and the ingress read only as they start.
    expect(quickstartDoctor.serverFindingsOf({ status: 401 })[0]).toEqual({
      id: "server-key-refused",
      level: "warn",
      message:
        "OneUptime did not accept the cluster key in the server-secrets volume, so it runs with another one and the doctor cannot ask it how it is.",
      fix: "Run docker compose -f compose.quickstart.yml up -d --force-recreate app ingress, so OneUptime runs with the key in the volume, or with ONEUPTIME_SECRET from .env.",
      details: [],
    });

    // Each fix is the quickstart's own command, never npm's, config.env or kubectl.
    for (const response of [
      { keyMissing: true },
      { error: { code: "ECONNREFUSED" } },
      { error: { code: "ETIMEDOUT" } },
      { status: 404 },
      { status: 400 },
      { status: 401 },
      { status: 500 },
    ]) {
      const [entry] = quickstartDoctor.serverFindingsOf(response, null);

      expect(entry.fix).toContain("docker compose -f compose.quickstart.yml");
      expect(entry.fix).not.toMatch(NOT_THE_QUICKSTARTS);
    }
  });

  test("why OneUptime did not say: npm run doctor's ids and levels, in the quickstart's words", () => {
    for (const response of [
      { error: { code: "ECONNREFUSED" } },
      { error: { code: "ETIMEDOUT" } },
      { status: 404 },
      { status: 400 },
      { status: 401 },
      { status: 502 },
    ]) {
      const [ours] = quickstartDoctor.serverFindingsOf(response, null);
      // npm run doctor's requests give an error by its code.
      const [theirs] = npmRunDoctor.serverFindings(
        response.error ? { error: response.error.code } : response,
        null,
      );

      expect([ours.id, ours.level]).toEqual([theirs.id, theirs.level]);
      expect(ours.fix).not.toBe(theirs.fix);
      expect(theirs.fix).toMatch(/\bnpm\b/);
      expect(ours.fix).toContain(quickstartDoctor.COMPOSE);
    }
  });

  test("askServer's errors as the renderer takes them: a code it has words for, else what the error says", () => {
    const of = (error) => {
      return quickstartDoctor.serverResponseOf({ error: error }).error;
    };

    expect(
      of(
        Object.assign(new Error("connect ECONNREFUSED 10.0.0.2:3002"), {
          code: "ECONNREFUSED",
        }),
      ),
    ).toBe("ECONNREFUSED");
    // withDeadline's, which the renderer says with the doctor's seconds.
    expect(of({ code: "ETIMEDOUT" })).toBe("ETIMEDOUT");
    expect(
      of({ code: "ENOTFOUND", message: "getaddrinfo ENOTFOUND app" }),
    ).toBe("ENOTFOUND");
    // fetch's own, said better by its message.
    expect(
      of(
        Object.assign(new Error("other side closed"), {
          code: "UND_ERR_SOCKET",
        }),
      ),
    ).toBe("other side closed");
    expect(of(new TypeError("fetch failed"))).toBe("fetch failed");
    // A code with neither words nor a message, as npm run doctor says it.
    expect(of({ code: "EPIPE" })).toBe("EPIPE");
    expect(of({})).toBe("ERROR");
    expect(of("the socket broke")).toBe("the socket broke");

    // An answer, and none, are passed on as they are.
    const answer = { status: 200, json: HEALTHY };

    expect(quickstartDoctor.serverResponseOf(answer)).toBe(answer);
    expect(quickstartDoctor.serverResponseOf(null)).toBe(null);
  });

  test("the quickstart's words (ServerFindings.js): its commands and .env, never npm's, config.env or kubectl", () => {
    const words = ServerFindings.quickstartWordsOf();

    // Every word the renderer reads, as the other doctors' words have them.
    expect(Object.keys(words).sort()).toEqual(
      Object.keys(ServerFindings.composeWordsOf()).sort(),
    );
    expect(Object.keys(words).sort()).toEqual(
      Object.keys(ServerFindings.kubernetesWordsOf()).sort(),
    );

    for (const [name, said] of Object.entries(words)) {
      expect({ name, said: typeof said === "string" ? said : "" }).toEqual({
        name,
        said: expect.not.stringMatching(NOT_THE_QUICKSTARTS),
      });
    }

    for (const name of [
      "notAnsweringFix",
      "tooOldFix",
      "keyRefusedFix",
      "keyPlaceholderFix",
      "unreadableFix",
      "productsUnknownFix",
      "ingestionUnneededFix",
    ]) {
      expect({
        name,
        runsTheQuickstarts:
          words[name].indexOf(quickstartDoctor.COMPOSE) !== -1,
      }).toEqual({ name, runsTheQuickstarts: true });
    }

    expect(words.notAnsweringFix).toContain(
      `then run ${quickstartDoctor.DOCTOR_COMMAND} again`,
    );
    // The update the Docker Compose guide's "Update the quickstart" gives: the files again first.
    expect(words.tooOldFix).toBe(
      `Back up, then update: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run ${quickstartDoctor.COMPOSE} pull and ${quickstartDoctor.COMPOSE} up -d.`,
    );
    expect(words.productsSetBy).toBe("set by SERVER_PRODUCTS in .env");
    expect(words.ingestionUnneededFix).toContain(
      "DISABLE_TELEMETRY_INGESTION=true in .env",
    );
    expect(words.answerSeconds).toBe(20);
    expect(
      ServerFindings.quickstartWordsOf({ answerSeconds: 7 }).answerSeconds,
    ).toBe(7);
  });

  test("the products it says, in the quickstart's words, and none when OneUptime did not say them", () => {
    const publicUrl = `http://${HOST}`;
    const answer = Object.assign({}, HEALTHY, {
      products: PRODUCTS_SWITCHED_OFF,
    });
    const findings = quickstartDoctor.productsFindingsOf(
      { status: 200, json: answer },
      publicUrl,
    );

    expect(findings).toEqual(
      ServerFindings.productsFindings(
        PRODUCTS_SWITCHED_OFF,
        publicUrl,
        ServerFindings.quickstartWordsOf(),
      ),
    );
    expect(
      findings.map((entry) => {
        return [entry.id, entry.level];
      }),
    ).toEqual([
      ["products-switched-off", "note"],
      ["products-unknown-names", "warn"],
      ["telemetry-ingestion-unneeded", "note"],
    ]);

    for (const entry of findings) {
      expect(`${entry.message} ${entry.fix || ""}`).not.toMatch(
        NOT_THE_QUICKSTARTS,
      );
    }

    // An admin's choice in the Admin Dashboard, at its page.
    expect(
      quickstartDoctor.productsFindingsOf(
        {
          status: 200,
          json: Object.assign({}, HEALTHY, {
            products: Object.assign({}, PRODUCTS_SWITCHED_OFF, {
              source: "saved",
            }),
          }),
        },
        publicUrl,
      )[0].message,
    ).toBe(
      "Products: 4 of 12 on, set in the Admin Dashboard at http://oneuptime.example.com/admin/settings/products. Switched off: Logs and Traces.",
    );

    // No answer, no products, or a server older than them.
    expect(quickstartDoctor.productsFindingsOf(null, publicUrl)).toEqual([]);
    expect(
      quickstartDoctor.productsFindingsOf({ status: 404 }, publicUrl),
    ).toEqual([]);
    expect(
      quickstartDoctor.productsFindingsOf({ error: { code: "ETIMEDOUT" } }),
    ).toEqual([]);
    expect(
      quickstartDoctor.productsFindingsOf(
        { status: 200, json: HEALTHY },
        publicUrl,
      ),
    ).toEqual([]);
  });

  test("the containers Docker lists: each state, init-secrets only when it failed", () => {
    const of = (service, state, status) => {
      return {
        State: state,
        Status: status,
        Labels: { "com.docker.compose.service": service },
      };
    };

    expect(
      quickstartDoctor
        .containerFindingsOf([
          of("init-secrets", "exited", "Exited (1) 1 minute ago"),
          of("app", "restarting", "Restarting (1) 5 seconds ago"),
          of("ingress", "running", "Up 2 minutes (unhealthy)"),
          of("probe-1", "running", "Up 20 seconds (health: starting)"),
          of("valkey", "running", "Up 2 minutes (healthy)"),
        ])
        .map((entry) => {
          return [entry.id, entry.component, entry.level];
        }),
    ).toEqual([
      ["init-secrets-failed", "init-secrets", "fix"],
      ["service-restarting", "app", "fix"],
      ["service-unhealthy", "ingress", "fix"],
      ["service-starting", "probe-1", "warn"],
    ]);
    expect(
      quickstartDoctor.containerFindingsOf([]).map((entry) => {
        return entry.id;
      }),
    ).toEqual(["service-no-container"]);
  });

  test("every finding has an id, and the fix of each is the quickstart's", () => {
    const withValkey = quickstartDoctor.datastoresOf({ VALKEY_HOST: "valkey" });
    const all = quickstartDoctor
      .datastoreFindingsOf(withValkey, {
        postgres: { error: { code: "ECONNREFUSED" } },
        valkey: { error: { code: "ECONNREFUSED" } },
        clickhouse: { error: { code: "ECONNREFUSED" } },
      })
      .concat(quickstartDoctor.appFindingsOf({ status: 503, body: "" }))
      .concat(quickstartDoctor.appFindingsOf({ error: { code: "ENOTFOUND" } }))
      .concat(quickstartDoctor.containersUncheckedOf("no socket"))
      .concat(quickstartDoctor.serverFindingsOf({ status: 404 }, null))
      .concat(
        quickstartDoctor.productsFindingsOf(
          {
            status: 200,
            json: Object.assign({}, HEALTHY, {
              products: PRODUCTS_SWITCHED_OFF,
            }),
          },
          null,
        ),
      )
      .filter((entry) => {
        return entry.fix;
      });

    // The three datastores, the app twice, the containers, an old server and a product name.
    expect(all.length).toBe(8);

    for (const entry of all) {
      expect({
        id: entry.id,
        kebab: /^[a-z0-9]+(-[a-z0-9]+)*$/.test(entry.id),
      }).toEqual({ id: entry.id, kebab: true });
      expect(entry.fix).toContain("docker compose -f compose.quickstart.yml");
      expect(entry.fix).not.toMatch(NOT_THE_QUICKSTARTS);
    }
  });
});

/*
 * The quickstart's doctor says what npm run doctor says of OneUptime's
 * answer, in the same marks and words: both call the doctors' one renderer
 * (ServerFindings.js) and print with DoctorOutput.js (#12819), which the
 * App image carries beside it. Its copies of them had drifted: they dropped
 * the server's notes (#12885), guides (#12794) and lines. Only the doctor's
 * own words differ - its commands and .env - where OneUptime did not say
 * how it is, and of the products.
 */
describe("as npm run doctor says it (Doctor.js)", () => {
  const answers = [
    ["healthy", HEALTHY],
    ["healthy, its queues unread", Object.assign({}, HEALTHY, { checked: [] })],
    ["broken", BROKEN],
    [
      "with checks that could not run",
      {
        findings: [
          Object.assign({}, POSTGRES_NOT_ANSWERING, { level: "warn" }),
          { id: "clickhouse-disk", level: "ok", sentence: "Fine." },
        ],
        checked: ["valkey"],
        unchecked: [
          {
            check: "clickhouse-disk",
            title: "ClickHouse disk",
            sentence: "Could not be checked, as ClickHouse does not answer.",
          },
          {
            check: "clickhouse-health",
            title: "ClickHouse health",
            sentence: "Could not be checked, as ClickHouse does not answer.",
          },
        ],
        version: { current: "14.0.109", isUpdateAvailable: true },
      },
    ],
    [
      "with a note, a page, a guide and lines",
      {
        findings: [
          UPDATE_WITH_NOTHING_TO_READ,
          CLICKHOUSE_DISK,
          EMAIL_NOT_SET_UP,
        ],
        checked: ["postgres", "clickhouse", "valkey", "queue-workers"],
        unchecked: [],
        version: NEWER_RELEASE,
      },
    ],
    [
      "with breaking changes in between",
      {
        findings: [UPDATE_WITH_BREAKING_CHANGES],
        checked: ["postgres", "clickhouse", "valkey", "queue-workers"],
        unchecked: [],
        version: NEWER_RELEASE,
      },
    ],
  ];

  test.each(answers)(
    "%s: the same findings, ids, fixes, guides, lines and summary",
    (_label, answer) => {
      const response = { status: 200, json: answer };
      const publicUrl = `http://${HOST}`;
      const ours = quickstartDoctor.serverFindingsOf(response, publicUrl);
      const theirs = npmRunDoctor.serverFindings(response, publicUrl);

      expect(ours).toEqual(theirs);
      expect(ours.map(quickstartDoctor.linesOf)).toEqual(
        theirs.map(npmRunDoctor.linesOf),
      );
      expect(quickstartDoctor.summaryOf(ours)).toBe(
        npmRunDoctor.summaryOf(theirs),
      );
    },
  );

  // #12885: info is worth knowing, nothing to fix - a note, with no fix.
  test("what OneUptime says is worth knowing is a note, after the rest, and counts as nothing", () => {
    const findings = quickstartDoctor.serverFindingsOf(
      {
        status: 200,
        json: Object.assign({}, HEALTHY, {
          findings: [UPDATE_WITH_NOTHING_TO_READ],
          version: NEWER_RELEASE,
        }),
      },
      `http://${HOST}`,
    );

    expect(
      findings.map((entry) => {
        return [entry.id, entry.level, entry.fix];
      }),
    ).toEqual([
      ["server-healthy", "ok", null],
      ["update-available", "note", null],
    ]);
    expect(findings[1].guide).toBe(
      "https://oneuptime.com/docs/installation/upgrading",
    );
    expect(quickstartDoctor.summaryOf(findings)).toBe(
      "Everything looks right.",
    );
  });

  test("the same fix and guide for each finding OneUptime answers", () => {
    const publicUrl = `http://${HOST}`;

    for (const entry of [
      EMAIL_NOT_SET_UP,
      POSTGRES_NOT_ANSWERING,
      CLICKHOUSE_DISK,
      { id: "setup-probes", guidePath: "/docs/probes" },
      { id: "x", fixSentence: "Do it.", guidePath: "/docs/x" },
      { id: "y" },
    ]) {
      const response = {
        status: 200,
        json: {
          findings: [
            Object.assign({ level: "warn", sentence: "Found." }, entry),
          ],
        },
      };
      const [ours] = quickstartDoctor.serverFindingsOf(response, publicUrl);
      const [theirs] = npmRunDoctor.serverFindings(response, publicUrl);

      expect({ id: entry.id, fix: ours.fix, guide: ours.guide }).toEqual({
        id: entry.id,
        fix: npmRunDoctor.serverFixOf(entry, publicUrl),
        guide: theirs.guide,
      });
    }
  });

  test("the same marks and lines - details, fix and guide - and the summary of each count", () => {
    // Both print a finding as every doctor does.
    expect(quickstartDoctor.linesOf).toBe(DoctorOutput.linesOf);
    expect(quickstartDoctor.summaryOf).toBe(DoctorOutput.summaryOf);

    const withGuide = (level) => {
      return Object.assign(
        finding("an-id", level, "What it found.", "The fix.", ["a detail"]),
        { guide: "https://oneuptime.com/docs/a-guide" },
      );
    };

    for (const level of ["fix", "warn", "note", "ok"]) {
      expect(quickstartDoctor.linesOf(withGuide(level))).toEqual(
        npmRunDoctor.linesOf(withGuide(level)),
      );
    }

    expect(quickstartDoctor.linesOf(withGuide("fix"))).toEqual([
      "  ✗ What it found.",
      "        a detail",
      "      Fix: The fix.",
      "      Guide: https://oneuptime.com/docs/a-guide",
    ]);

    for (const findings of [
      [],
      [finding("a", "fix", "A.")],
      [finding("a", "fix", "A."), finding("b", "fix", "B.")],
      [finding("a", "warn", "A.")],
      [finding("a", "fix", "A."), finding("b", "warn", "B.")],
      [finding("a", "note", "A.")],
    ]) {
      expect(quickstartDoctor.summaryOf(findings)).toBe(
        npmRunDoctor.summaryOf(findings),
      );
    }
  });
});

describe("compose.quickstart.yml", () => {
  const raw = fs.readFileSync(COMPOSE_FILE, "utf8");
  const compose = yaml.load(raw);
  const doctor = compose.services.doctor;

  test("has a doctor service under a profile of its own, on the app's image, that up never starts", () => {
    expect(doctor.image).toBe(compose.services.app.image);
    expect(doctor.profiles).toEqual(["doctor"]);
    expect(doctor.restart).toBe("no");
    expect(doctor.depends_on).toBeUndefined();
    expect(doctor.ports).toBeUndefined();
    expect(doctor.entrypoint).toEqual([
      "/usr/local/bin/oneuptime",
      "doctor",
      "--quickstart",
    ]);
    // Docker's init runs it, so Ctrl+C stops it cleanly when run as PID 1.
    expect(doctor.init).toBe(true);
  });

  test("on the quickstart's network, with each service's name and port as the app has them", () => {
    expect(doctor.networks).toEqual(compose.services.app.networks);

    for (const name of [
      "HOST",
      "HTTP_PROTOCOL",
      "SERVER_APP_HOSTNAME",
      "APP_PORT",
      "DATABASE_HOST",
      "DATABASE_PORT",
      "VALKEY_HOST",
      "VALKEY_PORT",
      "CLICKHOUSE_HOST",
      "CLICKHOUSE_PORT",
    ]) {
      expect({ name, value: doctor.environment[name] }).toEqual({
        name,
        value: compose.services.app.environment[name],
      });
    }
  });

  test("reads the key init-secrets writes, read-only, and is handed no Docker socket unless the command does", () => {
    const writes = compose.services["init-secrets"].volumes.find((volume) => {
      return (
        typeof volume === "string" && volume.indexOf("server-secrets:") === 0
      );
    });

    // And the file of certificate authorities NODE_EXTRA_CA_CERTS names, as the app's (#13117).
    expect(doctor.volumes).toEqual([
      `${writes}:ro`,
      compose["x-trusted-ca-certificates-file"],
    ]);
    expect(raw.match(/^\s+- \/var\/run\/docker\.sock/gm)).toBe(null);
  });

  test("its header names the doctor, and how to hand it the socket", () => {
    const header = raw.slice(0, raw.indexOf("\nx-logging:"));

    expect(header).toContain(`#   ${DOCTOR}\n`);
    expect(header).toContain(
      "#   docker compose -f compose.quickstart.yml run --rm -u root \\\n#     -v /var/run/docker.sock:/var/run/docker.sock:ro doctor\n",
    );
  });
});

describe("the quickstart doctor's standalone modules and App image", () => {
  const EXPECTED_MODULES = [
    "DoctorFinding.js",
    "DoctorOutput.js",
    "DoctorReport.js",
    "QuickstartDoctor.js",
    "ServerFindings.js",
    "StartOutput.js",
    "UncheckedChecks.js",
  ];
  const copies = EXPECTED_MODULES.map((name) => {
    return {
      source: `./Scripts/Install/${name}`,
      target: `/usr/src/Scripts/Install/${name}`,
    };
  });

  // The doctor and every module it requires, and every module they do.
  const modulesOf = (name, found) => {
    const seen = found || [];

    if (seen.indexOf(name) !== -1) {
      return seen;
    }

    seen.push(name);

    const text = fs.readFileSync(path.join(INSTALL_FOLDER, name), "utf8");

    for (const match of text.matchAll(/\brequire\("([^"]+)"\)/g)) {
      if (match[1].indexOf("./") === 0) {
        modulesOf(`${match[1].slice(2).replace(/\.js$/, "")}.js`, seen);
      } else {
        expect({ name, requires: match[1], builtIn: true }).toEqual({
          name,
          requires: match[1],
          builtIn: builtinModules.indexOf(match[1]) !== -1,
        });
      }
    }

    return seen;
  };

  test("QuickstartDoctor.js requires only its six sibling Install modules and Node built-ins", () => {
    const modules = modulesOf("QuickstartDoctor.js").sort();

    // The doctors' one renderer of OneUptime's answer, and how they print it (#12819), among them.
    expect(modules).toEqual(EXPECTED_MODULES);
  });

  test("the Rust App image ships the oneuptime binary (including oneuptime doctor)", () => {
    const stages = parseStages(
      fs.readFileSync(path.join(REPO_ROOT, "rust", "Dockerfile.app"), "utf8"),
    );
    expect(stages.some((stage) => stage.name === "community")).toBe(true);
    expect(stages.some((stage) => stage.name === "enterprise")).toBe(true);
    expect(
      fs.readFileSync(path.join(REPO_ROOT, "rust", "Dockerfile.app"), "utf8"),
    ).toContain('ENTRYPOINT ["/usr/local/bin/oneuptime"]');
  });

  test("where compose.quickstart.yml runs it (native Rust binary, zero node)", () => {
    const compose = yaml.load(fs.readFileSync(COMPOSE_FILE, "utf8"));

    expect(compose.services.doctor.entrypoint).toEqual([
      "/usr/local/bin/oneuptime",
      "doctor",
      "--quickstart",
    ]);
    expect(compose.services.doctor.entrypoint[0]).not.toBe("node");
  });

  /*
   * Reference JS script stays self-contained with only its six sibling modules
   * when run standalone under Node.js.
   */
  test("QuickstartDoctor.js runs standalone from its seven Install modules", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "quickstart-image-"));

    try {
      for (const copy of copies) {
        const target = path.join(root, copy.target);

        fs.mkdirSync(path.dirname(target), { recursive: true });
        fs.copyFileSync(path.join(REPO_ROOT, copy.source), target);
      }

      // Nothing answers on port 1: the app is down, and it says so.
      const ran = spawnSync(
        process.execPath,
        [
          path.join(root, "/usr/src/Scripts/Install/QuickstartDoctor.js"),
          "--json",
        ],
        {
          encoding: "utf8",
          // Each of its checks gives up within 5 seconds.
          timeout: 60000,
          env: {
            PATH: process.env.PATH || "",
            SERVER_APP_HOSTNAME: "127.0.0.1",
            APP_PORT: "1",
            DATABASE_HOST: "127.0.0.1",
            DATABASE_PORT: "1",
            VALKEY_HOST: "127.0.0.1",
            VALKEY_PORT: "1",
            CLICKHOUSE_HOST: "127.0.0.1",
            CLICKHOUSE_PORT: "1",
            DOCTOR_SECRETS_FOLDER: path.join(root, "no-secrets"),
            DOCTOR_DOCKER_SOCKET: path.join(root, "no-docker.sock"),
          },
        },
      );

      expect(ran.stderr).toBe("");
      expect(ran.status).toBe(1);

      const report = JSON.parse(ran.stdout);

      expect(reportProblemsOf(report)).toEqual([]);
      expect(
        report.findings.map((entry) => {
          return entry.id;
        }),
      ).toContain("app-not-answering");
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  test(".dockerignore lets each into the build context, and leaves the rest of Scripts/ out", () => {
    const lines = fs
      .readFileSync(path.join(REPO_ROOT, ".dockerignore"), "utf8")
      .split("\n")
      .map((line) => {
        return line.trim();
      });
    const scripts = lines.indexOf("Scripts");

    expect(scripts).toBeGreaterThan(-1);

    for (const copy of copies) {
      const exception = lines.indexOf(`!${copy.source.slice(2)}`);

      expect({ source: copy.source, after: exception > scripts }).toEqual({
        source: copy.source,
        after: true,
      });
    }

    expect(lines).not.toContain("!Scripts/Install");
    expect(lines).not.toContain("!Scripts/Install/*");
    // Exactly these: none the image no longer copies.
    expect(
      lines
        .filter((line) => {
          return line.indexOf("!Scripts/Install/") === 0;
        })
        .sort(),
    ).toEqual(
      copies
        .map((copy) => {
          return `!${copy.source.slice(2)}`;
        })
        .sort(),
    );
  });
});

describe("the Docker Compose guide names it", () => {
  const guide = fs.readFileSync(
    path.join(
      REPO_ROOT,
      "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
    ),
    "utf8",
  );

  test("in the quickstart's section: the command, and how to hand it the socket", () => {
    const section = guide.slice(
      guide.indexOf("\n### Standalone quickstart (no clone, no Node.js)\n"),
      guide.indexOf("\n### Full repository install\n"),
    );

    expect(section).toContain(`\`\`\`bash\n${DOCTOR}\n\`\`\``);
    expect(section).toContain(`\`\`\`bash\n${WITH_SOCKET}\n\`\`\``);
    expect(section).toContain("docker compose -f compose.quickstart.yml ps");
  });

  test("and what its --json says it is", () => {
    expect(guide).toContain("`quickstart-doctor`");
    expect(guide).toContain("`docker-compose-quickstart`");
    expect(guide).toContain(
      "`docker compose -f compose.quickstart.yml run --rm -T doctor --json`",
    );
  });
});

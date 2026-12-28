"use strict";

/**
 * The App image, started as Docker Compose starts it, serving what it serves.
 *
 * Each edition's image copies /usr/src out of a pruned build
 * (packages/App/Dockerfile.tpl, Scripts/Docker/PruneUnreachablePackages.js):
 * Common pruned to the packages the App reaches, the App without its
 * development packages, the six frontends without their own installs (their
 * bundles are built), and no tests or type-check output. A package the walk
 * missed, or a file the build needed that went with them, would fail only
 * when something reads it. So this starts the image with the repository's
 * docker-compose.yml - its PostgreSQL, ClickHouse and Valkey, in a project of
 * its own - and checks, through curl inside the App's container:
 *
 *   - it boots: every module of its import graph loaded, the migrations ran,
 *     and /status/ready answers (database, cache and ClickHouse reached),
 *     in a container whose root file system is read-only;
 *   - it reads its key from a file only its user may read, set up as the
 *     hardening guide says (#17341);
 *   - each frontend's page and its bundle (Accounts, Dashboard, Admin
 *     Dashboard, Status Page, Public Dashboard), which the frontends'
 *     removed installs built: the entry each build named for its content
 *     and wrote into its build.json, which the page names and which is
 *     kept for a year (#12411);
 *   - the docs and the mermaid build they draw diagrams with
 *     (Common/build/mermaid-browser), the API reference and an agent's
 *     install script (/usr/src/agents);
 *   - the API: the first account signs up and is signed in, creates a
 *     project, a monitor in it, and reads the monitor back;
 *   - the external calendar's worker thread, the one code a walk from the
 *     App's entry does not reach (it alone loads ical.js), expands a
 *     calendar;
 *   - the running App loaded only JavaScript: no TypeScript module, and
 *     neither ts-node nor TypeScript's compiler (asked over its inspector:
 *     Utils/LoadedModules.js);
 *   - and nothing in its log says a module could not be found.
 *
 * Needs Docker, the image tagged oneuptime/app:<APP_IMAGE_TAG>, and the
 * datastore images docker-compose.yml runs. The Build workflow's App job
 * builds the Community Edition image, tags it oneuptime/app:ci-runtime and
 * runs this suite with RUN_APP_IMAGE_RUNTIME_TESTS=1 APP_IMAGE_TAG=ci-runtime;
 * without them the suite is skipped. Locally:
 *
 *   RUN_APP_IMAGE_RUNTIME_TESTS=1 APP_IMAGE_TAG=<tag> npx jest AppImageRuntime
 *
 * The project has a name of its own, publishes PostgreSQL on a free loopback
 * port, and is removed with its volumes. OPS_RUNTIME_NAME_PREFIX (default
 * oneuptime-ops) starts its name, and so the names of its containers,
 * network and volumes, for a machine where others run Docker too.
 */

const crypto = require("crypto");
const fs = require("fs");
const net = require("net");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");
const { REPO_ROOT } = require("./Utils/ComposePorts");
const ReplacePlaceholderSecrets = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const RUN = process.env.RUN_APP_IMAGE_RUNTIME_TESTS === "1";
// The tag the Build workflow gives the image it built, and runs this with.
const CI_TAG = "ci-runtime";
const TAG = process.env.APP_IMAGE_TAG || CI_TAG;
const NAME_PREFIX = process.env.OPS_RUNTIME_NAME_PREFIX || "oneuptime-ops";
const describeRuntime = RUN ? describe : describe.skip;

const PLACEHOLDER = "please-change-this-to-random-value";
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const HARDENING_GUIDE = fs.readFileSync(
  path.join(
    REPO_ROOT,
    "packages/App/FeatureSet/Docs/Content/en/self-hosted/hardening.md",
  ),
  "utf8",
);

const BOOT_TIMEOUT_MS = 10 * 60 * 1000;

jest.setTimeout(BOOT_TIMEOUT_MS + 5 * 60 * 1000);

describe("the Build workflow runs these checks", () => {
  test("its App job tags the Community image it built, then runs the suite with RUN_APP_IMAGE_RUNTIME_TESTS=1", () => {
    const job = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "build.yml"),
        "utf8",
      ),
    ).jobs["docker-build-app"];
    const commands = job.steps.map((step) => {
      return [step.run, step.with && step.with.command]
        .filter(Boolean)
        .join("\n");
    });
    const build = commands.findIndex((command) => {
      return (
        command.includes("docker build") &&
        command.includes("--target community -t oneuptime-app:community")
      );
    });
    const tag = commands.findIndex((command) => {
      return command.includes(
        `docker tag oneuptime-app:community oneuptime/app:${CI_TAG}`,
      );
    });
    const runtime = commands.findIndex((command) => {
      return (
        command.includes("RUN_APP_IMAGE_RUNTIME_TESTS=1") &&
        command.includes(`APP_IMAGE_TAG=${CI_TAG} `) &&
        command.includes("AppImageRuntime")
      );
    });

    expect(build).toBeGreaterThanOrEqual(0);
    expect(tag).toBeGreaterThan(build);
    expect(runtime).toBeGreaterThanOrEqual(tag);
    // Tagged before the suite runs, in the same step or an earlier one.
    const command = commands[runtime];
    if (runtime === tag) {
      expect(command.indexOf("docker tag")).toBeLessThan(
        command.indexOf("RUN_APP_IMAGE_RUNTIME_TESTS=1"),
      );
    }
  });

  test("the curl helper writes response headers to a file rather than /dev/stderr and forwards HOST", async () => {
    const http = require("http");
    const { spawn } = require("child_process");
    const source = fs.readFileSync(__filename, "utf8");
    expect(source).not.toMatch(/"-D",\s*"\/dev\/stderr"/);
    expect(source).toContain("`Host: ${env().HOST}`");

    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "app-image-curl-"));
    const headerFile = path.join(dir, "response-headers");
    let seenHost = "";
    const server = http.createServer((req, res) => {
      seenHost = req.headers.host || "";
      res.writeHead(200, { "X-Check": "ok", "Content-Type": "text/plain" });
      res.end("hello");
    });

    try {
      await new Promise((resolve) => {
        server.listen(0, "127.0.0.1", resolve);
      });
      const { port } = server.address();
      fs.writeFileSync(headerFile, "");
      const result = await new Promise((resolve, reject) => {
        const child = spawn(
          "curl",
          [
            "-sS",
            "--max-time",
            "10",
            "-H",
            "Host: app.example.test",
            "-D",
            headerFile,
            "-w",
            `${STATUS_MARKER}%{http_code}`,
            `http://127.0.0.1:${port}/status/ready`,
          ],
          { stdio: ["ignore", "pipe", "pipe"] },
        );
        let stdout = "";
        let stderr = "";
        child.stdout.on("data", (chunk) => {
          stdout += chunk.toString("utf8");
        });
        child.stderr.on("data", (chunk) => {
          stderr += chunk.toString("utf8");
        });
        child.on("error", reject);
        child.on("close", (status) => {
          resolve({ status, stdout, stderr });
        });
      });
      expect(result.status).toBe(0);
      expect(seenHost).toBe("app.example.test");
      expect(result.stdout).toBe(`hello${STATUS_MARKER}200`);
      expect(fs.readFileSync(headerFile, "utf8")).toMatch(/^X-Check: ok/im);
    } finally {
      await new Promise((resolve) => {
        server.close(resolve);
      });
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

function docker(args, options) {
  const result = spawnSync("docker", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    timeout: BOOT_TIMEOUT_MS,
    ...(options || {}),
  });

  return {
    status: result.status,
    stdout: result.stdout || "",
    stderr: result.stderr || "",
    output: `${result.stdout || ""}${result.stderr || ""}`,
  };
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => {
        resolve(port);
      });
    });
  });
}

function sleep(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

const STATUS_MARKER = "\nSTATUS:";

describeRuntime("the App image, as Docker Compose starts it", () => {
  const project = `${NAME_PREFIX}-app-${process.pid}-${crypto
    .randomBytes(3)
    .toString("hex")}`;
  let directory;
  let configFile;
  let overrideFile;
  let appPort = 0;
  let ready = false;
  let logs = "";
  // The first account's session, and the project it makes.
  let userToken = "";
  let projectId = "";
  // The setup token config.env gives the server: its first sign-up needs it (#12837).
  let setupToken = "";

  function env() {
    return {
      ...process.env,
      ...Object.fromEntries(
        ReplacePlaceholderSecrets.readSettings(
          fs.readFileSync(configFile, "utf8"),
        ),
      ),
    };
  }

  function compose(args) {
    return docker(
      [
        "compose",
        "--project-directory",
        REPO_ROOT,
        "-f",
        path.join(REPO_ROOT, "docker-compose.yml"),
        "-f",
        overrideFile,
        ...args,
      ],
      { cwd: REPO_ROOT, env: env() },
    );
  }

  /*
   * One request from the host to the App's published loopback port (distroless
   * Rust images have no curl or shell inside): its final status, its body, and
   * the headers of every answer on the way (redirects followed when `follow`
   * is set).
   */
  function request(method, route, options = {}) {
    // Linux curl cannot reopen Node's stderr socket through /dev/stderr.
    const headerFile = path.join(directory, "response-headers");
    fs.writeFileSync(headerFile, "");
    const headerEntries = Object.entries(options.headers || {});
    const hasHostHeader = headerEntries.some(([name]) => {
      return name.toLowerCase() === "host";
    });
    const result = spawnSync(
      "curl",
      [
        "-sS",
        "--max-time",
        "60",
        // The loopback IP routes to a custom status page unless we send the installation host.
        ...(hasHostHeader ? [] : ["-H", `Host: ${env().HOST}`]),
        "-D",
        headerFile,
        ...(options.follow ? ["-L"] : []),
        "-X",
        method,
        ...headerEntries.flatMap(([name, value]) => {
          return ["-H", `${name}: ${value}`];
        }),
        ...(options.body === undefined
          ? []
          : [
              "-H",
              "Content-Type: application/json",
              "--data",
              JSON.stringify(options.body),
            ]),
        "-w",
        `${STATUS_MARKER}%{http_code}`,
        `http://127.0.0.1:${appPort}${route}`,
      ],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );
    const stdout = result.stdout || "";
    const marker = stdout.lastIndexOf(STATUS_MARKER);

    return {
      status:
        marker === -1
          ? 0
          : Number(stdout.slice(marker + STATUS_MARKER.length).trim()),
      body: marker === -1 ? stdout : stdout.slice(0, marker),
      // As sent: a cookie's value is case-sensitive.
      headers: fs.readFileSync(headerFile, "utf8"),
    };
  }

  function json(body) {
    try {
      return JSON.parse(body);
    } catch {
      return {};
    }
  }

  /*
   * The key in a file, given to the app's user as the hardening guide says.
   * Only root can give a file away: there it is sudo, here a container.
   */
  function writeKeyFile(file, key) {
    const owner =
      /^sudo chown (\d+) \/etc\/oneuptime\/encryption_secret$/m.exec(
        HARDENING_GUIDE,
      )[1];
    fs.writeFileSync(file, `${key}\n`);
    const given = docker([
      "run",
      "--rm",
      "--user",
      "0",
      "--volume",
      `${directory}:/keys`,
      "--entrypoint",
      "sh",
      compose(["config", "--images", "postgres"]).stdout.trim(),
      "-c",
      `chown ${owner} /keys/encryption_secret && chmod 400 /keys/encryption_secret`,
    ]);
    if (given.status !== 0) {
      throw new Error(`The key file could not be made: ${given.output}`);
    }
  }

  // The addresses of the module scripts a page loads: its frontend's entry.
  function moduleScriptsOf(html) {
    return Array.from(
      html.matchAll(/<script type="module" src="([^"]+)"><\/script>/g),
    ).map((match) => {
      return match[1];
    });
  }

  // A production build's entry, named for its content (#12411).
  const HASHED_ENTRY = /^Index-[A-Z0-9]{8,}\.js$/;
  const KEPT_FOR_A_YEAR = /cache-control: public, max-age=31536000, immutable/i;

  beforeAll(async () => {
    expect(docker(["image", "inspect", `oneuptime/app:${TAG}`]).status).toBe(0);

    directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-ops-app-"));
    configFile = path.join(directory, "config.env");
    overrideFile = path.join(directory, "app-override.yml");
    const keyFile = path.join(directory, "encryption_secret");
    appPort = await freePort();
    fs.writeFileSync(
      overrideFile,
      [
        "services:",
        "  app:",
        "    ports:",
        `      - "127.0.0.1:${appPort}:3002"`,
        // As a hardened install runs it (#17341).
        "    read_only: true",
        "    secrets:",
        "      - encryption_secret",
        "secrets:",
        "  encryption_secret:",
        `    file: ${keyFile}`,
        "",
      ].join("\n"),
    );

    // config.example.env as `npm start` leaves it: every secret its own.
    const secrets = TEMPLATE.split("\n")
      .map((line) => {
        return line.includes(PLACEHOLDER)
          ? line.split(PLACEHOLDER).join(crypto.randomBytes(24).toString("hex"))
          : line;
      })
      .join("\n");
    setupToken = secrets.match(/^ONEUPTIME_SETUP_TOKEN=(.+)$/m)[1];
    const key = secrets.match(/^ENCRYPTION_SECRET=(.+)$/m)[1];
    fs.writeFileSync(
      configFile,
      [
        secrets.replace(/^ENCRYPTION_SECRET=.+$/m, "ENCRYPTION_SECRET="),
        "ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret",
        `COMPOSE_PROJECT_NAME=${project}`,
        `APP_TAG=${TAG}`,
        `DATABASE_PUBLISHED_PORT=${await freePort()}`,
        "",
      ].join("\n"),
    );
    writeKeyFile(keyFile, key);

    const up = compose(["up", "-d", "--no-build", "--pull", "missing", "app"]);
    if (up.status !== 0) {
      throw new Error(`compose up failed: ${up.output}`);
    }

    const deadline = Date.now() + BOOT_TIMEOUT_MS;
    while (Date.now() < deadline) {
      const state = compose(["ps", "--format", "{{.State}}", "app"]);
      if (!state.stdout.includes("running")) {
        break;
      }
      if (request("GET", "/status/ready").status === 200) {
        ready = true;
        break;
      }
      await sleep(5000);
    }

    logs = compose(["logs", "--no-color", "app"]).output;
  });

  afterAll(() => {
    if (configFile && fs.existsSync(configFile)) {
      compose(["down", "-v", "--remove-orphans"]);
    }
    if (directory) {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("it boots with a read-only root file system: the migrations ran, and /status/ready answers", () => {
    expect({ ready, logs: ready ? "" : logs.slice(-6000) }).toEqual({
      ready: true,
      logs: "",
    });
    expect(request("GET", "/status/live").status).toBe(200);
  });

  test("it reads its key from a file that only its user may read, and says so", () => {
    expect(logs).toContain(
      "ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.",
    );
  });

  test.each([
    ["Accounts", "/accounts/", "/accounts/dist/"],
    ["the Dashboard", "/dashboard/", "/dashboard/dist/"],
    ["the Admin Dashboard", "/admin/", "/admin/dist/"],
  ])(
    "%s: its page names the entry its build named, and the entry is served, kept for a year",
    (_name, page, dist) => {
      const manifest = request("GET", `${dist}build.json`);
      expect(manifest.status).toBe(200);
      const entry = json(manifest.body).entry;
      expect(entry).toMatch(HASHED_ENTRY);

      const html = request("GET", page, { follow: true });
      expect(html.status).toBe(200);
      expect(moduleScriptsOf(html.body)).toEqual([`${dist}${entry}`]);

      const script = request("GET", `${dist}${entry}`);
      expect(script.status).toBe(200);
      expect(script.headers).toMatch(/content-type: [a-z/]*javascript/i);
      expect(script.headers).toMatch(KEPT_FOR_A_YEAR);
      expect(script.body.length).toBeGreaterThan(1000);
    },
  );

  test.each([
    ["the Status Page", "/status-page/dist/"],
    ["the Public Dashboard", "/public-dashboard/dist/"],
  ])("%s's entry, as its build.json names it, is served", (_name, dist) => {
    const manifest = request("GET", `${dist}build.json`);
    expect(manifest.status).toBe(200);
    const entry = json(manifest.body).entry;
    expect(entry).toMatch(HASHED_ENTRY);

    const script = request("GET", `${dist}${entry}`);
    expect(script.status).toBe(200);
    expect(script.headers).toMatch(KEPT_FOR_A_YEAR);
    expect(script.body.length).toBeGreaterThan(1000);
  });

  test("the docs, and the mermaid build their diagrams are drawn with", () => {
    const docs = request("GET", "/docs", { follow: true });
    expect(docs.status).toBe(200);
    expect(docs.body).toContain("<html");

    const mermaid = request("GET", "/oneuptime-assets/mermaid/mermaid.mjs");
    expect(mermaid.status).toBe(200);
    expect(mermaid.body.length).toBeGreaterThan(1000);
  });

  test("the API reference, and an agent's install script", () => {
    const reference = request("GET", "/reference", { follow: true });
    expect(reference.status).toBe(200);
    expect(reference.body).toContain("<html");

    const script = request("GET", "/install/docker-agent");
    expect(script.status).toBe(200);
    expect(script.body.startsWith("#!")).toBe(true);
  });

  test("without the setup token, the first sign-up is refused, and says where the link is", () => {
    const signup = request("POST", "/api/identity/signup", {
      body: {
        data: {
          email: { _type: "Email", value: "not-the-installer@example.com" },
          name: { _type: "Name", value: "Not The Installer" },
          password: {
            _type: "HashedString",
            value: `Runtime-${crypto.randomBytes(8).toString("hex")}!`,
          },
        },
        miscDataProps: {},
      },
    });

    expect(signup.status).toBe(400);
    expect(signup.body).toContain("only the person who installed it");
    expect(signup.headers.toLowerCase()).not.toContain(
      "set-cookie: user-token=",
    );
  });

  test("the first account signs up with the setup token and is signed in", () => {
    const signup = request("POST", "/api/identity/signup", {
      body: {
        data: {
          email: { _type: "Email", value: "first-admin@example.com" },
          name: { _type: "Name", value: "First Admin" },
          password: {
            _type: "HashedString",
            value: `Runtime-${crypto.randomBytes(8).toString("hex")}!`,
          },
        },
        miscDataProps: { setupToken: setupToken },
      },
    });

    expect({
      status: signup.status,
      body: signup.status === 200 ? "" : signup.body.slice(0, 2000),
    }).toEqual({ status: 200, body: "" });

    const cookie = signup.headers.split("\n").find((line) => {
      return line.toLowerCase().startsWith("set-cookie: user-token=");
    });
    expect(cookie).toBeDefined();
    userToken = cookie.slice("set-cookie: user-token=".length).split(";")[0];
    expect(userToken.length).toBeGreaterThan(20);
  });

  test("the account creates a project, a monitor in it, and reads the monitor back", () => {
    expect(userToken).not.toBe("");
    const asUser = { Cookie: `user-token=${userToken}` };

    const created = request("POST", "/api/project", {
      headers: asUser,
      body: { data: { name: "Runtime check" } },
    });
    expect({
      status: created.status,
      body: created.body.slice(0, 500),
    }).toEqual({ status: 200, body: expect.any(String) });
    projectId = json(created.body)._id;
    expect(projectId).toEqual(expect.any(String));

    const inProject = { ...asUser, tenantid: projectId };
    const monitor = request("POST", "/api/monitor", {
      headers: inProject,
      body: {
        data: {
          name: "Runtime monitor",
          projectId: projectId,
          monitorType: "Manual",
        },
      },
    });
    expect({
      status: monitor.status,
      body: monitor.body.slice(0, 500),
    }).toEqual({ status: 200, body: expect.any(String) });

    const list = request("POST", "/api/monitor/get-list", {
      headers: inProject,
      body: { query: {}, select: { name: true }, limit: 10, skip: 0 },
    });
    expect(list.status).toBe(200);
    expect(
      (json(list.body).data || []).map((item) => {
        return item.name;
      }),
    ).toEqual(["Runtime monitor"]);
  });

  test("the OpenAPI spec supports conditional requests and filtering by group", () => {
    const whole = request("GET", "/api/openapi/spec");
    expect({
      status: whole.status,
      body: whole.status === 200 ? "" : whole.body.slice(0, 2000),
    }).toEqual({ status: 200, body: "" });
    const spec = json(whole.body);
    expect(String(spec.openapi)).toMatch(/^3\./);
    expect(Object.keys(spec.paths || {}).length).toBeGreaterThan(2000);
    const etag = whole.headers.match(/^etag: ("[0-9a-f]{16}")\r?$/im)?.[1];
    expect(etag).toBeDefined();
    const cached = request("GET", "/api/openapi/spec", {
      headers: { "If-None-Match": etag },
    });
    expect(cached.status).toBe(304);
    expect(cached.body).toBe("");

    const settings = env();
    const serverUrl = `${settings.HTTP_PROTOCOL === "https" ? "https" : "http"}://${settings.HOST}/api`;
    expect(spec.servers).toEqual([
      { url: serverUrl, description: "API Server" },
    ]);

    const scoped = request("GET", "/api/openapi/spec?group=monitors");
    expect({
      status: scoped.status,
      body: scoped.status === 200 ? "" : scoped.body.slice(0, 2000),
    }).toEqual({ status: 200, body: "" });
    const paths = Object.keys(json(scoped.body).paths || {});
    expect(paths).toContain("/monitor/get-list");
    expect(paths).not.toContain("/incident/get-list");
  });

  test("the bundled Rust healthcheck binary passes inside the running container", () => {
    const run = compose([
      "exec",
      "-T",
      "app",
      "/usr/local/bin/oneuptime-healthcheck",
    ]);

    expect({
      status: run.status,
      output: run.status === 0 ? "" : run.output.slice(-3000),
    }).toEqual({
      status: 0,
      output: "",
    });
  });

  test("the image runs the Rust oneuptime binary as nonroot 1000", () => {
    const inspect = docker([
      "image",
      "inspect",
      "--format",
      "{{json .Config}}",
      `oneuptime/app:${TAG}`,
    ]);
    expect(inspect.status).toBe(0);
    const config = json(inspect.stdout);
    expect(config.Entrypoint).toEqual(["/usr/local/bin/oneuptime"]);
    expect(config.User).toBe("1000:1000");
  });

  test("its log names no missing module or panic", () => {
    const all = compose(["logs", "--no-color", "app"]).output;
    expect(all).not.toMatch(/Cannot find module|MODULE_NOT_FOUND|panicked at/);
  });
});

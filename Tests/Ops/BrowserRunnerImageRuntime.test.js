"use strict";

/**
 * The browser runner image, run as it ships, running synthetic checks.
 *
 * The image (packages/BrowserRunner/Dockerfile.tpl) is built standalone from
 * packages/BrowserRunner, compiles TypeScript to JavaScript with dev packages
 * pruned, and never has the build toolchain its native helpers were built with:
 * a missing runtime module, or a library only the build stage had, would fail
 * only when a check runs. So this starts the built image as a probe's runner
 * runs (root, every capability dropped but the ones its supervisor needs to
 * give each check a user of its own, the seccomp profile, the Chromium sandbox
 * required) and checks:
 *
 *   - it says it is up at /healthz, on 127.0.0.1;
 *   - it runs no check sent without its key;
 *   - a synthetic check runs in Chromium and in Firefox, with nothing of the
 *     runner's in its script's reach, and its result and its screenshot come
 *     back as the probe reads them;
 *   - a check goes on with its page after an address that answers 204 No
 *     Content, which one Playwright release waited for until the check's time
 *     was up;
 *   - nothing in its log says a module could not be found;
 *   - and the image has only what the runner starts: no npm, npx or corepack
 *     (#22070), and no second Chromium (#22178).
 *
 * Needs Docker and the image. The Build workflow builds the image on every
 * pull request and runs this suite against it with
 * RUN_BROWSER_RUNNER_IMAGE_RUNTIME_TESTS=1 and BROWSER_RUNNER_IMAGE set to the
 * tag it built; without them the suite is skipped. Locally:
 *
 *   RUN_BROWSER_RUNNER_IMAGE_RUNTIME_TESTS=1 BROWSER_RUNNER_IMAGE=<tag> npx jest BrowserRunnerImageRuntime
 *
 * The container has a name of its own and is removed afterwards. It runs on
 * the host's network, on a free port of its own, so the suite reaches it on
 * 127.0.0.1. OPS_RUNTIME_NAME_PREFIX (default oneuptime) starts its name.
 */

const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const net = require("net");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");
const { npmIn } = require("./Utils/NpmInImage");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RUN = process.env.RUN_BROWSER_RUNNER_IMAGE_RUNTIME_TESTS === "1";
const NAME_PREFIX = process.env.OPS_RUNTIME_NAME_PREFIX || "oneuptime";
// The tag the Build workflow builds the image under, and runs this suite with.
const CI_IMAGE = "oneuptime-browser-runner:ci";
const IMAGE = process.env.BROWSER_RUNNER_IMAGE || CI_IMAGE;
const describeRuntime = RUN ? describe : describe.skip;

const WAIT_FOR_RUNNER_MS = 2 * 60 * 1000;
const CHECK_TIMEOUT_MS = 4 * 60 * 1000;

jest.setTimeout(WAIT_FOR_RUNNER_MS + 2 * CHECK_TIMEOUT_MS + 60 * 1000);

const SECCOMP_PROFILE = path.join(
  REPO_ROOT,
  "packages",
  "BrowserRunner",
  "seccomp_profile.json",
);
// What the runner's supervisor needs to give each check a user of its own.
const CAPABILITIES = ["CHOWN", "DAC_OVERRIDE", "KILL", "SETGID", "SETUID"];

const MISSING_MODULE =
  /Cannot find module|MODULE_NOT_FOUND|ERR_MODULE_NOT_FOUND/;

describe("the Build workflow runs these checks on the browser runner image", () => {
  test("its job builds the image under the tag this suite reads, then runs the suite with RUN_BROWSER_RUNNER_IMAGE_RUNTIME_TESTS=1", () => {
    const job = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "build.yml"),
        "utf8",
      ),
    ).jobs["docker-build-browser-runner"];
    const commands = job.steps.map((step) => {
      return [step.run, step.with && step.with.command]
        .filter(Boolean)
        .join("\n");
    });
    const build = commands.findIndex((command) => {
      return (
        command.includes("docker build") &&
        command.includes(`-t ${CI_IMAGE} `) &&
        command.includes("./packages/BrowserRunner/Dockerfile")
      );
    });
    const runtime = commands.findIndex((command) => {
      return (
        command.includes("RUN_BROWSER_RUNNER_IMAGE_RUNTIME_TESTS=1") &&
        command.includes(`BROWSER_RUNNER_IMAGE=${CI_IMAGE} `) &&
        command.includes("BrowserRunnerImageRuntime")
      );
    });

    expect(build).toBeGreaterThanOrEqual(0);
    expect(runtime).toBeGreaterThan(build);
  });
});

function docker(args) {
  return spawnSync("docker", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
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

/**
 * A page whose link, and whose own address once /leave was asked for, answer
 * 204 No Content. A check may reach a private address, never the loopback one,
 * so it listens on Docker's bridge, which only this machine reaches.
 */
async function startNoContentSite() {
  const gateways = docker([
    "network",
    "inspect",
    "bridge",
    "--format",
    "{{range .IPAM.Config}}{{println .Gateway}}{{end}}",
  ]).stdout.split("\n");
  const address = gateways.find((gateway) => {
    return net.isIPv4(gateway);
  });
  let left = false;
  const server = http.createServer((request, response) => {
    if (request.url === "/leave") {
      left = true;
      response.end("left");
      return;
    }
    if (request.url === "/nothing" || left) {
      response.writeHead(204).end();
      return;
    }
    response.setHeader("content-type", "text/html");
    response.end(`<h1>Still here</h1><a href="/nothing">Nothing</a>
      <button onclick="this.textContent = 'Pressed'">Press</button>`);
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, address, resolve);
  });
  return { server, url: `http://${address}:${server.address().port}/` };
}

function sleep(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

describeRuntime(
  "the browser runner image, started with its own command",
  () => {
    const containerName = `${NAME_PREFIX}-browser-runner-runtime-${crypto.randomBytes(4).toString("hex")}`;
    const key = crypto.randomBytes(24).toString("hex");
    let port;

    async function run(check, withKey = true) {
      const response = await fetch(`http://127.0.0.1:${port}/run`, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          ...(withKey ? { authorization: `Bearer ${key}` } : {}),
        },
        body: JSON.stringify({
          screenSizeType: "Desktop",
          viewportWidth: 1920,
          viewportHeight: 1080,
          timeoutMs: 60000,
          allowPrivateNetworks: false,
          ...check,
        }),
        signal: AbortSignal.timeout(CHECK_TIMEOUT_MS),
      });
      return { status: response.status, body: await response.json() };
    }

    beforeAll(async () => {
      port = await freePort();
      const started = docker([
        "run",
        "-d",
        "--name",
        containerName,
        "--network",
        "host",
        "--cap-drop",
        "ALL",
        ...CAPABILITIES.flatMap((capability) => {
          return ["--cap-add", capability];
        }),
        "--security-opt",
        "no-new-privileges:true",
        "--security-opt",
        `seccomp=${SECCOMP_PROFILE}`,
        "--shm-size",
        "512m",
        "-e",
        `PORT=${port}`,
        "-e",
        `PROBE_BROWSER_RUNNER_KEY=${key}`,
        "-e",
        "PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED=true",
        IMAGE,
      ]);
      if (started.status !== 0) {
        throw new Error(`docker run failed: ${started.stderr}`);
      }

      const deadline = Date.now() + WAIT_FOR_RUNNER_MS;
      for (;;) {
        try {
          const response = await fetch(`http://127.0.0.1:${port}/healthz`);
          if (response.ok) {
            return;
          }
        } catch {
          // Not listening yet.
        }
        if (Date.now() > deadline) {
          throw new Error(
            `The runner did not answer /healthz: ${docker(["logs", containerName]).stderr}`,
          );
        }
        await sleep(1000);
      }
    });

    afterAll(() => {
      docker(["rm", "-f", containerName]);
    });

    test("runs no check sent without its key", async () => {
      const answer = await run(
        { script: 'return { data: "ran" };', browserType: "Chromium" },
        false,
      );
      expect(answer).toEqual({
        status: 401,
        body: { error: "The browser runner's key is missing or wrong." },
      });
    });

    test.each(["Chromium", "Firefox"])(
      "runs a synthetic check in %s, out of the runner's reach",
      async (browserType) => {
        const answer = await run({
          browserType,
          script: `
          await page.setContent("<h1>OneUptime</h1><p>The browser runner image runs a synthetic check.</p>");
          console.log("set");
          screenshots["page"] = await page.screenshot();
          return { data: {
            heading: await page.textContent("h1"),
            processType: typeof process,
            requireType: typeof require,
          } };
        `,
        });

        expect(answer.status).toBe(200);
        expect(answer.body.scriptError).toBeUndefined();
        expect(answer.body.result).toEqual({
          heading: "OneUptime",
          processType: "undefined",
          requireType: "undefined",
        });
        expect(answer.body.logMessages).toEqual(["set"]);

        // A picture as large as the screen the check ran at.
        const screenshot = Buffer.from(answer.body.screenshots.page, "base64");
        expect(screenshot.toString("latin1", 1, 4)).toBe("PNG");
        expect([
          screenshot.readUInt32BE(16),
          screenshot.readUInt32BE(20),
        ]).toEqual([1920, 1080]);
      },
    );

    /*
     * The browser stays on its page then. Playwright 1.64 kept waiting for the
     * navigation in Chromium, so the click below, and after the reload the
     * wait for an element, timed out (microsoft/playwright#43279).
     */
    test.each(
      ["Chromium", "Firefox"].flatMap((browserType) => {
        return [
          [
            "a click on a link",
            browserType,
            `await page.click("a");
             await page.click("button");
             return { data: await page.textContent("button") };`,
            "Pressed",
          ],
          [
            "a reload",
            browserType,
            `await page.evaluate(async () => {
               await fetch("/leave");
               location.reload();
             });
             await page.waitForSelector("h1");
             return { data: await page.textContent("h1") };`,
            "Still here",
          ],
        ];
      }),
    )(
      "goes on with its page when %s is answered 204, in %s",
      async (_action, browserType, script, expected) => {
        const { server, url } = await startNoContentSite();
        try {
          const answer = await run({
            browserType,
            allowPrivateNetworks: true,
            script: `
              page.setDefaultTimeout(10000);
              await page.goto("${url}");
              ${script}
            `,
          });

          expect(answer.body.scriptError).toBeUndefined();
          expect(answer.body.result).toBe(expected);
        } finally {
          server.closeAllConnections();
          server.close();
        }
      },
    );

    test("its log names no module it could not find", () => {
      const logs = docker(["logs", containerName]);
      expect(`${logs.stdout}\n${logs.stderr}`).not.toMatch(MISSING_MODULE);
    });

    // The one its health check asks with, which Compose waits for.
    test("its own health check passes", () => {
      const { Healthcheck } = JSON.parse(
        docker(["inspect", "--format", "{{json .Config}}", containerName])
          .stdout,
      );
      expect(Healthcheck.Test[0]).toBe("CMD");
      const check = docker([
        "exec",
        containerName,
        ...Healthcheck.Test.slice(1),
      ]);
      expect({ status: check.status, stderr: check.stderr }).toEqual({
        status: 0,
        stderr: "",
      });
    });

    test("has node, and no npm, npx or corepack", () => {
      expect(
        docker(["exec", containerName, "node", "--version"]).stdout,
      ).toMatch(/^v26\./);
      expect(npmIn(IMAGE)).toEqual([]);
    });

    // Beside Chromium, Playwright installs a second one of its own accord, its
    // headless shell of about 300 MB, which no check runs in.
    test("has the browsers that checks run in, and no other", () => {
      const installed = docker([
        "exec",
        containerName,
        "ls",
        "/ms-playwright-browsers",
      ]).stdout;
      expect(installed.replace(/-\d+$/gm, "").trim().split("\n")).toEqual([
        "chromium",
        "ffmpeg",
        "firefox",
      ]);
    });
  },
);

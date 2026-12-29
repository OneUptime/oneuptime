"use strict";

/**
 * The image `helm test` runs (oneuptime/test, Tests/Dockerfile.tpl) and the
 * test server's (oneuptime/test-server, packages/TestServer/Dockerfile.tpl),
 * run as they ship.
 *
 * Both are the node binary on plain Alpine, with no npm and no packages
 * (#22070). A library that node is linked with and Alpine lacks, or an import
 * that is not in the test server's one file, would fail only when a container
 * starts. So this:
 *
 *   - runs the chart's own script in the first as templates/tests/test.yaml
 *     does, with no write access and no privileges, against stand-ins for an
 *     app pod and the ingress gateway: a healthy install passes, and one
 *     whose doctor finds something to fix does not (HelmTestHook.test.js
 *     holds what the script says);
 *   - starts the second with its own command, gives it an answer to serve as
 *     the end-to-end suites do, and asks for it;
 *   - looks for npm in both.
 *
 * Needs Docker and the images. The Build workflow builds both on every pull
 * request and runs this suite against them with
 * RUN_TEST_IMAGES_RUNTIME_TESTS=1, and TEST_IMAGE and TEST_SERVER_IMAGE set to
 * the tags it built; without them the suite is skipped. Locally:
 *
 *   RUN_TEST_IMAGES_RUNTIME_TESTS=1 TEST_IMAGE=<tag> TEST_SERVER_IMAGE=<tag> npx jest TestImagesRuntime
 *
 * The containers have names of their own (OPS_RUNTIME_NAME_PREFIX, default
 * oneuptime, starts them), run on the host's network, on free ports of
 * 127.0.0.1, and are removed afterwards.
 */

const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const net = require("net");
const path = require("path");
const yaml = require("js-yaml");
const { spawn, spawnSync } = require("child_process");
const { npmIn } = require("./Utils/NpmInImage");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RUN = process.env.RUN_TEST_IMAGES_RUNTIME_TESTS === "1";
const NAME_PREFIX = process.env.OPS_RUNTIME_NAME_PREFIX || "oneuptime";
// The tags the Build workflow builds the images under, and runs this suite with.
const CI_TEST_IMAGE = "oneuptime-test:ci";
const CI_TEST_SERVER_IMAGE = "oneuptime-test-server:ci";
const TEST_IMAGE = process.env.TEST_IMAGE || CI_TEST_IMAGE;
const TEST_SERVER_IMAGE = process.env.TEST_SERVER_IMAGE || CI_TEST_SERVER_IMAGE;
const describeRuntime = RUN ? describe : describe.skip;

const HELM_TEST_SCRIPT = fs.readFileSync(
  path.join(REPO_ROOT, "HelmChart/Public/oneuptime/files/helm-test.js"),
  "utf8",
);
const CLUSTER_KEY = "a-cluster-key-of-this-suite";
const HOST = "oneuptime.example.com";

jest.setTimeout(3 * 60 * 1000);

describe("the Build workflow runs these checks on both images", () => {
  test("its job builds each under the tag this suite reads, then runs the suite with RUN_TEST_IMAGES_RUNTIME_TESTS=1", () => {
    const job = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "build.yml"),
        "utf8",
      ),
    ).jobs["docker-build-test-server"];
    const commands = job.steps.map((step) => {
      return [step.run, step.with && step.with.command]
        .filter(Boolean)
        .join("\n");
    });
    const runtime = commands.findIndex((command) => {
      return (
        command.includes("RUN_TEST_IMAGES_RUNTIME_TESTS=1") &&
        command.includes(`TEST_IMAGE=${CI_TEST_IMAGE} `) &&
        command.includes(`TEST_SERVER_IMAGE=${CI_TEST_SERVER_IMAGE} `) &&
        command.includes("TestImagesRuntime")
      );
    });

    for (const [tag, dockerfile] of [
      [CI_TEST_IMAGE, "./Tests/Dockerfile"],
      [CI_TEST_SERVER_IMAGE, "./packages/TestServer/Dockerfile"],
    ]) {
      const build = commands.findIndex((command) => {
        return (
          command.includes("docker build") &&
          command.includes(`-t ${tag} `) &&
          command.includes(`-f ${dockerfile} `)
        );
      });

      expect({ tag, built: build >= 0 }).toEqual({ tag, built: true });
      expect(runtime).toBeGreaterThan(build);
    }
  });
});

function docker(args) {
  return spawnSync("docker", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
}

function containerName(topic) {
  return `${NAME_PREFIX}-${topic}-runtime-${crypto.randomBytes(4).toString("hex")}`;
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

/*
 * OneUptime as the script asks it, an app pod and the gateway in one: the
 * doctor's findings only for the cluster key, and /status/ready only for the
 * host the gateway serves.
 */
function oneUptime(findings) {
  const server = http.createServer((request, response) => {
    const answer = (status, body) => {
      response.writeHead(status, {
        "content-type":
          typeof body === "string" ? "text/plain" : "application/json",
      });
      response.end(typeof body === "string" ? body : JSON.stringify(body));
    };

    request.resume();
    request.on("end", () => {
      if (request.url === "/status/live") {
        answer(200, "live");
      } else if (
        request.url === "/status/ready" &&
        request.headers.host === HOST
      ) {
        answer(200, "ready");
      } else if (
        request.method === "POST" &&
        request.url === "/api/admin/health/doctor" &&
        request.headers.clusterkey === CLUSTER_KEY
      ) {
        answer(200, {
          findings,
          checked: [],
          version: { current: "19.1.0" },
        });
      } else {
        answer(404, "not found");
      }
    });
  });

  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({
        url: `http://127.0.0.1:${server.address().port}`,
        close: () => {
          return new Promise((done) => {
            server.closeAllConnections();
            server.close(done);
          });
        },
      });
    });
  });
}

describeRuntime("the image helm test runs", () => {
  /*
   * As templates/tests/test.yaml runs it. Not spawnSync: the stand-in the
   * container asks is a server of this process.
   */
  async function helmTest(findings) {
    const stand = await oneUptime(findings);
    const name = containerName("helm-test");

    try {
      return await new Promise((resolve) => {
        const child = spawn("docker", [
          "run",
          "--rm",
          "--name",
          name,
          "--network",
          "host",
          "--read-only",
          "--cap-drop",
          "ALL",
          "--security-opt",
          "no-new-privileges:true",
          ...Object.entries({
            ONEUPTIME_TEST_RELEASE: "oneuptime",
            ONEUPTIME_TEST_NAMESPACE: "default",
            ONEUPTIME_TEST_APP_URL: stand.url,
            ONEUPTIME_TEST_GATEWAY_URL: stand.url,
            ONEUPTIME_TEST_HOST: HOST,
            ONEUPTIME_TEST_OPEN_URL: `https://${HOST}`,
            ONEUPTIME_TEST_EXTERNAL: "false",
            ONEUPTIME_SECRET: CLUSTER_KEY,
          }).flatMap(([key, value]) => {
            return ["--env", `${key}=${value}`];
          }),
          TEST_IMAGE,
          "node",
          "-e",
          HELM_TEST_SCRIPT,
        ]);
        let output = "";
        const keep = (chunk) => {
          output += chunk;
        };
        child.stdout.on("data", keep);
        child.stderr.on("data", keep);
        child.on("close", (code) => {
          resolve({ code, output });
        });
      });
    } finally {
      docker(["rm", "-f", name]);
      await stand.close();
    }
  }

  test("passes for a OneUptime that works, with no write access and no privileges", async () => {
    const { code, output } = await helmTest([]);

    expect({ code, output }).toEqual({
      code: 0,
      output: expect.stringContaining("OneUptime passed helm test."),
    });
    expect(output).toContain("✓ OneUptime 19.1.0 answers.");
  });

  test("fails for one whose doctor finds something to fix, and prints it", async () => {
    const { code, output } = await helmTest([
      {
        id: "postgres",
        level: "fix",
        title: "PostgreSQL",
        sentence: "OneUptime cannot reach PostgreSQL.",
        fixSentence: "Check that PostgreSQL runs.",
        adminPath: "/admin/health",
        guidePath: null,
      },
    ]);

    expect(code).toBe(1);
    expect(output).toContain(
      "✗ PostgreSQL: OneUptime cannot reach PostgreSQL.",
    );
  });

  test("runs as 1000, by number, and has no npm, npx or corepack", () => {
    const { User } = JSON.parse(
      docker(["image", "inspect", "--format", "{{json .Config}}", TEST_IMAGE])
        .stdout,
    );

    expect(User).toBe("1000:1000");
    expect(npmIn(TEST_IMAGE)).toEqual([]);
  });
});

describeRuntime("the test server's image, started with its own command", () => {
  const name = containerName("test-server");
  let address;

  beforeAll(async () => {
    const port = await freePort();

    address = `http://127.0.0.1:${port}`;

    const started = docker([
      "run",
      "-d",
      "--name",
      name,
      "--network",
      "host",
      "--cap-drop",
      "ALL",
      "--security-opt",
      "no-new-privileges:true",
      "--env",
      `PORT=${port}`,
      TEST_SERVER_IMAGE,
    ]);

    if (started.status !== 0) {
      throw new Error(`docker run failed: ${started.stderr}`);
    }

    const deadline = Date.now() + 60 * 1000;

    for (;;) {
      try {
        if ((await fetch(`${address}/status/ready`)).ok) {
          return;
        }
      } catch {
        // Not listening yet.
      }
      if (Date.now() > deadline) {
        const logs = docker(["logs", name]);

        throw new Error(
          `The test server did not answer: ${logs.stdout}${logs.stderr}`,
        );
      }
      await sleep(500);
    }
  });

  afterAll(() => {
    docker(["rm", "-f", name]);
  });

  // responseTime runs Common's Sleep, the one import the file has in it.
  test("serves the answer it is given, after the time it is given", async () => {
    const set = await fetch(`${address}/settings`, {
      method: "POST",
      body: JSON.stringify({
        responseCode: 503,
        responseTime: 300,
        responseBody: "down for this suite",
        responseHeaders: { "x-suite": "test-images" },
      }),
    });
    const askedAt = Date.now();
    const answer = await fetch(`${address}/`);

    expect(set.status).toBe(200);
    expect({
      status: answer.status,
      header: answer.headers.get("x-suite"),
      body: await answer.text(),
    }).toEqual({
      status: 503,
      header: "test-images",
      body: "down for this suite",
    });
    expect(Date.now() - askedAt).toBeGreaterThanOrEqual(290);
  });

  test("runs as 1000, by number, and has no npm, npx or corepack, and no packages", () => {
    const { User } = JSON.parse(
      docker(["inspect", "--format", "{{json .Config}}", name]).stdout,
    );
    const files = docker(["exec", name, "ls", "-A", "/usr/src/app"]);

    expect(User).toBe("1000:1000");
    expect(files.stdout.split("\n").filter(Boolean)).toEqual([
      "Index.js",
      "Index.js.map",
    ]);
    expect(npmIn(TEST_SERVER_IMAGE)).toEqual([]);
  });
});

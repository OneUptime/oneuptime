"use strict";

/**
 * `helm test <release> --logs` (#12858), run as its pod runs it.
 *
 * The test pod used to run Tests/Scripts/status-check.sh against
 * <httpProtocol>://<host>. With the chart's default host, localhost, that is
 * the pod itself: a healthy install failed after five minutes, with advice
 * written for Docker Compose (npm run ps, npm run logs). Now it asks an app
 * pod what is wrong (the doctor, with the cluster key), and the chart's
 * ingress gateway for OneUptime with Host: <host>.
 *
 * These render the chart (helm on PATH; CI has it), take the pod's script and
 * environment, and run the script with node against stand-ins for the app
 * pod and the gateway, which answer only what a real one would: the doctor
 * only with the right cluster key, the gateway only for host.
 * HelmChart/Public/oneuptime/tests/helm-test-hook_test.yaml holds the rest
 * of what the chart renders.
 */

const fs = require("fs");
const http = require("http");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ONEUPTIME_CHART = path.join(
  REPO_ROOT,
  "HelmChart",
  "Public",
  "oneuptime",
);
const SCRIPT_FILE = path.join(ONEUPTIME_CHART, "files", "helm-test.js");
const NOTES_FILE = path.join(ONEUPTIME_CHART, "templates", "NOTES.txt");

const RELEASE = "ou";
const NAMESPACE = "oneuptime";
const CLUSTER_KEY = "a-cluster-key/with+signs=";

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "helm test's pod is not checked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

let workDir;

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "helm-test-hook-"));
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

// The test hook's Pod and its Service, as `helm template` renders them.
function renderTestHook(values) {
  const file = path.join(workDir, "values.json");
  fs.writeFileSync(file, JSON.stringify(values || {}));

  const result = spawnSync(
    "helm",
    [
      "template",
      RELEASE,
      ONEUPTIME_CHART,
      "--namespace",
      NAMESPACE,
      "--values",
      file,
      "--show-only",
      "templates/tests/test.yaml",
      "--show-only",
      "templates/tests/test-app-service.yaml",
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );

  expect({
    status: result.status,
    error: result.status === 0 ? "" : result.stderr,
  }).toEqual({ status: 0, error: "" });

  const documents = yaml.loadAll(result.stdout).filter(Boolean);
  return {
    pod: documents.find((document) => {
      return document.kind === "Pod";
    }),
    service: documents.find((document) => {
      return document.kind === "Service";
    }),
  };
}

function envOf(pod) {
  const values = {};
  for (const entry of pod.spec.containers[0].env) {
    values[entry.name] = entry.value;
  }
  return values;
}

/*
 * The install notes' next step when something does not work (#12817): the
 * commands that download diagnose.sh from the OneUptime at `openAt` and run
 * it against this release, then OneUptime Cloud's for while OneUptime does
 * not answer, as templates/NOTES.txt writes them for this release.
 */
function notesNextStep(openAt) {
  const match = fs
    .readFileSync(NOTES_FILE, "utf8")
    .match(
      /\n( {2}curl -fsSL \{\{ \$openAt \}\}\/install\/diagnose -o diagnose\.sh\n {2}bash diagnose\.sh [^\n]+\n\nWhile OneUptime does not answer, [^\n]+)\n/,
    );
  expect(match).not.toBeNull();
  return match[1]
    .replace("{{ $openAt }}", openAt)
    .replace("{{ $.Release.Namespace }}", NAMESPACE)
    .replace("{{ $.Release.Name }}", RELEASE);
}

/*
 * A stand-in server: `handle(request, body)` returns { status, json } or
 * { status, text }. Each request is kept, with the Host it named.
 */
function standIn(handle) {
  const requests = [];
  const server = http.createServer((request, response) => {
    let body = "";
    request.on("data", (chunk) => {
      body += chunk;
    });
    request.on("end", () => {
      requests.push({
        method: request.method,
        url: request.url,
        host: request.headers.host,
        clusterKey: request.headers.clusterkey,
      });
      const answer = handle(request, body) || { status: 404, text: "" };
      // A server that takes the request and never answers it.
      if (answer.hang) {
        return;
      }
      response.writeHead(answer.status, {
        "content-type": answer.json ? "application/json" : "text/plain",
      });
      response.end(answer.json ? JSON.stringify(answer.json) : answer.text);
    });
  });

  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({
        url: `http://127.0.0.1:${server.address().port}`,
        requests,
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

// An app pod: live, and the doctor's answer to the right key.
function appPod(doctorAnswer) {
  return standIn((request) => {
    if (request.method === "GET" && request.url === "/status/live") {
      return { status: 200, text: "live" };
    }
    if (
      request.method === "POST" &&
      request.url === "/api/admin/health/doctor"
    ) {
      if (request.headers.clusterkey !== encodeURIComponent(CLUSTER_KEY)) {
        return { status: 401, json: { error: "Unauthorized" } };
      }
      return typeof doctorAnswer === "function"
        ? doctorAnswer()
        : { status: 200, json: doctorAnswer };
    }
    return null;
  });
}

// The ingress gateway: OneUptime only for the host it serves.
function gateway(host, status) {
  return standIn((request) => {
    if (request.url === "/status/ready" && request.headers.host === host) {
      return { status: status || 200, text: "ready" };
    }
    return { status: 404, text: "a status page's custom domain" };
  });
}

/*
 * The gateway with nginx.proxyProtocol.enabled (#12980): as nginx then, it
 * takes only connections that open with a PROXY protocol header, and drops
 * any other unanswered; then it answers as gateway() does. `received` keeps
 * each connection: its header ("" for none), and the request after it.
 */
function proxyProtocolGateway(host) {
  const received = [];
  const server = net.createServer((socket) => {
    let buffered = "";

    socket.setEncoding("latin1");
    socket.on("error", () => {});
    socket.on("data", (chunk) => {
      buffered += chunk;

      if (buffered.length >= 6 && !buffered.startsWith("PROXY ")) {
        received.push({ header: "" });
        socket.destroy();
        return;
      }

      const lineEnd = buffered.indexOf("\r\n");
      const headEnd =
        lineEnd === -1 ? -1 : buffered.indexOf("\r\n\r\n", lineEnd + 2);

      if (headEnd === -1) {
        return;
      }

      const lines = buffered.slice(lineEnd + 2, headEnd).split("\r\n");
      const hostLine = lines.find((line) => {
        return /^host:/i.test(line);
      });
      const asked = {
        header: buffered.slice(0, lineEnd),
        url: lines[0].split(" ")[1],
        host: hostLine ? hostLine.slice(5).trim() : "",
      };
      const isReady = asked.url === "/status/ready" && asked.host === host;
      const body = isReady ? "ready" : "a status page's custom domain";

      received.push(asked);
      socket.end(
        `HTTP/1.1 ${isReady ? "200 OK" : "404 Not Found"}\r\nContent-Type: text/plain\r\nContent-Length: ${body.length}\r\nConnection: close\r\n\r\n${body}`,
      );
    });
  });

  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({
        url: `http://127.0.0.1:${server.address().port}`,
        received,
        close: () => {
          return new Promise((done) => {
            server.close(done);
          });
        },
      });
    });
  });
}

function finding(data) {
  return {
    id: data.id,
    level: data.level,
    title: data.title,
    words: data.sentence,
    fix: data.fixSentence || null,
    values: {},
    adminPath: data.adminPath || null,
    guidePath: data.guidePath || null,
    sentence: data.sentence,
    fixSentence: data.fixSentence || null,
  };
}

// What a new server answers: every setup step open, and nothing broken.
const NEW_SERVER = {
  findings: [
    finding({
      id: "setup-email",
      level: "fix",
      title: "Email",
      sentence: "OneUptime cannot send email yet.",
      fixSentence: "Finish it on the Server Setup page.",
      adminPath: "/admin/settings/smtp",
    }),
    finding({
      id: "setup-https",
      level: "fix",
      title: "HTTPS",
      sentence: "OneUptime is served over plain HTTP.",
      fixSentence: "Finish it on the Server Setup page.",
    }),
    finding({
      id: "setup-probes",
      level: "warn",
      title: "Probes",
      sentence: "No probe has reported yet.",
      fixSentence: "Finish it on the Server Setup page.",
    }),
  ],
  checked: [],
  version: {
    current: "18.4.0",
    latest: null,
    isUpdateAvailable: false,
    isUpdateCheckDisabled: false,
  },
  products: null,
  addressProof: null,
  checkedAt: "2026-12-04T00:00:00.000Z",
};

function withFindings(findings) {
  return { ...NEW_SERVER, findings: [...findings, ...NEW_SERVER.findings] };
}

const POSTGRES_DOWN = finding({
  id: "postgres",
  level: "fix",
  title: "PostgreSQL",
  sentence:
    "OneUptime cannot reach PostgreSQL, so it cannot read or save anything.",
  fixSentence:
    "Check that PostgreSQL runs and that DATABASE_HOST, DATABASE_PORT and the password name it.",
  adminPath: "/admin/health",
});

const VALKEY_DOWN = finding({
  id: "valkey",
  level: "fix",
  title: "Valkey",
  sentence: "OneUptime cannot reach Valkey, so its queues and cache stop.",
  fixSentence: "Check that Valkey runs and that REDIS_HOST names it.",
});

/*
 * Runs the pod's script as the pod does (`node -e`), with its environment,
 * the addresses pointed at the stand-ins and the waits shortened.
 */
function runPod(pod, addresses, extraEnv) {
  const container = pod.spec.containers[0];
  expect(container.command).toEqual(["node", "-e"]);

  const env = {
    PATH: process.env.PATH,
    ...envOf(pod),
    ONEUPTIME_SECRET: CLUSTER_KEY,
    ONEUPTIME_TEST_WAIT_SECONDS: "1",
    ONEUPTIME_TEST_RETRY_SECONDS: "0.2",
    ...addresses,
    ...(extraEnv || {}),
  };

  return new Promise((resolve) => {
    const child = spawn(process.execPath, ["-e", container.args[0]], { env });
    let output = "";
    child.stdout.on("data", (chunk) => {
      output += chunk;
    });
    child.stderr.on("data", (chunk) => {
      output += chunk;
    });
    child.on("close", (code) => {
      resolve({ code, output });
    });
  });
}

// An address where nothing listens.
async function closedAddress() {
  const server = await standIn(() => {
    return null;
  });
  await server.close();
  return server.url;
}

describeWithHelm("helm test checks OneUptime from inside the cluster", () => {
  const stopAfter = [];

  afterEach(async () => {
    while (stopAfter.length > 0) {
      await stopAfter.pop().close();
    }
  });

  async function started(serverPromise) {
    const server = await serverPromise;
    stopAfter.push(server);
    return server;
  }

  test("the pod runs the chart's script as it is, and asks the release, not localhost", () => {
    const { pod, service } = renderTestHook({});
    const env = envOf(pod);

    expect(pod.spec.containers[0].args[0]).toBe(
      fs.readFileSync(SCRIPT_FILE, "utf8"),
    );
    expect(env.ONEUPTIME_TEST_APP_URL).toBe(
      `http://${RELEASE}-test-app.${NAMESPACE}.svc.cluster.local:3002`,
    );
    expect(env.ONEUPTIME_TEST_GATEWAY_URL).toBe(
      `http://${RELEASE}-nginx.${NAMESPACE}.svc.cluster.local:80`,
    );
    expect(env.ONEUPTIME_TEST_HOST).toBe("localhost");
    expect(service.metadata.name).toBe(`${RELEASE}-test-app`);
    expect(service.spec.publishNotReadyAddresses).toBe(true);
    expect(service.spec.selector).toEqual({ app: `${RELEASE}-app` });
  });

  /*
   * #12759 beside #12858: a check OneUptime could not run is no pass. Where
   * Valkey does not list its connections, whether a server takes jobs from
   * the queues is not known, and no finding says so: helm test says what
   * could not run, never that the queues are moving.
   */
  test("a check OneUptime could not run is said, and its checks are not said to pass", async () => {
    const { pod } = renderTestHook({});
    const app = await started(
      appPod({
        ...NEW_SERVER,
        checked: ["postgres", "clickhouse", "valkey"],
        unchecked: [
          {
            check: "queue-workers",
            title: "Queue workers",
            words: "Could not be checked: Valkey did not list its connections.",
            values: {},
            sentence:
              "Could not be checked: Valkey did not list its connections.",
          },
        ],
      }),
    );
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(0);
    expect(output).not.toContain("OneUptime's own checks pass");
    expect(output).toContain(
      "! Nothing wrong found in 3 of OneUptime's 4 checks; 1 could not run.",
    );
    expect(output).toContain(
      "! Queue workers: Could not be checked: Valkey did not list its connections.",
    );
  });

  test("a stock install passes, listing the setup steps still open without failing on them", async () => {
    const { pod } = renderTestHook({});
    const app = await started(appPod(NEW_SERVER));
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect({ code, output }).toEqual({
      code: 0,
      output: expect.stringContaining("OneUptime passed helm test."),
    });
    expect(output).toContain(
      "✓ OneUptime's own checks pass: PostgreSQL, ClickHouse and Valkey answer",
    );
    expect(output).toContain("✓ OneUptime 18.4.0 answers.");
    expect(output).toContain(
      "! Still to set up on this server: Email, HTTPS, Probes. These do not fail helm test.",
    );
    expect(output).toContain(
      "Fix: Finish them on the Server Setup page: http://localhost/admin/setup",
    );
    expect(output).toContain(
      `✓ The ingress gateway ${RELEASE}-nginx serves OneUptime for localhost.`,
    );
    // The key went to the doctor, URI-encoded, and to nothing else.
    expect(app.requests).toEqual([
      expect.objectContaining({ method: "GET", url: "/status/live" }),
      expect.objectContaining({
        method: "POST",
        url: "/api/admin/health/doctor",
        clusterKey: encodeURIComponent(CLUSTER_KEY),
      }),
    ]);
    expect(nginx.requests).toEqual([
      expect.objectContaining({ url: "/status/ready", host: "localhost" }),
    ]);
    expect(
      nginx.requests.every((request) => {
        return request.clusterKey === undefined;
      }),
    ).toBe(true);
    expect(output).not.toMatch(/npm run|docker compose|config\.env/);
  });

  test("asks the gateway for the configured host", async () => {
    const { pod } = renderTestHook({
      host: "oneuptime.example.com",
      httpProtocol: "https",
    });
    const app = await started(appPod(NEW_SERVER));
    const nginx = await started(gateway("oneuptime.example.com"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(0);
    expect(output).toContain(
      "Fix: Finish them on the Server Setup page: https://oneuptime.example.com/admin/setup",
    );
    expect(nginx.requests[0].host).toBe("oneuptime.example.com");
  });

  test("with PostgreSQL down, it fails and prints the doctor's PostgreSQL finding and its fix", async () => {
    const { pod } = renderTestHook({});
    const app = await started(appPod(withFindings([POSTGRES_DOWN])));
    const nginx = await started(gateway("localhost", 503));

    const startedAt = Date.now();
    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(1);
    expect(output).toContain(
      "✗ PostgreSQL: OneUptime cannot reach PostgreSQL, so it cannot read or save anything.",
    );
    expect(output).toContain(
      "Fix: Check that PostgreSQL runs and that DATABASE_HOST, DATABASE_PORT and the password name it. http://localhost/admin/health",
    );
    expect(output).toContain(
      `✗ The ingress gateway ${RELEASE}-nginx does not serve OneUptime for localhost`,
    );
    expect(output).toContain(
      "Fix: Fix what OneUptime says is wrong above: the gateway answers once OneUptime is ready.",
    );
    expect(output).toContain("helm test found 2 problems");
    expect(output).not.toContain("OneUptime passed helm test.");
    // A broken OneUptime is reported at once: the gateway is asked once.
    expect(nginx.requests).toHaveLength(1);
    expect(Date.now() - startedAt).toBeLessThan(10 * 1000);
    expect(output).not.toMatch(/npm run|docker compose/);
  });

  /*
   * #13103: a failed test ends with the next step the install notes give,
   * diagnose.sh from this OneUptime's own /install/diagnose, which serves the
   * one of its release, run against this release, and OneUptime Cloud's for
   * while OneUptime does not answer. Never a page on GitHub's main branch,
   * which describes main's script and which an air-gapped cluster may not
   * reach.
   */
  test("a failed test ends with the install notes' next step: diagnose.sh from this OneUptime, run against this release", async () => {
    const { pod } = renderTestHook({
      host: "oneuptime.example.com",
      httpProtocol: "https",
    });
    expect(envOf(pod).ONEUPTIME_TEST_OPEN_URL).toBe(
      "https://oneuptime.example.com",
    );
    const app = await started(appPod(withFindings([POSTGRES_DOWN])));
    const nginx = await started(gateway("oneuptime.example.com", 503));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(1);
    expect(output.split("\n").slice(-8)).toEqual([
      "",
      "helm test found 2 problems, each with its fix above. For more, run diagnose.sh: it checks the pods, the databases, the address people open and the logs with your kubectl, and says what to fix. OneUptime serves the one of this release:",
      "",
      "  curl -fsSL https://oneuptime.example.com/install/diagnose -o diagnose.sh",
      `  bash diagnose.sh --namespace ${NAMESPACE} --release ${RELEASE}`,
      "",
      "While OneUptime does not answer, download it from https://oneuptime.com/install/diagnose instead. Add --logs for the errors each pod logged in the last hour.",
      "",
    ]);
    // The same commands, word for word, as the install notes print.
    expect(output).toContain(
      `${notesNextStep("https://oneuptime.example.com")}\n`,
    );
    expect(output).not.toMatch(/github\.com|troubleshooting\.md/);
  });

  test("when no app pod answers, it still ends with diagnose.sh, and OneUptime Cloud's for while OneUptime does not answer", async () => {
    const { pod } = renderTestHook({});
    const nowhere = await closedAddress();

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: nowhere,
    });

    expect(code).toBe(1);
    expect(output).toContain(`${notesNextStep("http://localhost")}\n`);
    expect(output.trimEnd()).toMatch(
      /download it from https:\/\/oneuptime\.com\/install\/diagnose instead\. Add --logs for the errors each pod logged in the last hour\.$/,
    );
  });

  test("a pod given no address to open downloads diagnose.sh from OneUptime Cloud", async () => {
    const { pod } = renderTestHook({});
    const nowhere = await closedAddress();

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: nowhere,
      ONEUPTIME_TEST_OPEN_URL: "",
    });

    expect(code).toBe(1);
    expect(output.split("\n").slice(-7)).toEqual([
      "helm test found 1 problem, each with its fix above. For more, run diagnose.sh: it checks the pods, the databases, the address people open and the logs with your kubectl, and says what to fix.",
      "",
      "  curl -fsSL https://oneuptime.com/install/diagnose -o diagnose.sh",
      `  bash diagnose.sh --namespace ${NAMESPACE} --release ${RELEASE}`,
      "",
      "Add --logs for the errors each pod logged in the last hour.",
      "",
    ]);
  });

  test("a test that passes prints no next step", async () => {
    const { pod } = renderTestHook({});
    const app = await started(appPod(NEW_SERVER));
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(0);
    expect(output.trimEnd().endsWith("OneUptime passed helm test.")).toBe(true);
    expect(output).not.toContain("diagnose.sh");
  });

  test("with Valkey down, it fails and prints the server's finding to fix", async () => {
    const { pod } = renderTestHook({});
    const app = await started(appPod(withFindings([VALKEY_DOWN])));
    const nginx = await started(gateway("localhost", 503));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(1);
    expect(output).toContain(
      "✗ Valkey: OneUptime cannot reach Valkey, so its queues and cache stop.",
    );
    expect(output).toContain(
      "Fix: Check that Valkey runs and that REDIS_HOST names it.",
    );
  });

  test("prints what to fix before what is worth a look", async () => {
    const { pod } = renderTestHook({});
    const app = await started(
      appPod({
        ...NEW_SERVER,
        findings: [
          finding({
            id: "queue-backlog",
            level: "warn",
            title: "Queues",
            sentence: "The Telemetry queue has 9000 jobs waiting.",
            fixSentence: "Add workers.",
          }),
          VALKEY_DOWN,
        ],
      }),
    );
    const nginx = await started(gateway("localhost", 503));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(1);
    expect(output.indexOf("✗ Valkey:")).toBeGreaterThan(-1);
    expect(output.indexOf("✗ Valkey:")).toBeLessThan(
      output.indexOf("! Queues:"),
    );
  });

  test("a finding worth a look is printed with its fix, and does not fail the test", async () => {
    const { pod } = renderTestHook({});
    const app = await started(
      appPod(
        withFindings([
          finding({
            id: "queue-backlog",
            level: "warn",
            title: "Queues",
            sentence: "The Telemetry queue has 9000 jobs waiting.",
            fixSentence: "Add workers.",
          }),
        ]),
      ),
    );
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(0);
    expect(output).toContain(
      "! Queues: The Telemetry queue has 9000 jobs waiting.",
    );
    expect(output).toContain("Fix: Add workers.");
    expect(output).not.toContain("OneUptime's own checks pass");
  });

  test("when no app pod answers, it says so within its wait, with the kubectl commands that tell why", async () => {
    const { pod } = renderTestHook({});
    const nginx = await started(gateway("localhost"));
    const nowhere = await closedAddress();

    const startedAt = Date.now();
    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: nowhere,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(1);
    expect(output).toContain(
      `✗ No OneUptime app pod answers at ${nowhere} (ECONNREFUSED`,
    );
    expect(output).toContain(
      `kubectl get pods -l app=${RELEASE}-app --namespace ${NAMESPACE}`,
    );
    expect(output).toContain(
      `kubectl logs deployment/${RELEASE}-app --tail=200 --namespace ${NAMESPACE}`,
    );
    expect(nginx.requests).toEqual([]);
    expect(Date.now() - startedAt).toBeLessThan(10 * 1000);
    expect(output).not.toMatch(/npm run|docker compose/);
  });

  test("a cluster key the app refuses fails the test, and says what to restart", async () => {
    const { pod } = renderTestHook({});
    const app = await started(appPod(NEW_SERVER));
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(
      pod,
      {
        ONEUPTIME_TEST_APP_URL: app.url,
        ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
      },
      { ONEUPTIME_SECRET: "another-key-entirely" },
    );

    expect(code).toBe(1);
    expect(output).toContain(
      "✗ OneUptime did not accept the cluster key this test presents",
    );
    expect(output).toContain(
      `kubectl rollout restart deployment/${RELEASE}-app --namespace ${NAMESPACE}`,
    );
  });

  test("a key OneUptime ships is not presented at all", async () => {
    const { pod } = renderTestHook({});
    const app = await started(appPod(NEW_SERVER));
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(
      pod,
      {
        ONEUPTIME_TEST_APP_URL: app.url,
        ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
      },
      { ONEUPTIME_SECRET: "please-change-this-to-random-value" },
    );

    expect(code).toBe(1);
    expect(output).toContain(
      "✗ Could not ask OneUptime what is wrong: the cluster key (oneuptimeSecret) is empty or a value OneUptime ships",
    );
    expect(
      app.requests.filter((request) => {
        return request.method === "POST";
      }),
    ).toEqual([]);
  });

  /*
   * #13114: OneUptime's pods read the cluster key from the file
   * ONEUPTIME_SECRET_FILE names, which wins over ONEUPTIME_SECRET (#12881).
   * The chart hands the test that entry of the top-level extraEnv, with the
   * mount that holds the file, and the test reads the key there too.
   */
  describe("with the cluster key in the file ONEUPTIME_SECRET_FILE names", () => {
    const KEY_FILE_VALUES = {
      extraVolumes: [
        {
          name: "oneuptime-secrets",
          csi: {
            driver: "secrets-store.csi.k8s.io",
            readOnly: true,
            volumeAttributes: { secretProviderClass: "oneuptime-secrets" },
          },
        },
      ],
      extraVolumeMounts: [
        {
          name: "oneuptime-secrets",
          mountPath: "/mnt/secrets",
          readOnly: true,
        },
      ],
      extraEnv: [
        {
          name: "ONEUPTIME_SECRET_FILE",
          value: "/mnt/secrets/oneuptime-secret",
        },
      ],
    };

    // The file, where the test can write it: the chart's path is the pod's.
    function keyFileHolding(text) {
      const file = path.join(
        fs.mkdtempSync(path.join(workDir, "key-")),
        "oneuptime-secret",
      );
      fs.writeFileSync(file, text);
      return file;
    }

    function postsOf(app) {
      return app.requests.filter((request) => {
        return request.method === "POST";
      });
    }

    test("it presents the key in that file, not the chart's ONEUPTIME_SECRET", async () => {
      const { pod } = renderTestHook(KEY_FILE_VALUES);
      const app = await started(appPod(NEW_SERVER));
      const nginx = await started(gateway("localhost"));

      expect(envOf(pod).ONEUPTIME_SECRET_FILE).toBe(
        "/mnt/secrets/oneuptime-secret",
      );

      const { code, output } = await runPod(
        pod,
        {
          ONEUPTIME_TEST_APP_URL: app.url,
          ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
        },
        {
          ONEUPTIME_SECRET: "the-chart-s-own-key",
          // With the line break a secret store's file ends with.
          ONEUPTIME_SECRET_FILE: keyFileHolding(`${CLUSTER_KEY}\n`),
        },
      );

      expect({ code, output }).toEqual({
        code: 0,
        output: expect.stringContaining("OneUptime passed helm test."),
      });
      expect(
        postsOf(app).map((request) => {
          return request.clusterKey;
        }),
      ).toEqual([encodeURIComponent(CLUSTER_KEY)]);
    });

    test("a file it cannot read fails the test and names the file, rather than presenting ONEUPTIME_SECRET", async () => {
      const { pod } = renderTestHook(KEY_FILE_VALUES);
      const app = await started(appPod(NEW_SERVER));
      const nginx = await started(gateway("localhost"));
      const missing = path.join(workDir, "no-such-key-file");

      const { code, output } = await runPod(
        pod,
        {
          ONEUPTIME_TEST_APP_URL: app.url,
          ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
        },
        { ONEUPTIME_SECRET: CLUSTER_KEY, ONEUPTIME_SECRET_FILE: missing },
      );

      expect(code).toBe(1);
      expect(output).toContain(
        `✗ Could not ask OneUptime what is wrong: the cluster key's file, ${missing} (ONEUPTIME_SECRET_FILE), could not be read (ENOENT`,
      );
      expect(output).toContain(
        "The chart mounts the top-level extraVolumeMounts that hold that path in this test's pod",
      );
      expect(postsOf(app)).toEqual([]);
    });

    test("a key in the file that the app refuses says to restart every OneUptime pod, which read it as they start", async () => {
      const { pod } = renderTestHook(KEY_FILE_VALUES);
      const app = await started(appPod(NEW_SERVER));
      const nginx = await started(gateway("localhost"));
      const file = keyFileHolding("a-key-rotated-in-the-store\n");

      const { code, output } = await runPod(
        pod,
        {
          ONEUPTIME_TEST_APP_URL: app.url,
          ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
        },
        { ONEUPTIME_SECRET: CLUSTER_KEY, ONEUPTIME_SECRET_FILE: file },
      );

      expect(code).toBe(1);
      expect(output).toContain(
        `✗ OneUptime did not accept the cluster key this test presents (from ${file}, ONEUPTIME_SECRET_FILE, as the app pods read it)`,
      );
      expect(output).toContain(
        `kubectl rollout restart deployment --namespace ${NAMESPACE}`,
      );
      expect(
        postsOf(app).map((request) => {
          return request.clusterKey;
        }),
      ).toEqual([encodeURIComponent("a-key-rotated-in-the-store")]);
    });
  });

  test("a server without the doctor is said to be checked only by its addresses", async () => {
    const { pod } = renderTestHook({});
    const app = await started(
      appPod(() => {
        return { status: 404, text: "Not Found" };
      }),
    );
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(0);
    expect(output).toContain(
      "! This version of OneUptime cannot tell helm test what is wrong with it, so only its addresses were checked.",
    );
    expect(output).not.toContain("OneUptime's own checks pass");
  });

  test("a doctor that cannot answer fails the test", async () => {
    const { pod } = renderTestHook({});
    const app = await started(
      appPod(() => {
        return { status: 500, text: "Internal Server Error" };
      }),
    );
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(1);
    expect(output).toContain(
      "✗ OneUptime could not say what is wrong with it (HTTP 500).",
    );
  });

  test("a doctor that takes too long is not asked again, and fails the test", async () => {
    const { pod } = renderTestHook({});
    const app = await started(
      appPod(() => {
        return { hang: true };
      }),
    );
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(
      pod,
      {
        ONEUPTIME_TEST_APP_URL: app.url,
        ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
      },
      { ONEUPTIME_TEST_DOCTOR_TIMEOUT_SECONDS: "1" },
    );

    expect(code).toBe(1);
    expect(output).toContain(
      "✗ OneUptime could not say what is wrong with it (no answer within 1 s).",
    );
    expect(output).toContain(
      `Fix: Read the app's log: kubectl logs deployment/${RELEASE}-app --tail=200 --namespace ${NAMESPACE}.`,
    );
    expect(
      app.requests.filter((request) => {
        return request.method === "POST";
      }),
    ).toHaveLength(1);
  });

  test("a gateway that does not serve host fails the test", async () => {
    const { pod } = renderTestHook({ host: "oneuptime.example.com" });
    const app = await started(appPod(NEW_SERVER));
    // A gateway that serves another name: host is a custom domain to it.
    const nginx = await started(gateway("localhost"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(1);
    expect(output).toContain(
      `✗ The ingress gateway ${RELEASE}-nginx does not serve OneUptime for oneuptime.example.com: ${nginx.url}/status/ready answered HTTP 404.`,
    );
    expect(output).toContain(
      `kubectl get pods -l app=${RELEASE}-nginx --namespace ${NAMESPACE}`,
    );
  });

  test("with nginx.proxyProtocol, the gateway is asked over the PROXY protocol, with a header that names no address", async () => {
    const { pod } = renderTestHook({
      host: "oneuptime.example.com",
      nginx: {
        proxyProtocol: { enabled: true, trustedAddresses: ["10.0.0.0/8"] },
      },
    });
    expect(envOf(pod).ONEUPTIME_TEST_GATEWAY_PROXY_PROTOCOL).toBe("true");
    const app = await started(appPod(NEW_SERVER));
    const nginx = await started(proxyProtocolGateway("oneuptime.example.com"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(0);
    expect(output).toContain(
      `✓ The ingress gateway ${RELEASE}-nginx serves OneUptime for oneuptime.example.com.`,
    );
    expect(nginx.received[0]).toEqual({
      header: "PROXY UNKNOWN",
      url: "/status/ready",
      host: "oneuptime.example.com",
    });
  });

  test("without it, the gateway is asked as it always was: a gateway that wants the PROXY protocol drops the request", async () => {
    const { pod } = renderTestHook({ host: "oneuptime.example.com" });
    expect(envOf(pod).ONEUPTIME_TEST_GATEWAY_PROXY_PROTOCOL).toBeUndefined();
    const app = await started(appPod(NEW_SERVER));
    const nginx = await started(proxyProtocolGateway("oneuptime.example.com"));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
    });

    expect(code).toBe(1);
    expect(output).toContain(
      `✗ The ingress gateway ${RELEASE}-nginx does not serve OneUptime for oneuptime.example.com`,
    );
    expect(nginx.received[0]).toEqual({ header: "" });
  });

  test("with nginx off, the gateway is said not to be checked", async () => {
    const { pod } = renderTestHook({ nginx: { enabled: false } });
    expect(envOf(pod).ONEUPTIME_TEST_GATEWAY_URL).toBe("");
    const app = await started(appPod(NEW_SERVER));

    const { code, output } = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
    });

    expect(code).toBe(0);
    expect(output).toContain(
      "- The chart's ingress gateway is off (nginx.enabled: false), so it was not checked.",
    );
  });

  test("testHook.external also asks the address people open, labelled as an external check", async () => {
    const { pod } = renderTestHook({
      host: "oneuptime.example.com",
      testHook: { external: true },
    });
    expect(envOf(pod).ONEUPTIME_TEST_EXTERNAL).toBe("true");
    const app = await started(appPod(NEW_SERVER));
    const nginx = await started(gateway("oneuptime.example.com"));

    // The address people open, at a stand-in for what stands in front of OneUptime.
    const outside = await started(
      standIn((request) => {
        return request.url === "/status/ready"
          ? { status: 200, text: "ready" }
          : null;
      }),
    );
    const ok = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
      ONEUPTIME_TEST_OPEN_URL: outside.url,
    });

    expect(ok.code).toBe(0);
    expect(ok.output).toContain(
      `✓ External check: ${outside.url} answers from inside the cluster.`,
    );
    expect(outside.requests).toEqual([
      expect.objectContaining({ url: "/status/ready" }),
    ]);
    // The cluster key goes to the app pod, never to the address people open.
    expect(outside.requests[0].clusterKey).toBeUndefined();

    // A load balancer that does not answer from inside its own cluster.
    const nowhere = await closedAddress();
    const failed = await runPod(pod, {
      ONEUPTIME_TEST_APP_URL: app.url,
      ONEUPTIME_TEST_GATEWAY_URL: nginx.url,
      ONEUPTIME_TEST_OPEN_URL: nowhere,
    });

    expect(failed.code).toBe(1);
    expect(failed.output).toContain(
      `✗ External check: ${nowhere}/status/ready does not answer from inside the cluster (ECONNREFUSED`,
    );
    expect(failed.output).toContain(
      "the DNS record of oneuptime.example.com, a load balancer, an ingress controller, its certificate",
    );
    expect(failed.output).toContain(
      "turn this check off with testHook.external: false",
    );
    // What failed is the external check alone: OneUptime itself passed.
    expect(failed.output).toContain("✓ OneUptime's own checks pass");
    expect(failed.output).toContain("helm test found 1 problem,");
  });

  test("without testHook.external the address people open is not asked", () => {
    const { pod } = renderTestHook({ host: "oneuptime.example.com" });
    expect(envOf(pod).ONEUPTIME_TEST_EXTERNAL).toBe("false");
  });
});

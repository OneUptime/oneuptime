"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");

const { classifyIp, assertUrlAllowed } = require("../SsrfGuard");
const { BrowserRunner } = require("../Runner");
const { startServer, wholeNumberSetting } = require("../Index");

function createFakePlaywright() {
  const closedContexts = [];
  const abortedRoutes = [];
  const makeBrowser = () => ({
    connected: true,
    isConnected() {
      return this.connected;
    },
    async newContext(opts) {
      let routeHandler = null;
      return {
        opts,
        async route(_pattern, fn) {
          routeHandler = fn;
        },
        async newPage() {
          return {
            async goto(url) {
              if (routeHandler) {
                let blocked = false;
                await routeHandler({
                  request: () => ({ url: () => url }),
                  continue: async () => {},
                  abort: async () => {
                    blocked = true;
                    abortedRoutes.push(url);
                  },
                });
                if (blocked) {
                  throw new Error("net::ERR_BLOCKED_BY_CLIENT");
                }
              }
              return { status: () => 200, url };
            },
            async screenshot() {
              return Buffer.from("fake-png-bytes");
            },
          };
        },
        async close() {
          closedContexts.push(opts);
        },
      };
    },
    async close() {
      this.connected = false;
    },
  });

  return {
    closedContexts,
    abortedRoutes,
    playwright: {
      chromium: { launch: async () => makeBrowser() },
      firefox: { launch: async () => makeBrowser() },
    },
  };
}

test("SsrfGuard blocks loopback, IMDS, bad schemes, and private IPs unless allowed", async () => {
  assert.equal(classifyIp("8.8.8.8"), "public");
  assert.equal(classifyIp("10.0.0.5"), "private");
  assert.equal(classifyIp("192.168.1.1"), "private");
  assert.equal(classifyIp("127.0.0.1"), "forbidden");
  assert.equal(classifyIp("169.254.169.254"), "forbidden");
  assert.equal(classifyIp("100.100.100.200"), "forbidden");
  assert.equal(classifyIp("::1"), "forbidden");
  assert.equal(classifyIp("::ffff:127.0.0.1"), "forbidden");
  assert.equal(classifyIp("fd12::1"), "private");

  await assert.rejects(() => assertUrlAllowed("file:///etc/passwd"));
  await assert.rejects(() => assertUrlAllowed("http://localhost:8080"));
  await assert.rejects(() =>
    assertUrlAllowed("http://metadata.google.internal/computeMetadata"),
  );
  await assert.rejects(() => assertUrlAllowed("http://10.0.0.5/health"));

  const allowedPrivate = await assertUrlAllowed("http://10.0.0.5/health", {
    allowPrivateNetworks: true,
  });
  assert.equal(allowedPrivate.hostname, "10.0.0.5");

  // Loopback stays forbidden even when allowPrivateNetworks=true
  await assert.rejects(() =>
    assertUrlAllowed("http://127.0.0.1/admin", { allowPrivateNetworks: true }),
  );

  // DNS lookup guard blocks hostname resolving to private IP
  await assert.rejects(() =>
    assertUrlAllowed("https://internal.example.com", {
      lookup: async () => [{ address: "10.1.2.3" }],
    }),
  );

  const okPublic = await assertUrlAllowed("https://public.example.com", {
    lookup: async () => [{ address: "93.184.216.34" }],
  });
  assert.equal(okPublic.hostname, "public.example.com");
});

test("BrowserRunner executes scripts in ephemeral contexts, enforces timeout, SSRF, RSS & auto-recycle", async () => {
  const fake = createFakePlaywright();
  let recycled = false;
  let fakeRss = 100 * 1024 * 1024;

  const runner = new BrowserRunner({
    maxRuns: 3,
    maxRssBytes: 256 * 1024 * 1024,
    loadPlaywright: () => fake.playwright,
    memoryUsage: () => ({ rss: fakeRss }),
    lookup: async () => [{ address: "93.184.216.34" }],
    onRecycle: () => {
      recycled = true;
    },
  });

  // 1. Successful run capturing logs, metrics, screenshot, and return value
  const ok = await runner.runJob({
    script: `
      await page.goto("https://example.com");
      console.log("loaded ok");
      oneuptime.captureMetric("page.load", 123, { env: "test" });
      await oneuptime.captureScreenshot("home");
      return { ok: true };
    `,
    browserType: "Chromium",
    viewportWidth: 1280,
    viewportHeight: 720,
    timeoutMs: 5000,
  });
  assert.equal(ok.scriptError, null);
  assert.deepEqual(ok.result, { ok: true });
  assert.deepEqual(ok.logMessages, ["loaded ok"]);
  assert.equal(ok.capturedMetrics.length, 1);
  assert.equal(
    ok.screenshots.home,
    Buffer.from("fake-png-bytes").toString("base64"),
  );
  assert.equal(fake.closedContexts.length, 1);

  // 2. SSRF blocks navigation to cloud metadata endpoint
  const ssrf = await runner.runJob({
    script: `await page.goto("http://169.254.169.254/latest/meta-data/");`,
    browserType: "Firefox",
    timeoutMs: 5000,
  });
  assert.match(ssrf.scriptError, /Blocked forbidden IP/);
  assert.equal(fake.closedContexts.length, 2);

  // 3. Hard timeout aborts hung async script and triggers auto-recycle on 3rd run
  const timedOut = await runner.runJob({
    script: `await new Promise(() => {});`,
    timeoutMs: 120,
  });
  assert.match(timedOut.scriptError, /timed out/i);
  assert.equal(recycled, true);
  assert.equal(runner.getHealth().recycling, true);

  // 4. Rejects new jobs once recycling
  const afterRecycle = await runner.runJob({ script: "return 1;" });
  assert.match(afterRecycle.scriptError, /recycling/);

  // 5. Rejects when RSS exceeds cap
  fakeRss = 512 * 1024 * 1024;
  const rssRunner = new BrowserRunner({
    maxRuns: 10,
    maxRssBytes: 256 * 1024 * 1024,
    loadPlaywright: () => fake.playwright,
    memoryUsage: () => ({ rss: fakeRss }),
  });
  const oom = await rssRunner.runJob({ script: "return 1;" });
  assert.match(oom.scriptError, /RSS memory limit/);
});

test("HTTP and Unix-socket server serves /healthz and POST /run", async () => {
  const fake = createFakePlaywright();
  const runner = new BrowserRunner({
    maxRuns: 10,
    loadPlaywright: () => fake.playwright,
    lookup: async () => [{ address: "93.184.216.34" }],
  });

  // 1. Ephemeral TCP HTTP server
  const tcpHandle = await startServer({ runner, host: "127.0.0.1", port: 0 });
  try {
    const baseUrl = `http://127.0.0.1:${tcpHandle.address.port}`;
    const healthResp = await fetch(`${baseUrl}/healthz`);
    assert.equal(healthResp.status, 200);
    const health = await healthResp.json();
    assert.equal(health.status, "ok");

    const runResp = await fetch(`${baseUrl}/run`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        script: "return { hello: 'tcp' };",
        timeoutMs: 2000,
      }),
    });
    assert.equal(runResp.status, 200);
    const runData = await runResp.json();
    assert.deepEqual(runData.result, { hello: "tcp" });

    const notFound = await fetch(`${baseUrl}/unknown`);
    assert.equal(notFound.status, 404);
  } finally {
    await tcpHandle.stop();
  }

  // 2. Unix domain socket server
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "ou-browser-runner-"));
  const socketPath = path.join(tmpDir, "runner.sock");
  const unixRunner = new BrowserRunner({
    maxRuns: 10,
    loadPlaywright: () => fake.playwright,
  });
  const unixHandle = await startServer({ runner: unixRunner, socketPath });
  try {
    const payload = JSON.stringify({
      script: "return { hello: 'unix' };",
      timeoutMs: 2000,
    });
    const responseBody = await new Promise((resolve, reject) => {
      const req = http.request(
        {
          socketPath,
          path: "/run",
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "Content-Length": Buffer.byteLength(payload),
          },
        },
        (res) => {
          const chunks = [];
          res.on("data", (c) => chunks.push(c));
          res.on("end", () =>
            resolve(JSON.parse(Buffer.concat(chunks).toString("utf8"))),
          );
        },
      );
      req.on("error", reject);
      req.write(payload);
      req.end();
    });
    assert.deepEqual(responseBody.result, { hello: "unix" });
  } finally {
    await unixHandle.stop();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("its own number settings keep their default for a value they cannot read, and say so", (t) => {
  const said = [];
  t.mock.method(console, "error", (line) => {
    said.push(line);
  });
  const names = ["MAX_RUNS_BEFORE_RECYCLE", "MAX_RSS_BYTES", "PORT"];
  const before = Object.fromEntries(
    names.map((name) => {
      return [name, process.env[name]];
    }),
  );
  const read = (name, written, defaultValue, range) => {
    if (written === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = written;
    }
    return wholeNumberSetting(name, defaultValue, range);
  };

  try {
    // Unset or blank: the default, and nothing said.
    assert.equal(read("MAX_RUNS_BEFORE_RECYCLE", undefined, 50), 50);
    assert.equal(read("MAX_RUNS_BEFORE_RECYCLE", "  ", 50), 50);
    assert.deepEqual(said, []);

    // A whole number in range is read as written.
    assert.equal(read("MAX_RUNS_BEFORE_RECYCLE", " 25 ", 50), 25);
    assert.equal(read("MAX_RSS_BYTES", "536870912", 1073741824), 536870912);
    assert.equal(read("PORT", "0", 4100, { min: 0, max: 65535 }), 0);
    assert.deepEqual(said, []);

    // Number() alone read these as NaN or nonsense, and recycling stopped without a word.
    assert.equal(read("MAX_RUNS_BEFORE_RECYCLE", "fifty", 50), 50);
    assert.equal(read("MAX_RUNS_BEFORE_RECYCLE", "0", 50), 50);
    assert.equal(read("MAX_RSS_BYTES", "1.5", 1073741824), 1073741824);
    assert.equal(read("PORT", "70000", 4100, { min: 0, max: 65535 }), 4100);
    assert.deepEqual(said, [
      "MAX_RUNS_BEFORE_RECYCLE=fifty is not a value the browser runner reads (expected a whole number), so it uses 50 instead.",
      "MAX_RUNS_BEFORE_RECYCLE=0 is not a value the browser runner reads (must be at least 1), so it uses 50 instead.",
      "MAX_RSS_BYTES=1.5 is not a value the browser runner reads (expected a whole number), so it uses 1073741824 instead.",
      "PORT=70000 is not a value the browser runner reads (must be at most 65535), so it uses 4100 instead.",
    ]);
  } finally {
    for (const name of names) {
      if (before[name] === undefined) {
        delete process.env[name];
      } else {
        process.env[name] = before[name];
      }
    }
  }
});

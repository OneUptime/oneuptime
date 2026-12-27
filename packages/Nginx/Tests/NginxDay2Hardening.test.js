"use strict";

const assert = require("node:assert/strict");
const { spawn, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  NGINX_DIRECTORY,
  getDirectives,
  getLocationBlocks,
  getServerBlocks,
  ingressListenEnvironment,
  primaryHttp2Environment,
  primaryServerNameEnvironment,
  readNginxConf,
  readTemplate,
  resolveLocation,
  stripComments,
} = require("./NginxConfigParser");
const { defaultConfInPrefix } = require("./RealNginx");
const { reservePorts } = require("./ReservePorts");
const { scriptPath } = require("./StubNginx");

const template = readTemplate();
const nginxConf = readNginxConf();
const RUN_SCRIPT_PATH = path.join(NGINX_DIRECTORY, "run.sh");
const ENVSUBST_SCRIPT_PATH = path.join(
  NGINX_DIRECTORY,
  "envsubst-on-templates.sh",
);

const serverBlocks = getServerBlocks(template);
const primaryServerBlock = serverBlocks.find((block) => {
  return /server_name\s+localhost\s+ingress/.test(block.body);
});
const httpDefaultServerBlock = serverBlocks.find((block) => {
  return /listen\s+\$\{NGINX_LISTEN_ADDRESS\}7849\s+default_server/.test(
    block.body,
  );
});

function hasBinary(binary, args = ["--version"]) {
  const probe = spawnSync(binary, args, { encoding: "utf8" });
  return !probe.error && probe.status === 0;
}

const bashSkipReason = hasBinary("bash", ["-c", "exit 0"])
  ? false
  : "bash not on PATH";
const envsubstSkipReason =
  hasBinary("sh", ["-c", "exit 0"]) && hasBinary("envsubst")
    ? false
    : "sh or envsubst not on PATH";

const MINIMUM_NGINX_VERSION = [1, 27, 4];

function localNginxVersion() {
  const probe = spawnSync("nginx", ["-v"], { encoding: "utf8" });
  if (probe.error) {
    return null;
  }
  const match = /nginx\/(\d+)\.(\d+)\.(\d+)/.exec(
    `${probe.stderr || ""}${probe.stdout || ""}`,
  );
  return match ? match.slice(1, 4).map(Number) : null;
}

const nginxSkipReason = (() => {
  if (envsubstSkipReason) {
    return envsubstSkipReason;
  }
  const version = localNginxVersion();
  if (!version) {
    return "nginx binary not on PATH";
  }
  const decidingIndex = MINIMUM_NGINX_VERSION.findIndex((floor, index) => {
    return version[index] !== floor;
  });
  const tooOld =
    decidingIndex !== -1 &&
    version[decidingIndex] < MINIMUM_NGINX_VERSION[decidingIndex];
  return tooOld
    ? `nginx ${version.join(".")} predates ${MINIMUM_NGINX_VERSION.join(".")}`
    : false;
})();

function extractRunShFunction(functionName) {
  const source = fs.readFileSync(RUN_SCRIPT_PATH, "utf8");
  const marker = `${functionName}() {`;
  const start = source.indexOf(marker);
  const end = source.indexOf("\n}\n", start);
  assert.ok(start !== -1 && end !== -1, `${functionName}() missing in run.sh`);
  return source.slice(start, end + 3);
}

function runDetectNginxResolver(envOverrides = {}) {
  const formatFn = extractRunShFunction("format_nginx_resolver");
  const detectFn = extractRunShFunction("detect_nginx_resolver");
  const result = spawnSync(
    "bash",
    ["-c", `${formatFn}\n${detectFn}\ndetect_nginx_resolver`],
    {
      encoding: "utf8",
      env: { PATH: process.env.PATH, ...envOverrides },
    },
  );
  assert.equal(result.status, 0, result.stderr);
  return result.stdout.trim();
}

function runFormatNginxResolver(input) {
  const formatFn = extractRunShFunction("format_nginx_resolver");
  const result = spawnSync(
    "bash",
    ["-c", `${formatFn}\nformat_nginx_resolver "$1"`, "--", input],
    {
      encoding: "utf8",
      env: { PATH: process.env.PATH },
    },
  );
  assert.equal(result.status, 0, result.stderr);
  return result.stdout.trim();
}

function renderWithRealScript(envOverrides = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-day2-"));
  try {
    const templatesDir = path.join(dir, "templates");
    const outDir = path.join(dir, "out");
    fs.mkdirSync(templatesDir);
    fs.mkdirSync(outDir);
    fs.writeFileSync(
      path.join(templatesDir, "default.conf.template"),
      template,
    );

    const result = spawnSync("sh", [ENVSUBST_SCRIPT_PATH], {
      encoding: "utf8",
      env: {
        PATH: scriptPath(),
        NGINX_ENVSUBST_TEMPLATE_DIR: templatesDir,
        NGINX_ENVSUBST_OUTPUT_DIR: outDir,
        APP_PORT: "3002",
        HOME_PORT: "1444",
        HOST: "oneuptime.example.com",
        BILLING_ENABLED: "false",
        NGINX_RESOLVER: "127.0.0.11",
        SERVER_APP_HOSTNAME: "app",
        SERVER_HOME_HOSTNAME: "home",
        NGINX_LISTEN_ADDRESS: "",
        NGINX_LISTEN_OPTIONS: "",
        NGINX_IPV6_SUPPORT_FILE: path.join(dir, "no-ipv6"),
        ...envOverrides,
      },
    });

    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    return fs.readFileSync(path.join(outDir, "default.conf"), "utf8");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

// ---------------------------------------------------------------------------
// 1. nginx.conf: diagnostic access logs & proxy_connect_timeout
// ---------------------------------------------------------------------------

test("nginx.conf sets proxy_connect_timeout 10s so dead backend pods fail fast", () => {
  assert.deepEqual(getDirectives(nginxConf, "proxy_connect_timeout"), [
    "proxy_connect_timeout 10s;",
  ]);
});

test("run.sh bounds the graceful stop at 10s in term_handler, not with worker_shutdown_timeout, which would also cut connections during reloads", () => {
  // SIGQUIT waits for every open connection; without a bound, websockets and
  // long-polls hold the ingress's ports until SIGKILL. nginx.conf must not set
  // worker_shutdown_timeout, since that also applies to `nginx -s reload`.
  assert.deepEqual(getDirectives(nginxConf, "worker_shutdown_timeout"), []);
  const runScript = fs.readFileSync(RUN_SCRIPT_PATH, "utf8");
  const termHandler = runScript.match(/term_handler\(\) \{([\s\S]*?)\n\}/);
  assert.ok(termHandler, "term_handler missing in run.sh");
  const stopTimer = termHandler[1].match(
    /\(\s*sleep (\d+)\s*\n\s*kill -TERM "\$NGINX_PID"/,
  );
  assert.deepEqual(stopTimer ? stopTimer[1] : null, "10");
});

test("nginx.conf enriches log_format main with host, length, and upstream timing fields", () => {
  const logFormatMatch = stripComments(nginxConf).match(
    /log_format\s+main\s+([\s\S]*?);/,
  );
  assert.ok(logFormatMatch, "log_format main missing in nginx.conf");
  const formatBody = logFormatMatch[1];

  for (const field of [
    'host="$host"',
    "len=$request_length",
    "rt=$request_time",
    'uct="$upstream_connect_time"',
    'urt="$upstream_response_time"',
    'us="$upstream_status"',
  ]) {
    assert.ok(
      formatBody.includes(field),
      `log_format main is missing diagnostic field ${field}`,
    );
  }
});

// ---------------------------------------------------------------------------
// 2. default.conf.template: body limits, ingest logging, gRPC, timeouts,
//    /notification, manifest/service-worker, and localhost-only /nginx_status
// ---------------------------------------------------------------------------

test("/fluentd/logs, /syslog/v1/logs, and /kubernetes-cost allow 50M bodies and use $ingest_access_log", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  for (const spec of ["/fluentd/logs", "/syslog/v1/logs", "/kubernetes-cost"]) {
    const location = locations.find((candidate) => {
      return candidate.spec === spec;
    });
    assert.ok(location, `missing location ${spec}`);
    assert.deepEqual(getDirectives(location.body, "client_max_body_size"), [
      "client_max_body_size 50M;",
    ]);
    assert.deepEqual(getDirectives(location.body, "access_log"), [
      "access_log /var/log/nginx/access.log main buffer=64k flush=10s if=$ingest_access_log;",
    ]);
  }
});

test("OTLP gRPC location uses exact prefix ^~ /opentelemetry.proto.collector., bounded timeouts, and $ingest_access_log", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  assert.equal(
    locations.find((candidate) => {
      return candidate.spec.includes("collector*");
    }),
    undefined,
    "the buggy ~ /opentelemetry.proto.collector* regex must be gone",
  );

  const grpcLocation = locations.find((candidate) => {
    return candidate.spec === "^~ /opentelemetry.proto.collector.";
  });
  assert.ok(
    grpcLocation,
    "missing ^~ /opentelemetry.proto.collector. location",
  );

  assert.deepEqual(getDirectives(grpcLocation.body, "grpc_read_timeout"), [
    "grpc_read_timeout 120s;",
  ]);
  assert.deepEqual(getDirectives(grpcLocation.body, "grpc_send_timeout"), [
    "grpc_send_timeout 120s;",
  ]);
  assert.deepEqual(getDirectives(grpcLocation.body, "client_max_body_size"), [
    "client_max_body_size 4M;",
  ]);
  assert.deepEqual(getDirectives(grpcLocation.body, "access_log"), [
    "access_log /var/log/nginx/access.log main buffer=64k flush=10s if=$ingest_access_log;",
  ]);

  // Valid OTLP gRPC export paths match.
  for (const validPath of [
    "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
    "/opentelemetry.proto.collector.logs.v1.LogsService/Export",
    "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export",
    "/opentelemetry.proto.collector.profiles.v1development.ProfilesService/Export",
  ]) {
    assert.equal(
      resolveLocation(locations, validPath).spec,
      "^~ /opentelemetry.proto.collector.",
      validPath,
    );
  }

  // Malformed paths that the old unescaped unanchored regex matched no longer match gRPC.
  for (const bogusPath of [
    "/anything/opentelemetryXprotoXcollecto",
    "/opentelemetryXprotoXcollector.trace.v1.TraceService/Export",
    "/opentelemetry.proto.collecto",
    "/opentelemetry.proto.collectorX/Export",
  ]) {
    assert.notEqual(
      resolveLocation(locations, bogusPath).spec,
      "^~ /opentelemetry.proto.collector.",
      `${bogusPath} must not match OTLP gRPC`,
    );
  }
});

test("/realtime keeps idle WebSockets alive with 300s read/send timeouts matching /mqtt", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);
  const realtime = locations.find((candidate) => {
    return candidate.spec === "/realtime";
  });
  assert.ok(realtime, "missing location /realtime");

  assert.deepEqual(getDirectives(realtime.body, "proxy_read_timeout"), [
    "proxy_read_timeout 300s;",
  ]);
  assert.deepEqual(getDirectives(realtime.body, "proxy_send_timeout"), [
    "proxy_send_timeout 300s;",
  ]);
});

test("/notification forwards $visitor_scheme without raw $http_x_forwarded_proto or if blocks", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);
  const notification = locations.find((candidate) => {
    return candidate.spec === "/notification";
  });
  assert.ok(notification, "missing location /notification");

  const stripped = stripComments(notification.body);
  assert.ok(
    !stripped.includes("$forwarded_proto"),
    "/notification must not use $forwarded_proto",
  );
  assert.ok(
    !/\bif\s*\(/.test(stripped),
    "/notification must not branch with if",
  );
  assert.ok(
    getDirectives(notification.body, "proxy_set_header").includes(
      "proxy_set_header X-Forwarded-Proto $visitor_scheme;",
    ),
  );
});

test("manifest.json and service-worker.js are split with top-level add_header and no proxy_pass inside if", () => {
  const locations = getLocationBlocks(primaryServerBlock.body);

  const serviceWorker = resolveLocation(locations, "/service-worker.js");
  const manifest = resolveLocation(locations, "/manifest.json");

  assert.equal(serviceWorker.spec, "~* ^/service-worker\\.js$");
  assert.equal(manifest.spec, "~* ^/manifest\\.json$");

  // Neither location uses `proxy_pass` inside `if` (which caused nginx to drop
  // Cache-Control headers set in an earlier `if` block).
  for (const location of [serviceWorker, manifest]) {
    const stripped = stripComments(location.body);
    assert.ok(
      !/if\s*\([^)]*\)\s*\{[^}]*proxy_pass/.test(stripped),
      `${location.spec} must not place proxy_pass inside an if block`,
    );
    assert.ok(
      !/if\s*\([^)]*\)\s*\{[^}]*add_header/.test(stripped),
      `${location.spec} must not place add_header inside an if block`,
    );
    assert.deepEqual(getDirectives(location.body, "proxy_http_version"), [
      "proxy_http_version 1.1;",
    ]);
    assert.deepEqual(getDirectives(location.body, "proxy_hide_header"), [
      "proxy_hide_header Cache-Control;",
    ]);
  }

  assert.deepEqual(getDirectives(serviceWorker.body, "add_header"), [
    'add_header Cache-Control "no-cache, no-store, must-revalidate" always;',
    'add_header Pragma "no-cache" always;',
    'add_header Expires "0" always;',
  ]);
  assert.deepEqual(getDirectives(manifest.body, "add_header"), [
    'add_header Cache-Control "public, max-age=3600" always;',
  ]);
});

test("localhost-only /nginx_status exposes stub_status strictly to 127.0.0.1 and ::1", () => {
  const primaryLocations = getLocationBlocks(primaryServerBlock.body);
  const primaryStatus = resolveLocation(primaryLocations, "/nginx_status");
  assert.equal(primaryStatus.spec, "= /nginx_status");

  const defaultLocations = getLocationBlocks(httpDefaultServerBlock.body);
  const defaultStatus = resolveLocation(defaultLocations, "/nginx_status");
  assert.equal(defaultStatus.spec, "~ ^/nginx_status$");

  for (const statusLocation of [primaryStatus, defaultStatus]) {
    assert.deepEqual(getDirectives(statusLocation.body, "stub_status"), [
      "stub_status;",
    ]);
    assert.deepEqual(getDirectives(statusLocation.body, "allow"), [
      "allow 127.0.0.1;",
      "allow ::1;",
    ]);
    assert.deepEqual(getDirectives(statusLocation.body, "deny"), ["deny all;"]);
  }

  // Non-exact subpaths must not match /nginx_status.
  assert.notEqual(
    resolveLocation(primaryLocations, "/nginx_status/extra").spec,
    "= /nginx_status",
  );
});

// ---------------------------------------------------------------------------
// 3. run.sh: IPv6 resolver bracketing
// ---------------------------------------------------------------------------

test(
  "run.sh brackets IPv6 resolvers from /etc/resolv.conf and preserves IPv4 and already-bracketed values",
  { skip: bashSkipReason },
  () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-resolv-"));
    try {
      const resolvFile = path.join(dir, "resolv.conf");

      // IPv6 kube-dns resolver
      fs.writeFileSync(
        resolvFile,
        "# Kubernetes IPv6 CoreDNS\nnameserver fd00::10\nsearch default.svc.cluster.local\n",
      );
      assert.equal(
        runDetectNginxResolver({ NGINX_RESOLV_CONF: resolvFile }),
        "[fd00::10]",
      );

      // IPv6 loopback with CRLF and trailing comment
      fs.writeFileSync(resolvFile, "nameserver ::1 # local\r\n");
      assert.equal(
        runDetectNginxResolver({ NGINX_RESOLV_CONF: resolvFile }),
        "[::1]",
      );

      // Full IPv6 address
      fs.writeFileSync(resolvFile, "nameserver 2001:db8:abcd::53\n");
      assert.equal(
        runDetectNginxResolver({ NGINX_RESOLV_CONF: resolvFile }),
        "[2001:db8:abcd::53]",
      );

      // IPv4 Docker / kube-dns resolver stays unbracketed
      fs.writeFileSync(resolvFile, "nameserver 127.0.0.11\n");
      assert.equal(
        runDetectNginxResolver({ NGINX_RESOLV_CONF: resolvFile }),
        "127.0.0.11",
      );

      // Empty resolv.conf falls back to Docker default
      fs.writeFileSync(resolvFile, "# empty\n");
      assert.equal(
        runDetectNginxResolver({ NGINX_RESOLV_CONF: resolvFile }),
        "127.0.0.11",
      );

      // Missing resolv.conf falls back to Docker default
      assert.equal(
        runDetectNginxResolver({
          NGINX_RESOLV_CONF: path.join(dir, "missing-resolv.conf"),
        }),
        "127.0.0.11",
      );

      // Formatter idempotency and host:port preservation
      assert.equal(runFormatNginxResolver("[fd00::10]"), "[fd00::10]");
      assert.equal(runFormatNginxResolver("[fd00::10]:53"), "[fd00::10]:53");
      assert.equal(runFormatNginxResolver("10.96.0.10:53"), "10.96.0.10:53");
      assert.equal(runFormatNginxResolver("fd00::10"), "[fd00::10]");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  },
);

test(
  "envsubst-on-templates.sh renders bracketed IPv6 resolver cleanly",
  { skip: envsubstSkipReason },
  () => {
    const rendered = renderWithRealScript({ NGINX_RESOLVER: "[fd00::10]" });
    assert.ok(rendered.includes("resolver [fd00::10] valid=30s;"));
    assert.ok(!rendered.includes("resolver fd00::10 valid=30s;"));
  },
);

// ---------------------------------------------------------------------------
// 4. Live nginx verification (runs when nginx >= 1.27.4 is on PATH)
// ---------------------------------------------------------------------------

const startedProcesses = new Set();
process.on("exit", () => {
  for (const child of startedProcesses) {
    child.kill("SIGKILL");
  }
});

function startStubUpstream(name) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      res.writeHead(200, {
        "Content-Type": "application/json",
        // Upstream sends a competing Cache-Control so we prove proxy_hide_header works.
        "Cache-Control": "public, max-age=0",
      });
      res.end(
        JSON.stringify({
          upstream: name,
          url: req.url,
          forwardedProto: req.headers["x-forwarded-proto"] || null,
        }),
      );
    });
    server.listen(0, "127.0.0.1", () => {
      resolve({ server, port: server.address().port });
    });
  });
}

function httpGet(port, uri, host, headers = {}) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        host: "127.0.0.1",
        port,
        path: uri,
        method: "GET",
        headers: { Host: host, ...headers },
      },
      (res) => {
        const chunks = [];
        res.on("data", (chunk) => {
          chunks.push(chunk);
        });
        res.on("end", () => {
          resolve({
            status: res.statusCode,
            headers: res.headers,
            body: Buffer.concat(chunks).toString("utf8"),
          });
        });
      },
    );
    req.on("error", reject);
    req.end();
  });
}

async function waitForPort(port, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      await httpGet(port, "/nginx_status", "localhost");
      return;
    } catch {
      await new Promise((r) => {
        setTimeout(r, 50);
      });
    }
  }
  throw new Error(`nginx did not start listening on 127.0.0.1:${port}`);
}

test(
  "nginx -t accepts rendered config with bracketed IPv6 resolver [fd00::10]",
  { skip: nginxSkipReason },
  () => {
    const prefix = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-ipv6res-"));
    try {
      fs.mkdirSync(path.join(prefix, "conf.d"), { recursive: true });
      fs.mkdirSync(path.join(prefix, "logs"), { recursive: true });

      const mainConf = nginxConf
        .replace(/^load_module .*\n/m, "")
        .replace(/^user\s+.*\n/m, "")
        .replace(/^worker_processes\s+.*\n/m, "worker_processes 1;\n")
        .replace(/^\s*include\s+\/etc\/nginx\/mime\.types;\n/m, "")
        .replace(/\/var\/log\/nginx\//g, `${prefix}/logs/`)
        .replace(/\/var\/run\/nginx\.pid/g, `${prefix}/logs/nginx.pid`)
        .replace(
          "include /etc/nginx/conf.d/default.conf;",
          `include ${prefix}/conf.d/default.conf;`,
        )
        .replace(/^http\s*\{/m, (match) => {
          return [
            match,
            `    client_body_temp_path ${prefix}/client_temp;`,
            `    proxy_temp_path ${prefix}/proxy_temp;`,
            `    fastcgi_temp_path ${prefix}/fastcgi_temp;`,
            `    uwsgi_temp_path ${prefix}/uwsgi_temp;`,
            `    scgi_temp_path ${prefix}/scgi_temp;`,
          ].join("\n");
        });

      const rendered = defaultConfInPrefix(
        renderWithRealScript({
          NGINX_RESOLVER: "[fd00::10]",
          NGINX_LISTEN_ADDRESS: "127.0.0.1:",
        }),
        prefix,
      );

      fs.writeFileSync(path.join(prefix, "nginx.conf"), mainConf);
      fs.writeFileSync(path.join(prefix, "conf.d", "default.conf"), rendered);

      const check = spawnSync(
        "nginx",
        ["-t", "-p", prefix, "-c", path.join(prefix, "nginx.conf")],
        { encoding: "utf8" },
      );
      assert.equal(check.status, 0, check.stderr);
    } finally {
      fs.rmSync(prefix, { recursive: true, force: true });
    }
  },
);

test(
  "a real nginx preserves manifest.json and service-worker.js Cache-Control headers, serves localhost /nginx_status, and forwards $visitor_scheme on /notification",
  { skip: nginxSkipReason, timeout: 60000 },
  async () => {
    const appStub = await startStubUpstream("app");
    const homeStub = await startStubUpstream("home");

    try {
      for (const billingEnabled of ["false", "true"]) {
        const [httpPort, httpsPort] = await reservePorts(2);
        const prefix = fs.mkdtempSync(
          path.join(os.tmpdir(), "oneuptime-live-day2-"),
        );

        let child = null;
        try {
          fs.mkdirSync(path.join(prefix, "conf.d"), { recursive: true });
          fs.mkdirSync(path.join(prefix, "logs"), { recursive: true });

          const mainConf = nginxConf
            .replace(/^load_module .*\n/m, "")
            .replace(/^user\s+.*\n/m, "")
            .replace(/^worker_processes\s+.*\n/m, "worker_processes 1;\n")
            .replace(/^\s*include\s+\/etc\/nginx\/mime\.types;\n/m, "")
            .replace(/\/var\/log\/nginx\//g, `${prefix}/logs/`)
            .replace(/\/var\/run\/nginx\.pid/g, `${prefix}/logs/nginx.pid`)
            .replace(
              "include /etc/nginx/conf.d/default.conf;",
              `include ${prefix}/conf.d/default.conf;`,
            )
            .replace(/^http\s*\{/m, (match) => {
              return [
                match,
                `    client_body_temp_path ${prefix}/client_temp;`,
                `    proxy_temp_path ${prefix}/proxy_temp;`,
                `    fastcgi_temp_path ${prefix}/fastcgi_temp;`,
                `    uwsgi_temp_path ${prefix}/uwsgi_temp;`,
                `    scgi_temp_path ${prefix}/scgi_temp;`,
              ].join("\n");
            });

          const rendered = defaultConfInPrefix(
            renderWithRealScript({
              BILLING_ENABLED: billingEnabled,
              SERVER_APP_HOSTNAME: "127.0.0.1",
              SERVER_HOME_HOSTNAME: "127.0.0.1",
              APP_PORT: String(appStub.port),
              HOME_PORT: String(homeStub.port),
              NGINX_LISTEN_ADDRESS: "127.0.0.1:",
              NGINX_RESOLVER: "127.0.0.1",
              ...ingressListenEnvironment({
                listenAddress: "127.0.0.1:",
                ipv6: false,
              }),
              ...primaryServerNameEnvironment("oneuptime.example.com"),
              ...primaryHttp2Environment("on"),
            })
              .replace(/127\.0\.0\.1:7849/g, `127.0.0.1:${httpPort}`)
              .replace(/127\.0\.0\.1:7850/g, `127.0.0.1:${httpsPort}`),
            prefix,
          );

          fs.writeFileSync(path.join(prefix, "nginx.conf"), mainConf);
          fs.writeFileSync(
            path.join(prefix, "conf.d", "default.conf"),
            rendered,
          );

          child = spawn(
            "nginx",
            [
              "-p",
              prefix,
              "-c",
              path.join(prefix, "nginx.conf"),
              "-g",
              "daemon off;",
            ],
            { stdio: ["ignore", "pipe", "pipe"] },
          );
          startedProcesses.add(child);

          await waitForPort(httpPort);

          const expectedUpstream = billingEnabled === "true" ? "home" : "app";

          const swRes = await httpGet(
            httpPort,
            "/service-worker.js",
            "localhost",
          );
          assert.equal(swRes.status, 200);
          assert.equal(
            swRes.headers["cache-control"],
            "no-cache, no-store, must-revalidate",
            `BILLING_ENABLED=${billingEnabled}: service-worker.js lost Cache-Control`,
          );
          assert.equal(swRes.headers["pragma"], "no-cache");
          assert.equal(swRes.headers["expires"], "0");
          assert.equal(JSON.parse(swRes.body).upstream, expectedUpstream);

          const manifestRes = await httpGet(
            httpPort,
            "/manifest.json",
            "localhost",
          );
          assert.equal(manifestRes.status, 200);
          assert.equal(
            manifestRes.headers["cache-control"],
            "public, max-age=3600",
            `BILLING_ENABLED=${billingEnabled}: manifest.json lost Cache-Control`,
          );
          assert.equal(JSON.parse(manifestRes.body).upstream, expectedUpstream);

          // Localhost /nginx_status works via both Host: localhost and Host: 127.0.0.1.
          for (const host of ["localhost", "127.0.0.1"]) {
            const statusRes = await httpGet(httpPort, "/nginx_status", host);
            assert.equal(statusRes.status, 200, host);
            assert.ok(
              statusRes.body.includes("Active connections:"),
              `${host}: ${statusRes.body}`,
            );
          }

          // /notification forwards $visitor_scheme (raises https, ignores junk).
          const notifHttps = await httpGet(
            httpPort,
            "/notification/webhook",
            "localhost",
            { "X-Forwarded-Proto": "https" },
          );
          assert.equal(notifHttps.status, 200);
          assert.equal(JSON.parse(notifHttps.body).forwardedProto, "https");

          const notifForged = await httpGet(
            httpPort,
            "/notification/webhook",
            "localhost",
            { "X-Forwarded-Proto": "javascript" },
          );
          assert.equal(notifForged.status, 200);
          assert.equal(JSON.parse(notifForged.body).forwardedProto, "http");
        } finally {
          if (child) {
            startedProcesses.delete(child);
            child.kill("SIGQUIT");
            await new Promise((resolve) => {
              child.once("exit", resolve);
              setTimeout(() => {
                child.kill("SIGKILL");
                resolve();
              }, 2000);
            });
          }
          fs.rmSync(prefix, { recursive: true, force: true });
        }
      }
    } finally {
      appStub.server.close();
      homeStub.server.close();
    }
  },
);

// ---------------------------------------------------------------------------
// Dedicated ingest tier routing (SERVER_INGEST_HOSTNAME / INGEST_PORT)
// ---------------------------------------------------------------------------

test(
  "envsubst-on-templates.sh defaults SERVER_INGEST_HOSTNAME/INGEST_PORT to app when unset, and splits ingest routes when set",
  { skip: envsubstSkipReason },
  () => {
    const runScript = fs.readFileSync(RUN_SCRIPT_PATH, "utf8");
    assert.match(
      runScript,
      /SERVER_INGEST_HOSTNAME="\$\{SERVER_APP_HOSTNAME:-\}"/,
      "run.sh must default SERVER_INGEST_HOSTNAME to SERVER_APP_HOSTNAME",
    );
    assert.match(
      runScript,
      /INGEST_PORT="\$\{APP_PORT:-\}"/,
      "run.sh must default INGEST_PORT to APP_PORT",
    );

    const INGEST_LOCATIONS = [
      "/otlp",
      "/telemetry",
      "/probe-ingest",
      "/ingestor",
      "/session-replay",
      "/pyroscope",
      "/fluentd/logs",
      "/syslog/v1/logs",
      "/kubernetes-cost",
      "/security-events",
      "/services/collector",
      "/server-monitor",
      "/heartbeat",
      "/incoming-request-ingest",
      "/mqtt",
    ];
    const APP_LOCATIONS = ["/api", "/dashboard", "/incoming-email"];

    // 1. Default single-tier (no SERVER_INGEST_HOSTNAME): ingest falls back to app:3002
    const defaultRendered = renderWithRealScript();
    const defaultPrimary = getServerBlocks(defaultRendered).find((b) => {
      return /server_name\s+localhost\s+ingress/.test(b.body);
    });
    assert.ok(defaultPrimary);
    const defaultLocations = getLocationBlocks(defaultPrimary.body);
    for (const spec of INGEST_LOCATIONS) {
      const loc = defaultLocations.find((l) => {
        return l.spec === spec;
      });
      assert.ok(loc, `missing default location ${spec}`);
      assert.ok(
        loc.body.includes("set $backend_ingest http://app:3002;"),
        `${spec} should fall back to app:3002 when SERVER_INGEST_HOSTNAME is unset`,
      );
      assert.ok(
        loc.body.includes("proxy_pass $backend_ingest;"),
        `${spec} should proxy_pass $backend_ingest in per-request mode`,
      );
    }

    // 2. Split ingest tier (per-request resolver mode): ingest routes hit ingest host, app routes stay on app
    const splitRendered = renderWithRealScript({
      SERVER_INGEST_HOSTNAME: "ou-ingest.oneuptime.svc.cluster.local",
      INGEST_PORT: "3002",
    });
    const splitPrimary = getServerBlocks(splitRendered).find((b) => {
      return /server_name\s+localhost\s+ingress/.test(b.body);
    });
    assert.ok(splitPrimary);
    const splitLocations = getLocationBlocks(splitPrimary.body);
    for (const spec of INGEST_LOCATIONS) {
      const loc = splitLocations.find((l) => {
        return l.spec === spec;
      });
      assert.ok(loc, `missing split location ${spec}`);
      assert.ok(
        loc.body.includes(
          "set $backend_ingest http://ou-ingest.oneuptime.svc.cluster.local:3002;",
        ),
        `${spec} must route to SERVER_INGEST_HOSTNAME`,
      );
    }
    const grpcLoc = splitLocations.find((l) => {
      return l.spec === "^~ /opentelemetry.proto.collector.";
    });
    assert.ok(grpcLoc, "missing OTLP gRPC location");
    assert.ok(
      grpcLoc.body.includes(
        "set $backend_ingest_grpc grpc://ou-ingest.oneuptime.svc.cluster.local:4317;",
      ),
      "OTLP gRPC must route to SERVER_INGEST_HOSTNAME:4317",
    );
    for (const spec of APP_LOCATIONS) {
      const loc = splitLocations.find((l) => {
        return l.spec === spec;
      });
      assert.ok(loc, `missing app location ${spec}`);
      assert.ok(
        loc.body.includes("set $backend_app http://app:3002;"),
        `${spec} must remain routed to SERVER_APP_HOSTNAME`,
      );
      assert.ok(
        !loc.body.includes("ou-ingest.oneuptime.svc.cluster.local"),
        `${spec} must not be routed to ingest`,
      );
    }

    // 3. Split ingest tier with keepalive pools enabled (Kubernetes)
    const keepaliveRendered = renderWithRealScript({
      SERVER_INGEST_HOSTNAME: "ou-ingest.oneuptime.svc.cluster.local",
      INGEST_PORT: "3002",
      NGINX_UPSTREAM_KEEPALIVE: "true",
      NGINX_UPSTREAM_KEEPALIVE_CONNECTIONS: "64",
    });
    assert.ok(
      keepaliveRendered.includes("upstream backend_ingest {"),
      "keepalive mode must emit upstream backend_ingest pool",
    );
    assert.ok(
      keepaliveRendered.includes(
        "server ou-ingest.oneuptime.svc.cluster.local:3002",
      ),
      "backend_ingest pool must target SERVER_INGEST_HOSTNAME:INGEST_PORT",
    );
    assert.ok(
      keepaliveRendered.includes("upstream backend_ingest_grpc {"),
      "keepalive mode must emit upstream backend_ingest_grpc pool",
    );
    assert.ok(
      keepaliveRendered.includes(
        "server ou-ingest.oneuptime.svc.cluster.local:4317",
      ),
      "backend_ingest_grpc pool must target SERVER_INGEST_HOSTNAME:4317",
    );
    assert.ok(
      keepaliveRendered.includes("proxy_pass http://backend_ingest;"),
      "ingest locations must proxy_pass http://backend_ingest in keepalive mode",
    );
    assert.ok(
      keepaliveRendered.includes("grpc_pass grpc://backend_ingest_grpc;"),
      "OTLP gRPC location must grpc_pass grpc://backend_ingest_grpc in keepalive mode",
    );
  },
);

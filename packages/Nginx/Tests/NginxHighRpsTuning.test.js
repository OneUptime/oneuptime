"use strict";

const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const {
  NGINX_DIRECTORY,
  getDirectives,
  getLocationBlocks,
  getServerBlocks,
  hasDirective,
  readTemplate,
  resolveLocation,
  stripComments,
  withoutOtlpGrpcPort,
} = require("./NginxConfigParser");
const { scriptPath } = require("./StubNginx");

const REPO_ROOT = path.resolve(NGINX_DIRECTORY, "..", "..");
const RUN_SCRIPT_PATH = path.join(NGINX_DIRECTORY, "run.sh");
const ENVSUBST_SCRIPT_PATH = path.join(
  NGINX_DIRECTORY,
  "envsubst-on-templates.sh",
);
const DOCKERFILE_PATH = path.join(NGINX_DIRECTORY, "Dockerfile.tpl");
const IRONBANK_DOCKERFILE_PATH = path.join(
  REPO_ROOT,
  "IronBank",
  "Ingress",
  "Dockerfile",
);

// OneUptime's own server blocks: the OTLP over gRPC port's is not one (#12977).
const template = withoutOtlpGrpcPort(readTemplate());
const serverBlocks = getServerBlocks(template);
const primaryServerBlock = serverBlocks.find((block) => {
  return /server_name\s+localhost\s+ingress/.test(block.body);
});
const httpCustomDomainBlock = serverBlocks.find((block) => {
  return /listen\s+\$\{NGINX_LISTEN_ADDRESS\}7849\s+default_server/.test(
    block.body,
  );
});
const httpsCustomDomainBlock = serverBlocks.find((block) => {
  return /listen\s+\$\{NGINX_LISTEN_ADDRESS\}7850\s+ssl\s+default_server/.test(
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

/** Extract detect_worker_processes() from run.sh and execute it with given env. */
function runDetectWorkerProcesses(envOverrides = {}) {
  const source = fs.readFileSync(RUN_SCRIPT_PATH, "utf8");
  const start = source.indexOf("detect_worker_processes() {");
  const end = source.indexOf("\n}\n", start);
  assert.ok(start !== -1 && end !== -1, "detect_worker_processes() missing");

  const fnSource = source.slice(start, end + 3);
  const result = spawnSync(
    "bash",
    ["-c", `${fnSource}\ndetect_worker_processes`],
    {
      encoding: "utf8",
      env: { PATH: process.env.PATH, ...envOverrides },
    },
  );

  assert.equal(result.status, 0, result.stderr);
  return result.stdout.trim();
}

function renderWithRealScript(envOverrides = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-highrps-"));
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

test(
  "run.sh derives NGINX_WORKER_PROCESSES from cgroup v2 and v1 CPU quotas, clamped to [1, 16]",
  { skip: bashSkipReason },
  () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-cgroup-"));
    try {
      const v2File = path.join(dir, "cpu.max");
      const v1Quota = path.join(dir, "cpu.cfs_quota_us");
      const v1Period = path.join(dir, "cpu.cfs_period_us");
      const absent = path.join(dir, "absent");

      // Explicit override takes precedence
      assert.equal(
        runDetectWorkerProcesses({ NGINX_WORKER_PROCESSES: "4" }),
        "4",
      );
      assert.equal(
        runDetectWorkerProcesses({ NGINX_WORKER_PROCESSES: "auto" }),
        "auto",
      );

      // cgroup v2: 0.5 CPU -> 1 worker
      fs.writeFileSync(v2File, "50000 100000\n");
      assert.equal(
        runDetectWorkerProcesses({
          NGINX_CGROUP_V2_CPU_MAX: v2File,
          NGINX_CGROUP_V1_CPU_QUOTA: absent,
        }),
        "1",
      );

      // cgroup v2: 2.5 CPUs -> ceil = 3 workers
      fs.writeFileSync(v2File, "250000 100000\n");
      assert.equal(
        runDetectWorkerProcesses({
          NGINX_CGROUP_V2_CPU_MAX: v2File,
          NGINX_CGROUP_V1_CPU_QUOTA: absent,
        }),
        "3",
      );

      // cgroup v2: 64 CPUs -> clamped to 16 workers
      fs.writeFileSync(v2File, "6400000 100000\n");
      assert.equal(
        runDetectWorkerProcesses({
          NGINX_CGROUP_V2_CPU_MAX: v2File,
          NGINX_CGROUP_V1_CPU_QUOTA: absent,
        }),
        "16",
      );

      // cgroup v2 unlimited ("max") falls through to cgroup v1 (2 CPUs -> 2)
      fs.writeFileSync(v2File, "max 100000\n");
      fs.writeFileSync(v1Quota, "200000\n");
      fs.writeFileSync(v1Period, "100000\n");
      assert.equal(
        runDetectWorkerProcesses({
          NGINX_CGROUP_V2_CPU_MAX: v2File,
          NGINX_CGROUP_V1_CPU_QUOTA: v1Quota,
          NGINX_CGROUP_V1_CPU_PERIOD: v1Period,
        }),
        "2",
      );

      // cgroup v1 unlimited (-1) -> falls back to auto
      fs.writeFileSync(v1Quota, "-1\n");
      assert.equal(
        runDetectWorkerProcesses({
          NGINX_CGROUP_V2_CPU_MAX: v2File,
          NGINX_CGROUP_V1_CPU_QUOTA: v1Quota,
          NGINX_CGROUP_V1_CPU_PERIOD: v1Period,
        }),
        "auto",
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  },
);

test("Server Block 1 (HTTP custom domains) enables HTTP/1.1 keepalive on every proxying location", () => {
  assert.ok(httpCustomDomainBlock, "missing HTTP custom-domain server block");

  const proxyingLocations = getLocationBlocks(
    httpCustomDomainBlock.body,
  ).filter((location) => {
    return hasDirective(location.body, "proxy_pass");
  });

  assert.ok(proxyingLocations.length >= 10);

  for (const location of proxyingLocations) {
    assert.deepEqual(
      getDirectives(location.body, "proxy_http_version"),
      ["proxy_http_version 1.1;"],
      `HTTP custom-domain location ${location.spec} must use HTTP/1.1 upstream keepalive`,
    );
  }
});

test("Server Block 2 (HTTPS custom domains) enables HTTP/2 and ssl_certificate_cache", () => {
  assert.ok(httpsCustomDomainBlock, "missing HTTPS custom-domain server block");

  assert.deepEqual(getDirectives(httpsCustomDomainBlock.body, "http2"), [
    "http2 ${NGINX_HTTP2};",
  ]);
  assert.deepEqual(
    getDirectives(httpsCustomDomainBlock.body, "ssl_certificate_cache"),
    ["ssl_certificate_cache max=2000 inactive=60s valid=5m;"],
  );
});

test("all three server blocks expand gzip_types with SVG, WASM, and manifest JSON without text/calendar", () => {
  for (const block of serverBlocks) {
    const [gzipTypes] = getDirectives(block.body, "gzip_types");
    assert.ok(gzipTypes);
    for (const mime of [
      "image/svg+xml",
      "application/wasm",
      "application/manifest+json",
    ]) {
      assert.ok(gzipTypes.includes(mime), `missing ${mime} in gzip_types`);
    }
    assert.ok(!gzipTypes.includes("text/calendar"));
  }
});

// A subset of Inter, as every page names it (#12399).
const INTER_SUBSET_SAMPLE =
  "/oneuptime-assets/fonts/inter/inter-latin.ef869de818.woff2";
// Vazirmatn, Inter's Arabic-script face, as every page names it (#12653).
const ARABIC_SCRIPT_FONT_SAMPLE =
  "/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.84a382e46c.woff2";

test("versioned static assets (tailwind, woff2 fonts, Inter's subsets, Vazirmatn) match immutable caching across all three server blocks", () => {
  for (const [block, samplePaths] of [
    [
      httpCustomDomainBlock,
      [
        "/assets/js/tailwind-3.4.5.js",
        "/assets/fonts/CourierPrime-Regular.woff2",
        "/status-page/assets/js/tailwind-3.4.5.js",
        "/public-dashboard/dist/chunk-ABCDEFGH.js",
        INTER_SUBSET_SAMPLE,
        ARABIC_SCRIPT_FONT_SAMPLE,
      ],
    ],
    [
      httpsCustomDomainBlock,
      [
        "/assets/js/tailwind-3.4.5.js",
        "/assets/fonts/CourierPrime-Regular.woff2",
        "/status-page/dist/chunk-ABCDEFGH.js",
        INTER_SUBSET_SAMPLE,
        ARABIC_SCRIPT_FONT_SAMPLE,
      ],
    ],
    [
      primaryServerBlock,
      [
        "/dashboard/assets/js/tailwind-3.4.5.js",
        "/dashboard/assets/fonts/CourierPrime-Regular.woff2",
        "/public-dashboard/assets/js/tailwind-3.4.5.js",
        INTER_SUBSET_SAMPLE,
        ARABIC_SCRIPT_FONT_SAMPLE,
      ],
    ],
  ]) {
    const locations = getLocationBlocks(block.body);
    for (const uri of samplePaths) {
      const matched = resolveLocation(locations, uri);
      assert.ok(
        matched.body.includes("public, max-age=31536000, immutable"),
        `${uri} resolved to ${matched.spec} without immutable caching`,
      );
      assert.ok(
        matched.body.includes("proxy_hide_header Cache-Control;"),
        `${uri} immutable block must hide upstream Cache-Control`,
      );
    }
  }
});

test(
  "envsubst-on-templates.sh renders upstream zone+resolve+keepalive_requests 1000 and opt-in cache/rate-limit cleanly",
  { skip: envsubstSkipReason },
  () => {
    const defaultRendered = renderWithRealScript();
    // No micro-cache unless asked; the pages' own files are kept either way (#12395).
    assert.ok(
      !defaultRendered.includes(
        "proxy_cache_path /var/cache/nginx/status-page",
      ),
    );
    assert.ok(!defaultRendered.includes("status_page_cache"));
    assert.ok(
      defaultRendered.includes("proxy_cache_path /var/cache/nginx/static "),
    );
    assert.ok(!defaultRendered.includes("limit_req_zone"));
    assert.ok(!defaultRendered.includes("upstream backend_app"));

    const keepaliveRendered = renderWithRealScript({
      NGINX_UPSTREAM_KEEPALIVE: "true",
    });
    assert.ok(keepaliveRendered.includes("zone backend_app 64k;"));
    assert.ok(keepaliveRendered.includes("resolver 127.0.0.11 valid=30s;"));
    assert.ok(keepaliveRendered.includes("server app:3002 resolve;"));
    assert.ok(keepaliveRendered.includes("keepalive_requests 1000;"));
    assert.ok(keepaliveRendered.includes("keepalive_time 30s;"));

    const edgeProtectedRendered = renderWithRealScript({
      NGINX_UPSTREAM_KEEPALIVE: "true",
      NGINX_STATUS_PAGE_PROXY_CACHE: "true",
      NGINX_EDGE_RATE_LIMIT: "true",
    });
    assert.ok(
      edgeProtectedRendered.includes(
        "proxy_cache_path /var/cache/nginx/status-page",
      ),
    );
    assert.ok(edgeProtectedRendered.includes("proxy_cache status_page_cache;"));
    assert.ok(edgeProtectedRendered.includes("proxy_cache_lock on;"));
    // Stale on errors, never while updating (#12391, StatusPageMicroCache.test.js).
    assert.ok(
      edgeProtectedRendered.includes(
        "proxy_cache_use_stale error timeout http_500 http_502 http_503 http_504;",
      ),
    );
    assert.doesNotMatch(
      edgeProtectedRendered,
      /^\s*proxy_cache_use_stale\b[^;]*\bupdating\b/m,
    );
    assert.ok(
      edgeProtectedRendered.includes(
        "limit_req_zone $binary_remote_addr zone=edge_public_limit:20m rate=60r/s;",
      ),
    );
    assert.ok(
      edgeProtectedRendered.includes(
        "limit_req zone=edge_public_limit burst=120 nodelay;",
      ),
    );
  },
);

test('packages/Nginx/Dockerfile.tpl and IronBank/Ingress/Dockerfile both use exec-form CMD ["./run.sh"]', () => {
  const releaseDockerfile = stripComments(
    fs.readFileSync(DOCKERFILE_PATH, "utf8"),
  );
  const ironBankDockerfile = stripComments(
    fs.readFileSync(IRONBANK_DOCKERFILE_PATH, "utf8"),
  );

  assert.match(releaseDockerfile, /^CMD \["\.\/run\.sh"\]$/m);
  assert.match(ironBankDockerfile, /^CMD \["\.\/run\.sh"\]$/m);
  assert.doesNotMatch(releaseDockerfile, /^CMD \.\/run\.sh$/m);
  assert.doesNotMatch(ironBankDockerfile, /^CMD \.\/run\.sh$/m);
});

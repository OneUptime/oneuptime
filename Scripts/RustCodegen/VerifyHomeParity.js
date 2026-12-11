#!/usr/bin/env node
"use strict";

/*
 * Live end-to-end HTTP parity & performance verification harness for the
 * Rust `oneuptime-home` binary (Phase 1, #13770 / #13773).
 *
 * Boots the compiled `oneuptime-home` release binary against the repository's
 * real static assets, vendor/brand assets, install/quickstart files, plus a
 * realistic git blog checkout with `ReadBlogHistory.sh` history and compiled
 * Tailwind/Mermaid fixtures, and asserts full route, header, redirect,
 * precompression, JSON/XML/Markdown, RSS memory (<30 MB), and SSR p99 (<5 ms)
 * parity across every route family tested by `packages/Home/Tests`.
 */

const assert = require("assert");
const { execFileSync, spawn } = require("child_process");
const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const zlib = require("zlib");

const REPO_ROOT = path.resolve(__dirname, "../..");
const BINARY = path.join(REPO_ROOT, "rust/target/release/oneuptime-home");
const READ_BLOG_HISTORY = path.join(
  REPO_ROOT,
  "packages/Home/Scripts/ReadBlogHistory.sh",
);

function request(port, reqPath, options = {}) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port,
        path: reqPath,
        method: options.method || "GET",
        headers: options.headers || {},
      },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => {
          resolve({
            status: res.statusCode,
            headers: res.headers,
            body: Buffer.concat(chunks),
            text: Buffer.concat(chunks).toString("utf8"),
          });
        });
      },
    );
    req.on("error", reject);
    if (options.body) {
      req.write(options.body);
    }
    req.end();
  });
}

function findFreePort() {
  return new Promise((resolve, reject) => {
    const srv = http.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
    srv.on("error", reject);
  });
}

function readVmRssKb(pid) {
  const status = fs.readFileSync(`/proc/${pid}/status`, "utf8");
  const m = status.match(/VmRSS:\s+(\d+)\s+kB/);
  return m ? Number(m[1]) : 0;
}

function setupFixtures(tmpDir) {
  const blogDir = path.join(tmpDir, "blog");
  const historyDir = path.join(tmpDir, "blog-history");
  const tailwindDir = path.join(tmpDir, "tailwind");
  const mermaidDir = path.join(tmpDir, "mermaid-browser");

  fs.mkdirSync(path.join(blogDir, "posts/2026-10-01-otel-rust"), {
    recursive: true,
  });
  fs.mkdirSync(tailwindDir, { recursive: true });
  fs.mkdirSync(path.join(mermaidDir, "chunks"), { recursive: true });

  const twCss = "body{margin:0;padding:0}";
  const twHash = require("crypto")
    .createHash("sha256")
    .update(twCss)
    .digest("hex")
    .slice(0, 12);
  const twFile = path.join(tailwindDir, `tailwind.${twHash}.css`);
  fs.writeFileSync(twFile, twCss);
  fs.writeFileSync(`${twFile}.br`, zlib.brotliCompressSync(Buffer.from(twCss)));
  fs.writeFileSync(`${twFile}.gz`, zlib.gzipSync(Buffer.from(twCss)));

  const mermaidEntry = "export default function initMermaid(){return true;}";
  const mermaidChunk = "export const flow = 1;";
  fs.writeFileSync(path.join(mermaidDir, "mermaid.mjs"), mermaidEntry);
  fs.writeFileSync(
    path.join(mermaidDir, "mermaid.mjs.br"),
    zlib.brotliCompressSync(Buffer.from(mermaidEntry)),
  );
  fs.writeFileSync(
    path.join(mermaidDir, "chunks/flow-ABCD1234.mjs"),
    mermaidChunk,
  );

  // Create a real git blog repository and generate blog-history via ReadBlogHistory.sh
  const gitEnv = {
    ...process.env,
    GIT_AUTHOR_NAME: "Ada Lovelace",
    GIT_AUTHOR_EMAIL: "ada@oneuptime.com",
    GIT_COMMITTER_NAME: "Ada Lovelace",
    GIT_COMMITTER_EMAIL: "ada@oneuptime.com",
  };
  execFileSync("git", ["init", "-q", "-b", "master", blogDir], { env: gitEnv });
  fs.writeFileSync(
    path.join(blogDir, "Authors.json"),
    JSON.stringify({
      ada: {
        name: "Ada Lovelace",
        githubUsername: "ada",
        bio: "Engineer",
      },
    }),
  );
  fs.writeFileSync(
    path.join(blogDir, "Blogs.json"),
    JSON.stringify([
      {
        post: "2026-10-01-otel-rust",
        title: "Rust OpenTelemetry Parity Post",
        description: "End-to-end Rust blog rendering test.",
        tags: ["OpenTelemetry", "CI/CD"],
        authorGitHubUsername: "ada",
      },
    ]),
  );
  fs.writeFileSync(
    path.join(blogDir, "posts/2026-10-01-otel-rust/README.md"),
    "# Rust OpenTelemetry Parity Post\n\nMermaid and Markdown work seamlessly.\n",
  );
  fs.writeFileSync(
    path.join(blogDir, "posts/2026-10-01-otel-rust/validation-summary.md"),
    "## Validated\nAll checks passed.\n",
  );
  fs.writeFileSync(
    path.join(blogDir, "posts/2026-10-01-otel-rust/diagram.png"),
    Buffer.from([0x89, 0x50, 0x4e, 0x47]),
  );
  execFileSync("git", ["-C", blogDir, "add", "-A"], { env: gitEnv });
  execFileSync(
    "git",
    ["-C", blogDir, "commit", "-q", "--no-verify", "-m", "Add parity post"],
    { env: gitEnv },
  );
  execFileSync("bash", [READ_BLOG_HISTORY, blogDir, historyDir], {
    env: { ...gitEnv, BLOG_HISTORY_JOBS: "1" },
  });

  return {
    blogDir,
    historyDir,
    tailwindDir,
    mermaidDir,
    tailwindHref: `/css/tailwind.${twHash}.css`,
  };
}

async function main() {
  assert(
    fs.existsSync(BINARY),
    `Missing release binary at ${BINARY}. Build with: cargo build --release --bin oneuptime-home`,
  );

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "ou-home-parity-"));
  let child = null;
  try {
    const fx = setupFixtures(tmpDir);
    const port = await findFreePort();
    const env = {
      ...process.env,
      PORT: String(port),
      BIND_HOST: "127.0.0.1",
      HOST: "oneuptime.com",
      HTTP_PROTOCOL: "https",
      HOME_DISABLE_BACKGROUND_JOBS: "true",
      HOME_STATIC_DIR: path.join(REPO_ROOT, "packages/Home/Static"),
      HOME_TAILWIND_DIR: fx.tailwindDir,
      BLOG_ROOT_PATH: fx.blogDir,
      BLOG_HISTORY_PATH: fx.historyDir,
      INSTALL_SCRIPT_PATH: path.join(
        REPO_ROOT,
        "packages/Home/Scripts/Install.sh",
      ),
      COMPOSE_QUICKSTART_PATH: path.join(REPO_ROOT, "compose.quickstart.yml"),
      COMPOSE_SECCOMP_PATH: path.join(
        REPO_ROOT,
        "compose.quickstart.seccomp.json",
      ),
      VENDOR_ASSETS_DIR: path.join(
        REPO_ROOT,
        "packages/Common/Server/Static/Vendor",
      ),
      BRAND_ASSETS_DIR: path.join(
        REPO_ROOT,
        "packages/Common/Server/Static/Brand",
      ),
      MERMAID_ASSETS_DIR: fx.mermaidDir,
    };

    child = spawn(BINARY, [], { env, stdio: ["ignore", "pipe", "pipe"] });
    let stderr = "";
    child.stderr.on("data", (d) => {
      stderr += d.toString();
    });

    // Wait for /status/ready
    let ready = false;
    for (let i = 0; i < 100; i++) {
      try {
        const r = await request(port, "/status/ready");
        if (r.status === 200) {
          ready = true;
          break;
        }
      } catch {
        // retry
      }
      await new Promise((r) => setTimeout(r, 50));
    }
    assert(ready, `oneuptime-home failed to become ready. stderr:\n${stderr}`);

    const idleRssKb = readVmRssKb(child.pid);
    const idleRssMb = idleRssKb / 1024;
    assert(
      idleRssMb < 30,
      `Expected idle RSS < 30 MB, got ${idleRssMb.toFixed(2)} MB (${idleRssKb} kB)`,
    );

    let checks = 0;
    const expectStatus = async (reqPath, status, opts) => {
      const r = await request(port, reqPath, opts);
      assert.strictEqual(
        r.status,
        status,
        `${opts?.method || "GET"} ${reqPath}: expected ${status}, got ${r.status}`,
      );
      checks++;
      return r;
    };

    // 1. Probes & metrics
    await expectStatus("/status/live", 200);
    await expectStatus("/status/ready", 200);
    await expectStatus("/health", 200);
    await expectStatus("/ready", 200);
    const metrics = await expectStatus("/metrics", 200);
    assert(metrics.text.includes("oneuptime_"));

    // 2. Core marketing, product, solution, industry, legal, and tool pages
    const home = await expectStatus("/", 200);
    assert(home.text.includes(fx.tailwindHref));
    assert(home.text.includes("application/ld+json"));
    const spriteMatch = home.text.match(
      /\/img\/product-icons\.[0-9a-f]{12}\.svg/,
    );
    assert(spriteMatch, "Home HTML missing product icon sprite href");

    const corePages = [
      "/pricing",
      "/trust",
      "/resellers",
      "/about",
      "/support",
      "/books",
      "/oss-friends",
      "/enterprise/demo",
      "/enterprise/overview",
      "/enterprise/self-hosted",
      "/enterprise/air-gapped",
      "/compare",
      "/integrations",
      "/tool/cli",
      "/tool/mcp-server",
      "/product/monitoring",
      "/product/status-page",
      "/product/logs-management",
      "/product/metrics",
      "/product/traces",
      "/product/exceptions",
      "/product/profiles",
      "/product/dashboards",
      "/product/incident-management",
      "/product/on-call",
      "/product/workflows",
      "/product/runbooks",
      "/product/ai-agent",
      "/product/kubernetes",
      "/product/databases",
      "/product/queues",
      "/product/cloud",
      "/product/app-platforms",
      "/product/data-security",
      "/product/data-observability",
      "/product/ai-observability",
      "/solutions/devops",
      "/solutions/sre",
      "/industries/fintech",
      "/industries/healthcare",
      "/legal/terms",
      "/legal/privacy",
      "/legal/soc-2",
      "/legal/subprocessors",
    ];
    for (const p of corePages) {
      const r = await expectStatus(p, 200);
      assert(r.text.includes("<title>"), `${p} missing <title>`);
    }

    // 3. All 29 comparisons + all 43 OpenTelemetry guides + all 12 air-gapped topics
    const compareIdx = JSON.parse(
      (await expectStatus("/data/compare.json", 200)).text,
    );
    const compareSlugs = (compareIdx.comparisons || []).map((c) => c.slug);
    assert.strictEqual(compareSlugs.length, 29);
    for (const slug of compareSlugs) {
      await expectStatus(`/compare/${slug}`, 200);
      await expectStatus(`/compare/${slug}.md`, 200);
      await expectStatus(`/data/compare/${slug}`, 200);
    }

    const intSitemap = (await expectStatus("/sitemap-integrations.xml", 200))
      .text;
    const guideSlugs = [
      ...intSitemap.matchAll(
        /\/integrations\/opentelemetry\/([a-z0-9-]+)<\/loc>/g,
      ),
    ].map((m) => m[1]);
    assert.strictEqual(guideSlugs.length, 43);
    for (const slug of guideSlugs) {
      await expectStatus(`/integrations/opentelemetry/${slug}`, 200);
      await expectStatus(`/integrations/opentelemetry/${slug}.md`, 200);
    }

    const pagesSitemap = (await expectStatus("/sitemap-pages.xml", 200)).text;
    const airTopics = [
      ...pagesSitemap.matchAll(
        /\/enterprise\/air-gapped\/([a-z0-9-]+)<\/loc>/g,
      ),
    ].map((m) => m[1]);
    assert.strictEqual(airTopics.length, 12);
    for (const topic of airTopics) {
      await expectStatus(`/enterprise/air-gapped/${topic}`, 200);
      await expectStatus(`/enterprise/air-gapped/${topic}.md`, 200);
    }

    // 4. Sitemaps, RSS, AI discovery, JSON APIs, .well-known/*, robots.txt, IndexNow
    await expectStatus("/sitemap.xml", 200);
    await expectStatus("/sitemap-compare.xml", 200);
    await expectStatus("/sitemap-blog-1.xml", 200);
    await expectStatus("/sitemap-tags-1.xml", 410);
    await expectStatus("/llms.txt", 200);
    await expectStatus("/llms-full.txt", 200);
    await expectStatus("/.well-known/mcp.json", 200);
    await expectStatus("/.well-known/nostr.json", 200);
    await expectStatus("/.well-known/microsoft-identity-association.json", 200);
    await expectStatus("/.well-known/microsoft-identity-association", 200);
    await expectStatus("/data/pricing.json", 200);
    await expectStatus("/data/products.json", 200);
    await expectStatus("/data/reviews.json", 200);
    await expectStatus("/data/claims.json", 200);
    await expectStatus("/pricing.md", 200);
    await expectStatus("/resellers.md", 200);
    await expectStatus("/tool/mcp-server.md", 200);
    await expectStatus("/enterprise/air-gapped.md", 200);
    await expectStatus("/integrations.md", 200);
    await expectStatus("/f1116b8541f25b1e65e888216f990bbf.txt", 200);
    const robots = await expectStatus("/robots.txt", 200);
    assert(robots.text.includes("Sitemap: https://oneuptime.com/sitemap.xml"));

    // 5. Blog routes, git history contributors, assets, tags, RSS, Markdown content negotiation
    await expectStatus("/blog", 200);
    await expectStatus("/blog/rss.xml", 200);
    const blogRedirect = await expectStatus(
      "/blog/post/2026-10-01-otel-rust",
      301,
    );
    assert.strictEqual(
      blogRedirect.headers.location,
      "/blog/post/2026-10-01-otel-rust/view",
    );
    const blogView = await expectStatus(
      "/blog/post/2026-10-01-otel-rust/view",
      200,
    );
    assert(blogView.text.includes("Rust OpenTelemetry Parity Post"));
    assert(blogView.text.includes("Ada Lovelace"));
    const blogMd = await expectStatus(
      "/blog/post/2026-10-01-otel-rust/markdown",
      200,
    );
    assert(blogMd.text.includes("Rust OpenTelemetry Parity Post"));
    const blogAcceptMd = await expectStatus(
      "/blog/post/2026-10-01-otel-rust/view",
      200,
      { headers: { Accept: "text/markdown" } },
    );
    assert(blogAcceptMd.headers["content-type"].startsWith("text/markdown"));
    await expectStatus(
      "/blog/post/2026-10-01-otel-rust/validation-summary",
      200,
    );
    await expectStatus("/blog/post/2026-10-01-otel-rust/diagram.png", 200);
    await expectStatus("/blog/tag/opentelemetry", 200);
    await expectStatus("/blog/tag/opentelemetry/rss.xml", 200);
    const tagAlias = await expectStatus("/blog/tag/ci/cd", 301);
    assert.strictEqual(tagAlias.headers.location, "/blog/tag/ci-cd");

    // 6. Static, Tailwind, Icon Sprite, Install scripts, and /oneuptime-assets/*
    const twBr = await expectStatus(fx.tailwindHref, 200, {
      headers: { "Accept-Encoding": "br" },
    });
    assert.strictEqual(twBr.headers["content-encoding"], "br");
    assert.strictEqual(
      twBr.headers["cache-control"],
      "public, max-age=31536000, immutable",
    );
    await expectStatus(spriteMatch[0], 200);
    await expectStatus("/install.sh", 200);
    await expectStatus("/compose.quickstart.yml", 200);
    await expectStatus("/compose.quickstart.seccomp.json", 200);
    await expectStatus("/infrastructure-agent/install.sh", 302);
    await expectStatus("/img/favicons/favicon.ico", 200);

    const brandLogo = await expectStatus(
      "/oneuptime-assets/brand/oneuptime-logo.svg",
      200,
    );
    assert.strictEqual(
      brandLogo.headers["cache-control"],
      "public, max-age=3600",
    );
    const mermaidRes = await expectStatus(
      "/oneuptime-assets/mermaid/mermaid.mjs",
      200,
      { headers: { "Accept-Encoding": "br" } },
    );
    assert.strictEqual(mermaidRes.headers["content-encoding"], "br");
    assert.strictEqual(
      mermaidRes.headers["cache-control"],
      "public, max-age=3600",
    );
    const mermaidChunk = await expectStatus(
      "/oneuptime-assets/mermaid/chunks/flow-ABCD1234.mjs",
      200,
    );
    assert.strictEqual(
      mermaidChunk.headers["cache-control"],
      "public, max-age=31536000",
    );
    const vendorMiss = await expectStatus(
      "/oneuptime-assets/does-not-exist.js",
      404,
    );
    assert(vendorMiss.headers["content-type"].startsWith("text/plain"));
    await expectStatus("/oneuptime-assets/mermaid/not-allowed.js", 404);

    // 7. Redirects, 404, and Reseller API validation
    const demoRedirect = await expectStatus("/demo?utm=phase1", 301);
    assert.strictEqual(
      demoRedirect.headers.location,
      "/enterprise/demo?utm=phase1",
    );
    await expectStatus("/definitely-not-a-real-route", 404);
    await expectStatus("/resellers/contact", 400, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Origin: "https://oneuptime.com",
      },
      body: JSON.stringify({ name: "" }),
    });

    // 8. SSR p99 latency benchmark (<5 ms target)
    const times = [];
    for (let i = 0; i < 200; i++) {
      const t0 = process.hrtime.bigint();
      const r = await request(port, "/");
      assert.strictEqual(r.status, 200);
      times.push(Number(process.hrtime.bigint() - t0) / 1e6);
    }
    times.sort((a, b) => a - b);
    const p50 = times[Math.floor(times.length * 0.5)];
    const p99 = times[Math.floor(times.length * 0.99)];
    assert(p99 < 5.0, `Expected SSR / p99 < 5.0 ms, got ${p99.toFixed(2)} ms`);

    const postRssKb = readVmRssKb(child.pid);
    process.stdout.write(
      `PASS VerifyHomeParity: ${checks} live HTTP parity assertions passed | idle RSS=${idleRssMb.toFixed(2)} MB (<30 MB) | post-load RSS=${(postRssKb / 1024).toFixed(2)} MB | SSR / p50=${p50.toFixed(2)}ms p99=${p99.toFixed(2)}ms (<5ms)\n`,
    );
  } finally {
    if (child && !child.killed) {
      child.kill("SIGTERM");
      await new Promise((r) => setTimeout(r, 200));
    }
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});

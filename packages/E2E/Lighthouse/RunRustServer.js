/*
 * Starts the Rust `oneuptime-home` or `oneuptime` (docs/reference/install)
 * binary for Playwright's Lighthouse webServer against the repository
 * checkout, with no PostgreSQL, ClickHouse, or Valkey required.
 *
 * Usage:
 *   node Lighthouse/RunRustServer.js home
 *   node Lighthouse/RunRustServer.js docs
 */
const { spawn, spawnSync } = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");

const mode = process.argv[2];
if (mode !== "home" && mode !== "docs") {
  console.error("Usage: node Lighthouse/RunRustServer.js <home|docs>");
  process.exit(1);
}

const repoRoot = path.resolve(__dirname, "..", "..", "..");
const rustDir = path.join(repoRoot, "rust");

function resolveBinary(binName, envOverrideKey) {
  const candidates = [
    process.env[envOverrideKey],
    path.join(rustDir, "target", "release", binName),
    path.join(rustDir, "target", "debug", binName),
  ].filter(Boolean);

  for (const candidate of candidates) {
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      try {
        fs.chmodSync(candidate, 0o755);
      } catch {
        // Best-effort: binary may already be executable on a read-only mount.
      }
      return { command: candidate, prefixArgs: [], cwd: repoRoot };
    }
  }

  return {
    command: "cargo",
    prefixArgs: ["run", "--bin", binName, "--"],
    cwd: rustDir,
  };
}

function symlinkIfExists(target, linkPath) {
  if (!fs.existsSync(target)) {
    return;
  }
  fs.symlinkSync(target, linkPath);
}

function generateDocsNavJson(outputFile) {
  const appDir = path.join(repoRoot, "packages", "App");
  const script = `
    const fs = require("fs");
    const path = require("path");
    const nav = require(path.join(process.cwd(), "FeatureSet", "Docs", "Utils", "Nav")).default;
    const groups = nav.map((group) => {
      return {
        section: group.section,
        title: group.title,
        links: group.links.map((link) => {
          return {
            title: link.title,
            url: link.url,
            isGuide: Boolean(link.isGuide),
          };
        }),
      };
    });
    fs.writeFileSync(process.argv[1], JSON.stringify(groups));
  `;
  const result = spawnSync(
    process.execPath,
    ["-r", "ts-node/register/transpile-only", "-e", script, outputFile],
    {
      cwd: appDir,
      stdio: "inherit",
    },
  );
  if (result.status !== 0) {
    process.exit(result.status || 1);
  }
}

function stageDocsFilesRoot() {
  const root = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-lighthouse-files-"),
  );
  const docsDest = path.join(root, "app", "FeatureSet", "Docs");
  fs.mkdirSync(docsDest, { recursive: true });

  symlinkIfExists(
    path.join(repoRoot, "packages", "Common"),
    path.join(root, "Common"),
  );
  for (const name of ["agents", "HelmChart", "Install", "LICENSE", "NOTICE"]) {
    symlinkIfExists(path.join(repoRoot, name), path.join(root, name));
  }

  const docsSrc = path.join(repoRoot, "packages", "App", "FeatureSet", "Docs");
  for (const sub of ["Content", "Locales", "Static", "build"]) {
    symlinkIfExists(path.join(docsSrc, sub), path.join(docsDest, sub));
  }
  generateDocsNavJson(path.join(docsDest, "nav.json"));

  symlinkIfExists(
    path.join(repoRoot, "packages", "App", "FeatureSet", "APIReference"),
    path.join(root, "app", "FeatureSet", "APIReference"),
  );

  return root;
}

let tempFilesRoot = null;

function cleanup() {
  if (tempFilesRoot) {
    try {
      fs.rmSync(tempFilesRoot, { recursive: true, force: true });
    } catch {
      // Ignore cleanup errors on exit.
    }
    tempFilesRoot = null;
  }
}

let launch;
let args;
let env;

if (mode === "home") {
  const port = process.env.PORT || process.env.LIGHTHOUSE_HOME_PORT || "4801";
  const blogDir = process.env.BLOG_ROOT || path.join(__dirname, "Blog");
  launch = resolveBinary("oneuptime-home", "LIGHTHOUSE_HOME_BIN");
  args = [
    ...launch.prefixArgs,
    "--port",
    port,
    "--static-dir",
    path.join(repoRoot, "packages", "Home", "Static"),
    "--tailwind-dir",
    path.join(repoRoot, "packages", "Home", "build", "tailwind"),
    "--blog-dir",
    blogDir,
    "--disable-background-jobs",
  ];
  env = {
    ...process.env,
    HOST: process.env.HOST || "oneuptime.com",
    HTTP_PROTOCOL: process.env.HTTP_PROTOCOL || "https",
    BIND_HOST: "127.0.0.1",
    PORT: port,
    INSTALL_SCRIPT_PATH: path.join(
      repoRoot,
      "packages",
      "Home",
      "Scripts",
      "Install.sh",
    ),
    COMPOSE_QUICKSTART_PATH: path.join(repoRoot, "compose.quickstart.yml"),
    COMPOSE_SECCOMP_PATH: path.join(
      repoRoot,
      "compose.quickstart.seccomp.json",
    ),
    VENDOR_ASSETS_DIR: path.join(
      repoRoot,
      "packages",
      "Common",
      "Static",
      "Vendor",
    ),
    BRAND_ASSETS_DIR: path.join(
      repoRoot,
      "packages",
      "Common",
      "Static",
      "Brand",
    ),
    MERMAID_ASSETS_DIR: path.join(
      repoRoot,
      "packages",
      "Common",
      "build",
      "mermaid-browser",
    ),
  };
} else {
  const port = process.env.PORT || process.env.LIGHTHOUSE_DOCS_PORT || "4802";
  tempFilesRoot = stageDocsFilesRoot();
  launch = resolveBinary("oneuptime", "LIGHTHOUSE_APP_BIN");
  args = [...launch.prefixArgs, "--port", port];
  env = {
    ...process.env,
    HOST: process.env.HOST || "oneuptime.com",
    HTTP_PROTOCOL: process.env.HTTP_PROTOCOL || "https",
    BIND_HOST: "127.0.0.1",
    PORT: port,
    ENABLED_FEATURES: "docs,api-reference,install",
    RUN_DATABASE_MIGRATIONS_ON_BOOT: "false",
    BLOB_STORE_BACKEND: "memory",
    ONEUPTIME_EDITION: "community",
    ONEUPTIME_FILES_ROOT: tempFilesRoot,
  };
  delete env.VALKEY_HOST;
  delete env.REDIS_HOST;
}

const child = spawn(launch.command, args, {
  cwd: launch.cwd,
  env,
  stdio: "inherit",
});

for (const signal of ["SIGINT", "SIGTERM"]) {
  process.on(signal, () => {
    child.kill(signal);
  });
}

child.on("exit", (code, signal) => {
  cleanup();
  if (signal) {
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code ?? 1);
});

child.on("error", (error) => {
  cleanup();
  console.error(error);
  process.exit(1);
});

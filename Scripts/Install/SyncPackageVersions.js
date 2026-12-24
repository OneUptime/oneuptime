// Sync the VERSION file into the "version" field of every internal package.json,
// and into the package's own version in the package-lock.json beside it.
// Without this, internal packages (Common, App, Probe, ...) stay at 1.0.0 in source
// and vulnerability scanners flag them as outdated.
//
// And into the Rust workspaces (rust/ and ee/Rust/): the version every crate
// takes from [workspace.package], the version each crate names for another it
// builds by path, and each local crate's version in the Cargo.lock beside it.
// The server, the CLI, the Runner and the agent report that version where
// APP_VERSION is not set (`oneuptime --version`, the doctor's report), so a
// release whose crates kept the last one said it was the last one (#14399).
//
// Usage:
//   node Scripts/Install/SyncPackageVersions.js          # sync all package.json (and lockfiles) to VERSION
//   node Scripts/Install/SyncPackageVersions.js --check  # exit non-zero if any drift

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const VERSION_FILE = path.join(REPO_ROOT, "VERSION");
const LOCKFILE_NAME = "package-lock.json";

const IGNORED_DIRS = new Set([
  "node_modules",
  "build",
  "dist",
  ".git",
  "Backups",
  "coverage",
  ".next",
  ".cache",
  /*
   * Agent worktrees are full checkouts of this repo nested under the
   * root. Without this, every version bump silently rewrites the
   * package.json files of every in-flight worktree — dirtying dozens of
   * unrelated branches with a version their own VERSION file does not
   * carry (found the hard way during the 12.0.17 bump).
   */
  ".claude",
]);

function readTargetVersion() {
  const raw = fs.readFileSync(VERSION_FILE, "utf8").trim();
  if (!raw) {
    console.error("VERSION file is empty");
    process.exit(1);
  }
  return raw;
}

/*
 * An install, however it is named: `node_modules`, or one moved aside to run
 * the tests as CI does, with a package's own packages missing
 * (`node_modules.aside`, `node_modules.off`). Its packages' package.json
 * files are theirs, never ours: a sync once rewrote the version of every
 * package of a Dashboard install moved aside so, react's included.
 */
function isInstalledPackages(name) {
  return name.startsWith("node_modules");
}

function walk(dir, out) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch (err) {
    return out;
  }
  for (const entry of entries) {
    if (entry.isSymbolicLink()) continue;
    if (entry.isDirectory()) {
      if (IGNORED_DIRS.has(entry.name) || isInstalledPackages(entry.name)) {
        continue;
      }
      walk(path.join(dir, entry.name), out);
    } else if (entry.isFile() && entry.name === "package.json") {
      out.push(path.join(dir, entry.name));
    }
  }
  return out;
}

function syncFile(file, version, checkOnly) {
  const raw = fs.readFileSync(file, "utf8");
  let pkg;
  try {
    pkg = JSON.parse(raw);
  } catch (err) {
    return { skipped: true };
  }
  if (typeof pkg.version !== "string") return { skipped: true };
  if (pkg.version === version) return { changed: false, prev: pkg.version };
  if (!checkOnly) {
    // Replace only the first "version": "..." occurrence. package.json schema
    // forbids a duplicate top-level "version" field, and dependency entries use
    // package names as keys (never the literal "version"), so this regex is safe.
    const updated = raw.replace(
      /("version"\s*:\s*")[^"]*(")/,
      `$1${version}$2`,
    );
    fs.writeFileSync(file, updated);
  }
  return { changed: true, prev: pkg.version };
}

// A package's lockfile records the package's own version twice: the top-level
// "version" and packages[""].version (lockfileVersion 2 and 3; 1 has only the
// first). npm rewrites both on `npm install` and `npm version`, but nothing did
// on a VERSION bump, so they lagged a release behind until the next install -
// and an image's SBOM reads its package's version from there, as scanners do.
//
// Rewritten through JSON rather than a regex: every dependency entry carries a
// "version" key too, at the same indentation as packages[""]'s. That is only
// exact while the file is what npm writes - JSON.stringify with the file's own
// indentation and line ending, then a newline - so a lockfile that does not
// round-trip byte-for-byte is reported as unsafe and left alone rather than
// reformatted.
function syncLockfile(file, version, checkOnly) {
  let raw;
  let lock;
  try {
    raw = fs.readFileSync(file, "utf8");
    lock = JSON.parse(raw);
  } catch (err) {
    return { skipped: true };
  }
  if (!lock || typeof lock !== "object" || Array.isArray(lock)) {
    return { skipped: true };
  }

  const rootPackage =
    lock.packages && typeof lock.packages === "object"
      ? lock.packages[""]
      : undefined;
  const hasTopLevelVersion = typeof lock.version === "string";
  const hasRootPackageVersion =
    Boolean(rootPackage) &&
    typeof rootPackage === "object" &&
    typeof rootPackage.version === "string";
  if (!hasTopLevelVersion && !hasRootPackageVersion) return { skipped: true };

  const prev = hasTopLevelVersion ? lock.version : rootPackage.version;
  const inSync =
    (!hasTopLevelVersion || lock.version === version) &&
    (!hasRootPackageVersion || rootPackage.version === version);
  if (inSync) return { changed: false, prev };
  if (checkOnly) return { changed: true, prev };

  const indentMatch = raw.match(/^\{\r?\n([ \t]+)"/);
  const indent = indentMatch ? indentMatch[1] : 2;
  const newline = raw.includes("\r\n") ? "\r\n" : "\n";
  const serialize = (value) => {
    const text = `${JSON.stringify(value, null, indent)}\n`;
    return newline === "\n" ? text : text.replace(/\n/g, newline);
  };
  if (serialize(lock) !== raw) return { changed: true, prev, unsafe: true };

  if (hasTopLevelVersion) lock.version = version;
  if (hasRootPackageVersion) rootPackage.version = version;
  fs.writeFileSync(file, serialize(lock));
  return { changed: true, prev };
}

/*
 * The Rust workspaces, each a Cargo.toml with a [workspace.package] version
 * that its crates take (`version.workspace = true`), and a Cargo.lock.
 */
const RUST_WORKSPACES = ["rust", path.join("ee", "Rust")];

// A workspace's manifests: its own and its crates', at most two folders down (crates/<name>, bins/<name>, <name>).
const RUST_MANIFEST_DEPTH = 2;
const RUST_IGNORED_DIRS = new Set(["target", "tests", "fixtures"]);

function cargoManifestsOf(dir, depth, out) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch (err) {
    return out;
  }
  for (const entry of entries) {
    if (entry.isSymbolicLink()) continue;
    if (entry.isFile() && entry.name === "Cargo.toml") {
      out.push(path.join(dir, entry.name));
    } else if (
      entry.isDirectory() &&
      depth < RUST_MANIFEST_DEPTH &&
      !IGNORED_DIRS.has(entry.name) &&
      !RUST_IGNORED_DIRS.has(entry.name) &&
      !isInstalledPackages(entry.name) &&
      !entry.name.startsWith(".")
    ) {
      cargoManifestsOf(path.join(dir, entry.name), depth + 1, out);
    }
  }
  return out;
}

const TOML_SECTION = /^\s*\[\[?\s*([^\]]+?)\s*\]\]?\s*(#.*)?$/;
const WORKSPACE_VERSION_LINE = /^(\s*version\s*=\s*")([^"]*)(".*)$/;
// A dependency built by path that names its version: `ou-config = { version = "18.7.0", path = "crates/ou-config" }`.
const PATH_DEPENDENCY_LINE = /^\s*[A-Za-z0-9_-]+\s*=\s*\{.*\bpath\s*=\s*"/;
const INLINE_VERSION = /(\bversion\s*=\s*")([^"]*)(")/;

/*
 * A Cargo.toml's versions of ours: [workspace.package]'s, and the version a
 * dependency built by path names. Everything else - a registry dependency's
 * version, a crate's own `version.workspace = true` - is left as it is, and
 * the file is rewritten line by line, never reformatted.
 */
function syncCargoManifest(file, version, checkOnly) {
  let raw;
  try {
    raw = fs.readFileSync(file, "utf8");
  } catch (err) {
    return { skipped: true };
  }
  const newline = raw.includes("\r\n") ? "\r\n" : "\n";
  const lines = raw.split(newline);
  let section = "";
  let found = false;
  let prev = null;
  let changed = false;
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index];
    const header = line.match(TOML_SECTION);
    if (header) {
      section = header[1];
      continue;
    }
    if (section === "workspace.package") {
      const match = line.match(WORKSPACE_VERSION_LINE);
      if (match) {
        found = true;
        prev = prev || match[2];
        if (match[2] !== version) {
          changed = true;
          lines[index] = `${match[1]}${version}${match[3]}`;
        }
      }
      continue;
    }
    if (PATH_DEPENDENCY_LINE.test(line)) {
      const match = line.match(INLINE_VERSION);
      if (match) {
        found = true;
        prev = prev || match[2];
        if (match[2] !== version) {
          changed = true;
          lines[index] = line.replace(INLINE_VERSION, `$1${version}$3`);
        }
      }
    }
  }
  if (!found) return { skipped: true };
  if (!changed) return { changed: false, prev };
  if (!checkOnly) {
    fs.writeFileSync(file, lines.join(newline));
  }
  return { changed: true, prev };
}

/*
 * The crates a workspace builds in place of a registry's: the names in its
 * [patch.crates-io]. Each has the version of the crate it stands in for, or
 * cargo would not take it.
 */
function patchedCratesOf(manifest) {
  const names = new Set();
  let section = "";
  for (const line of fs.readFileSync(manifest, "utf8").split(/\r?\n/)) {
    const header = line.match(TOML_SECTION);
    if (header) {
      section = header[1];
      continue;
    }
    const name = line.match(/^\s*([A-Za-z0-9_-]+)\s*=/);
    if (section === "patch.crates-io" && name) names.add(name[1]);
  }
  return names;
}

/*
 * A Cargo.lock's local crates - a [[package]] with no `source`, built from
 * this repository by path - at `version`. A crate from a registry or git
 * always names its source, and is never touched, nor is one in `patched`.
 */
function syncCargoLockfile(file, version, checkOnly, patched) {
  let raw;
  try {
    raw = fs.readFileSync(file, "utf8");
  } catch (err) {
    return { skipped: true };
  }
  const newline = raw.includes("\r\n") ? "\r\n" : "\n";
  const blocks = raw.split(`[[package]]${newline}`);
  let prev = null;
  let changed = false;
  let local = 0;
  for (let index = 1; index < blocks.length; index++) {
    const block = blocks[index];
    if (/^source\s*=/m.test(block)) continue;
    const name = block.match(/^name\s*=\s*"([^"]*)"/m);
    if (name && patched.has(name[1])) continue;
    const match = block.match(/^(version\s*=\s*")([^"]*)(")/m);
    if (!match) continue;
    local++;
    prev = prev || match[2];
    if (match[2] !== version) {
      changed = true;
      blocks[index] = block.replace(
        /^(version\s*=\s*")([^"]*)(")/m,
        `$1${version}$3`,
      );
    }
  }
  if (local === 0) return { skipped: true };
  if (!changed) return { changed: false, prev };
  if (!checkOnly) {
    fs.writeFileSync(file, blocks.join(`[[package]]${newline}`));
  }
  return { changed: true, prev };
}

// The Rust workspaces' manifests and lockfiles, each with what syncing it did.
function syncRustWorkspaces(version, checkOnly) {
  const results = [];
  for (const workspace of RUST_WORKSPACES) {
    const dir = path.join(REPO_ROOT, workspace);
    const root = path.join(dir, "Cargo.toml");
    if (!fs.existsSync(root)) continue;
    for (const manifest of cargoManifestsOf(dir, 0, [])) {
      results.push({
        file: manifest,
        result: syncCargoManifest(manifest, version, checkOnly),
      });
    }
    const lockfile = path.join(dir, "Cargo.lock");
    if (fs.existsSync(lockfile)) {
      results.push({
        file: lockfile,
        result: syncCargoLockfile(
          lockfile,
          version,
          checkOnly,
          patchedCratesOf(root),
        ),
      });
    }
  }
  return results;
}

function main() {
  const args = new Set(process.argv.slice(2));
  const checkOnly = args.has("--check");
  const targetVersion = readTargetVersion();
  const files = walk(REPO_ROOT, []);

  const drifted = [];
  const leftAlone = [];
  let skipped = 0;
  let lockfiles = 0;
  let cargoFiles = 0;

  for (const { file, result } of syncRustWorkspaces(targetVersion, checkOnly)) {
    if (result.skipped) continue;
    cargoFiles++;
    if (result.changed) {
      drifted.push({ file: path.relative(REPO_ROOT, file), prev: result.prev });
    }
  }
  for (const file of files) {
    const result = syncFile(file, targetVersion, checkOnly);
    if (result.skipped) {
      skipped++;
      continue;
    }
    if (result.changed) {
      drifted.push({ file: path.relative(REPO_ROOT, file), prev: result.prev });
    }

    // Only the lockfile of a package this syncs: it records that package.
    const lockfile = path.join(path.dirname(file), LOCKFILE_NAME);
    if (!fs.existsSync(lockfile)) continue;
    const lockResult = syncLockfile(lockfile, targetVersion, checkOnly);
    if (lockResult.skipped) continue;
    lockfiles++;
    if (lockResult.unsafe) {
      leftAlone.push({
        file: path.relative(REPO_ROOT, lockfile),
        prev: lockResult.prev,
      });
    } else if (lockResult.changed) {
      drifted.push({
        file: path.relative(REPO_ROOT, lockfile),
        prev: lockResult.prev,
      });
    }
  }

  // Never fails the run: the pre-commit hook runs this on every commit, and
  // `--check` still reports the file as drift until it is refreshed.
  for (const { file, prev } of leftAlone) {
    console.error(
      `left alone: ${file} (${prev}) is not formatted the way npm writes it, so its version was not rewritten. ` +
        `Run 'npm install --package-lock-only' in ${path.dirname(file)} to refresh it.`,
    );
  }

  if (drifted.length === 0) {
    if (leftAlone.length === 0) {
      console.log(
        `All ${files.length - skipped} package.json file(s) and ${lockfiles} package-lock.json file(s)${cargoFiles > 0 ? `, and ${cargoFiles} Cargo.toml / Cargo.lock file(s),` : ""} already at ${targetVersion}.`,
      );
    }
    return;
  }

  for (const { file, prev } of drifted) {
    console.log(
      `${checkOnly ? "drift" : "sync"}: ${file} (${prev} -> ${targetVersion})`,
    );
  }

  if (checkOnly) {
    console.error(
      `\n${drifted.length} package.json / package-lock.json / Cargo.toml / Cargo.lock file(s) out of sync with VERSION (${targetVersion}).`,
    );
    console.error(
      "Run 'npm run sync-package-versions' from the repo root and commit the changes.",
    );
    process.exit(1);
  }

  console.log(
    `\nSynced ${drifted.length} package.json / package-lock.json / Cargo.toml / Cargo.lock file(s) to ${targetVersion}.`,
  );
}

main();

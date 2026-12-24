"use strict";

/**
 * Scripts/Install/SyncPackageVersions.js — the version gate.
 *
 * Two things depend on this script being right, and both fail in ways nobody
 * sees at the time:
 *
 *  - The pre-commit hook (.github/hooks/pre-commit) runs it on EVERY commit
 *    and re-stages whatever it rewrote. A bug that rewrites the wrong
 *    "version" string, or that walks into a directory it should not, silently
 *    dirties files nobody touched.
 *    That is not hypothetical: the .claude ignore entry exists because a
 *    version bump once rewrote the package.json of every in-flight agent
 *    worktree nested under the repo root.
 *  - release.yml runs `--check` as a release gate. If --check ever reported
 *    clean while drift existed, a release would ship with internal packages
 *    still claiming an older version — exactly the stale-version reading that
 *    vulnerability scanners flag and that this script exists to prevent. So
 *    --check must be strict AND must not write.
 *
 * Each package's package-lock.json records the package's own version as well,
 * so the sync and --check cover it too - rewriting only those two fields, and
 * never reformatting a file npm did not write.
 *
 * The script derives its repo root from __dirname, so each test copies it into
 * a throwaway tree laid out the same way (<root>/Scripts/Install/...) and runs
 * it there. That exercises the real file rather than a reimplementation of it,
 * and keeps every assertion away from this repo's own package.json files.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT_RELATIVE_PATH = path.join(
  "Scripts",
  "Install",
  "SyncPackageVersions.js",
);
const REAL_SCRIPT_PATH = path.join(REPO_ROOT, SCRIPT_RELATIVE_PATH);

const workspaces = [];

function makeWorkspace(version) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sync-package-versions-"));
  workspaces.push(dir);

  fs.mkdirSync(path.join(dir, "Scripts", "Install"), { recursive: true });
  fs.copyFileSync(REAL_SCRIPT_PATH, path.join(dir, SCRIPT_RELATIVE_PATH));
  fs.writeFileSync(path.join(dir, "VERSION"), `${version}\n`);

  return dir;
}

function writePackageJson(root, relativeDir, contents) {
  const dir = path.join(root, relativeDir);
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, "package.json");
  fs.writeFileSync(
    file,
    typeof contents === "string" ? contents : JSON.stringify(contents, null, 2),
  );
  return file;
}

/*
 * A lockfile the way npm writes one: JSON.stringify with the file's
 * indentation, then a newline. A string is written verbatim.
 */
function writeLockfile(root, relativeDir, contents, indent) {
  const dir = path.join(root, relativeDir);
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, "package-lock.json");
  fs.writeFileSync(
    file,
    typeof contents === "string"
      ? contents
      : `${JSON.stringify(contents, null, indent || 2)}\n`,
  );
  return file;
}

// A lockfileVersion 3 lockfile for `name` at `version`, with one dependency
// whose own version is the same string, so a rewrite that reached past the
// package's own entries would show.
function lockfileFor(name, version) {
  return {
    name,
    version,
    lockfileVersion: 3,
    requires: true,
    packages: {
      "": {
        name,
        version,
        dependencies: { "some-lib": version },
      },
      "node_modules/some-lib": {
        version,
        resolved: `https://registry.npmjs.org/some-lib/-/some-lib-${version}.tgz`,
        integrity: "sha512-fixture",
      },
    },
  };
}

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

function run(root, args) {
  return spawnSync(
    process.execPath,
    [path.join(root, SCRIPT_RELATIVE_PATH), ...(args || [])],
    { encoding: "utf8" },
  );
}

afterAll(() => {
  for (const dir of workspaces) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("syncing", () => {
  test("rewrites every package.json that is behind the VERSION file", () => {
    const root = makeWorkspace("13.0.2");
    const common = writePackageJson(root, "Common", {
      name: "common",
      version: "1.0.0",
    });
    const probe = writePackageJson(root, "Probe", {
      name: "probe",
      version: "12.0.1",
    });

    const result = run(root);

    expect(result.status).toBe(0);
    expect(readJson(common).version).toBe("13.0.2");
    expect(readJson(probe).version).toBe("13.0.2");
  });

  test("leaves a package.json that is already at the version byte-for-byte alone", () => {
    const root = makeWorkspace("13.0.2");
    const file = writePackageJson(root, "App", {
      name: "app",
      version: "13.0.2",
    });
    const before = fs.readFileSync(file, "utf8");

    run(root);

    // Not just equal JSON — an unnecessary rewrite would show up as a diff in
    // every commit the pre-commit hook touches.
    expect(fs.readFileSync(file, "utf8")).toBe(before);
  });

  test("changes nothing but the version field", () => {
    const root = makeWorkspace("13.0.2");
    const file = writePackageJson(root, "App", {
      name: "app",
      version: "1.0.0",
      dependencies: { express: "^4.18.0" },
      scripts: { test: "jest" },
    });

    run(root);

    expect(readJson(file)).toEqual({
      name: "app",
      version: "13.0.2",
      dependencies: { express: "^4.18.0" },
      scripts: { test: "jest" },
    });
  });

  test("does not touch a dependency whose own range looks like a version", () => {
    const root = makeWorkspace("13.0.2");
    const file = writePackageJson(root, "App", {
      name: "app",
      version: "1.0.0",
      dependencies: { "some-lib": "1.0.0", "other-lib": "~1.0.0" },
    });

    run(root);

    expect(readJson(file).dependencies).toEqual({
      "some-lib": "1.0.0",
      "other-lib": "~1.0.0",
    });
  });

  test("reports each file it changed, with the version it came from", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "Common", { name: "common", version: "12.0.9" });

    const result = run(root);

    expect(result.stdout).toContain("sync:");
    expect(result.stdout).toContain(path.join("Common", "package.json"));
    expect(result.stdout).toContain("12.0.9 -> 13.0.2");
  });

  test("says so plainly when there was nothing to do", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "Common", { name: "common", version: "13.0.2" });

    const result = run(root);

    expect(result.status).toBe(0);
    expect(result.stdout).toContain("already at 13.0.2");
  });

  test("trims surrounding whitespace off the VERSION file", () => {
    const root = makeWorkspace("13.0.2");
    fs.writeFileSync(path.join(root, "VERSION"), "  13.0.2  \n\n");
    const file = writePackageJson(root, "Common", {
      name: "common",
      version: "1.0.0",
    });

    run(root);

    expect(readJson(file).version).toBe("13.0.2");
  });
});

describe("what it refuses to walk into", () => {
  test("ignores node_modules, build, dist and coverage", () => {
    const root = makeWorkspace("13.0.2");

    const vendored = [
      writePackageJson(root, path.join("Common", "node_modules", "lodash"), {
        name: "lodash",
        version: "4.17.21",
      }),
      writePackageJson(root, path.join("App", "build", "pkg"), {
        name: "built",
        version: "0.0.1",
      }),
      writePackageJson(root, path.join("App", "dist", "pkg"), {
        name: "dist",
        version: "0.0.1",
      }),
      writePackageJson(root, path.join("coverage", "pkg"), {
        name: "coverage",
        version: "0.0.1",
      }),
    ];

    run(root);

    for (const file of vendored) {
      expect(readJson(file).version).not.toBe("13.0.2");
    }
  });

  test("ignores an install moved aside, as one is to run the tests the way CI does", () => {
    /*
     * A package's node_modules renamed so its tests run with Common's and
     * the App's packages alone: the commit hook ran the sync with it there,
     * and rewrote the version of every package it holds.
     */
    const root = makeWorkspace("13.0.2");
    const movedAside = [
      writePackageJson(
        root,
        path.join(
          "App",
          "FeatureSet",
          "Dashboard",
          "node_modules.aside",
          "react",
        ),
        { name: "react", version: "18.3.1" },
      ),
      writePackageJson(
        root,
        path.join("Common", "node_modules.off", "lodash"),
        { name: "lodash", version: "4.17.21" },
      ),
    ];
    // A folder that only contains the word is not an install.
    const ours = writePackageJson(
      root,
      path.join("App", "my_node_modules_tool"),
      {
        name: "tool",
        version: "1.0.0",
      },
    );

    run(root);

    expect(readJson(movedAside[0]).version).toBe("18.3.1");
    expect(readJson(movedAside[1]).version).toBe("4.17.21");
    expect(readJson(ours).version).toBe("13.0.2");
  });

  test("ignores .claude, so a nested agent worktree is not rewritten", () => {
    /*
     * The regression this entry was added for: agent worktrees are full
     * checkouts of this repo nested under the root, each with its own VERSION.
     * A bump used to rewrite all of their package.json files, dirtying dozens
     * of unrelated branches with a version their own VERSION file did not
     * carry.
     */
    const root = makeWorkspace("13.0.2");
    const nested = writePackageJson(
      root,
      path.join(".claude", "worktrees", "some-branch"),
      { name: "worktree", version: "12.0.1" },
    );

    run(root);

    expect(readJson(nested).version).toBe("12.0.1");
  });

  test("does not follow a symlinked directory back into the tree", () => {
    const root = makeWorkspace("13.0.2");
    const real = writePackageJson(root, "Real", {
      name: "real",
      version: "1.0.0",
    });
    fs.symlinkSync(path.join(root, "Real"), path.join(root, "Linked"), "dir");

    const result = run(root);

    // The real one is still synced; the link is simply not a second path to it.
    expect(result.status).toBe(0);
    expect(readJson(real).version).toBe("13.0.2");
    expect(result.stdout).not.toContain(path.join("Linked", "package.json"));
  });
});

describe("files it skips rather than fails on", () => {
  test("a package.json with no version field is left alone", () => {
    const root = makeWorkspace("13.0.2");
    const file = writePackageJson(root, "NoVersion", { name: "no-version" });

    const result = run(root);

    expect(result.status).toBe(0);
    expect(readJson(file)).toEqual({ name: "no-version" });
  });

  test("a package.json that is not valid JSON does not stop the run", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "Broken", "{ not json");
    const good = writePackageJson(root, "Good", {
      name: "good",
      version: "1.0.0",
    });

    const result = run(root);

    expect(result.status).toBe(0);
    expect(readJson(good).version).toBe("13.0.2");
  });
});

/*
 * A package's lockfile records the package's own version too (top-level and
 * packages[""]), and an image's SBOM reads it from there. npm keeps it equal
 * to package.json on every install; the sync keeps it equal on a bump, which
 * is the one change that does not go through npm.
 */
describe("the package-lock.json beside a package", () => {
  test("rewrites the package's own version in both places npm records it, and nothing else", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "App", { name: "app", version: "12.0.9" });
    const lockfile = writeLockfile(root, "App", lockfileFor("app", "12.0.9"));

    const result = run(root);

    const expected = lockfileFor("app", "12.0.9");
    expected.version = "13.0.2";
    expected.packages[""].version = "13.0.2";
    expect(result.status).toBe(0);
    // Byte-for-byte what npm itself would have written: only the two fields.
    expect(fs.readFileSync(lockfile, "utf8")).toBe(
      `${JSON.stringify(expected, null, 2)}\n`,
    );
    expect(readJson(lockfile).packages["node_modules/some-lib"].version).toBe(
      "12.0.9",
    );
  });

  test("syncs a lockfile that lags while its package.json is already at VERSION", () => {
    // How lockfiles got stuck: the bump synced package.json and nothing else.
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "App", { name: "app", version: "13.0.2" });
    const lockfile = writeLockfile(root, "App", lockfileFor("app", "12.0.9"));

    const result = run(root);

    expect(result.status).toBe(0);
    expect(readJson(lockfile).version).toBe("13.0.2");
    expect(readJson(lockfile).packages[""].version).toBe("13.0.2");
  });

  test("keeps the lockfile's own indentation", () => {
    // The repository root's and TestServer's lockfiles are indented by four.
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "TestServer", {
      name: "test-server",
      version: "12.0.9",
    });
    const lockfile = writeLockfile(
      root,
      "TestServer",
      lockfileFor("test-server", "12.0.9"),
      4,
    );

    run(root);

    const expected = lockfileFor("test-server", "12.0.9");
    expected.version = "13.0.2";
    expected.packages[""].version = "13.0.2";
    expect(fs.readFileSync(lockfile, "utf8")).toBe(
      `${JSON.stringify(expected, null, 4)}\n`,
    );
  });

  test("keeps CRLF line endings", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "App", { name: "app", version: "12.0.9" });
    const lockfile = writeLockfile(
      root,
      "App",
      `${JSON.stringify(lockfileFor("app", "12.0.9"), null, 2)}\n`.replace(
        /\n/g,
        "\r\n",
      ),
    );

    run(root);

    const contents = fs.readFileSync(lockfile, "utf8");
    expect(contents.replace(/\r\n/g, "")).not.toContain("\n");
    expect(JSON.parse(contents).version).toBe("13.0.2");
    expect(JSON.parse(contents).packages[""].version).toBe("13.0.2");
  });

  test("leaves a lockfile already at the version byte-for-byte alone", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "App", { name: "app", version: "13.0.2" });
    const lockfile = writeLockfile(root, "App", lockfileFor("app", "13.0.2"));
    const before = fs.readFileSync(lockfile, "utf8");

    const result = run(root);

    expect(fs.readFileSync(lockfile, "utf8")).toBe(before);
    expect(result.stdout).toContain(
      "1 package.json file(s) and 1 package-lock.json file(s) already at 13.0.2",
    );
  });

  test("syncs the top-level version of a lockfileVersion 1 file, which has no packages", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "Old", { name: "old", version: "12.0.9" });
    const lockfile = writeLockfile(root, "Old", {
      name: "old",
      version: "12.0.9",
      lockfileVersion: 1,
      requires: true,
      dependencies: { "some-lib": { version: "12.0.9" } },
    });

    run(root);

    expect(readJson(lockfile)).toEqual({
      name: "old",
      version: "13.0.2",
      lockfileVersion: 1,
      requires: true,
      dependencies: { "some-lib": { version: "12.0.9" } },
    });
  });

  test("reports the lockfile it changed, with the version it came from", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "App", { name: "app", version: "13.0.2" });
    writeLockfile(root, "App", lockfileFor("app", "12.0.9"));

    const result = run(root);

    expect(result.stdout).toContain(
      `sync: ${path.join("App", "package-lock.json")} (12.0.9 -> 13.0.2)`,
    );
  });

  test("leaves alone the lockfile of a package it does not sync", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "NoVersion", { name: "no-version" });
    const lockfile = writeLockfile(
      root,
      "NoVersion",
      lockfileFor("no-version", "12.0.9"),
    );
    const before = fs.readFileSync(lockfile, "utf8");

    const result = run(root, ["--check"]);

    expect(result.status).toBe(0);
    expect(fs.readFileSync(lockfile, "utf8")).toBe(before);
  });

  test("never reaches a lockfile under node_modules", () => {
    const root = makeWorkspace("13.0.2");
    const dir = path.join("Common", "node_modules", "lodash");
    writePackageJson(root, dir, { name: "lodash", version: "4.17.21" });
    const lockfile = writeLockfile(root, dir, lockfileFor("lodash", "4.17.21"));

    run(root);

    expect(readJson(lockfile).version).toBe("4.17.21");
  });

  test("does not reformat a lockfile npm did not write, says how to refresh it, and still counts it as drift", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "App", { name: "app", version: "12.0.9" });
    // Valid JSON, but on one line: rewriting it through JSON would reformat it.
    const lockfile = writeLockfile(
      root,
      "App",
      JSON.stringify(lockfileFor("app", "12.0.9")),
    );
    const before = fs.readFileSync(lockfile, "utf8");

    const result = run(root);

    // The pre-commit hook runs this on every commit, so it must not fail it.
    expect(result.status).toBe(0);
    expect(fs.readFileSync(lockfile, "utf8")).toBe(before);
    expect(result.stderr).toContain(
      `left alone: ${path.join("App", "package-lock.json")} (12.0.9)`,
    );
    expect(result.stderr).toContain("npm install --package-lock-only");

    const check = run(root, ["--check"]);

    expect(check.status).not.toBe(0);
    expect(check.stdout).toContain(
      `drift: ${path.join("App", "package-lock.json")} (12.0.9 -> 13.0.2)`,
    );
  });

  test("a lockfile that is not valid JSON does not stop the run", () => {
    const root = makeWorkspace("13.0.2");
    const pkg = writePackageJson(root, "App", {
      name: "app",
      version: "12.0.9",
    });
    writeLockfile(root, "App", "{ not json");

    const result = run(root);

    expect(result.status).toBe(0);
    expect(readJson(pkg).version).toBe("13.0.2");
  });
});

describe("--check, the release gate", () => {
  test("reports a lagging lockfile as drift, and does not write it", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "App", { name: "app", version: "13.0.2" });
    const lockfile = writeLockfile(root, "App", lockfileFor("app", "12.0.9"));
    const before = fs.readFileSync(lockfile, "utf8");

    const result = run(root, ["--check"]);

    expect(result.status).not.toBe(0);
    expect(result.stdout).toContain(
      `drift: ${path.join("App", "package-lock.json")} (12.0.9 -> 13.0.2)`,
    );
    expect(result.stderr).toContain("out of sync with VERSION (13.0.2)");
    expect(fs.readFileSync(lockfile, "utf8")).toBe(before);
  });

  test("exits non-zero and names the drift", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "Common", { name: "common", version: "12.0.9" });

    const result = run(root, ["--check"]);

    expect(result.status).not.toBe(0);
    expect(result.stdout).toContain("drift:");
    expect(result.stderr).toContain("out of sync with VERSION (13.0.2)");
  });

  test("tells the reader how to fix it", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "Common", { name: "common", version: "12.0.9" });

    const result = run(root, ["--check"]);

    expect(result.stderr).toContain("npm run sync-package-versions");
  });

  test("does not write — a check that repaired the drift would hide it", () => {
    const root = makeWorkspace("13.0.2");
    const file = writePackageJson(root, "Common", {
      name: "common",
      version: "12.0.9",
    });
    const before = fs.readFileSync(file, "utf8");

    run(root, ["--check"]);

    expect(fs.readFileSync(file, "utf8")).toBe(before);
  });

  test("exits zero when everything already matches", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "Common", { name: "common", version: "13.0.2" });
    writePackageJson(root, "App", { name: "app", version: "13.0.2" });

    const result = run(root, ["--check"]);

    expect(result.status).toBe(0);
  });

  test("a file it skips is not reported as drift", () => {
    const root = makeWorkspace("13.0.2");
    writePackageJson(root, "NoVersion", { name: "no-version" });
    writePackageJson(root, "Broken", "{ not json");

    const result = run(root, ["--check"]);

    expect(result.status).toBe(0);
  });
});

/*
 * The Rust workspaces (#14399): the server, the CLI, the Runner and the agent
 * say they are the version of their crates where APP_VERSION is not set, so
 * a release whose crates kept the last version said it was the last one.
 */
describe("the Rust workspaces", () => {
  function writeFile(root, relativePath, contents) {
    const file = path.join(root, relativePath);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, contents);
    return file;
  }

  const workspaceManifest = (version) => {
    return [
      "[workspace]",
      'members = ["crates/ou-config", "bins/oneuptime"]',
      "",
      "[workspace.package]",
      `version = "${version}"`,
      'edition = "2021"',
      "",
      "[workspace.dependencies]",
      // A registry dependency whose version reads like ours is never touched.
      `serde = { version = "${version}", features = ["derive"] }`,
      `ou-config = { version = "${version}", path = "crates/ou-config" }`,
      "",
    ].join("\n");
  };

  const crateManifest = (name, dependencyVersion) => {
    return [
      "[package]",
      `name = "${name}"`,
      "version.workspace = true",
      "",
      "[dependencies]",
      "ou-config.workspace = true",
      `ou-runtime = { version = "${dependencyVersion}", path = "../../crates/ou-runtime" }`,
      'tokio = "1"',
      "",
    ].join("\n");
  };

  const lockfile = (version) => {
    return [
      "# This file is automatically @generated by Cargo.",
      "version = 4",
      "",
      "[[package]]",
      'name = "oneuptime"',
      `version = "${version}"`,
      "dependencies = [",
      ' "ou-config",',
      "]",
      "",
      "[[package]]",
      'name = "ou-config"',
      `version = "${version}"`,
      "",
      "[[package]]",
      'name = "serde"',
      `version = "${version}"`,
      'source = "registry+https://github.com/rust-lang/crates.io-index"',
      'checksum = "fixture"',
      "",
    ].join("\n");
  };

  function rustWorkspace(root, version) {
    return {
      manifest: writeFile(root, "rust/Cargo.toml", workspaceManifest(version)),
      crate: writeFile(
        root,
        "rust/bins/oneuptime/Cargo.toml",
        crateManifest("oneuptime", version),
      ),
      lock: writeFile(root, "rust/Cargo.lock", lockfile(version)),
      eeManifest: writeFile(
        root,
        "ee/Rust/Cargo.toml",
        workspaceManifest(version),
      ),
      eeLock: writeFile(root, "ee/Rust/Cargo.lock", lockfile(version)),
    };
  }

  test("writes VERSION into the workspace's version, the versions crates name for each other, and the local crates of each Cargo.lock", () => {
    const root = makeWorkspace("18.8.0");
    const files = rustWorkspace(root, "18.7.0");

    const result = run(root);

    expect(result.status).toBe(0);
    expect(fs.readFileSync(files.manifest, "utf8")).toBe(
      workspaceManifest("18.7.0")
        .replace('version = "18.7.0"\nedition', 'version = "18.8.0"\nedition')
        .replace(
          'ou-config = { version = "18.7.0"',
          'ou-config = { version = "18.8.0"',
        ),
    );
    expect(fs.readFileSync(files.crate, "utf8")).toBe(
      crateManifest("oneuptime", "18.8.0"),
    );
    const lock = fs.readFileSync(files.lock, "utf8");
    expect(lock).toContain('name = "oneuptime"\nversion = "18.8.0"');
    expect(lock).toContain('name = "ou-config"\nversion = "18.8.0"');
    // A crate from a registry keeps its version.
    expect(lock).toContain('name = "serde"\nversion = "18.7.0"');
    expect(fs.readFileSync(files.eeManifest, "utf8")).toContain(
      '[workspace.package]\nversion = "18.8.0"',
    );
    expect(fs.readFileSync(files.eeLock, "utf8")).toContain(
      'name = "ou-config"\nversion = "18.8.0"',
    );
    expect(result.stdout).toContain(
      `sync: ${path.join("rust", "Cargo.toml")} (18.7.0 -> 18.8.0)`,
    );
    expect(result.stdout).toContain(
      `sync: ${path.join("ee", "Rust", "Cargo.lock")} (18.7.0 -> 18.8.0)`,
    );
  });

  test("--check reports a crate version behind VERSION as drift, and writes nothing", () => {
    const root = makeWorkspace("18.8.0");
    const files = rustWorkspace(root, "18.7.0");
    const before = fs.readFileSync(files.lock, "utf8");

    const result = run(root, ["--check"]);

    expect(result.status).not.toBe(0);
    expect(result.stdout).toContain(
      `drift: ${path.join("rust", "Cargo.lock")} (18.7.0 -> 18.8.0)`,
    );
    expect(result.stdout).toContain(
      `drift: ${path.join("rust", "bins", "oneuptime", "Cargo.toml")} (18.7.0 -> 18.8.0)`,
    );
    expect(result.stderr).toContain("out of sync with VERSION (18.8.0)");
    expect(fs.readFileSync(files.lock, "utf8")).toBe(before);
  });

  test("leaves workspaces already at VERSION byte-for-byte alone, and says so", () => {
    const root = makeWorkspace("18.8.0");
    const files = rustWorkspace(root, "18.8.0");
    const before = fs.readFileSync(files.manifest, "utf8");

    const result = run(root, ["--check"]);

    expect(result.status).toBe(0);
    expect(result.stdout).toContain("already at 18.8.0");
    expect(fs.readFileSync(files.manifest, "utf8")).toBe(before);
  });

  test("leaves a crate that stands in for a registry's at the version of the one it replaces", () => {
    const root = makeWorkspace("18.8.0");
    const files = rustWorkspace(root, "18.7.0");
    fs.appendFileSync(
      files.manifest,
      '\n[patch.crates-io]\nnative-tls = { path = "crates/native-tls" }\n',
    );
    fs.appendFileSync(
      files.lock,
      '\n[[package]]\nname = "native-tls"\nversion = "0.2.18"\n',
    );
    const replacement = writeFile(
      root,
      "rust/crates/native-tls/Cargo.toml",
      '[package]\nname = "native-tls"\nversion = "0.2.18"\n',
    );

    expect(run(root).status).toBe(0);

    const lock = fs.readFileSync(files.lock, "utf8");
    expect(lock).toContain('name = "native-tls"\nversion = "0.2.18"');
    expect(lock).toContain('name = "ou-config"\nversion = "18.8.0"');
    expect(fs.readFileSync(replacement, "utf8")).toContain("0.2.18");
    expect(run(root, ["--check"]).status).toBe(0);
  });

  test("never reaches into a build's target folder", () => {
    const root = makeWorkspace("18.8.0");
    rustWorkspace(root, "18.8.0");
    const built = writeFile(
      root,
      "rust/target/package/Cargo.toml",
      workspaceManifest("1.0.0"),
    );

    const result = run(root, ["--check"]);

    expect(result.status).toBe(0);
    expect(fs.readFileSync(built, "utf8")).toBe(workspaceManifest("1.0.0"));
  });
});

describe("an unusable VERSION file", () => {
  test("an empty VERSION is an error, not a sync to the empty string", () => {
    const root = makeWorkspace("13.0.2");
    fs.writeFileSync(path.join(root, "VERSION"), "   \n");
    const file = writePackageJson(root, "Common", {
      name: "common",
      version: "12.0.9",
    });

    const result = run(root);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("VERSION file is empty");
    expect(readJson(file).version).toBe("12.0.9");
  });
});

/*
 * .github/hooks/pre-commit runs the sync and stages what it rewrote, so the
 * commit that bumps VERSION carries every file --check will look at. Run here
 * for real, in a throwaway repository.
 */
describe("the pre-commit hook", () => {
  const REAL_HOOK_PATH = path.join(REPO_ROOT, ".github", "hooks", "pre-commit");

  // No inherited GIT_* state (a hook or rebase running these tests), and node
  // on PATH for the hook's own `node` call.
  function cleanEnv() {
    const env = { ...process.env, HUSKY: "" };
    for (const key of Object.keys(env)) {
      if (key.startsWith("GIT_")) {
        delete env[key];
      }
    }
    env.PATH = `${path.dirname(process.execPath)}${path.delimiter}${env.PATH || ""}`;
    return env;
  }

  function git(cwd, args) {
    return spawnSync(
      "git",
      [
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.com",
        "-c",
        "commit.gpgsign=false",
        ...args,
      ],
      { cwd, encoding: "utf8", env: cleanEnv() },
    );
  }

  test("stages the lockfiles a bump rewrote, but not one holding unstaged changes of its own", () => {
    const root = makeWorkspace("13.0.1");
    fs.mkdirSync(path.join(root, ".github", "hooks"), { recursive: true });
    fs.copyFileSync(
      REAL_HOOK_PATH,
      path.join(root, ".github", "hooks", "pre-commit"),
    );
    writePackageJson(root, "App", { name: "app", version: "13.0.1" });
    writeLockfile(root, "App", lockfileFor("app", "13.0.1"));
    writePackageJson(root, "Other", { name: "other", version: "13.0.1" });
    const otherLockfile = writeLockfile(
      root,
      "Other",
      lockfileFor("other", "13.0.1"),
    );
    expect(git(root, ["init", "-q"]).status).toBe(0);
    expect(git(root, ["add", "-A"]).status).toBe(0);
    expect(
      git(root, ["commit", "-q", "--no-verify", "-m", "fixture"]).status,
    ).toBe(0);

    // The bump, staged as a developer would.
    fs.writeFileSync(path.join(root, "VERSION"), "13.0.2\n");
    expect(git(root, ["add", "VERSION"]).status).toBe(0);
    // An npm install in Other that the developer has not chosen to commit.
    const installed = lockfileFor("other", "13.0.1");
    installed.packages["node_modules/unrelated"] = { version: "1.0.0" };
    writeLockfile(root, "Other", installed);

    const hook = spawnSync(
      "sh",
      [path.join(".github", "hooks", "pre-commit")],
      {
        cwd: root,
        encoding: "utf8",
        env: cleanEnv(),
      },
    );

    expect({ status: hook.status, stderr: hook.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(
      git(root, ["diff", "--cached", "--name-only"]).stdout.trim().split("\n"),
    ).toEqual([
      "App/package-lock.json",
      "App/package.json",
      "Other/package.json",
      "VERSION",
    ]);
    // Rewritten, with the developer's own change kept, and left to them.
    expect(readJson(otherLockfile).version).toBe("13.0.2");
    expect(readJson(otherLockfile).packages["node_modules/unrelated"]).toEqual({
      version: "1.0.0",
    });
  });

  // A repository at `version` that runs the real hook on every commit,
  // holding a committed package.json and package-lock.json per package.
  function hookedRepository(version, packages) {
    const root = makeWorkspace(version);
    const hook = path.join(root, ".github", "hooks", "pre-commit");
    fs.mkdirSync(path.dirname(hook), { recursive: true });
    fs.copyFileSync(REAL_HOOK_PATH, hook);
    fs.chmodSync(hook, 0o755);
    for (const name of packages) {
      writePackageJson(root, name, { name: name.toLowerCase(), version });
      writeLockfile(root, name, lockfileFor(name.toLowerCase(), version));
    }
    expect(git(root, ["init", "-q"]).status).toBe(0);
    expect(
      git(root, ["config", "core.hooksPath", ".github/hooks"]).status,
    ).toBe(0);
    expect(git(root, ["add", "-A"]).status).toBe(0);
    expect(
      git(root, ["commit", "-q", "--no-verify", "-m", "fixture"]).status,
    ).toBe(0);
    return root;
  }

  // What the last commit holds, as `git show --name-status` lists it.
  function committed(root) {
    return git(root, ["show", "--name-status", "--format=", "HEAD"])
      .stdout.trim()
      .split("\n");
  }

  // What is left in the working tree, unstaged, as `git status` lists it.
  function leftUnstaged(root) {
    return git(root, ["status", "--porcelain"])
      .stdout.split("\n")
      .filter(Boolean)
      .sort();
  }

  /*
   * Unstaged edits in package.json files that the version sync did not touch
   * must stay unstaged (#9049), while any package.json whose content the sync
   * rewrote (for instance on a VERSION bump) is still staged.
   */
  describe("with unstaged package.json edits", () => {
    test("leaves an unstaged package.json edit unstaged when VERSION is unchanged", () => {
      const root = hookedRepository("13.0.1", ["App", "Other"]);
      writePackageJson(root, "Other", {
        name: "other",
        version: "13.0.1",
        scripts: { start: "node index.js" },
      });
      fs.writeFileSync(path.join(root, "notes.txt"), "unrelated\n");
      expect(git(root, ["add", "notes.txt"]).status).toBe(0);

      const commit = git(root, ["commit", "-q", "-m", "notes"]);

      expect([commit.status, commit.stderr]).toEqual([0, expect.any(String)]);
      expect(committed(root)).toEqual(["A\tnotes.txt"]);
      expect(leftUnstaged(root)).toEqual([" M Other/package.json"]);
      expect(
        readJson(path.join(root, "Other", "package.json")).scripts,
      ).toEqual({ start: "node index.js" });
    });

    test("leaves an unstaged hunk unstaged when another package.json change is staged and VERSION is unchanged", () => {
      const root = hookedRepository("13.0.1", ["App"]);
      writePackageJson(root, "App", {
        name: "app",
        version: "13.0.1",
        scripts: { build: "tsc" },
      });
      expect(git(root, ["add", "App/package.json"]).status).toBe(0);
      writePackageJson(root, "App", {
        name: "app",
        version: "13.0.1",
        scripts: { build: "tsc", start: "node index.js" },
      });

      const commit = git(root, ["commit", "-q", "-m", "add build script"]);

      expect([commit.status, commit.stderr]).toEqual([0, expect.any(String)]);
      expect(committed(root)).toEqual(["M\tApp/package.json"]);
      expect(leftUnstaged(root)).toEqual([" M App/package.json"]);
      const committedManifest = JSON.parse(
        git(root, ["show", "HEAD:App/package.json"]).stdout,
      );
      expect(committedManifest.scripts).toEqual({ build: "tsc" });
      expect(readJson(path.join(root, "App", "package.json")).scripts).toEqual({
        build: "tsc",
        start: "node index.js",
      });
    });

    test("still stages every package.json that a VERSION bump rewrites", () => {
      const root = hookedRepository("13.0.1", ["App", "Other"]);
      writePackageJson(root, "Other", {
        name: "other",
        version: "13.0.1",
        scripts: { start: "node index.js" },
      });
      fs.writeFileSync(path.join(root, "VERSION"), "13.0.2\n");
      expect(git(root, ["add", "VERSION"]).status).toBe(0);

      const commit = git(root, ["commit", "-q", "-m", "13.0.2"]);

      expect([commit.status, commit.stderr]).toEqual([0, expect.any(String)]);
      expect(committed(root)).toEqual([
        "M\tApp/package-lock.json",
        "M\tApp/package.json",
        "M\tOther/package-lock.json",
        "M\tOther/package.json",
        "M\tVERSION",
      ]);
      expect(readJson(path.join(root, "App", "package.json")).version).toBe(
        "13.0.2",
      );
      expect(readJson(path.join(root, "Other", "package.json")).version).toBe(
        "13.0.2",
      );
      expect(leftUnstaged(root)).toEqual([]);
    });
  });

  // A bump carries the crates' version too (#14399), and nobody's own Cargo.toml edit.
  test("stages the Cargo.toml and Cargo.lock a bump rewrote, but not one holding unstaged changes of its own", () => {
    const root = hookedRepository("13.0.1", ["App"]);
    const manifest = (version, extra) => {
      return `[workspace]\nmembers = []\n\n[workspace.package]\nversion = "${version}"\n${extra || ""}`;
    };
    const lock = (version) => {
      return `version = 4\n\n[[package]]\nname = "ou-config"\nversion = "${version}"\n`;
    };
    fs.mkdirSync(path.join(root, "rust"), { recursive: true });
    fs.mkdirSync(path.join(root, "ee", "Rust"), { recursive: true });
    fs.writeFileSync(path.join(root, "rust", "Cargo.toml"), manifest("13.0.1"));
    fs.writeFileSync(path.join(root, "rust", "Cargo.lock"), lock("13.0.1"));
    fs.writeFileSync(
      path.join(root, "ee", "Rust", "Cargo.toml"),
      manifest("13.0.1"),
    );
    expect(git(root, ["add", "-A"]).status).toBe(0);
    expect(
      git(root, ["commit", "-q", "--no-verify", "-m", "rust"]).status,
    ).toBe(0);

    // An edit of ee/Rust/Cargo.toml the developer has not chosen to commit.
    fs.writeFileSync(
      path.join(root, "ee", "Rust", "Cargo.toml"),
      manifest("13.0.1", 'edition = "2021"\n'),
    );
    fs.writeFileSync(path.join(root, "VERSION"), "13.0.2\n");
    expect(git(root, ["add", "VERSION"]).status).toBe(0);

    const commit = git(root, ["commit", "-q", "-m", "13.0.2"]);

    expect([commit.status, commit.stderr]).toEqual([0, expect.any(String)]);
    expect(committed(root)).toEqual([
      "M\tApp/package-lock.json",
      "M\tApp/package.json",
      "M\tVERSION",
      "M\trust/Cargo.lock",
      "M\trust/Cargo.toml",
    ]);
    // Rewritten, with the developer's own change kept, and left to them.
    expect(
      fs.readFileSync(path.join(root, "ee", "Rust", "Cargo.toml"), "utf8"),
    ).toBe(manifest("13.0.2", 'edition = "2021"\n'));
    expect(leftUnstaged(root)).toEqual([" M ee/Rust/Cargo.toml"]);
  });

  /*
   * A package missing from the working tree when someone commits: ee/ moved
   * aside to run the tests as CI does, say. `git diff --name-only` lists a
   * deleted file too, and the hook staged the deletion of ee/package.json
   * into a commit about something else entirely (#7686). A deletion is the
   * committer's to stage, never the hook's.
   */
  describe("with a package's files deleted from the working tree", () => {
    test.each([
      ["its package.json", ["Ee/package.json"]],
      ["its package-lock.json", ["Ee/package-lock.json"]],
      [
        "both, the package moved aside",
        ["Ee/package-lock.json", "Ee/package.json"],
      ],
    ])(
      "%s: a commit of an unrelated file holds that file alone",
      (_deletedWhat, deleted) => {
        const root = hookedRepository("13.0.1", ["App", "Ee"]);
        for (const file of deleted) {
          fs.rmSync(path.join(root, file));
        }
        fs.writeFileSync(path.join(root, "notes.txt"), "unrelated\n");
        expect(git(root, ["add", "notes.txt"]).status).toBe(0);

        const commit = git(root, ["commit", "-q", "-m", "notes"]);

        expect([commit.status, commit.stderr]).toEqual([0, expect.any(String)]);
        expect(committed(root)).toEqual(["A\tnotes.txt"]);
        // Each deletion is still there, for the committer to decide on.
        expect(leftUnstaged(root)).toEqual(
          deleted.map((file) => {
            return ` D ${file}`;
          }),
        );
      },
    );

    test("a version bump stages what the sync rewrote, and still not the deletion", () => {
      const root = hookedRepository("13.0.1", ["App", "Ee"]);
      fs.rmSync(path.join(root, "Ee"), { recursive: true });
      fs.writeFileSync(path.join(root, "VERSION"), "13.0.2\n");
      expect(git(root, ["add", "VERSION"]).status).toBe(0);

      const commit = git(root, ["commit", "-q", "-m", "13.0.2"]);

      expect([commit.status, commit.stderr]).toEqual([0, expect.any(String)]);
      expect(committed(root)).toEqual([
        "M\tApp/package-lock.json",
        "M\tApp/package.json",
        "M\tVERSION",
      ]);
      expect(readJson(path.join(root, "App", "package.json")).version).toBe(
        "13.0.2",
      );
      expect(leftUnstaged(root)).toEqual([
        " D Ee/package-lock.json",
        " D Ee/package.json",
      ]);
    });
  });
});

describe("this repository", () => {
  test("every internal package.json, and its lockfile, already matches VERSION", () => {
    /*
     * The same assertion release.yml makes, run on every PR rather than only
     * at release time — a bump that missed a package.json or a lockfile
     * should fail here, where it is cheap to fix, not on the release branch.
     */
    const result = spawnSync(process.execPath, [REAL_SCRIPT_PATH, "--check"], {
      encoding: "utf8",
      cwd: REPO_ROOT,
    });

    expect(result.stdout + result.stderr).toContain("already at");
    expect(result.status).toBe(0);
  });
});

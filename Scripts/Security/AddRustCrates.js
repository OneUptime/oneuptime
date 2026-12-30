"use strict";

/**
 * Adds the Rust crates compiled into OneUptime's own programs to an image's
 * CycloneDX SBOM.
 *
 * The server, the Enterprise server, the probe, the Runner, the ingress, the
 * SIP voice gateway and the agents ship stripped Rust binaries built without
 * cargo-auditable, so syft sees no crates in them. Without this, neither the
 * Vulnerability gate, nor the release scan, nor the nightly Vulnerability
 * Re-scan would see a vulnerability in any crate those binaries carry.
 *
 * rust/Cargo.lock (and ee/Rust/Cargo.lock for app-enterprise) records every
 * locked crate, its exact version, its dependency edges and its SHA-256
 * checksum. For each Rust image, this script walks the lockfile graph from
 * the workspace package(s) that image builds and adds every reachable external
 * crate as a CycloneDX library component with a `pkg:cargo/...` PURL and
 * Syft's `rust-crate` metadata so Grype matches RustSec and GHSA advisories
 * against it.
 *
 *   node Scripts/Security/AddRustCrates.js <image> <CycloneDX SBOM>
 *
 * <image> is the image's name in the release, such as probe or
 * app-enterprise. The SBOM of an image with no Rust binary is left as it is.
 */

const fs = require("fs");
const path = require("path");

const RUST_LOCKFILE = "rust/Cargo.lock";
const EE_LOCKFILE = "ee/Rust/Cargo.lock";
const REPO_ROOT = path.resolve(__dirname, "..", "..");

const BUNDLED_REF_PREFIX = "pkg:cargo/";
const BUNDLED_REF_SUFFIX = "?bundled=oneuptime";

/*
 * Every product image that builds a binary from rust/ or ee/Rust/, the
 * lockfile that resolves its crates, and the root workspace package(s) built
 * into that image. Tests/Ops/RustCrateSboms.test.js holds this table to every
 * Dockerfile of PRODUCT_IMAGES that runs `cargo build`.
 */
const IMAGES = Object.freeze({
  app: Object.freeze({
    lockfile: RUST_LOCKFILE,
    roots: Object.freeze(["oneuptime"]),
  }),
  "app-enterprise": Object.freeze({
    lockfile: EE_LOCKFILE,
    roots: Object.freeze(["oneuptime-enterprise"]),
  }),
  nginx: Object.freeze({
    lockfile: RUST_LOCKFILE,
    roots: Object.freeze(["oneuptime-ingress"]),
  }),
  probe: Object.freeze({
    lockfile: RUST_LOCKFILE,
    roots: Object.freeze(["oneuptime"]),
  }),
  runner: Object.freeze({
    lockfile: RUST_LOCKFILE,
    roots: Object.freeze(["oneuptime-runner"]),
  }),
  "sip-voice-gateway": Object.freeze({
    lockfile: RUST_LOCKFILE,
    roots: Object.freeze(["oneuptime-sip-voice-gateway"]),
  }),
  agent: Object.freeze({
    lockfile: RUST_LOCKFILE,
    roots: Object.freeze(["oneuptime-agent"]),
  }),
  "resource-ai-agent": Object.freeze({
    lockfile: RUST_LOCKFILE,
    roots: Object.freeze(["oneuptime-agent"]),
  }),
});

const FIELD_PATTERN = /^([a-z_]+)\s*=\s*"([^"]*)"$/;
const DEP_ENTRY_PATTERN = /"([^" ]+)(?: ([^" ]+))?(?: \(([^")]+)\))?"/g;
const SHA256_PATTERN = /^[0-9a-f]{64}$/i;

function compareText(left, right) {
  if (left < right) {
    return -1;
  }
  return left > right ? 1 : 0;
}

function parseDepEntries(text, target) {
  DEP_ENTRY_PATTERN.lastIndex = 0;
  let match = DEP_ENTRY_PATTERN.exec(text);
  while (match !== null) {
    target.push({
      name: match[1],
      version: match[2] || "",
      source: match[3] || "",
    });
    match = DEP_ENTRY_PATTERN.exec(text);
  }
}

/*
 * Parses every `[[package]]` stanza of a Cargo.lock (v3 or v4), preserving
 * line numbers so callers can link straight to a crate's pinned version.
 */
function parseCargoLock(lock) {
  const lines = String(lock || "").split(/\r?\n/);
  const packages = [];
  let current = null;
  let inDependencies = false;

  for (let index = 0; index < lines.length; index += 1) {
    const trimmed = lines[index].trim();
    const lineNumber = index + 1;

    if (trimmed === "[[package]]") {
      current = {
        name: "",
        nameLine: 0,
        version: "",
        versionLine: 0,
        source: "",
        checksum: "",
        dependencies: [],
      };
      packages.push(current);
      inDependencies = false;
      continue;
    }

    if (!current) {
      continue;
    }

    if (inDependencies) {
      parseDepEntries(trimmed, current.dependencies);
      if (trimmed.includes("]")) {
        inDependencies = false;
      }
      continue;
    }

    if (trimmed.startsWith("[") && !trimmed.startsWith("[[package]]")) {
      current = null;
      continue;
    }

    if (/^dependencies\s*=\s*\[/.test(trimmed)) {
      const rest = trimmed.slice(trimmed.indexOf("[") + 1);
      parseDepEntries(rest, current.dependencies);
      if (!rest.includes("]")) {
        inDependencies = true;
      }
      continue;
    }

    const field = FIELD_PATTERN.exec(trimmed);
    if (!field) {
      continue;
    }
    const [, key, value] = field;
    if (key === "name") {
      current.name = value;
      current.nameLine = lineNumber;
    } else if (key === "version") {
      current.version = value;
      current.versionLine = lineNumber;
    } else if (key === "source") {
      current.source = value;
    } else if (key === "checksum") {
      current.checksum = value;
    }
  }

  return packages.filter((pkg) => {
    return pkg.name !== "" && pkg.version !== "";
  });
}

function packageKey(pkg) {
  return `${pkg.name}\u0000${pkg.version}\u0000${pkg.source}`;
}

/*
 * All external crates (those with a `source`, never workspace crates) in
 * `packages` reachable from `roots` through Cargo.lock's `dependencies`.
 */
function reachableCrates(packages, roots, lockfile = RUST_LOCKFILE) {
  const byName = new Map();
  for (const pkg of packages) {
    if (!byName.has(pkg.name)) {
      byName.set(pkg.name, []);
    }
    byName.get(pkg.name).push(pkg);
  }

  const visited = new Map();
  const stack = [];

  for (const rootName of roots) {
    const candidates = byName.get(rootName) || [];
    if (candidates.length === 0) {
      throw new Error(
        `${lockfile} does not contain workspace package "${rootName}".`,
      );
    }
    for (const candidate of candidates) {
      const key = packageKey(candidate);
      if (!visited.has(key)) {
        visited.set(key, candidate);
        stack.push(candidate);
      }
    }
  }

  while (stack.length > 0) {
    const current = stack.pop();
    for (const dep of current.dependencies) {
      const candidates = (byName.get(dep.name) || []).filter((candidate) => {
        if (dep.version && candidate.version !== dep.version) {
          return false;
        }
        if (dep.source && candidate.source !== dep.source) {
          return false;
        }
        return true;
      });
      for (const candidate of candidates) {
        const key = packageKey(candidate);
        if (!visited.has(key)) {
          visited.set(key, candidate);
          stack.push(candidate);
        }
      }
    }
  }

  const external = [...visited.values()]
    .filter((pkg) => {
      return pkg.source !== "";
    })
    .sort((left, right) => {
      return (
        compareText(left.name, right.name) ||
        compareText(left.version, right.version) ||
        compareText(left.source, right.source)
      );
    });

  if (external.length === 0) {
    throw new Error(
      `${lockfile} resolved no external crates for ${roots.join(", ")}.`,
    );
  }

  return external;
}

/*
 * The Cargo.lock line(s) pinning a crate (optionally filtered to specific
 * installed versions), for vulnerability reports and nightly issues.
 */
function findCrateInLock(lock, crateName, versions = []) {
  const wanted = new Set(versions.filter(Boolean));
  const matches = parseCargoLock(lock).filter((pkg) => {
    return pkg.name === crateName && pkg.source !== "";
  });
  const narrowed =
    wanted.size > 0
      ? matches.filter((pkg) => {
          return wanted.has(pkg.version);
        })
      : matches;
  const chosen = narrowed.length > 0 ? narrowed : matches;

  return chosen.map((pkg) => {
    return {
      line: pkg.versionLine,
      version: pkg.version,
      text: `${pkg.name}, version = "${pkg.version}"`,
    };
  });
}

function purlOf(name, version) {
  return `pkg:cargo/${encodeURIComponent(name)}@${encodeURIComponent(version)}`;
}

function isBundledRustCrate(component) {
  const ref = String((component && component["bom-ref"]) || "");
  return ref.startsWith(BUNDLED_REF_PREFIX) && ref.endsWith(BUNDLED_REF_SUFFIX);
}

function componentOf(pkg, lockfile) {
  const purl = purlOf(pkg.name, pkg.version);
  const component = {
    "bom-ref": `${purl}${BUNDLED_REF_SUFFIX}`,
    type: "library",
    name: pkg.name,
    version: pkg.version,
    purl,
    properties: [
      { name: "syft:package:type", value: "rust-crate" },
      { name: "syft:package:language", value: "rust" },
      { name: "syft:location:0:path", value: lockfile },
    ],
  };
  if (SHA256_PATTERN.test(pkg.checksum)) {
    component.hashes = [{ alg: "SHA-256", content: pkg.checksum }];
  }
  return component;
}

/*
 * The SBOM with every external Rust crate the image's binaries link, once
 * however often it is added. Leaves crates syft already discovered untouched.
 */
function withRustCrates(sbom, image, lock) {
  const spec = IMAGES[image];
  if (!spec) {
    return sbom;
  }

  const packages = parseCargoLock(lock);
  const crates = reachableCrates(packages, spec.roots, spec.lockfile);
  const others = (sbom.components || []).filter((other) => {
    return !isBundledRustCrate(other);
  });
  const seenPurls = new Set(
    others
      .map((other) => {
        return other && other.purl;
      })
      .filter(Boolean),
  );

  const added = [];
  for (const pkg of crates) {
    const component = componentOf(pkg, spec.lockfile);
    if (seenPurls.has(component.purl)) {
      continue;
    }
    seenPurls.add(component.purl);
    added.push(component);
  }

  return { ...sbom, components: [...others, ...added] };
}

function main(args, { root = REPO_ROOT } = {}) {
  const [image, file] = args;
  if (args.length !== 2) {
    console.error(
      "Usage: node Scripts/Security/AddRustCrates.js <image> <CycloneDX SBOM>",
    );
    return 2;
  }
  const spec = IMAGES[image];
  if (!spec) {
    return 0;
  }
  const sbom = JSON.parse(fs.readFileSync(file, "utf8"));
  const lock = fs.readFileSync(path.join(root, spec.lockfile), "utf8");
  fs.writeFileSync(file, JSON.stringify(withRustCrates(sbom, image, lock)));
  return 0;
}

module.exports = {
  EE_LOCKFILE,
  IMAGES,
  RUST_LOCKFILE,
  componentOf,
  findCrateInLock,
  main,
  parseCargoLock,
  purlOf,
  reachableCrates,
  withRustCrates,
};

if (require.main === module) {
  process.exitCode = main(process.argv.slice(2));
}

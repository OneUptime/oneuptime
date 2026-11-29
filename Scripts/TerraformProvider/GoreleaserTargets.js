#!/usr/bin/env node
"use strict";

/*
 * Shared GoReleaser target-matrix helper for sharded Terraform provider builds.
 *
 * Reads the `goos`, `goarch`, and `ignore` lists from the generated
 * `.goreleaser.yml`, renders a per-shard `.goreleaser.shard.yml` by adding
 * non-shard pairs to `ignore:` (preserving every build flag, archive template,
 * mod_timestamp and mtime verbatim), verifies a collected directory of prebuilt
 * target zips against `.goreleaser.yml`, and writes GoReleaser-compatible
 * SHA256SUMS.
 *
 * Zero external dependencies so it runs in both sparse CI checkouts and
 * Tests/Ops/Utils/ProviderPublishWorld.js without npm install.
 */

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");

function unquote(value) {
  const trimmed = value.trim();
  if (
    (trimmed.startsWith('"') && trimmed.endsWith('"')) ||
    (trimmed.startsWith("'") && trimmed.endsWith("'"))
  ) {
    return trimmed.slice(1, -1);
  }
  return trimmed;
}

/**
 * Extracts the active (goos, goarch) build targets from `.goreleaser.yml`.
 * @param {string} yamlText
 * @returns {Array<string>} sorted `<goos>_<goarch>` strings
 */
function parseTargetsFromConfig(yamlText) {
  const lines = yamlText.split(/\r?\n/);
  const goos = [];
  const goarch = [];
  const ignored = new Set();

  let section = null;
  let pendingIgnore = null;

  const flushIgnore = () => {
    if (pendingIgnore && pendingIgnore.goos && pendingIgnore.goarch) {
      ignored.add(`${pendingIgnore.goos}_${pendingIgnore.goarch}`);
    }
    pendingIgnore = null;
  };

  for (const rawLine of lines) {
    const line = rawLine.replace(/#.*$/, "");
    if (!line.trim()) {
      continue;
    }

    // Top-level key (column 0) ends the builds section once we leave `builds:`.
    if (/^[a-zA-Z0-9_-]+:/.test(line)) {
      flushIgnore();
      section = line.startsWith("builds:") ? "builds" : null;
      continue;
    }

    if (section === null) {
      continue;
    }

    const keyMatch = /^(\s+)(goos|goarch|ignore):\s*$/.exec(line);
    if (keyMatch && keyMatch[1].length <= 6) {
      flushIgnore();
      section = keyMatch[2];
      continue;
    }

    // Any other sibling key under builds[0] ends goos/goarch/ignore.
    const otherKey = /^(\s+)[a-zA-Z0-9_-]+:/.exec(line);
    if (otherKey && otherKey[1].length <= 4 && section !== "builds") {
      flushIgnore();
      section = "builds";
      continue;
    }

    if (section === "goos") {
      const item = /^\s+-\s+(.+)$/.exec(line);
      if (item) {
        goos.push(unquote(item[1]));
      }
    } else if (section === "goarch") {
      const item = /^\s+-\s+(.+)$/.exec(line);
      if (item) {
        goarch.push(unquote(item[1]));
      }
    } else if (section === "ignore") {
      const dashField = /^\s+-\s+(goos|goarch):\s*(.+)$/.exec(line);
      if (dashField) {
        flushIgnore();
        pendingIgnore = { [dashField[1]]: unquote(dashField[2]) };
        continue;
      }
      const field = /^\s+(goos|goarch):\s*(.+)$/.exec(line);
      if (field && pendingIgnore) {
        pendingIgnore[field[1]] = unquote(field[2]);
      }
    }
  }
  flushIgnore();

  if (goos.length === 0 || goarch.length === 0) {
    throw new Error(
      "Could not parse goos/goarch build matrix from .goreleaser.yml",
    );
  }

  const targets = [];
  for (const osName of goos) {
    for (const archName of goarch) {
      const key = `${osName}_${archName}`;
      if (!ignored.has(key)) {
        targets.push(key);
      }
    }
  }
  return targets.sort();
}

/**
 * Produces a `.goreleaser.shard.yml` from `.goreleaser.yml` that builds ONLY
 * `wantedTargets` by adding all other matrix pairs to `builds[0].ignore:`.
 * @param {string} yamlText
 * @param {Array<string>} wantedTargets
 * @returns {string}
 */
function renderShardConfig(yamlText, wantedTargets) {
  const allTargets = parseTargetsFromConfig(yamlText);
  const allSet = new Set(allTargets);
  const wanted = Array.from(
    new Set(
      wantedTargets
        .map((t) => {
          return t.trim();
        })
        .filter(Boolean),
    ),
  );

  if (wanted.length === 0) {
    throw new Error("At least one target must be requested for a build shard");
  }

  const unknown = wanted.filter((target) => {
    return !allSet.has(target);
  });
  if (unknown.length > 0) {
    throw new Error(
      `Unknown target(s) not in .goreleaser.yml: ${unknown.join(", ")}`,
    );
  }

  const wantedSet = new Set(wanted);
  const extraIgnores = allTargets.filter((target) => {
    return !wantedSet.has(target);
  });

  if (extraIgnores.length === 0) {
    return yamlText;
  }

  const lines = yamlText.split(/\r?\n/);
  const ignoreHeaderIdx = lines.findIndex((line) => {
    return /^    ignore:\s*$/.test(line);
  });
  const goarchHeaderIdx = lines.findIndex((line) => {
    return /^    goarch:\s*$/.test(line);
  });

  const ignoreBlockLines = extraIgnores.flatMap((target) => {
    const [osName, archName] = target.split("_");
    return [`      - goos: ${osName}`, `        goarch: "${archName}"`];
  });

  if (ignoreHeaderIdx !== -1) {
    let insertAt = ignoreHeaderIdx + 1;
    while (
      insertAt < lines.length &&
      (/^\s{6,}/.test(lines[insertAt]) || lines[insertAt].trim() === "")
    ) {
      insertAt++;
    }
    lines.splice(insertAt, 0, ...ignoreBlockLines);
  } else if (goarchHeaderIdx !== -1) {
    let insertAt = goarchHeaderIdx + 1;
    while (
      insertAt < lines.length &&
      (/^\s{6,}/.test(lines[insertAt]) || lines[insertAt].trim() === "")
    ) {
      insertAt++;
    }
    lines.splice(insertAt, 0, "    ignore:", ...ignoreBlockLines);
  } else {
    throw new Error("Could not locate ignore: or goarch: in .goreleaser.yml");
  }

  return `${lines.join("\n")}\n`;
}

/**
 * Verifies that `zipsDir` contains the exact non-empty zip archive for every
 * target declared in `.goreleaser.yml` and no unexpected zips.
 * @param {string} configPath
 * @param {string} zipsDir
 * @param {string} providerName
 * @param {string} version
 * @returns {{ expected: Array<string>, missing: Array<string>, extra: Array<string>, empty: Array<string> }}
 */
function verifyPrebuiltZips(configPath, zipsDir, providerName, version) {
  const targets = parseTargetsFromConfig(fs.readFileSync(configPath, "utf8"));
  const expected = targets
    .map((target) => {
      return `terraform-provider-${providerName}_${version}_${target}.zip`;
    })
    .sort();
  const expectedSet = new Set(expected);

  const actualZips = fs
    .readdirSync(zipsDir)
    .filter((entry) => {
      return entry.endsWith(".zip");
    })
    .sort();
  const actualSet = new Set(actualZips);

  const missing = expected.filter((name) => {
    return !actualSet.has(name);
  });
  const extra = actualZips.filter((name) => {
    return !expectedSet.has(name);
  });
  const empty = actualZips.filter((name) => {
    return (
      expectedSet.has(name) &&
      fs.statSync(path.join(zipsDir, name)).size === 0
    );
  });

  return { expected, missing, extra, empty };
}

/**
 * Computes SHA-256 checksums for every `.zip` and `*_manifest.json` in
 * `distDir` and writes `terraform-provider-<providerName>_<version>_SHA256SUMS`.
 * @param {string} distDir
 * @param {string} providerName
 * @param {string} version
 * @returns {string} path to the written SHA256SUMS file
 */
function writeSha256Sums(distDir, providerName, version) {
  const manifestName = `terraform-provider-${providerName}_${version}_manifest.json`;
  const files = fs
    .readdirSync(distDir)
    .filter((name) => {
      return name.endsWith(".zip") || name === manifestName;
    })
    .sort();

  if (files.length === 0) {
    throw new Error(`No release files found in ${distDir} to checksum`);
  }

  const lines = files.map((name) => {
    const hash = crypto
      .createHash("sha256")
      .update(fs.readFileSync(path.join(distDir, name)))
      .digest("hex");
    return `${hash}  ${name}`;
  });

  const sumsPath = path.join(
    distDir,
    `terraform-provider-${providerName}_${version}_SHA256SUMS`,
  );
  fs.writeFileSync(sumsPath, `${lines.join("\n")}\n`, "utf8");
  return sumsPath;
}

function main(argv) {
  const [command, ...rest] = argv;
  if (command === "list") {
    const [configPath] = rest;
    if (!configPath) {
      throw new Error("Usage: GoreleaserTargets.js list <goreleaser.yml>");
    }
    for (const target of parseTargetsFromConfig(
      fs.readFileSync(configPath, "utf8"),
    )) {
      process.stdout.write(`${target}\n`);
    }
    return;
  }

  if (command === "shard-config") {
    const [configPath, targetsCsv, outPath] = rest;
    if (!configPath || !targetsCsv || !outPath) {
      throw new Error(
        "Usage: GoreleaserTargets.js shard-config <goreleaser.yml> <targets-csv> <out.yml>",
      );
    }
    const rendered = renderShardConfig(
      fs.readFileSync(configPath, "utf8"),
      targetsCsv.split(","),
    );
    fs.writeFileSync(outPath, rendered, "utf8");
    return;
  }

  if (command === "verify-zips") {
    const [configPath, zipsDir, providerName, version] = rest;
    if (!configPath || !zipsDir || !providerName || !version) {
      throw new Error(
        "Usage: GoreleaserTargets.js verify-zips <goreleaser.yml> <zips-dir> <provider-name> <version>",
      );
    }
    const result = verifyPrebuiltZips(
      configPath,
      zipsDir,
      providerName,
      version,
    );
    const problems = [];
    for (const name of result.missing) {
      problems.push(`missing expected archive ${name}`);
    }
    for (const name of result.extra) {
      problems.push(`unexpected archive ${name}`);
    }
    for (const name of result.empty) {
      problems.push(`archive ${name} is empty`);
    }
    if (problems.length > 0) {
      for (const problem of problems) {
        process.stderr.write(`${problem}\n`);
      }
      process.exit(1);
    }
    process.stdout.write(
      `Verified ${result.expected.length} prebuilt archives in ${zipsDir}\n`,
    );
    return;
  }

  if (command === "checksums") {
    const [distDir, providerName, version] = rest;
    if (!distDir || !providerName || !version) {
      throw new Error(
        "Usage: GoreleaserTargets.js checksums <dist-dir> <provider-name> <version>",
      );
    }
    const sumsPath = writeSha256Sums(distDir, providerName, version);
    process.stdout.write(`${sumsPath}\n`);
    return;
  }

  throw new Error(
    `Unknown command '${command || ""}'. Expected: list, shard-config, verify-zips, checksums`,
  );
}

if (require.main === module) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exit(1);
  }
}

module.exports = {
  parseTargetsFromConfig,
  renderShardConfig,
  verifyPrebuiltZips,
  writeSha256Sums,
};

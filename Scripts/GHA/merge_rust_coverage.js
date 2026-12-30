#!/usr/bin/env node
"use strict";

/**
 * How many lines of each crate the Rust tests ran.
 *
 *   node Scripts/GHA/merge_rust_coverage.js <directory>
 *
 * Rust Test (.github/workflows/rust.yml) runs the tests in parts, each on a
 * runner of its own, and each part writes <part>.lcov.gz: the lines of code in
 * its programs and how often its tests ran them. A crate's lines are run by the
 * tests of the crates built on it too, so a line counts as run when the tests of
 * any part ran it. Prints a Markdown table, for the summary of the run.
 */

const fs = require("fs");
const path = require("path");
const zlib = require("zlib");

/*
 * Adds the lines of one part to `files`: for each source file, whether each of
 * its lines was run.
 */
function addPart(files, lcov) {
  let lines = null;
  for (const record of lcov.split("\n")) {
    if (record.startsWith("SF:")) {
      const file = record.slice("SF:".length);
      if (!files.has(file)) {
        files.set(file, new Map());
      }
      lines = files.get(file);
    } else if (record.startsWith("DA:")) {
      const [line, count] = record.slice("DA:".length).split(",");
      lines.set(line, Boolean(lines.get(line)) || Number(count) > 0);
    }
  }
}

// The crate a source file belongs to: ou-app for .../rust/crates/ou-app/src/lib.rs.
function crateOf(file) {
  const found = /\/rust\/(?:crates|bins)\/([^/]+)\//.exec(file);
  return found ? found[1] : "other files";
}

function percent(ran, all) {
  return all === 0 ? "-" : `${((100 * ran) / all).toFixed(1)}%`;
}

// The table: the crates with the most lines nobody ran first.
function table(files) {
  const crates = new Map();
  const total = { ran: 0, all: 0 };
  for (const [file, lines] of files) {
    const crate = crateOf(file);
    if (!crates.has(crate)) {
      crates.set(crate, { ran: 0, all: 0 });
    }
    for (const count of [crates.get(crate), total]) {
      count.all += lines.size;
      count.ran += [...lines.values()].filter(Boolean).length;
    }
  }
  const row = (name, count) => {
    return `| ${name} | ${count.all} | ${count.all - count.ran} | ${percent(count.ran, count.all)} |`;
  };
  return [
    "| Crate | Lines | Not run | Run |",
    "|---|---:|---:|---:|",
    ...[...crates]
      .sort(([, a], [, b]) => {
        return b.all - b.ran - (a.all - a.ran);
      })
      .map(([name, count]) => {
        return row(name, count);
      }),
    row("**All**", total),
  ].join("\n");
}

function main(directory) {
  const parts = fs.existsSync(directory)
    ? fs
        .readdirSync(directory)
        .filter((name) => {
          return name.endsWith(".lcov.gz");
        })
        .sort()
    : [];
  if (parts.length === 0) {
    process.stdout.write(
      "No part of the tests came to writing its coverage.\n",
    );
    return;
  }
  const files = new Map();
  for (const part of parts) {
    addPart(
      files,
      zlib.gunzipSync(fs.readFileSync(path.join(directory, part))).toString(),
    );
  }
  const names = parts.map((part) => {
    return part.replace(/\.lcov\.gz$/, "");
  });
  process.stdout.write(
    `### Lines the Rust tests ran\n\nThe tests of: ${names.join(", ")}.\n\n${table(files)}\n`,
  );
}

module.exports = { addPart, crateOf, table };

if (require.main === module) {
  main(process.argv[2] || ".");
}

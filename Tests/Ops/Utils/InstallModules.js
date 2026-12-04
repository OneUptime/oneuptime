"use strict";

/**
 * The Scripts/Install modules a set of install steps require besides one
 * another: what a throwaway copy of the repository's layout needs beside the
 * steps for npm start to run in it. Read from each file's
 * `require("./<name>")`, and from theirs in turn, so a step that starts
 * requiring another module, as npm run doctor did LogLevel.js and
 * MigrationProgress.js, needs no test changed.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const INSTALL_DIRECTORY = path.join(REPO_ROOT, "Scripts", "Install");

// `require("./Name")` or `require("./Name.js")`, as the install scripts write it.
const RELATIVE_REQUIRE = /require\(\s*["']\.\/([\w.-]+?)(?:\.js)?["']\s*\)/g;

/**
 * `files`: the steps, as names or paths of Scripts/Install files. Returns the
 * names of the modules they require, directly or not, that are not among
 * them, in order of name.
 */
function installModulesRequiredBy(files) {
  const steps = new Set(
    files.map((file) => {
      return path.basename(file);
    }),
  );
  const seen = new Set();
  const pending = Array.from(steps);

  while (pending.length > 0) {
    const file = pending.pop();
    const full = path.join(INSTALL_DIRECTORY, file);

    if (seen.has(file) || !file.endsWith(".js") || !fs.existsSync(full)) {
      continue;
    }

    seen.add(file);

    for (const match of fs
      .readFileSync(full, "utf8")
      .matchAll(RELATIVE_REQUIRE)) {
      pending.push(`${match[1]}.js`);
    }
  }

  return Array.from(seen)
    .filter((file) => {
      return !steps.has(file);
    })
    .sort();
}

module.exports = { installModulesRequiredBy };

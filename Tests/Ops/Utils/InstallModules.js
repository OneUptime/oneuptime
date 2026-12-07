"use strict";

/**
 * The Scripts/Install modules a set of install steps require besides one
 * another: what a throwaway copy of the repository's layout needs beside the
 * steps for npm start to run in it. Read from each file's
 * `require("./<name>")`, and from theirs in turn, so a step that starts
 * requiring another module, as npm run doctor did LogLevel.js and
 * MigrationProgress.js, needs no test changed. A module of the repository
 * outside Scripts/Install that a step requires by its path, such as the
 * gateway's packages/Nginx/HostCertificate.js, which OwnCertificate.js shares
 * (#12971), is named by its path from Scripts/Install, and copyInstallModule
 * copies it to the same place in the copy.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const INSTALL_DIRECTORY = path.join(REPO_ROOT, "Scripts", "Install");

// `require("./Name")` or `require("./Name.js")`, as the install scripts write it.
const RELATIVE_REQUIRE = /require\(\s*["']\.\/([\w.-]+?)(?:\.js)?["']\s*\)/g;
// `require("../../packages/Nginx/HostCertificate")`: a module of the repository outside Scripts/Install.
const REPOSITORY_REQUIRE =
  /require\(\s*["'](\.\.\/\.\.\/packages\/[\w./-]+?)(?:\.js)?["']\s*\)/g;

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

    const text = fs.readFileSync(full, "utf8");
    // Where the file is, from Scripts/Install: "." for its own modules.
    const folder = path.dirname(file);

    for (const match of text.matchAll(RELATIVE_REQUIRE)) {
      pending.push(path.join(folder, `${match[1]}.js`));
    }

    for (const match of text.matchAll(REPOSITORY_REQUIRE)) {
      pending.push(path.join(folder, `${match[1]}.js`));
    }
  }

  return Array.from(seen)
    .filter((file) => {
      return !steps.has(file);
    })
    .sort();
}

/**
 * Copies one module installModulesRequiredBy names into the throwaway copy of
 * the repository's layout at `directory`, making its folder: one outside
 * Scripts/Install lands where it is in the repository.
 */
function copyInstallModule(directory, file) {
  const target = path.join(directory, "Scripts", "Install", file);

  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.copyFileSync(path.join(INSTALL_DIRECTORY, file), target);
}

/**
 * For a throwaway copy that holds Scripts/Install whole, as a release's
 * files that npm run update and npm run rollback check out: copies the
 * modules outside Scripts/Install that the install scripts require, such as
 * packages/Nginx/HostCertificate.js (#12971), to where they are in the
 * repository.
 */
function copyModulesOutsideInstall(directory) {
  for (const file of installModulesRequiredBy(
    fs.readdirSync(INSTALL_DIRECTORY),
  )) {
    copyInstallModule(directory, file);
  }
}

module.exports = {
  installModulesRequiredBy,
  copyInstallModule,
  copyModulesOutsideInstall,
};

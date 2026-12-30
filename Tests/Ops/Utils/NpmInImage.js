"use strict";

/**
 * What a built image holds of npm: npm, npx and corepack wherever they are,
 * as commands or as packages, npm's cache and its settings. An image that
 * starts no npm ships none (#22070): scanners report the advisories of every
 * package npm brings. The Dockerfiles are held to it by
 * ContainerImageHardening.test.js; this looks in the image itself, whatever
 * put a file there.
 *
 * Needs Docker and the image.
 */

const { spawnSync } = require("child_process");

const NAMES = [
  "npm",
  "npx",
  "corepack",
  "npm-cli.js",
  "npx-cli.js",
  ".npm",
  ".npmrc",
  "npmrc",
];

// Every one of those files and folders of an image, by path: [] when none.
function npmIn(image) {
  const named = NAMES.flatMap((name, index) => {
    return index === 0 ? ["-name", name] : ["-o", "-name", name];
  });
  const result = spawnSync(
    "docker",
    [
      "run",
      "--rm",
      "--network",
      "none",
      // Root, so no folder is closed to the search.
      "--user",
      "0:0",
      "--entrypoint",
      "find",
      image,
      "/",
      "-xdev",
      "(",
      ...named,
      ")",
      "-print",
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );

  if (result.status !== 0) {
    throw new Error(`Could not search ${image}: ${result.stderr}`);
  }

  return result.stdout.split("\n").filter(Boolean).sort();
}

module.exports = { npmIn };

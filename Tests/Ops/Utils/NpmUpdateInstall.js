"use strict";

/**
 * What a suite that runs `npm run update` itself needs around it: a folder
 * with the install steps, the environment npm runs in, and a docker that
 * records its calls (NpmUpdate.test.js, UpdateFetch.test.js).
 */

const fs = require("fs");
const path = require("path");
const { gitEnvironment } = require("./DockerfileTemplate");
const { copyModulesOutsideInstall } = require("./InstallModules");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const INSTALL_DIR = path.join(REPO_ROOT, "Scripts", "Install");

// The install steps, a package.json and stubs on PATH, in a folder of its own.
function scratchInstall(directory, scripts) {
  fs.cpSync(INSTALL_DIR, path.join(directory, "Scripts", "Install"), {
    recursive: true,
  });
  // And what they require from outside it, as a release's files hold it.
  copyModulesOutsideInstall(directory);
  fs.writeFileSync(
    path.join(directory, "package.json"),
    JSON.stringify({
      name: "npm-update-wiring",
      version: "1.0.0",
      private: true,
      scripts: scripts,
    }),
  );
}

// The environment npm runs in, with the stubs in `bin` first on PATH.
function npmEnvironment(bin, extra) {
  const env = {};

  for (const [key, value] of Object.entries(gitEnvironment())) {
    if (!key.toLowerCase().startsWith("npm_")) {
      env[key] = value;
    }
  }

  env.PATH = `${bin}${path.delimiter}${process.env.PATH}`;
  env.npm_config_update_notifier = "false";

  return Object.assign(env, extra || {});
}

/*
 * What npm run update's last step asks Docker, with no image of an earlier
 * release to remove (OldImages.js, #12845): the images the compose files
 * name, the ones the containers use, and OneUptime's own.
 */
const OLD_IMAGES_CALLS = [
  "docker compose config --format json",
  "docker ps --all --quiet --no-trunc",
  "docker image ls --no-trunc --filter reference=oneuptime/* --format {{.ID}}",
];

/*
 * A docker that records its calls in $ONEUPTIME_TEST_CALLS, and runs an app
 * container of release $ONEUPTIME_TEST_RUNNING.
 */
function fakeDocker(bin) {
  fs.mkdirSync(bin, { recursive: true });
  fs.writeFileSync(
    path.join(bin, "docker"),
    [
      "#!/bin/sh",
      'echo "docker $*" >> "$ONEUPTIME_TEST_CALLS"',
      'case "$*" in',
      '  "compose ps --all --quiet app") echo 0123456789ab ;;',
      `  "inspect 0123456789ab") echo '[{"State":{"Running":true},"Config":{"Env":["APP_VERSION='"$ONEUPTIME_TEST_RUNNING"'"],"Labels":{}}}]' ;;`,
      '  "compose run "*) echo oneuptime-database:created ;;',
      `  "compose config --format json") echo '{"services":{}}' ;;`,
      "esac",
      "exit 0",
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
}

module.exports = {
  OLD_IMAGES_CALLS,
  scratchInstall,
  npmEnvironment,
  fakeDocker,
};

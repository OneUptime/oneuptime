"use strict";

/**
 * The root scripts a developer runs on the machine itself reach the stack's
 * PostgreSQL where docker-compose.yml and the dev stack publish it:
 * DATABASE_PUBLISHED_PORT, 5400 unless config.env moves it.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);

describe("no root script reaches PostgreSQL on a port of its own", () => {
  test("every 5400 in package.json's scripts is DATABASE_PUBLISHED_PORT's default", () => {
    for (const [name, script] of Object.entries(ROOT_PACKAGE.scripts)) {
      const ports = script.split("5400").length - 1;
      const defaults =
        script.split("${DATABASE_PUBLISHED_PORT:-5400}").length - 1;

      expect({ name, ports }).toEqual({ name, ports: defaults });
    }
  });
});

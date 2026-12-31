"use strict";

/**
 * Every package that has tests has them run by a workflow.
 *
 * packages/BrowserRunner's 34 test files, which drive a real Chromium and a
 * real Firefox, were run by the workflow of the Node.js probe they came from.
 * It went away with that probe (#14322), and for two weeks nothing ran them.
 * Tests that never run never fail, so nobody noticed (#22166).
 *
 * A package is a package.json with a `test` script and test files of its own.
 * Its tests are run when a step of a workflow runs that script, all of it: in
 * the package's folder, through another npm script, or in a container that
 * works in the checkout (Utils/CiScripts.js). A step may leave files out by
 * name when another one of the workflow runs these: packages/BrowserRunner's
 * tests that trace a browser need what the image's own rules deny it. The
 * workflow has to do so on a pull request that changes the package: on every
 * one, or for paths that name the package's whole folder.
 */

const { execFileSync } = require("child_process");
const path = require("path");

const {
  ciSteps,
  reachedFrom,
  readScripts,
  runsOf,
} = require("./Utils/CiScripts");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const PACKAGE = /(^|\/)package\.json$/;
const TEST_FILE = /\.(test|spec)\.[cm]?[jt]sx?$/;

// An npm command that hands the script more than a shard: the files to run.
const SOME_OF_THEM = / -- (?!--shard=)/;
// One that leaves files out by name, and one that runs files by name.
const ALL_BUT = / -- --testPathIgnorePatterns=(['"]?)([\w|]+)\1$/;
const ONLY = / -- (\w+(?: \w+)*)$/;

/*
 * The packages whose `test` script no workflow runs on a pull request, and
 * what runs it instead.
 */
const RUN_ELSEWHERE = {
  // `test` is the whole live suite, the command of the e2e image: Test Release
  // and Release start it against a running OneUptime. The suites that need
  // none are scripts of their own (E2ESuitesRunInCi.test.js).
  "packages/E2E": "the e2e image, against a running OneUptime",
};

// The packages with a `test` script and test files, each file being the nearest package.json's.
function packagesWithTests() {
  const files = execFileSync(
    "git",
    ["ls-files", "--cached", "--others", "--exclude-standard"],
    { cwd: REPO_ROOT, encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
  ).split("\n");
  const folders = files
    .filter((file) => {
      return PACKAGE.test(file);
    })
    .map((file) => {
      return file.replace(PACKAGE, "");
    })
    .sort((a, b) => {
      return b.length - a.length;
    });
  const withTestFiles = new Set(
    files
      .filter((file) => {
        return TEST_FILE.test(file);
      })
      .map((file) => {
        return folders.find((folder) => {
          return folder === "" || file.startsWith(`${folder}/`);
        });
      }),
  );

  return folders
    .filter((folder) => {
      return withTestFiles.has(folder) && readScripts(folder).test;
    })
    .sort();
}

// Whether a workflow with these triggers runs for every pull request that changes the folder.
function runsForChangesIn(folder, triggers) {
  if (!("pull_request" in triggers)) {
    return false;
  }
  const { paths } = triggers.pull_request || {};
  return (
    !paths ||
    paths.some((pattern) => {
      return (
        pattern.endsWith("/**") && `${folder}/`.startsWith(pattern.slice(0, -2))
      );
    })
  );
}

// Whether a command runs all of the script's files, with what the other steps of its workflow run of those it leaves out.
function runsAll({ command, directory, script }, triggers, steps) {
  if (!SOME_OF_THEM.test(command)) {
    return true;
  }
  const [, , leftOut] = ALL_BUT.exec(command) || [];
  if (!leftOut) {
    return false;
  }

  const runByName = steps
    .filter((step) => {
      return step.triggers === triggers;
    })
    .flatMap((step) => {
      return step.runs.scripts;
    })
    .filter((other) => {
      return other.directory === directory && other.script === script;
    })
    .flatMap((other) => {
      const [, names = ""] = ONLY.exec(other.command) || [];
      return names.split(" ");
    });

  return leftOut.split("|").every((name) => {
    return runByName.includes(name);
  });
}

// The packages whose tests the steps run on a pull request that changes the package.
function testedBy(steps, scriptsOf = readScripts) {
  const tested = steps.flatMap(({ triggers, runs }) => {
    return runs.scripts
      .filter((run) => {
        return runsAll(run, triggers, steps);
      })
      .flatMap((script) => {
        return reachedFrom(script, scriptsOf);
      })
      .filter(({ directory, script }) => {
        return script === "test" && runsForChangesIn(directory, triggers);
      })
      .map(({ directory }) => {
        return directory;
      });
  });

  return new Set(tested);
}

describe("the tests of every package", () => {
  test("are run by a workflow on a pull request that changes the package", () => {
    const packages = packagesWithTests();
    const tested = testedBy(ciSteps());

    // The largest one, and two whose tests run in a container.
    expect(packages).toEqual(
      expect.arrayContaining([
        "packages/BrowserRunner",
        "packages/Common",
        "packages/Nginx",
      ]),
    );
    expect(
      packages.filter((folder) => {
        return !tested.has(folder);
      }),
    ).toEqual(Object.keys(RUN_ELSEWHERE));
  });

  test.each([
    ["npm test", { pull_request: null }, true],
    ["npm run test -- --shard=1/2", { pull_request: null }, true],
    ["npm run all", { pull_request: null }, true],
    ["npm run test -- One.test.ts", { pull_request: null }, false],
    [
      "npm run test -- --testPathIgnorePatterns='One|Two' && npm run test -- One Two",
      { pull_request: null },
      true,
    ],
    [
      "npm run test -- --testPathIgnorePatterns='One|Two' && npm run test -- One",
      { pull_request: null },
      false,
    ],
    [
      "npm run test -- --testPathIgnorePatterns='One|Two'",
      { pull_request: null },
      false,
    ],
    ["npm run compile", { pull_request: null }, false],
    ["npm test", { schedule: [], workflow_dispatch: null }, false],
    ["npm test", { pull_request: { paths: ["packages/A/**"] } }, true],
    ["npm test", { pull_request: { paths: ["packages/**"] } }, true],
    ["npm test", { pull_request: { paths: ["packages/A/src/**"] } }, false],
    ["npm test", { pull_request: { paths: ["packages/A2/**"] } }, false],
  ])("%s with %j runs those of its package: %s", (command, triggers, runs) => {
    const steps = [{ triggers, runs: runsOf(command, "packages/A") }];
    const tested = testedBy(steps, () => {
      return { test: "jest", all: "npm run test", compile: "tsc" };
    });

    expect([...tested]).toEqual(runs ? ["packages/A"] : []);
  });
});

"use strict";

/**
 * No jest run CI starts passes --detectOpenHandles.
 *
 * The flag is jest's tool for finding the handle that keeps a run from
 * exiting. Jest's documentation says it "has a significant performance
 * penalty and should only be used for debugging", and it never turns a pass
 * into a fail. To do its job it installs an async hook for the whole run that
 * keeps an error with a 100-frame stack (about 22 KB of text) for every async
 * resource a test file's code creates, until that resource is destroyed.
 *
 * Home's `npm run test` passed it, and from #5402 (2026-10-29) every Tests
 * run on master died in test-home with "JavaScript heap out of memory". On a
 * runner jest's transform cache starts empty, so each module a test file
 * imports is compiled and written to the cache, and jest writes each file
 * with write-file-atomic, which loads signal-exit for the write: about 18
 * process.on(signal) listeners, each a new SIGNALWRAP handle, removed again
 * after the write. A removed handle is only destroyed once the event loop
 * turns, and a test file's imports load synchronously. DemoPage.test.ts
 * imports Home's sitemap, and through it all of Common's server code: about
 * 3,150 modules, 6,300 cache files, and 114,343 SIGNALWRAP stacks held at
 * once - 2.5 GB of the 3.9 GB heap the snapshot taken at the limit showed.
 * With a warm cache nothing is written, which is why it passed on a laptop.
 *
 * The flag also made jest run in band, one process for every test file.
 * Without it Home's suite runs on jest's worker pool, as App's and Common's
 * do (see test.common.yaml): in band, a test file that loads Common's server
 * code stays in memory after it ends, and on an empty cache the live heap
 * stepped up about 900 MB with each such file, to 3.4 GB of the 4 GB limit;
 * on three workers, as on a 4-vCPU runner, the most a worker held was
 * 2.3 GB. Probe's and Runner's suites keep running in band, now through
 * --runInBand. Debug scripts may keep the flag for chasing a leak.
 *
 * This suite holds every jest run a workflow starts - the npm scripts it
 * runs, in the directory it runs them in, the scripts those run, and jest
 * commands written out in a step - to leaving the flag out, and pins that it
 * finds the test runs CI depends on, so it cannot pass by reading nothing.
 */

const {
  ciSteps,
  reachedFrom,
  readScripts,
  runsOf,
} = require("./Utils/CiScripts");

const FLAG = "--detectOpenHandles";

// Test runs CI depends on: "<package directory> <script>".
const KNOWN_CI_TEST_RUNS = ["packages/App test", "packages/Common test"];

/*
 * Every jest run the workflows start, each with where it comes from: the
 * npm scripts steps run (and what those reach), and jest command lines
 * written in steps.
 */
function ciJestRuns(scriptsOf = readScripts) {
  const scriptRuns = [];
  const commandRuns = [];

  for (const { where, runs } of ciSteps()) {
    for (const run of runs.scripts) {
      scriptRuns.push({ where, run, reached: reachedFrom(run, scriptsOf) });
    }
    for (const jest of runs.jest) {
      commandRuns.push({ where, ...jest });
    }
  }

  return { scriptRuns, commandRuns };
}

describe("reading what a workflow step runs", () => {
  test("a cd before npm moves the script into that package", () => {
    expect(runsOf("cd packages/Home && npm run test", "").scripts).toEqual([
      { directory: "packages/Home", script: "test", command: "npm run test" },
    ]);
  });

  test("a step's directory, extra arguments after --, and npm test", () => {
    expect(
      runsOf("rm -rf build && npm run test -- --shard=1/2", "packages/Common")
        .scripts,
    ).toEqual([
      {
        directory: "packages/Common",
        script: "test",
        command: "npm run test -- --shard=1/2",
      },
    ]);
    expect(runsOf("npm test", "packages/MobileApp").scripts[0].script).toBe(
      "test",
    );
  });

  test("cd after cd, and a cd back up, as the shell would", () => {
    expect(
      runsOf(
        "cd packages && cd App && npm run x\ncd ../.. && npm run y",
        "",
      ).scripts.map((run) => {
        return `${run.directory || "."} ${run.script}`;
      }),
    ).toEqual(["packages/App x", ". y"]);
  });

  test("a script after a cd it cannot follow is unresolved, not guessed", () => {
    const runs = runsOf('cd "$RUNNER_TEMP" && npm run test', "packages/App");
    expect(runs.scripts).toEqual([]);
    expect(runs.unresolved).toEqual(["npm run test"]);
    expect(runsOf('npm run "$suite"', "packages/E2E").unresolved).toEqual([
      'npm run "$suite"',
    ]);
  });

  test("jest written out in a step, folded or continued, with env and a fallback", () => {
    expect(
      runsOf(
        "node --max-old-space-size=4096 node_modules/.bin/jest --runInBand \\\n  Tests/X.test.ts --forceExit",
        "packages/App",
      ).jest,
    ).toEqual([
      {
        directory: "packages/App",
        command:
          "node --max-old-space-size=4096 node_modules/.bin/jest --runInBand Tests/X.test.ts --forceExit",
      },
    ]);
    expect(
      runsOf("CI=true npx jest Tests || (bash dump.sh; exit 1)", "").jest,
    ).toHaveLength(1);
    expect(runsOf("docker compose run --rm e2e npm run x", "").scripts).toEqual(
      [],
    );
  });

  test("a container that works in the checkout mounted into it runs that folder's scripts, and one with files of its own runs none", () => {
    const works = (volume, workdir) => {
      return runsOf(
        `docker run --rm --user root --volume "${volume}" --workdir ${workdir} --env CI=true image:tag npm run test -- Some.test.ts`,
        "",
      ).scripts;
    };

    expect(works("$PWD:/repo:ro", "/repo/packages/Nginx")).toEqual([
      {
        directory: "packages/Nginx",
        script: "test",
        command: "npm run test -- Some.test.ts",
      },
    ]);
    expect(works("$PWD:/repo:ro", "/usr/src/app")).toEqual([]);
    expect(works("/tmp/kept:/repo", "/repo/packages/Nginx")).toEqual([]);
  });

  test("a script's pre- and post- scripts and the scripts it runs are reached", () => {
    const packages = {
      "packages/A": {
        pretest: "rm -rf build",
        test: "npm run unit && cd ../B && npm run b",
        unit: `jest ${FLAG}`,
      },
      "packages/B": { b: "node node_modules/.bin/jest --forceExit" },
    };
    const reached = reachedFrom(
      { directory: "packages/A", script: "test" },
      (directory) => {
        return packages[directory] || null;
      },
    );
    expect(
      reached.map((entry) => {
        return `${entry.directory} ${entry.script}: ${entry.text}`;
      }),
    ).toEqual([
      "packages/A pretest: rm -rf build",
      "packages/A test: npm run unit && cd ../B && npm run b",
      `packages/A unit: jest ${FLAG}`,
      "packages/B b: node node_modules/.bin/jest --forceExit",
    ]);
  });
});

describe("the jest runs CI starts", () => {
  const { scriptRuns, commandRuns } = ciJestRuns();

  test("include the test runs CI depends on", () => {
    const found = new Set(
      scriptRuns.map(({ run }) => {
        return `${run.directory} ${run.script}`;
      }),
    );
    expect(
      KNOWN_CI_TEST_RUNS.filter((run) => {
        return !found.has(run);
      }),
    ).toEqual([]);
    expect(commandRuns.length).toBeGreaterThan(0);
  });

  test(`none passes ${FLAG}`, () => {
    const offending = [];
    for (const { where, run, reached } of scriptRuns) {
      if (run.command.includes(FLAG)) {
        offending.push(`${where}: ${run.command}`);
      }
      for (const entry of reached) {
        if (entry.text.includes(FLAG)) {
          offending.push(
            `${where}: ${entry.directory}/package.json "${entry.script}": ${entry.text}`,
          );
        }
      }
    }
    for (const { where, command } of commandRuns) {
      if (command.includes(FLAG)) {
        offending.push(`${where}: ${command}`);
      }
    }
    expect([...new Set(offending)]).toEqual([]);
  });
});

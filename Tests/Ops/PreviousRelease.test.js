"use strict";

/**
 * The release before keeps working on the schema a release leaves (#12888).
 *
 * During a Helm rollout the release before serves on the new schema until its
 * pods are replaced, and after a rollback it runs there until a backup is
 * restored. Tests/Ops/SchemaMigrationContracts holds each new migration to
 * that; release.yml's test-previous-release-on-new-schema proves it for the
 * release as a whole, on one database:
 *
 *   1. the release before on a new database, and its own smoke specs;
 *   2. this release on that database, whose app runs its migrations;
 *   3. the release before's services again, on this release's schema and
 *      datastores, and the same specs.
 *
 * Scripts/Release/PreviousRelease.js names the release before: the newest
 * release tag below the version. This suite holds that script, the job's
 * shape, and the job's own steps, run with bash against a stand-in git and
 * docker where they would reach GitHub or a stack.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
  releasesOf,
  previousRelease,
  run,
} = require("../../Scripts/Release/PreviousRelease");
const { needsOf } = require("./Utils/ReleaseWorkflow");
const { stackImages, imageName } = require("./Utils/E2eStack");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RELEASE = ".github/workflows/release.yml";
const JOB = "test-previous-release-on-new-schema";

const jobs = yaml.load(
  fs.readFileSync(path.join(REPO_ROOT, RELEASE), "utf8"),
).jobs;
const job = jobs[JOB];

// What `git ls-remote --tags --refs origin` prints.
const LS_REMOTE = [
  "1111111111111111111111111111111111111111\trefs/tags/18.2.1",
  "2222222222222222222222222222222222222222\trefs/tags/18.3.0",
  "3333333333333333333333333333333333333333\trefs/tags/18.10.0",
  "4444444444444444444444444444444444444444\trefs/tags/v18.9.0",
  "5555555555555555555555555555555555555555\trefs/tags/18.4.0-rc1",
  "6666666666666666666666666666666666666666\trefs/tags/release",
  "7777777777777777777777777777777777777777\trefs/tags/9.9.8",
  "",
].join("\n");

function stepNamed(name) {
  const step = job.steps.find((candidate) => {
    return candidate.name === name;
  });
  if (!step) {
    throw new Error(`${JOB} has no step "${name}"`);
  }
  return step;
}

// The step's script with the read-version outputs of release 9.9.9.
function scriptOf(step) {
  return step.run.replace(
    /\$\{\{\s*needs\.read-version\.outputs\.(major_minor|major|minor|patch)\s*\}\}/g,
    (_match, output) => {
      return { major_minor: "9.9.9", major: "9", minor: "9", patch: "9" }[
        output
      ];
    },
  );
}

function writeExecutable(file, text) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text, { mode: 0o755 });
}

/*
 * Runs a step's script with bash in `cwd`, with the job's env, GITHUB_ENV and
 * GITHUB_OUTPUT files of its own in `outDir`, `env` on top, and `bin` first on
 * the PATH.
 */
function runStep(step, { cwd, bin, env, outDir }) {
  const files = fs.mkdtempSync(path.join(outDir, "github-"));
  const githubEnv = path.join(files, "env");
  const githubOutput = path.join(files, "output");
  fs.writeFileSync(githubEnv, "");
  fs.writeFileSync(githubOutput, "");

  const result = spawnSync("bash", ["--norc", "-c", scriptOf(step)], {
    cwd,
    encoding: "utf8",
    env: {
      ...job.env,
      PATH: `${bin}${path.delimiter}${path.dirname(process.execPath)}${path.delimiter}${process.env.PATH}`,
      HOME: process.env.HOME || os.tmpdir(),
      GITHUB_ENV: githubEnv,
      GITHUB_OUTPUT: githubOutput,
      ...env,
    },
  });

  return {
    status: result.status,
    output: `${result.stdout}${result.stderr}`,
    githubEnv: fs.readFileSync(githubEnv, "utf8"),
    githubOutput: fs.readFileSync(githubOutput, "utf8"),
  };
}

describe("Scripts/Release/PreviousRelease.js", () => {
  test("reads the release versions of the tags, and nothing else", () => {
    expect(releasesOf(LS_REMOTE)).toEqual([
      "18.2.1",
      "18.3.0",
      "18.10.0",
      "9.9.8",
    ]);
    expect(releasesOf("")).toEqual([]);
  });

  test("names the newest release below the version, by number", () => {
    const releases = releasesOf(LS_REMOTE);

    expect(previousRelease("18.4.0", releases)).toBe("18.3.0");
    expect(previousRelease("18.3.0", releases)).toBe("18.2.1");
    // 18.10.0 is newer than 18.9.x, which a string compare would not say.
    expect(previousRelease("18.11.0", releases)).toBe("18.10.0");
    expect(previousRelease("19.0.0", releases)).toBe("18.10.0");
    expect(previousRelease("9.9.8", releases)).toBeNull();
    expect(previousRelease("18.4", releases)).toBeNull();
  });

  describe("run", () => {
    function runWith(argv, listTags) {
      const written = { out: "", err: "" };
      const calls = [];
      const status = run(argv, {
        listTags: (remote) => {
          calls.push(remote);
          return listTags(remote);
        },
        out: {
          write: (text) => {
            written.out += text;
          },
        },
        err: {
          write: (text) => {
            written.err += text;
          },
        },
      });
      return { status, calls, ...written };
    }

    test("prints the release before, from origin's tags", () => {
      const result = runWith(["18.4.0"], () => {
        return LS_REMOTE;
      });

      expect(result).toEqual({
        status: 0,
        calls: ["origin"],
        out: "18.3.0\n",
        err: "",
      });
    });

    test("reads another remote's tags when told to, on either side of the version", () => {
      const listTags = () => {
        return LS_REMOTE;
      };

      expect(
        runWith(["--remote", "upstream", "18.4.0"], listTags),
      ).toMatchObject({ status: 0, calls: ["upstream"], out: "18.3.0\n" });
      expect(
        runWith(["18.4.0", "--remote", "upstream"], listTags),
      ).toMatchObject({ status: 0, calls: ["upstream"], out: "18.3.0\n" });
    });

    test("fails on a version that is no release, and reads no tag", () => {
      for (const argv of [[], ["18.4"], ["v18.4.0"], ["18.4.0", "--remote"]]) {
        const result = runWith(argv, () => {
          return LS_REMOTE;
        });

        expect(result.status).toBe(64);
        expect(result.out).toBe("");
        expect(result.err).toMatch(/^Usage: /);
        expect(result.calls).toEqual([]);
      }
    });

    test("fails, printing nothing to read as a version, when the tags cannot be read or none is older", () => {
      const unreadable = runWith(["18.4.0"], () => {
        throw new Error("could not resolve host: github.com");
      });

      expect(unreadable.status).toBe(1);
      expect(unreadable.out).toBe("");
      expect(unreadable.err).toBe(
        "Could not read the release tags: could not resolve host: github.com\n",
      );

      const none = runWith(["9.9.8"], () => {
        return LS_REMOTE;
      });

      expect(none.status).toBe(1);
      expect(none.out).toBe("");
      expect(none.err).toBe("origin has no release tag below 9.9.8.\n");
    });
  });
});

describe(`${RELEASE}: ${JOB}`, () => {
  test("exists, and push-release-tags waits for it", () => {
    expect(job).toBeDefined();
    expect(needsOf(jobs["push-release-tags"])).toContain(JOB);
  });

  // As the e2e jobs: only publishing waits for `release`.
  test("runs for any branch, reads the repository and nothing more, and has a timeout", () => {
    expect(job.if).toBeUndefined();
    expect(job.permissions).toEqual({ contents: "read" });
    expect(Number.isInteger(job["timeout-minutes"])).toBe(true);
  });

  test("waits for the builds of exactly the images this release's stack boots, and read-version", () => {
    const builds = stackImages([
      "docker-compose.yml",
      "packages/E2E/docker-compose.e2e-clickhouse.yml",
    ]).map((image) => {
      return `${imageName(image)}-docker-image-build`;
    });

    expect(builds.length).toBeGreaterThan(3);
    expect([...needsOf(job)].sort()).toEqual(
      [...builds, "read-version"].sort(),
    );
  });

  test("runs the three steps in order: the release before, this release, the release before again", () => {
    const where = (step) => {
      return step["working-directory"] || ".";
    };
    const order = [
      ["previous-release", /docker compose [^\n]*\bup --remove-orphans -d\b/],
      [
        "previous-release",
        /-f packages\/E2E\/docker-compose\.e2e\.yml run --rm e2e\b/,
      ],
      [".", /docker compose [^\n]*\bup --remove-orphans -d\b/],
      [".", /docker compose -f docker-compose\.yml stop\b/],
      [
        "previous-release",
        /docker compose -f docker-compose\.yml up -d --no-deps\b/,
      ],
      [
        "previous-release",
        /-f packages\/E2E\/docker-compose\.e2e\.yml run --rm e2e\b/,
      ],
    ];
    const found = order.map(([folder, command]) => {
      return job.steps.findIndex((step) => {
        return where(step) === folder && command.test(step.run || "");
      });
    });
    const second = job.steps.findIndex((step, index) => {
      return index > found[1] && order[5][1].test(step.run || "");
    });

    found[5] = second;
    expect(
      found.every((index) => {
        return index > -1;
      }),
    ).toBe(true);
    expect(
      [...found].sort((left, right) => {
        return left - right;
      }),
    ).toEqual(found);
  });

  test("never removes a volume: each step runs on the database the one before left", () => {
    for (const step of job.steps) {
      const script = step.run || "";

      expect(script).not.toMatch(/\bdown\b[^\n]*(?:\s-v\b|--volumes)/);
      expect(script).not.toMatch(/\brm\b[^\n]*\s-\w*v\w*\b/);
      expect(script).not.toMatch(/\bvolume (?:rm|prune)\b/);
      expect(script).not.toMatch(/\bsystem prune\b/);
    }
  });

  test("runs the release before's specs from its own e2e image, on chromium, the same ones both times", () => {
    const runs = job.steps.filter((step) => {
      return /docker-compose\.e2e\.yml run --rm e2e/.test(step.run || "");
    });

    expect(runs).toHaveLength(2);
    for (const step of runs) {
      expect(step["working-directory"]).toBe("previous-release");
      expect(step.run).toContain(
        'read -r -a SPECS <<< "${PREVIOUS_RELEASE_SPECS}"',
      );
      expect(step.run).toMatch(
        /npx playwright test --project=chromium --global-timeout=\d+ "\$\{SPECS\[@\]\}"/,
      );
    }
  });

  test("names smoke specs this release has", () => {
    const specs = job.env.SMOKE_SPECS.split(/\s+/).filter(Boolean);

    expect(specs.length).toBeGreaterThan(5);
    for (const spec of specs) {
      expect({
        spec,
        exists: fs.existsSync(path.join(REPO_ROOT, "packages", "E2E", spec)),
      }).toEqual({ spec, exists: true });
    }
  });

  describe("its steps, as bash runs them", () => {
    let workDir = "";
    let bin = "";

    beforeAll(() => {
      workDir = fs.mkdtempSync(path.join(os.tmpdir(), "previous-release-"));
      bin = path.join(workDir, "bin");
      /*
       * git answers ls-remote with LS_REMOTE, or fails when FAKE_GIT_FAILS
       * is set. docker appends each call to $FAKE_DOCKER_LOG, lists the
       * services of a stack, and answers a psql count with $FAKE_MIGRATIONS.
       */
      writeExecutable(
        path.join(bin, "git"),
        [
          "#!/usr/bin/env bash",
          'if [ -n "${FAKE_GIT_FAILS:-}" ]; then echo "fatal: unable to access" >&2; exit 128; fi',
          `printf '%s' '${LS_REMOTE}'`,
          "",
        ].join("\n"),
      );
      writeExecutable(
        path.join(bin, "docker"),
        [
          "#!/usr/bin/env bash",
          'printf "%s\\n" "$*" >> "$FAKE_DOCKER_LOG"',
          'case " $* " in',
          '  *" config --services "*) printf "%s\\n" valkey clickhouse postgres app probe-1 global-runner ingress ;;',
          '  *" exec -T postgres "*) printf "%s\\n" "${FAKE_MIGRATIONS}" ;;',
          "esac",
          "",
        ].join("\n"),
      );
    });

    afterAll(() => {
      if (workDir) {
        fs.rmSync(workDir, { recursive: true, force: true });
      }
    });

    function folder(name) {
      const dir = path.join(workDir, name);
      fs.mkdirSync(dir, { recursive: true });
      return dir;
    }

    test("Find the release before: the newest release tag below this version, and this release's -amd64 tag", () => {
      const result = runStep(stepNamed("Find the release before"), {
        cwd: REPO_ROOT,
        bin,
        outDir: workDir,
        env: {},
      });

      expect(result.status).toBe(0);
      expect(result.githubOutput).toBe("version=9.9.8\n");
      expect(result.githubEnv).toBe(
        "PREVIOUS_RELEASE=9.9.8\nTHIS_RELEASE_TAG=9.9.9-amd64\n",
      );
    });

    // Or the checkout after it would get the run's own commit, as ref "".
    test("Find the release before: fails, and names no version, when the tags cannot be read", () => {
      const result = runStep(stepNamed("Find the release before"), {
        cwd: REPO_ROOT,
        bin,
        outDir: workDir,
        env: { FAKE_GIT_FAILS: "1" },
      });

      expect(result.status).not.toBe(0);
      expect(result.githubOutput).toBe("");
      expect(result.output).toContain("Could not read the release tags");
    });

    function previousReleaseCheckout(name, specs) {
      const dir = folder(name);
      fs.copyFileSync(
        path.join(REPO_ROOT, "config.example.env"),
        path.join(dir, "config.example.env"),
      );
      for (const script of [
        "MergeEnvTemplate.js",
        "ReplacePlaceholderSecrets.js",
        "StartOutput.js",
        "VapidKeys.js",
        "WriteConfig.js",
      ]) {
        fs.mkdirSync(path.join(dir, "Scripts", "Install"), { recursive: true });
        fs.copyFileSync(
          path.join(REPO_ROOT, "Scripts", "Install", script),
          path.join(dir, "Scripts", "Install", script),
        );
      }
      for (const spec of specs) {
        fs.mkdirSync(path.dirname(path.join(dir, "packages", "E2E", spec)), {
          recursive: true,
        });
        fs.writeFileSync(path.join(dir, "packages", "E2E", spec), "");
      }
      return dir;
    }

    function settingsOf(file) {
      return Object.fromEntries(
        fs
          .readFileSync(file, "utf8")
          .split("\n")
          .filter((line) => {
            return /^[A-Z0-9_]+=/.test(line);
          })
          .map((line) => {
            return [
              line.slice(0, line.indexOf("=")),
              line.slice(line.indexOf("=") + 1),
            ];
          }),
      );
    }

    test("Configure the release before: its own config.env, its tag, and the smoke specs it has", () => {
      const dir = previousReleaseCheckout("configure", [
        "Tests/Accounts/Register.spec.ts",
        "Tests/Dashboard/CreateProject.spec.ts",
      ]);
      const result = runStep(stepNamed("Configure the release before"), {
        cwd: dir,
        bin,
        outDir: workDir,
        env: { PREVIOUS_RELEASE: "9.9.8" },
      });

      expect(result.status).toBe(0);
      const settings = settingsOf(path.join(dir, "config.env"));
      expect(settings.APP_TAG).toBe("9.9.8");
      expect(settings.COMPOSE_PROJECT_NAME).toBe("oneuptime");
      // A random value, never the template's placeholder.
      expect(settings.ONEUPTIME_SETUP_TOKEN).not.toMatch(/please-change/);
      expect(result.githubEnv).toBe(
        "PREVIOUS_RELEASE_SPECS=Tests/Accounts/Register.spec.ts Tests/Dashboard/CreateProject.spec.ts\n",
      );
      expect(result.output).toContain(
        "::notice::9.9.8 has no packages/E2E/Tests/Accounts/Login.spec.ts; the job runs the other smoke specs.",
      );
    });

    test("Configure the release before: fails when the release before has none of the smoke specs", () => {
      const dir = previousReleaseCheckout("configure-none", []);
      const result = runStep(stepNamed("Configure the release before"), {
        cwd: dir,
        bin,
        outDir: workDir,
        env: { PREVIOUS_RELEASE: "9.9.8" },
      });

      expect(result.status).toBe(1);
      expect(result.githubEnv).toBe("");
      expect(result.output).toContain(
        "::error::9.9.8 has none of the smoke specs this job runs",
      );
    });

    test("Step 2: this release's config.env is the release before's, with its secrets, and this release's tag", () => {
      const root = previousReleaseCheckout("upgrade", []);
      const previous = folder(path.join("upgrade", "previous-release"));
      fs.writeFileSync(
        path.join(previous, "config.env"),
        [
          "APP_TAG=9.9.8",
          "COMPOSE_PROJECT_NAME=oneuptime",
          "DATABASE_PASSWORD=the-release-befores-password",
          "ENCRYPTION_SECRET=the-release-befores-secret",
          "",
        ].join("\n"),
      );

      const result = runStep(
        stepNamed(
          "Step 2: configure this release over the release before's config.env",
        ),
        {
          cwd: root,
          bin,
          outDir: workDir,
          env: { THIS_RELEASE_TAG: "9.9.9-amd64" },
        },
      );

      expect(result.status).toBe(0);
      const settings = settingsOf(path.join(root, "config.env"));
      expect(settings.APP_TAG).toBe("9.9.9-amd64");
      // The volumes' passwords and the data's key, or it cannot read them.
      expect(settings.DATABASE_PASSWORD).toBe("the-release-befores-password");
      expect(settings.ENCRYPTION_SECRET).toBe("the-release-befores-secret");
      // With what this release's template adds.
      expect(settings.DATABASE_NAME).toBe("oneuptimedb");
    });

    function stackFolders(name, thisReleaseTag) {
      const root = folder(name);
      const previous = folder(path.join(name, "previous-release"));
      fs.writeFileSync(
        path.join(root, "config.env"),
        [
          `APP_TAG=${thisReleaseTag}`,
          "COMPOSE_PROJECT_NAME=oneuptime",
          "DATABASE_USERNAME=postgres",
          "DATABASE_NAME=oneuptimedb",
          "",
        ].join("\n"),
      );
      writeExecutable(
        path.join(previous, "Tests", "Scripts", "status-check.sh"),
        "#!/usr/bin/env bash\nexit 0\n",
      );
      return { root, previous, log: path.join(root, "docker.log") };
    }

    function dockerCalls(log) {
      return fs.existsSync(log)
        ? fs.readFileSync(log, "utf8").trim().split("\n")
        : [];
    }

    test("Step 3: stops this release's services and keeps its datastores running", () => {
      const { root, log } = stackFolders("stop", "9.9.9-amd64");
      const result = runStep(
        stepNamed("Step 3: stop this release, but for its datastores"),
        { cwd: root, bin, outDir: workDir, env: { FAKE_DOCKER_LOG: log } },
      );

      expect(result.status).toBe(0);
      expect(dockerCalls(log)).toEqual([
        "compose -f docker-compose.yml config --services",
        "compose -f docker-compose.yml stop app probe-1 global-runner ingress",
      ]);
    });

    test("Step 3: starts the release before's services alone, on this release's config.env and database", () => {
      const { previous, log } = stackFolders("rollback", "9.9.9-amd64");
      const result = runStep(
        stepNamed("Step 3: start the release before on this release's schema"),
        {
          cwd: previous,
          bin,
          outDir: workDir,
          env: {
            FAKE_DOCKER_LOG: log,
            FAKE_MIGRATIONS: "1400",
            PREVIOUS_RELEASE: "9.9.8",
            THIS_RELEASE_MIGRATIONS: "1400",
          },
        },
      );

      expect(result.status).toBe(0);
      expect(settingsOf(path.join(previous, "config.env"))).toMatchObject({
        APP_TAG: "9.9.8",
        DATABASE_NAME: "oneuptimedb",
      });
      expect(dockerCalls(log).slice(0, 2)).toEqual([
        "compose -f docker-compose.yml config --services",
        "compose -f docker-compose.yml up -d --no-deps app probe-1 global-runner ingress",
      ]);
      expect(result.output).not.toContain("::warning::");
    });

    test("Step 3: fails when the database has fewer migrations than this release left, and warns when the release before ran some of its own", () => {
      const older = stackFolders("rollback-older", "9.9.9-amd64");
      const fewer = runStep(
        stepNamed("Step 3: start the release before on this release's schema"),
        {
          cwd: older.previous,
          bin,
          outDir: workDir,
          env: {
            FAKE_DOCKER_LOG: older.log,
            FAKE_MIGRATIONS: "1399",
            PREVIOUS_RELEASE: "9.9.8",
            THIS_RELEASE_MIGRATIONS: "1400",
          },
        },
      );

      expect(fewer.status).toBe(1);
      expect(fewer.output).toContain(
        "::error::The release before started on a database with 1399 schema migrations, not on the one this release left with 1400.",
      );

      const newer = stackFolders("rollback-newer", "9.9.9-amd64");
      const more = runStep(
        stepNamed("Step 3: start the release before on this release's schema"),
        {
          cwd: newer.previous,
          bin,
          outDir: workDir,
          env: {
            FAKE_DOCKER_LOG: newer.log,
            FAKE_MIGRATIONS: "1401",
            PREVIOUS_RELEASE: "9.9.8",
            THIS_RELEASE_MIGRATIONS: "1400",
          },
        },
      );

      expect(more.status).toBe(0);
      expect(more.output).toContain(
        "::warning::The release before ran 1 schema migration(s) this release does not have",
      );
    });
  });
});

"use strict";

/**
 * EACH RELEASE IS INSTALLED OVER THE ONE BEFORE IT, WITH THE COMMANDS PEOPLE
 * TYPE, BEFORE ANYBODY GETS IT (#13759).
 *
 * release.yml's test-update-from-previous-release installs the release before
 * on the runner, makes in it what people have there, and updates it to this
 * commit while somebody opens the public status page. This suite holds the
 * job's shape and runs its own steps with bash, against stand-ins for what
 * would reach GitHub or OneUptime. What the job looks for is held by
 * UpdateCheck.test.js, and how it releases a version on the runner by
 * Scripts/GHA/Tests/release_here_test.sh.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const { needsOf } = require("./Utils/ReleaseWorkflow");
const { stackImages, imageName } = require("./Utils/E2eStack");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RELEASE = ".github/workflows/release.yml";
const JOB = "test-update-from-previous-release";

const { jobs } = yaml.load(
  fs.readFileSync(path.join(REPO_ROOT, RELEASE), "utf8"),
);
const job = jobs[JOB];

const stepNamed = (name) => {
  return job.steps.find((step) => {
    return step.name === name;
  });
};

describe(`${RELEASE}: ${JOB}`, () => {
  test("holds back every release: push-release-tags waits for it", () => {
    expect(needsOf(jobs["push-release-tags"])).toContain(JOB);
  });

  test("reads the repository and nothing more, and has a timeout", () => {
    expect(job.permissions).toEqual({ contents: "read" });
    expect(Number.isInteger(job["timeout-minutes"])).toBe(true);
  });

  test("waits for the builds of exactly the images a new installation runs, and read-version", () => {
    const builds = stackImages(["docker-compose.yml"]).map((image) => {
      return `${imageName(image)}-docker-image-build`;
    });

    expect([...needsOf(job)].sort()).toEqual(
      [...builds, "read-version"].sort(),
    );
  });

  // An operator's git gets this commit from this checkout, so it is all of it.
  test("checks out all of both releases", () => {
    const checkouts = job.steps.filter(({ uses }) => {
      return /^actions\/checkout@/.test(uses || "");
    });

    expect(
      checkouts.map((step) => {
        return step.with;
      }),
    ).toEqual([
      undefined,
      {
        ref: "${{ steps.previous.outputs.version }}",
        path: "previous-release",
      },
    ]);
  });

  test("installs the release before with npm start and updates it with npm run upgrade, and looks at people's things before and after", () => {
    const order = [
      /release_here\.sh previous-release "\$\{PREVIOUS_RELEASE\}" "\$\{PREVIOUS_RELEASE\}"$/,
      /git clone --depth 1 --branch release [^]*\n *npm start$/,
      /UpdateCheck\.js prepare /,
      /release_here\.sh \. "\$\{THIS_RELEASE\}" "\$\{THIS_RELEASE_TAG\}"$/,
      /UpdateCheck\.js watch [^]*\bnpm run upgrade\b/,
      /UpdateCheck\.js compare /,
    ];
    const scripts = job.steps
      .filter((step) => {
        return step.run && !step.if;
      })
      .map((step) => {
        return step.run.trim();
      })
      .slice(-order.length);

    expect(scripts).toEqual(
      order.map((script) => {
        return expect.stringMatching(script);
      }),
    );
  });

  // The ingress is replaced in about two seconds, and in more on a busy runner.
  test("lets the status page be away for six seconds at most", () => {
    const { run } = stepNamed("Update, while somebody opens the status page");

    expect(Number(/ --away (\d+) /.exec(run)[1])).toBeLessThanOrEqual(6);
  });

  describe("its steps, as bash runs them", () => {
    let directory;

    beforeEach(() => {
      directory = fs.mkdtempSync(path.join(os.tmpdir(), "update-job-"));
      fs.mkdirSync(path.join(directory, "bin"));
      fs.mkdirSync(path.join(directory, "releases", "oneuptime"), {
        recursive: true,
      });
    });

    afterEach(() => {
      fs.rmSync(directory, { recursive: true, force: true });
    });

    const program = (name, script) => {
      fs.writeFileSync(
        path.join(directory, "bin", name),
        `#!/usr/bin/env bash\n${script}\n`,
        { mode: 0o755 },
      );
    };

    // Runs the step as GitHub does. PATH has `directory`/bin first.
    const run = (name, cwd = directory) => {
      const outputs = ["GITHUB_ENV", "GITHUB_OUTPUT"].map((file) => {
        fs.writeFileSync(path.join(directory, file), "");
        return [file, path.join(directory, file)];
      });
      const script = stepNamed(name).run.replace(
        /\$\{\{\s*needs\.read-version\.outputs\.(\w+)\s*\}\}/g,
        (_match, output) => {
          return output === "major_minor" ? "9.9.9" : "9";
        },
      );
      const { status, stdout } = spawnSync(
        "bash",
        ["--noprofile", "--norc", "-eo", "pipefail", "-c", script],
        {
          cwd,
          encoding: "utf8",
          env: Object.assign(Object.fromEntries(outputs), {
            PATH: `${path.join(directory, "bin")}:${process.env.PATH}`,
            RELEASES_HERE: path.join(directory, "releases"),
            RUNNER_TEMP: directory,
          }),
        },
      );

      return {
        status,
        stdout,
        environment: fs.readFileSync(outputs[0][1], "utf8"),
        output: fs.readFileSync(outputs[1][1], "utf8"),
      };
    };

    test("the release before and this one have their versions, and this one's images the tag of its amd64 builds", () => {
      program("git", "printf 'abc\\trefs/tags/9.9.8\\n'");
      const { status, environment, output } = run(
        "Find the release before",
        REPO_ROOT,
      );

      expect({ status, environment, output }).toEqual({
        status: 0,
        environment: `PREVIOUS_RELEASE=9.9.8\nTHIS_RELEASE=9.9.9\nTHIS_RELEASE_TAG=9.9.9-amd64\nRELEASES_HERE=${directory}/releases\n`,
        output: "version=9.9.8\n",
      });
    });

    // Without the second, a probe may not read the website of the check.
    test("the release before is installed with its own settings but two", () => {
      program(
        "git",
        `echo "git $*"; mkdir "\${@: -1}/Scripts"
cp config.example.env "\${@: -1}"; cp -R Scripts/Install "\${@: -1}/Scripts"`,
      );
      program("npm", 'echo "npm $*"; diff config.example.env config.env');
      const { stdout } = run("Install it", REPO_ROOT);

      expect(
        stdout.split("\n").filter((line) => {
          return /^(>|git|npm)/.test(line);
        }),
      ).toEqual([
        `git clone --depth 1 --branch release file://${directory}/releases/oneuptime.git ${directory}/releases/oneuptime`,
        "npm start",
        "> STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443",
        "> PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true",
      ]);
    });

    test("the first account is made with the setup token of config.env", () => {
      fs.writeFileSync(
        path.join(directory, "releases", "oneuptime", "config.env"),
        "HOST=localhost\nONEUPTIME_SETUP_TOKEN=abc123\n",
      );
      program("node", 'echo "$*"');
      const { status, stdout } = run("Make in it what people have");

      expect({ status, stdout }).toEqual({
        status: 0,
        stdout: `./Scripts/Release/UpdateCheck.js prepare --state ${directory}/releases/state.json --setup abc123\n`,
      });
    });

    test.each([
      ["both went well", 0, 0, 0],
      ["the page was away for too long", 1, 0, 1],
      ["the upgrade stopped", 0, 3, 3],
    ])(
      "while it updates, the page is watched until the upgrade ends: %s",
      (_what, watched, upgraded, expected) => {
        // The one who watches ends when told to, and says so.
        program(
          "node",
          `trap 'echo "watched until told: $*"; exit ${watched}' TERM\necho "opens the page: $*"\nwhile :; do sleep 0.05; done`,
        );
        program(
          "npm",
          `sleep 0.5; echo "npm $* in $PWD, findings accepted: $ONEUPTIME_UPGRADE_ACCEPT_FINDINGS"; exit ${upgraded}`,
        );
        const { status, stdout } = run(
          "Update, while somebody opens the status page",
        );

        expect(status).toBe(expected);
        expect(stdout.trim().split("\n")).toEqual([
          expect.stringMatching(
            /^opens the page: \.\/Scripts\/Release\/UpdateCheck\.js watch --state \S+\/state\.json --away \d+$/,
          ),
          `npm run upgrade in ${fs.realpathSync(directory)}/releases/oneuptime, findings accepted: true`,
          expect.stringMatching(/^watched until told: /),
        ]);
      },
    );
  });
});

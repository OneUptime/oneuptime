"use strict";

/**
 * Every Node agent's own tests run in CI, and its image is built on every pull
 * request.
 *
 * Nothing at runtime notices when either stops being true. No workflow ran
 * agents/KubernetesCostAgent's tests: the one CI step that even compiled them
 * was its image build, until the agents' images left their tests out
 * (COPY --exclude=Tests), and a suite that never runs never fails. Only
 * release.yml built the cost agent's and the log tailer's images, and no pull
 * request runs release.yml, so a template that did not build first failed
 * during a release.
 *
 * So this suite walks agents/ and holds
 *
 *   - every agent whose package.json has a test script to a job that, on the
 *     pull requests that change the agent and on main nightly, installs in the
 *     agent's directory and then runs that script, with the Node major the
 *     agent's image runs. A workflow that filters its pull requests by path
 *     names the agent's directory among them; one that does not runs on every
 *     pull request. Main's run is the nightly one, not one per push
 *     (PullRequestChecksNotOnPush.test.js);
 *   - every image that compiles its agent (its Dockerfile.tpl runs `npm run
 *     compile`) to one job of build.yml, which builds the Dockerfile release.yml
 *     builds, without the cache, and pushes nothing.
 *
 * The collector images (agents/DockerAgent, agents/PodmanAgent) are a pinned
 * image and a config file. They compile nothing, so the second rule leaves them
 * out.
 *
 * What every job of build.yml is held to besides is not repeated here: warming
 * its base images is in KubernetesAiAgentRelease.test.js, the pinned gomplate in
 * GomplateSetupCoverage.test.js, and running docker as the runner's user in
 * RetryStepsWithoutSudo.test.js.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const { execFileSync, spawnSync } = require("child_process");

const {
  commandsMentioning,
  dockerfileSteps,
  flagValue,
} = require("./Utils/ReleaseWorkflow");
const {
  NPM_INSTALL_ACTION,
  stepCommand,
  stepCommandFromRoot,
} = require("./Utils/WorkflowStep");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const AGENTS_DIR = "agents";
const WORKFLOWS_DIR = ".github/workflows";
const RELEASE_WORKFLOW = `${WORKFLOWS_DIR}/release.yml`;
const BUILD_WORKFLOW = `${WORKFLOWS_DIR}/build.yml`;

// The agents this was written for, so a walk that found nothing cannot pass.
const NODE_AGENTS = [
  "agents/KubernetesAIAgent",
  "agents/KubernetesCostAgent",
  "agents/KubernetesLogTailer",
  "agents/ResourceAIAgent",
];

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function exists(relativePath) {
  return fs.existsSync(path.join(REPO_ROOT, relativePath));
}

function readYaml(relativePath) {
  return yaml.load(read(relativePath));
}

/*
 * The repository as git has it: every file it tracks, and every new one it
 * would (untracked, and not ignored). That is CI's checkout plus what is
 * about to be committed, without what a local run leaves behind it - the
 * output/ folder Playwright writes at the root, a build, node_modules. The
 * walks below read this list, never the disk: an ignored folder at the root
 * named like a word some test quotes (output) failed the check below on a
 * machine that had one, and passed in CI.
 * @param {string} root
 * @returns {Array<string>} paths from the root, with forward slashes
 */
function filesGitHas(root) {
  return execFileSync(
    "git",
    ["ls-files", "--cached", "--others", "--exclude-standard", "-z"],
    { cwd: root, encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
  )
    .split("\0")
    .filter(Boolean);
}

/**
 * The directories directly under a directory ("" for the root) that hold a
 * file of the list.
 * @param {Array<string>} files
 * @param {string} relativeDirectory
 * @returns {Array<string>} their names, sorted
 */
function childDirectories(files, relativeDirectory) {
  const prefix = relativeDirectory ? `${relativeDirectory}/` : "";
  const names = new Set();

  for (const file of files) {
    if (file.startsWith(prefix)) {
      const rest = file.slice(prefix.length).split("/");

      if (rest.length > 1) {
        names.add(rest[0]);
      }
    }
  }
  return [...names].sort();
}

const FILES = filesGitHas(REPO_ROOT);

const agentDirectories = childDirectories(FILES, AGENTS_DIR).map((name) => {
  return `${AGENTS_DIR}/${name}`;
});

const agentsWithTests = agentDirectories.filter((directory) => {
  const manifest = `${directory}/package.json`;

  return (
    exists(manifest) && Boolean((JSON.parse(read(manifest)).scripts || {}).test)
  );
});

const imagesThatCompileTheirAgent = agentDirectories.filter((directory) => {
  const template = `${directory}/Dockerfile.tpl`;

  return exists(template) && read(template).includes("npm run compile");
});

// Every job of every workflow, with the workflow it is in.
const allJobs = fs
  .readdirSync(path.join(REPO_ROOT, WORKFLOWS_DIR))
  .filter((file) => {
    return /\.ya?ml$/.test(file);
  })
  .sort()
  .flatMap((file) => {
    const workflow = readYaml(`${WORKFLOWS_DIR}/${file}`) || {};

    return Object.entries(workflow.jobs || {}).map(([name, job]) => {
      return { where: `${file}: ${name}`, workflow, job };
    });
  });

/**
 * Whether a job installs in an agent's directory and then runs its test script.
 * Each step is read as typed from the root, so an npm-install step and a step
 * with a working-directory read like `cd <directory> && <command>`.
 * @param {Object} job
 * @param {string} directory
 * @returns {boolean}
 */
function jobRunsTests(job, directory) {
  const commands = (job.steps || []).map((step) => {
    return stepCommandFromRoot(step).trim();
  });
  const firstOf = (candidates) => {
    return commands.findIndex((command) => {
      return candidates.some((candidate) => {
        return command === `cd ${directory} && ${candidate}`;
      });
    });
  };
  const install = firstOf(["npm install", "npm ci"]);
  const tests = firstOf(["npm run test", "npm test"]);

  return install !== -1 && tests > install;
}

// The Node major a job sets up, as a string; undefined if it sets up none.
function nodeMajorOf(job) {
  const setupNode = (job.steps || []).find((step) => {
    return /^actions\/setup-node@/.test(step.uses || "");
  });

  return setupNode ? String(setupNode.with["node-version"]) : undefined;
}

function imageNodeMajor(directory) {
  const from = /^FROM\s+\S*\/node:(\d+)/m.exec(
    read(`${directory}/Dockerfile.tpl`),
  );

  return from ? from[1] : undefined;
}

describe("how a job is read", () => {
  const directory = "agents/SomeAgent";
  const checkout = { uses: "actions/checkout@v4" };
  const install = {
    uses: NPM_INSTALL_ACTION,
    with: { "working-directory": directory },
  };
  const tests = { run: `cd ${directory} && npm run test` };

  test.each([
    ["the workflows' own form", [checkout, install, tests]],
    [
      "an install with the npm ci command",
      [{ ...install, with: { ...install.with, command: "ci" } }, tests],
    ],
    ["a plain install step", [{ run: `cd ${directory} && npm ci` }, tests]],
    [
      "npm test in a working-directory",
      [install, { run: "npm test", "working-directory": directory }],
    ],
  ])("runs the tests: %s", (_name, steps) => {
    expect(jobRunsTests({ steps }, directory)).toBe(true);
  });

  test.each([
    ["no steps at all", []],
    ["an install and no tests", [checkout, install]],
    ["tests and no install", [checkout, tests]],
    ["the install after the tests", [tests, install]],
    [
      "a compile, not the tests",
      [install, { run: `cd ${directory} && npm run compile` }],
    ],
    [
      "another agent's tests",
      [install, { run: "cd agents/Other && npm test" }],
    ],
    ["an install at the root", [{ uses: NPM_INSTALL_ACTION }, tests]],
    ["tests at the root", [install, { run: "npm test" }]],
  ])("does not (negative control): %s", (_name, steps) => {
    expect(jobRunsTests({ steps }, directory)).toBe(false);
  });
});

describe("every agent with npm tests has a workflow that runs them", () => {
  test("the walk finds the Node agents (the checks below are not vacuous)", () => {
    expect(agentsWithTests).toEqual(expect.arrayContaining(NODE_AGENTS));
  });

  test.each(agentsWithTests)(
    "%s: on the pull requests that change it and on main nightly, with the Node major its image runs",
    (directory) => {
      const running = allJobs.filter(({ job }) => {
        return jobRunsTests(job, directory);
      });

      expect({ directory, jobs: running.length > 0 }).toEqual({
        directory,
        jobs: true,
      });

      for (const { where, workflow, job } of running) {
        const triggers = workflow.on || {};
        const pullRequest = triggers.pull_request || {};

        expect({
          where,
          onPullRequests: Object.keys(triggers).includes("pull_request"),
          // Every pull request, or every one that touches the agent.
          onTheAgentsChanges:
            !pullRequest.paths || pullRequest.paths.includes(`${directory}/**`),
          onMainNightly: (triggers.schedule || []).length > 0,
          node: nodeMajorOf(job),
        }).toEqual({
          where,
          onPullRequests: true,
          onTheAgentsChanges: true,
          onMainNightly: true,
          node: imageNodeMajor(directory),
        });
      }
    },
  );
});

/*
 * A workflow that runs an agent's tests only for the pull requests touching
 * some paths must name every part of the repository those tests read, or a
 * change there would reach main untested. A test that reads outside its
 * agent names the top-level directory it reads in a string -
 * path.join(__dirname, "..", "..", "..", "HelmChart", ...) or
 * "packages/Common/..." - so each top-level directory a test file names (and
 * the agent has no directory of that name of its own) must begin one of the
 * filter's paths.
 */
function topLevelDirectoriesOf(files) {
  return childDirectories(files, "").filter((name) => {
    return !name.startsWith(".");
  });
}

const TOP_LEVEL_DIRECTORIES = topLevelDirectoriesOf(FILES);

// The top-level directories a source names in a string, quoted whole or as
// the start of a path.
function topLevelDirectoriesNamedIn(source, topLevelDirectories) {
  const named = new Set();
  const literal = /["'`]([A-Za-z][\w.-]*)(?:\/[^"'`\n]*)?["'`]/g;
  let match;

  while ((match = literal.exec(source))) {
    if ((topLevelDirectories || TOP_LEVEL_DIRECTORIES).includes(match[1])) {
      named.add(match[1]);
    }
  }
  return [...named].sort();
}

// Every .js and .ts file under a directory, as paths from the repository root.
function sourcesUnder(relativeDirectory) {
  return FILES.filter((file) => {
    return (
      file.startsWith(`${relativeDirectory}/`) &&
      /\.(js|ts)$/.test(file) &&
      // A file git still tracks but the change deletes.
      exists(file)
    );
  });
}

describe("a workflow that runs an agent's tests only for some pull requests", () => {
  test("reads the directories a test names (the check below is not vacuous)", () => {
    expect(TOP_LEVEL_DIRECTORIES).toEqual(
      expect.arrayContaining(["HelmChart", "agents", "packages"]),
    );
    expect(
      topLevelDirectoriesNamedIn(
        'path.join(__dirname, "..", "..", "..", "HelmChart", "Public");\n' +
          "read('packages/Common/Types/Thing.ts'); // HelmChart in a comment\n" +
          'const level = "INFO";',
      ),
    ).toEqual(["HelmChart", "packages"]);
  });

  test("reads what git has, so an ignored folder named like a word a test quotes changes nothing", () => {
    /*
     * A repository of its own: an agent whose test quotes "output" (as
     * agents/KubernetesLogTailer's Severity.test.js does, reading a router's
     * `- output:` lines) and reads HelmChart, and an ignored output/ beside
     * them, as a local Playwright run leaves one.
     */
    const root = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-node-agents-"),
    );
    const write = (relativePath, content) => {
      fs.mkdirSync(path.dirname(path.join(root, relativePath)), {
        recursive: true,
      });
      fs.writeFileSync(path.join(root, relativePath), content);
    };
    const severity =
      'const check = fieldOfOperator(next, "output");\n' +
      'read(path.join("HelmChart", "values.yaml"));\n';

    try {
      execFileSync("git", ["init", "-q", "."], {
        cwd: root,
        env: {
          ...process.env,
          GIT_CONFIG_NOSYSTEM: "1",
          GIT_CONFIG_GLOBAL: "/dev/null",
        },
      });
      write(".gitignore", "/output/**\n");
      write("agents/Tailer/Tests/Severity.test.js", severity);
      write("HelmChart/values.yaml", "replicas: 1\n");
      write("output/playwright/report.html", "<html></html>\n");
      execFileSync("git", ["add", "-A"], { cwd: root });
      // A file not added yet counts, as it will once committed.
      write("Scripts/check.sh", "#!/bin/sh\n");

      const files = filesGitHas(root);
      const topLevel = topLevelDirectoriesOf(files);

      expect(fs.existsSync(path.join(root, "output", "playwright"))).toBe(true);
      expect(topLevel).toEqual(["HelmChart", "Scripts", "agents"]);
      expect(topLevelDirectoriesNamedIn(severity, topLevel)).toEqual([
        "HelmChart",
      ]);
      expect(childDirectories(files, "agents")).toEqual(["Tailer"]);

      // What the disk would have said: output, a directory the test reads.
      const onDisk = fs
        .readdirSync(root, { withFileTypes: true })
        .filter((entry) => {
          return entry.isDirectory() && !entry.name.startsWith(".");
        })
        .map((entry) => {
          return entry.name;
        });

      expect(topLevelDirectoriesNamedIn(severity, onDisk)).toEqual([
        "HelmChart",
        "output",
      ]);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  test("the repository's own walk lists no directory git ignores", () => {
    /*
     * Exit status 1: none of them is ignored. Asked with the index, as the
     * walk reads it: a directory that keeps its own files out of git, as
     * certs/ keeps the certificate authorities an install trusts
     * (certs/.gitignore, #12974), still has the files git tracks there,
     * where git without its index reads the directory as ignored.
     */
    const check = spawnSync("git", ["check-ignore", "--stdin"], {
      cwd: REPO_ROOT,
      input: TOP_LEVEL_DIRECTORIES.map((name) => {
        return `${name}/`;
      }).join("\n"),
      encoding: "utf8",
    });

    expect({ status: check.status, ignored: check.stdout.trim() }).toEqual({
      status: 1,
      ignored: "",
    });
    expect(TOP_LEVEL_DIRECTORIES).not.toContain("node_modules");
  });

  test.each(agentsWithTests)(
    "%s: names every part of the repository its tests read",
    (directory) => {
      const filters = allJobs
        .filter(({ job }) => {
          return jobRunsTests(job, directory);
        })
        .map(({ workflow }) => {
          return ((workflow.on || {}).pull_request || {}).paths;
        })
        .filter(Boolean);
      const ownDirectories = childDirectories(FILES, directory);
      const namedOutside = [
        ...new Set(
          sourcesUnder(`${directory}/Tests`).flatMap((file) => {
            return topLevelDirectoriesNamedIn(read(file));
          }),
        ),
      ].filter((name) => {
        return !ownDirectories.includes(name);
      });

      for (const paths of filters) {
        const uncovered = namedOutside.filter((name) => {
          return !paths.some((filter) => {
            return filter.startsWith(`${name}/`);
          });
        });

        expect({ directory, uncovered }).toEqual({ directory, uncovered: [] });
      }
    },
  );
});

describe("every image that compiles its agent is built on every pull request", () => {
  const buildJobs = readYaml(BUILD_WORKFLOW).jobs;
  const releaseDockerfiles = Object.values(readYaml(RELEASE_WORKFLOW).jobs)
    .flatMap((job) => {
      return commandsMentioning(job, "build_docker_images.sh");
    })
    .map((command) => {
      return flagValue(command, "--dockerfile");
    });

  const pullRequestJobsBuilding = (dockerfile) => {
    return Object.entries(buildJobs).filter(([, job]) => {
      return dockerfileSteps(job).built.some((build) => {
        return build.dockerfile === dockerfile;
      });
    });
  };

  const UNIFIED_AGENT_DOCKERFILE = "./rust/Dockerfile.oneuptime-agent";

  test("the walk finds the Node agents (the checks below are not vacuous)", () => {
    expect(imagesThatCompileTheirAgent).toEqual(
      expect.arrayContaining(NODE_AGENTS),
    );
  });

  test("the unified Rust agent image (replacing legacy Node agents) is built in release.yml and on every pull request without cache", () => {
    const jobs = pullRequestJobsBuilding(UNIFIED_AGENT_DOCKERFILE);

    expect(releaseDockerfiles).toContain(UNIFIED_AGENT_DOCKERFILE);
    expect({ dockerfile: UNIFIED_AGENT_DOCKERFILE, jobs: jobs.length }).toEqual(
      {
        dockerfile: UNIFIED_AGENT_DOCKERFILE,
        jobs: 1,
      },
    );

    const [[, job]] = jobs;
    const commands = job.steps.map(stepCommand).join("\n");

    expect(commands).toMatch(/\bdocker build --no-cache\b/);
    expect(commands).not.toMatch(
      /\bdocker (push|login)\b|build_docker_images\.sh/,
    );
    expect(JSON.stringify(job)).not.toContain("secrets.");
  });

  test.each(imagesThatCompileTheirAgent)(
    "%s: legacy Node agent image is superseded by the unified Rust agent image",
    (directory) => {
      const dockerfile = `./${directory}/Dockerfile`;

      if (NODE_AGENTS.includes(directory)) {
        expect(releaseDockerfiles).not.toContain(dockerfile);
        expect(pullRequestJobsBuilding(dockerfile)).toEqual([]);
        return;
      }

      const jobs = pullRequestJobsBuilding(dockerfile);

      expect(releaseDockerfiles).toContain(dockerfile);
      expect({ dockerfile, jobs: jobs.length }).toEqual({
        dockerfile,
        jobs: 1,
      });

      const [[, job]] = jobs;
      const commands = job.steps.map(stepCommand).join("\n");

      expect(commands).toMatch(/\bdocker build --no-cache\b/);
      expect(commands).not.toMatch(
        /\bdocker (push|login)\b|build_docker_images\.sh/,
      );
      expect(JSON.stringify(job)).not.toContain("secrets.");
    },
  );
});

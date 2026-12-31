"use strict";

/**
 * A JOB THAT CHECKS OUT A FEW FOLDERS HAS THE ACTIONS IT RUNS.
 *
 * A step with `uses: ./.github/actions/<name>` reads the action from the
 * job's own checkout. A sparse checkout without that folder fails the step
 * with "Can't find 'action.yml'", and one without the scripts the action
 * calls fails a moment later. release.yml's publish-cli-npm had neither, so
 * 19.0.0 was released and its @oneuptime/cli never reached npm: a job that
 * runs only for `release` shows this only on the day of a release.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOWS = path.join(REPO_ROOT, ".github", "workflows");
const LOCAL_ACTION = /^\.\/(\.github\/actions\/[^/\s]+)\/?$/;
const SCRIPT_OF_THE_REPOSITORY =
  /(?:\$\{?GITHUB_WORKSPACE\}?|\$\{\{ github\.workspace \}\})"?\/([\w./-]+)/g;

function withoutComments(text) {
  return text
    .split("\n")
    .filter((line) => {
      return !line.trim().startsWith("#");
    })
    .join("\n");
}

// The action's folder, and each file of the repository it names.
function filesOfAction(folder) {
  const file = path.join(REPO_ROOT, folder, "action.yml");
  const scripts = [
    ...withoutComments(fs.readFileSync(file, "utf8")).matchAll(
      SCRIPT_OF_THE_REPOSITORY,
    ),
  ].map((match) => {
    return match[1];
  });
  return [`${folder}/action.yml`, ...scripts];
}

function isCheckedOut(file, folders) {
  return folders.some((folder) => {
    return file === folder || file.startsWith(`${folder}/`);
  });
}

function missingIn(job) {
  const steps = job.steps || [];
  const checkout = steps.find((step) => {
    return (
      String(step.uses || "").startsWith("actions/checkout@") &&
      !(step.with || {}).path
    );
  });
  const sparse = ((checkout || {}).with || {})["sparse-checkout"];
  if (!sparse) {
    return [];
  }
  const folders = String(sparse)
    .split("\n")
    .map((line) => {
      return line.trim().replace(/^\/|\/$/g, "");
    })
    .filter(Boolean);
  return steps
    .map((step) => {
      return LOCAL_ACTION.exec(String(step.uses || ""));
    })
    .filter(Boolean)
    .flatMap((match) => {
      return filesOfAction(match[1]);
    })
    .filter((file) => {
      return !isCheckedOut(file, folders);
    });
}

describe("a sparse checkout and the repository's own actions", () => {
  const jobs = fs
    .readdirSync(WORKFLOWS)
    .filter((file) => {
      return /\.ya?ml$/.test(file);
    })
    .flatMap((file) => {
      const workflow = yaml.load(
        fs.readFileSync(path.join(WORKFLOWS, file), "utf8"),
      );
      return Object.entries(workflow.jobs || {}).map(([name, job]) => {
        return { name: `${file}: ${name}`, job };
      });
    });

  test("every job has the actions it runs, and the scripts they call", () => {
    const missing = jobs.flatMap(({ name, job }) => {
      return missingIn(job).map((file) => {
        return `${name} lacks ${file}`;
      });
    });
    expect(missing).toEqual([]);
  });

  test("the check sees an action and a script that are not there", () => {
    const job = {
      steps: [
        {
          uses: "actions/checkout@v4",
          with: { "sparse-checkout": "Scripts/NPM\nLICENSE\n" },
        },
        { uses: "./.github/actions/npm-install" },
      ],
    };
    expect(missingIn(job)).toEqual([
      ".github/actions/npm-install/action.yml",
      "Scripts/GHA/npm_install.sh",
    ]);
  });
});

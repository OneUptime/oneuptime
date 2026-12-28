"use strict";

/**
 * Every job that builds the server's program for a release has the memory and
 * the time for it.
 *
 * rust/Dockerfile.app and rust/Dockerfile.probe build it (`oneuptime`). Its
 * last link takes more memory than a hosted runner has, and the runner then
 * ends the job with exit 143 and no word why; .github/actions/add-swap makes
 * room for it. The build took up to 55 minutes on such a runner on
 * 2026-12-25, and an attempt of nick-fields/retry that reaches its
 * timeout_minutes is stopped and begins again from nothing.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const WORKFLOWS_DIR = path.resolve(
  __dirname,
  "..",
  "..",
  ".github",
  "workflows",
);
const ADD_SWAP = "./.github/actions/add-swap";
const LONGEST_BUILD_MINUTES = 55;
// What a job that starts OneUptime from the checkout does beside: the nightly
// arm64 run of crossplane-provider.yml, the longest, on the same day.
const REST_OF_A_JOB_MINUTES = 80;
// GitHub's own, where a job names none.
const DEFAULT_JOB_MINUTES = 360;

// The command a step runs, itself or through nick-fields/retry.
function commandOf(step) {
  return String(step.run || (step.with && step.with.command) || "");
}

/*
 * Whether a step builds the program: the image with one of the build scripts,
 * or the stack from the checkout (`npm run dev`), whose app is that image.
 * The App's image has a stage of PostgreSQL's tools too, which has none of
 * it.
 */
function buildsTheProgram(step) {
  const command = commandOf(step);
  const image =
    /(docker build|build_docker_images\.sh)[^]*\.?\/?rust\/Dockerfile\.(app|probe)\b/;
  return (
    (image.test(command) && !/--target postgres-tools\b/.test(command)) ||
    /\bnpm run dev\b.*--services="[^"]*\bapp\b/.test(command)
  );
}

function jobsThatBuildIt() {
  return fs
    .readdirSync(WORKFLOWS_DIR)
    .filter((name) => {
      return /\.ya?ml$/.test(name);
    })
    .flatMap((name) => {
      const file = path.join(WORKFLOWS_DIR, name);
      const workflow = yaml.load(fs.readFileSync(file, "utf8"));
      return Object.entries(workflow.jobs || {}).map(([job, spec]) => {
        const steps = (spec && spec.steps) || [];
        const limit = (spec && spec["timeout-minutes"]) || DEFAULT_JOB_MINUTES;
        return { where: `${name}: ${job}`, steps, limit };
      });
    })
    .filter(({ steps }) => {
      return steps.some(buildsTheProgram);
    });
}

describe("the jobs that build the server's program for a release", () => {
  const jobs = jobsThatBuildIt();

  test("are found: the pull requests', the releases' and those that start it from the checkout", () => {
    const found = jobs.map(({ where }) => {
      return where;
    });
    expect(found).toEqual(
      expect.arrayContaining([
        "build.yml: docker-build-app",
        "build.yml: docker-build-probe",
        "release.yml: app-docker-image-build",
        "release.yml: probe-docker-image-build",
        "test-release.yaml: app-docker-image-build",
        "test-release.yaml: probe-docker-image-build",
        "crossplane-provider.yml: crossplane-e2e",
        "terraform-provider-e2e.yml: terraform-e2e-tests",
        "test.openstack-e2e.yaml: whole-path",
      ]),
    );
  });

  test("add swap before they build it", () => {
    const without = jobs
      .filter(({ steps }) => {
        const swap = steps.findIndex((step) => {
          return step.uses === ADD_SWAP;
        });
        return swap === -1 || swap > steps.findIndex(buildsTheProgram);
      })
      .map(({ where }) => {
        return where;
      });
    expect(without).toEqual([]);
  });

  test("give it longer than it takes", () => {
    const short = jobs.flatMap(({ where, steps }) => {
      return steps
        .filter(buildsTheProgram)
        .map((step) => {
          return (
            (step.with && step.with.timeout_minutes) || step["timeout-minutes"]
          );
        })
        .filter((limit) => {
          return limit !== undefined && limit < LONGEST_BUILD_MINUTES * 1.5;
        })
        .map((limit) => {
          return `${where}: ${limit} minutes`;
        });
    });
    expect(short).toEqual([]);
  });

  test("have the time for a second attempt where they make one", () => {
    const short = jobs.flatMap(({ where, steps, limit }) => {
      return steps
        .filter((step) => {
          return buildsTheProgram(step) && step.with && step.with.max_attempts;
        })
        .filter((step) => {
          const second = step.with.timeout_minutes + LONGEST_BUILD_MINUTES;
          return limit < second + REST_OF_A_JOB_MINUTES;
        })
        .map(() => {
          return `${where}: ${limit} minutes`;
        });
    });
    expect(short).toEqual([]);
  });

  test("build.yml gives docker-build-home swap and at least 90 minutes for its Rust build", () => {
    const workflow = yaml.load(
      fs.readFileSync(path.join(WORKFLOWS_DIR, "build.yml"), "utf8"),
    );
    const steps = workflow.jobs["docker-build-home"].steps || [];
    const buildIndex = steps.findIndex((step) => {
      return /\bdocker build\b.*packages\/Home\/Dockerfile/.test(
        commandOf(step),
      );
    });
    expect(buildIndex).toBeGreaterThanOrEqual(0);
    const swapIndex = steps.findIndex((step) => {
      return step.uses === ADD_SWAP;
    });
    expect(swapIndex).toBeGreaterThanOrEqual(0);
    expect(swapIndex).toBeLessThan(buildIndex);
    const buildStep = steps[buildIndex];
    expect(
      buildStep.with && buildStep.with.timeout_minutes,
    ).toBeGreaterThanOrEqual(90);
  });
});

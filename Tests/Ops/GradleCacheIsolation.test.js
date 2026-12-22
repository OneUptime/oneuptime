"use strict";

/**
 * Every Gradle CI job isolates its Gradle User Home cache.
 *
 * `gradle/actions/setup-gradle@v4` defaults to
 * `gradle-home-cache-strict-match: false`, which falls back to caches written
 * by any other job in the repository when a job has no exact cache hit. Because
 * this monorepo builds multiple unrelated Gradle projects (`packages/MobileApp`,
 * `agents/AndroidAgent`, and the MobileRecorder RN 0.73 Android compatibility
 * fixture) on different Gradle / AGP / JDK versions, cross-job fallback causes
 * jobs to restore ~500 MB of unrelated dependencies (and stale negative plugin
 * resolution caches).
 *
 * #13580 isolated `agents/AndroidAgent`; #13581 isolated the remaining
 * MobileApp and mobile-recorder-native workflows and added this repo-wide guard
 * so no Gradle workflow or composite action can drift back:
 *
 *  - Every `gradle/actions/setup-gradle@*` step anywhere in `.github/workflows`
 *    or `.github/actions` sets `gradle-home-cache-strict-match: true`.
 *  - Every `gradle/actions/setup-gradle@*` step in `release.yml` (whose jobs
 *    run on the non-default `release` branch, where `setup-gradle` defaults to
 *    read-only caches) sets `cache-read-only: false` so release jobs save and
 *    reuse their own isolated caches instead of missing on every release.
 *  - Pull-request workflows leave `cache-read-only` at its default (never
 *    `false`), so pull requests read caches without overwriting them.
 *  - No `actions/setup-java@*` step enables `cache: gradle` (which would
 *    bypass `setup-gradle`'s per-job isolated caching), and no legacy
 *    `gradle/gradle-build-action@*` step is introduced.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function yamlFilesUnder(relativeDirectory) {
  const directory = path.join(REPO_ROOT, relativeDirectory);
  if (!fs.existsSync(directory)) {
    return [];
  }
  return fs
    .readdirSync(directory, { recursive: true })
    .map((entry) => {
      return path.posix.join(
        relativeDirectory,
        String(entry).split(path.sep).join("/"),
      );
    })
    .filter((file) => {
      return (
        /\.ya?ml$/.test(file) &&
        fs.statSync(path.join(REPO_ROOT, file)).isFile()
      );
    });
}

function triggersOf(workflow) {
  const on = workflow.on === undefined ? workflow[true] : workflow.on;
  if (typeof on === "string") {
    return { [on]: null };
  }
  if (Array.isArray(on)) {
    return Object.fromEntries(
      on.map((event) => {
        return [event, null];
      }),
    );
  }
  return on || {};
}

const FILES = [
  ...yamlFilesUnder(".github/workflows"),
  ...yamlFilesUnder(".github/actions"),
].sort();

const parsedFiles = FILES.map((file) => {
  return {
    file,
    document: yaml.load(read(file)) || {},
  };
});

// Every step across every workflow job and composite action, tagged with its file and job/composite scope.
const allSteps = parsedFiles.flatMap(({ file, document }) => {
  const collected = [];
  for (const [jobId, job] of Object.entries(document.jobs || {})) {
    for (const [index, step] of ((job && job.steps) || []).entries()) {
      if (step && typeof step === "object") {
        collected.push({ file, jobId, index, step, document });
      }
    }
  }
  for (const [index, step] of (
    (document.runs && document.runs.steps) ||
    []
  ).entries()) {
    if (step && typeof step === "object") {
      collected.push({ file, jobId: "composite", index, step, document });
    }
  }
  return collected;
});

const setupGradleSteps = allSteps.filter(({ step }) => {
  return (
    typeof step.uses === "string" &&
    (step.uses === "gradle/actions/setup-gradle" ||
      step.uses.startsWith("gradle/actions/setup-gradle@"))
  );
});

describe("Gradle home cache isolation across all workflows and actions", () => {
  test("finds every known Gradle build job (the checks below are not vacuous)", () => {
    const locations = setupGradleSteps.map(({ file, jobId }) => {
      return `${file} :: ${jobId}`;
    });

    expect(locations).toEqual(
      expect.arrayContaining([
        ".github/workflows/release.yml :: mobile-app-android-build",
        ".github/workflows/release.yml :: android-agent-build",
        ".github/workflows/release.yml :: publish-android-agent-to-google-play",
        ".github/workflows/release.yml :: publish-android-to-play-store",
        ".github/workflows/test.android-agent.yaml :: test",
        ".github/workflows/test.android-agent.yaml :: on-device",
        ".github/workflows/test.mobile-recorder-native.yaml :: android",
        ".github/workflows/test.mobile-recorder-native.yaml :: android-react-native-073",
      ]),
    );
  });

  test("every gradle/actions/setup-gradle step enables gradle-home-cache-strict-match", () => {
    const unisolated = setupGradleSteps
      .filter(({ step }) => {
        return !(
          step.with && step.with["gradle-home-cache-strict-match"] === true
        );
      })
      .map(({ file, jobId, step }) => {
        return {
          location: `${file} :: ${jobId}`,
          uses: step.uses,
          with: step.with,
        };
      });

    expect(unisolated).toEqual([]);
  });

  test("every release.yml setup-gradle step sets cache-read-only: false so release-branch jobs keep their own cache", () => {
    const releaseSteps = setupGradleSteps.filter(({ file }) => {
      return file === ".github/workflows/release.yml";
    });
    expect(releaseSteps.length).toBeGreaterThanOrEqual(4);

    const readOnlyReleaseSteps = releaseSteps
      .filter(({ step }) => {
        return !(step.with && step.with["cache-read-only"] === false);
      })
      .map(({ file, jobId, step }) => {
        return {
          location: `${file} :: ${jobId}`,
          uses: step.uses,
          with: step.with,
        };
      });

    expect(readOnlyReleaseSteps).toEqual([]);
  });

  test("pull-request workflows never set cache-read-only: false on setup-gradle", () => {
    const prWritableSteps = setupGradleSteps
      .filter(({ document, step }) => {
        const triggers = triggersOf(document);
        const runsOnPr =
          Object.prototype.hasOwnProperty.call(triggers, "pull_request") ||
          Object.prototype.hasOwnProperty.call(triggers, "pull_request_target");
        return runsOnPr && step.with && step.with["cache-read-only"] === false;
      })
      .map(({ file, jobId, step }) => {
        return {
          location: `${file} :: ${jobId}`,
          with: step.with,
        };
      });

    expect(prWritableSteps).toEqual([]);
  });

  test("no workflow uses the legacy gradle/gradle-build-action or setup-java's un-isolated gradle cache", () => {
    const legacyOrJavaGradleCache = allSteps
      .filter(({ step }) => {
        if (typeof step.uses !== "string") {
          return false;
        }
        if (
          step.uses === "gradle/gradle-build-action" ||
          step.uses.startsWith("gradle/gradle-build-action@")
        ) {
          return true;
        }
        if (
          (step.uses === "actions/setup-java" ||
            step.uses.startsWith("actions/setup-java@")) &&
          step.with &&
          step.with.cache === "gradle"
        ) {
          return true;
        }
        return false;
      })
      .map(({ file, jobId, step }) => {
        return {
          location: `${file} :: ${jobId}`,
          uses: step.uses,
          with: step.with,
        };
      });

    expect(legacyOrJavaGradleCache).toEqual([]);
  });

  test("every setup-gradle step pins a valid action ref", () => {
    for (const { file, jobId, step } of setupGradleSteps) {
      expect({
        location: `${file} :: ${jobId}`,
        uses: step.uses,
      }).toEqual({
        location: `${file} :: ${jobId}`,
        uses: expect.stringMatching(
          /^gradle\/actions\/setup-gradle@(v\d+(\.\d+)*|[0-9a-f]{40})$/,
        ),
      });
    }
  });
});

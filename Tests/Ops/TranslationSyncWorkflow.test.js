"use strict";

/**
 * Every pull request runs a dedicated Translation Sync job in Common Jobs
 * (.github/workflows/common-jobs.yaml) that checks locale parity, formatting,
 * placeholders, mistranslation guards, frontend nested keys, Docs pages,
 * API Reference templates, Dashboard setup guides, Server locale sync, and
 * Docs anchor links — independently of js-lint so lint failures never mask
 * translation drift.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { playJob } = require("./Utils/WorkflowExpression");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOW_PATH = path.join(
  REPO_ROOT,
  ".github",
  "workflows",
  "common-jobs.yaml",
);
const ROOT_PACKAGE_JSON_PATH = path.join(REPO_ROOT, "package.json");

const workflow = yaml.load(fs.readFileSync(WORKFLOW_PATH, "utf8"));
const rootPkg = JSON.parse(fs.readFileSync(ROOT_PACKAGE_JSON_PATH, "utf8"));

describe("Translation Sync GitHub Actions job (common-jobs.yaml)", () => {
  const job = workflow.jobs["translation-sync"];
  const jsLint = workflow.jobs["js-lint"];

  test("common-jobs.yaml runs on pull_request, nightly schedule, and workflow_dispatch with read-only token", () => {
    expect(workflow.on).toHaveProperty("pull_request");
    expect(workflow.on).not.toHaveProperty("push");
    expect(workflow.on.schedule).toHaveLength(1);
    expect(workflow.on).toHaveProperty("workflow_dispatch");
    expect(workflow.permissions).toEqual({ contents: "read" });
  });

  test("defines a dedicated translation-sync job with bounded timeout and no extra permissions", () => {
    expect(job).toBeDefined();
    expect(job.name).toBe("Translation Sync");
    expect(job["runs-on"]).toBe("ubuntu-latest");
    expect(job["timeout-minutes"]).toBeGreaterThan(0);
    expect(job["timeout-minutes"]).toBeLessThanOrEqual(15);
    expect(job.permissions).toBeUndefined();
    expect(job.needs).toBeUndefined();
  });

  test("installs root dependencies through ./.github/actions/npm-install and runs all four translation checks", () => {
    const usesList = job.steps
      .map((step) => {
        return step.uses;
      })
      .filter(Boolean);
    expect(usesList).toEqual([
      "actions/checkout@v4",
      "actions/setup-node@v4",
      "./.github/actions/npm-install",
    ]);

    const runCommands = job.steps
      .map((step) => {
        return step.run;
      })
      .filter((cmd) => {
        return typeof cmd === "string" && cmd.startsWith("npm run ");
      });

    expect(runCommands).toEqual([
      "npm run test-i18n-validator",
      "npm run i18n:validate",
      "npm run i18n:server-check",
      "npm run docs:check-anchors",
    ]);

    for (const cmd of runCommands) {
      const scriptName = cmd.slice("npm run ".length);
      expect(rootPkg.scripts).toHaveProperty(scriptName);
    }
  });

  test("continues running the remaining translation checks if one check fails, while skipping all checks if npm install fails", () => {
    const checkNames = [
      "Test the translation sync validator",
      "Validate translations (locales, frontend keys, docs, API reference & setup guides)",
      "Validate server locales match source and email templates",
      "Validate docs anchor links resolve to a heading",
    ];
    const indexOf = (name) => {
      return job.steps.findIndex((step) => {
        return step.name === name;
      });
    };

    // Happy path: all 4 checks run, failure hint skipped, job succeeds.
    const happy = playJob(job.steps);
    expect(happy.result).toBe("success");
    for (const name of checkNames) {
      expect(happy.outcomes[indexOf(name)]).toBe("success");
    }
    expect(happy.outcomes[indexOf("Show how to fix translation sync failures")]).toBe("skipped");

    // If i18n:validate fails, server-check and docs:check-anchors STILL run so one run reports everything.
    const validateFailed = playJob(job.steps, {
      outcomeOf: (step) => {
        return step.run === "npm run i18n:validate" ? "failure" : "success";
      },
    });
    expect(validateFailed.result).toBe("failure");
    expect(validateFailed.outcomes[indexOf(checkNames[1])]).toBe("failure");
    expect(validateFailed.outcomes[indexOf(checkNames[2])]).toBe("success");
    expect(validateFailed.outcomes[indexOf(checkNames[3])]).toBe("success");
    expect(
      validateFailed.outcomes[indexOf("Show how to fix translation sync failures")],
    ).toBe("success");

    // If install-root fails, none of the checks run.
    const installFailed = playJob(job.steps, {
      outcomeOf: (step) => {
        return step.id === "install-root" ? "failure" : "success";
      },
    });
    expect(installFailed.result).toBe("failure");
    for (const name of checkNames) {
      expect(installFailed.outcomes[indexOf(name)]).toBe("skipped");
    }
  });

  test("js-lint no longer runs i18n:validate or docs:check-anchors behind eslint", () => {
    const lintRuns = (jsLint.steps || [])
      .map((step) => {
        return step.run || "";
      })
      .join("\n");
    expect(lintRuns).not.toContain("npm run i18n:validate");
    expect(lintRuns).not.toContain("npm run docs:check-anchors");
  });
});

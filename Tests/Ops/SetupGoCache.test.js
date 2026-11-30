"use strict";

/**
 * Every `actions/setup-go` step across `.github/workflows` and
 * `.github/actions` either turns caching off or keys its cache on a checked-in
 * `go.sum`, and uses `@v5` or newer (#10422).
 *
 * `actions/setup-go` enables caching by default and looks for `go.sum` at the
 * repository root unless `cache-dependency-path` is given. This repository has
 * no root `go.sum`, so a bare `actions/setup-go@v5` restores nothing and emits
 * "Restore cache failed: Dependencies file is not found" on every run.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOWS_DIR = ".github/workflows";
const ACTIONS_DIR = ".github/actions";

function tracked(relativePath) {
  const result = spawnSync("git", ["ls-files", "--", relativePath], {
    cwd: REPO_ROOT,
    encoding: "utf8",
  });
  if (result.status !== 0) {
    throw new Error(`git ls-files failed: ${result.stderr || result.error}`);
  }
  return result.stdout.trim().length > 0;
}

function listSetupGoSteps() {
  const found = [];

  const workflowFiles = fs
    .readdirSync(path.join(REPO_ROOT, WORKFLOWS_DIR))
    .filter((file) => {
      return /\.ya?ml$/.test(file);
    })
    .sort();

  for (const file of workflowFiles) {
    const relative = `${WORKFLOWS_DIR}/${file}`;
    const workflow = yaml.load(
      fs.readFileSync(path.join(REPO_ROOT, relative), "utf8"),
    );

    for (const [jobId, job] of Object.entries(workflow.jobs || {})) {
      for (const step of job.steps || []) {
        if (String(step.uses || "").startsWith("actions/setup-go@")) {
          found.push({
            where: `${relative}: ${jobId}: ${step.name || step.uses}`,
            step,
          });
        }
      }
    }
  }

  const actionsRoot = path.join(REPO_ROOT, ACTIONS_DIR);
  if (fs.existsSync(actionsRoot)) {
    for (const entry of fs
      .readdirSync(actionsRoot, { withFileTypes: true })
      .sort((a, b) => {
        return a.name.localeCompare(b.name);
      })) {
      if (!entry.isDirectory()) {
        continue;
      }
      for (const candidate of ["action.yml", "action.yaml"]) {
        const relative = `${ACTIONS_DIR}/${entry.name}/${candidate}`;
        const full = path.join(REPO_ROOT, relative);
        if (!fs.existsSync(full)) {
          continue;
        }
        const action = yaml.load(fs.readFileSync(full, "utf8"));
        for (const step of (action.runs && action.runs.steps) || []) {
          if (String(step.uses || "").startsWith("actions/setup-go@")) {
            found.push({
              where: `${relative}: ${step.name || step.uses}`,
              step,
            });
          }
        }
      }
    }
  }

  return found;
}

function cacheCanRestore(step, rootGoSum) {
  const inputs = step.with || {};
  if (inputs.cache === false || inputs.cache === "false") {
    return true;
  }
  const dependencyPaths = String(inputs["cache-dependency-path"] || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter((line) => {
      return line.length > 0;
    });
  if (dependencyPaths.length === 0) {
    return rootGoSum;
  }
  return dependencyPaths.every(tracked);
}

describe("every actions/setup-go step in .github/", () => {
  const setupGoSteps = listSetupGoSteps();
  const rootGoSum = tracked("go.sum");

  test("finds setup-go steps across workflows and composite actions", () => {
    expect(setupGoSteps.length).toBeGreaterThanOrEqual(6);
    expect(rootGoSum).toBe(false);
  });

  test("uses actions/setup-go@v5 or newer", () => {
    const outdated = setupGoSteps
      .filter(({ step }) => {
        const match = /^actions\/setup-go@v(\d+)/.exec(String(step.uses || ""));
        return !match || Number(match[1]) < 5;
      })
      .map(({ where, step }) => {
        return `${where} (${step.uses})`;
      });

    expect(outdated).toEqual([]);
  });

  test("either disables cache or points cache-dependency-path at tracked go.sum files", () => {
    const broken = setupGoSteps
      .filter(({ step }) => {
        return !cacheCanRestore(step, rootGoSum);
      })
      .map(({ where }) => {
        return where;
      });

    expect(broken).toEqual([]);
  });
});

/*
 * Only the shell scripts the docs give are published at
 * https://helm-chart.oneuptime.com (#12869).
 *
 * release.yml copies everything in HelmChart/Public to OneUptime/helm-chart,
 * which serves it. HelmChart/Public/install.sh, a VM installer from before
 * the chart was rewritten, was published that way: on a machine without
 * helm it deleted /etc/apt/sources.list and sources.list.d, downloaded arm64
 * binaries on every x86_64 machine, and installed a chart (oneuptime/OneUptime,
 * from https://oneuptime.com/chart) with values the schema refuses.
 * HelmChart/cloud-marketplace-install.sh told people to run it as root from
 * cron every day. Both are gone, helm-chart-deploy takes install.sh down from
 * the published copy (HelmChartPublishOnce), and helm-chart-check refuses to
 * publish any other script. This runs that step, as release.yml has it,
 * against copies of HelmChart/Public.
 */

"use strict";

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const PUBLIC_DIR = path.join(REPO_ROOT, "HelmChart", "Public");
const RELEASE = yaml.load(
  fs.readFileSync(
    path.join(REPO_ROOT, ".github", "workflows", "release.yml"),
    "utf8",
  ),
);
const STEP = RELEASE.jobs["helm-chart-check"].steps.find((step) => {
  return (
    String(step.name || "").trim() ===
    "Publish only the shell scripts the docs give"
  );
});

const scratchDirs = [];
afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

// The scripts the step publishes, as its `allowed` line lists them.
function allowedScripts() {
  const match = /^\s*allowed="([^"]*)"\s*$/m.exec(STEP.run);
  return match ? match[1].split(/\s+/).filter(Boolean) : [];
}

/*
 * The step run in a copy of HelmChart/Public, with `extra` files (path to
 * content) written into the copy first.
 */
function runStep(extra = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "helm-chart-scripts-"));
  scratchDirs.push(root);
  const copy = path.join(root, "Public");
  fs.cpSync(PUBLIC_DIR, copy, { recursive: true });
  for (const [file, text] of Object.entries(extra)) {
    fs.mkdirSync(path.dirname(path.join(copy, file)), { recursive: true });
    fs.writeFileSync(path.join(copy, file), text);
  }
  return spawnSync("bash", ["--norc", "-e", "-c", STEP.run], {
    cwd: copy,
    encoding: "utf8",
    env: { PATH: process.env.PATH, HOME: root },
  });
}

// Every file under a directory, relative to the repository root.
function filesUnder(relativeDir) {
  const found = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(path.join(REPO_ROOT, dir), {
      withFileTypes: true,
    })) {
      const child = `${dir}/${entry.name}`;
      if (entry.isDirectory()) {
        if (entry.name !== "node_modules") {
          walk(child);
        }
      } else if (entry.isFile()) {
        found.push(child);
      }
    }
  };
  walk(relativeDir);
  return found.sort();
}

describe("helm-chart-check publishes only the shell scripts the docs give", () => {
  test("the step is in helm-chart-check, and lists the scripts HelmChart/Public has", () => {
    expect(STEP).toBeDefined();
    expect(STEP["working-directory"]).toBe("./HelmChart/Public");
    expect(allowedScripts()).toEqual([
      "configure.sh",
      "diagnose.sh",
      "kubernetes-agent/troubleshoot.sh",
    ]);
    for (const script of allowedScripts()) {
      expect({
        script,
        exists: fs.existsSync(path.join(PUBLIC_DIR, script)),
      }).toEqual({ script, exists: true });
    }
  });

  test("passes HelmChart/Public as it is", () => {
    const result = runStep();
    expect(result.stdout).not.toContain("::error");
    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      "HelmChart/Public publishes these shell scripts only: configure.sh diagnose.sh kubernetes-agent/troubleshoot.sh",
    );
  });

  test("refuses the old VM installer, and names it", () => {
    const result = runStep({
      "install.sh": "#!/bin/bash\nsudo rm /etc/apt/sources.list\n",
    });
    expect(result.status).not.toBe(0);
    expect(result.stdout).toContain(
      "::error title=Shell script not published::HelmChart/Public would publish install.sh at https://helm-chart.oneuptime.com",
    );
  });

  test("refuses a script by its #! line, its .bash name, or in a chart, and names each", () => {
    const result = runStep({
      configure: "#!/usr/bin/env bash\necho configure\n",
      "oneuptime/files/setup.bash": "echo setup\n",
      "kubernetes-agent/install.sh": "echo install\n",
    });
    expect(result.status).not.toBe(0);
    const named =
      /would publish (.*) at https:\/\/helm-chart\.oneuptime\.com/.exec(
        result.stdout,
      );
    expect(named).not.toBeNull();
    expect(named[1].split(" ").sort()).toEqual([
      "configure",
      "kubernetes-agent/install.sh",
      "oneuptime/files/setup.bash",
    ]);
  });

  test("leaves a file that only starts with a comment alone", () => {
    const result = runStep({
      "oneuptime/files/notes.yaml": "# a comment, not a script\nkey: value\n",
    });
    expect(result.status).toBe(0);
  });
});

describe("no file in HelmChart names the chart the old installer used", () => {
  const files = filesUnder("HelmChart").filter((file) => {
    return !file.endsWith(".tgz");
  });

  test("the files are read", () => {
    expect(files).toContain("HelmChart/Public/oneuptime/values.yaml");
    expect(files).toContain("HelmChart/Public/diagnose.sh");
  });

  test("the retired installers are gone", () => {
    expect(files).not.toContain("HelmChart/Public/install.sh");
    expect(files).not.toContain("HelmChart/cloud-marketplace-install.sh");
  });

  test("none points at https://oneuptime.com/chart or installs oneuptime/OneUptime", () => {
    const offending = files.filter((file) => {
      const text = fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
      return (
        /oneuptime\.com\/chart\b/.test(text) ||
        text.includes("oneuptime/OneUptime")
      );
    });
    expect(offending).toEqual([]);
  });
});

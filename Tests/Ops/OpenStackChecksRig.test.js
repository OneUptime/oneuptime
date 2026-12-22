"use strict";

const fs = require("fs");
const path = require("path");

/*
 * Holds the OpenStack probe checks and E2E workflow to the Rust probe runtime
 * (`rust/crates/ou-probe/src/agentless.rs`) and ensures the retired Node.js
 * `packages/Probe` check harnesses are no longer invoked by CI.
 */

const REPO_ROOT = path.resolve(__dirname, "../..");
const read = (...parts) => {
  return fs.readFileSync(path.join(REPO_ROOT, ...parts), "utf8");
};

const RUST_AGENTLESS = read("rust/crates/ou-probe/src/agentless.rs");
const RUST_OPENSTACK_MOD = read("rust/crates/ou-probe/src/openstack/mod.rs");
const RUST_OPENSTACK_CHECKS = [
  read("rust/crates/ou-probe/src/openstack/checks.rs"),
  read("rust/crates/ou-probe/src/openstack/checks/lifecycle_run.rs"),
].join("\n");
const WORKFLOW = read(".github/workflows/test.openstack-e2e.yaml");
const GUIDE = read(
  "packages/App/FeatureSet/Docs/Content/en/telemetry/openstack.md",
);

function guideSection() {
  const start = GUIDE.indexOf("## Check the cloud from outside");
  const end = GUIDE.indexOf("\n## ", start + 1);

  return GUIDE.slice(start, end);
}

// Each `openstack ...` line of the guide's code blocks, joined across its continuations.
function guideCommands() {
  const commands = [];
  const blocks = guideSection().split("```bash\n").slice(1);

  for (const block of blocks) {
    const text = block.slice(0, block.indexOf("```")).replace(/\\\n\s*/g, "");

    for (const line of text.split("\n")) {
      if (line.startsWith("openstack ")) {
        commands.push(line);
      }
    }
  }

  return commands;
}

describe("OpenStack checks run in the Rust probe, not the retired Node probe", () => {
  test("rust/crates/ou-probe implements OpenStack collection, API checks, and lifecycle checks", () => {
    expect(RUST_AGENTLESS).toContain("pub async fn poll_openstack_work_once(");
    expect(RUST_AGENTLESS).toContain(
      "pub async fn poll_openstack_checks_once(",
    );
    expect(RUST_OPENSTACK_MOD).toContain("run_openstack_api_check(");
    expect(RUST_OPENSTACK_MOD).toContain("run_openstack_lifecycle_check(");
    expect(RUST_OPENSTACK_CHECKS).toContain(
      "pub async fn run_openstack_api_check(",
    );
    expect(RUST_OPENSTACK_CHECKS).toContain(
      "pub async fn run_openstack_lifecycle_check(",
    );
  });

  test("the OpenStack E2E workflow builds the Rust probe and does not invoke deleted packages/Probe harnesses", () => {
    expect(WORKFLOW).toContain("docker build --file ./rust/Dockerfile.probe");
    expect(WORKFLOW).not.toContain("checks-record.sh");
    expect(WORKFLOW).not.toContain("probe-live.sh");
    expect(WORKFLOW).not.toContain("packages/Probe");
  });

  test("the retired Node probe check harnesses have been removed", () => {
    for (const removed of [
      "Tests/Ops/openstack-e2e/checks-run.ts",
      "Tests/Ops/openstack-e2e/checks-record.sh",
      "Tests/Ops/openstack-e2e/checks-read.py",
      "Tests/Ops/openstack-e2e/probe-live.sh",
    ]) {
      expect(fs.existsSync(path.join(REPO_ROOT, removed))).toBe(false);
    }
  });

  test("the guide still documents the least-privilege OpenStack check project setup", () => {
    const commands = guideCommands();

    expect(commands.length).toBeGreaterThanOrEqual(9);
    expect(
      commands.some((command) => {
        return command.includes("project create");
      }),
    ).toBe(true);
    expect(
      commands.some((command) => {
        return command.includes("application credential create");
      }),
    ).toBe(true);
  });
});

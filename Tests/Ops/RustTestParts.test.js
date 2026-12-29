"use strict";

/**
 * Rust Test (.github/workflows/rust.yml) runs the workspace's tests in parts,
 * each on a runner of its own (#14398): together the parts test every crate
 * once, and the steps that need the oneuptime binary run where it is built.
 *
 * Scripts/GHA/merge_rust_coverage.js then adds up the lines the parts ran.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
  addPart,
  crateOf,
  table,
} = require("../../Scripts/GHA/merge_rust_coverage");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

const { jobs } = yaml.load(read(".github/workflows/rust.yml"));
const buildJob = jobs["build-tests"];
const job = jobs["check-and-test"];
const PARTS = job.strategy.matrix.part;

// Every crate of the workspace, by the name cargo knows it by.
const CRATES = ["rust/crates", "rust/bins"].flatMap((folder) => {
  return fs
    .readdirSync(path.join(REPO_ROOT, folder))
    .map((name) => {
      return path.join(folder, name, "Cargo.toml");
    })
    .filter((manifest) => {
      return fs.existsSync(path.join(REPO_ROOT, manifest));
    })
    .map((manifest) => {
      return /^name = "([^"]+)"/m.exec(read(manifest))[1];
    });
});

const archiveStep = buildJob.steps.find((step) => {
  return /cargo llvm-cov nextest-archive/.test(step.run || "");
});

const testStep = job.steps.find((step) => {
  return /cargo llvm-cov nextest/.test(step.run || "");
});

// What build-tests gives cargo llvm-cov nextest-archive -E for a part.
function filterOf(part) {
  const fnMatch =
    /archive_part\(\)\s*\{([\s\S]*?)cargo llvm-cov nextest-archive/.exec(
      archiveStep.run,
    );
  expect(fnMatch).not.toBeNull();
  const body = fnMatch[1].replace(/\blocal\s+/g, "");
  const result = spawnSync(
    "bash",
    [
      "--norc",
      "-euo",
      "pipefail",
      "-c",
      `PART="$1"\n${body}\nprintf '%s\\n' "$filter"`,
      "--",
      part,
    ],
    {
      encoding: "utf8",
      env: { PATH: process.env.PATH, PARTS: buildJob.env.PARTS },
    },
  );
  expect(result.stderr).toBe("");
  expect(result.status).toBe(0);
  return result.stdout.trim();
}

// The crates nextest archives when it is given that filterset.
function cratesOf(part) {
  const filter = filterOf(part);
  const negated = /^not\((.+)\)$/.exec(filter);
  const inner = negated ? negated[1] : filter;
  const named = inner.split(/\s*\|\s*/).map((term) => {
    const match = /^package\(=([^)]+)\)$/.exec(term);
    expect(match).not.toBeNull();
    return match[1];
  });
  for (const crate of named) {
    expect(CRATES).toContain(crate);
  }
  if (!negated) {
    return named;
  }
  return CRATES.filter((crate) => {
    return !named.includes(crate);
  });
}

describe("the parts of Rust Test", () => {
  test("together test every crate of the workspace once", () => {
    expect(CRATES.length).toBeGreaterThan(50);
    const tested = PARTS.flatMap(cratesOf);
    expect(tested.sort()).toEqual([...CRATES].sort());
  });

  test("leave a crate that no part names to the part others", () => {
    expect(filterOf("others")).toMatch(/^not\(/);
    expect(testStep.env.PART).toBe("${{ matrix.part }}");
  });

  test("compiles once in build-tests and runs each shard from its prebuilt archive (#21818)", () => {
    expect(buildJob).toBeDefined();
    expect(archiveStep.run).toContain("cargo llvm-cov clean --workspace");
    expect(archiveStep.run).toContain(
      "cargo llvm-cov nextest-archive --no-clean --workspace --all-features",
    );
    expect(archiveStep.run).toContain('-E "$filter"');
    expect(archiveStep.run).toMatch(
      /cargo llvm-cov nextest-archive --no-clean \\\n\s+--package ou-http-kit/,
    );
    expect(archiveStep.run).not.toMatch(/cargo llvm-cov nextest[^\n]*--no-run/);
    expect(archiveStep.run).not.toMatch(
      /tar\s+[^\n]*\|\s*grep\s+[^\n]*-[a-zA-Z]*q/,
    );
    expect(job.needs).toEqual(["build-tests"]);
    expect(testStep.run).toContain(
      '--archive-file "$RUNNER_TEMP/rust-tests-${PART}.tar.zst"',
    );
    expect(testStep.run).not.toContain("--extract-to");
    expect(testStep.run).toContain("target/llvm-cov-target/debug");
    const rustlsStep = job.steps.find((step) => {
      return /rust-tests-rustls\.tar\.zst/.test(step.run || "");
    });
    expect(rustlsStep).toBeDefined();
    expect(rustlsStep.run).not.toContain("--extract-to");
    const downloads = job.steps.filter((step) => {
      return /^actions\/download-artifact@/.test(step.uses || "");
    });
    expect(
      downloads.some((step) => {
        return step.with && step.with.name === "rust-tests-${{ matrix.part }}";
      }),
    ).toBe(true);
    expect(jobs["image-probe-pings"]).toBeUndefined();
    expect(
      fs.existsSync(path.join(REPO_ROOT, "rust/Dockerfile.oneuptime")),
    ).toBe(false);
  });

  test("run the oneuptime binary only where its archive includes it", () => {
    const uses = job.steps.filter((step) => {
      return /llvm-cov-target\/debug\/oneuptime\b/.test(step.run || "");
    });
    expect(uses.length).toBeGreaterThan(0);
    for (const step of uses) {
      const [, part] = /matrix\.part == '([^']+)'/.exec(step.if || "") || [];
      expect({ step: step.name, part }).toEqual({
        step: step.name,
        part: expect.any(String),
      });
      expect(cratesOf(part)).toContain("oneuptime");
    }
  });

  // Without it those tests pass and order nothing, so only this says that they ran.
  test("order certificates from Pebble wherever a crate's tests ask for it", () => {
    const install = job.steps.findIndex((step) => {
      return /echo "OU_TEST_PEBBLE=/.test(step.run || "");
    });
    const [, part] = /^matrix\.part == '([^']+)'$/.exec(job.steps[install].if);
    expect(install).toBeLessThan(job.steps.indexOf(testStep));

    const found = spawnSync(
      "git",
      ["grep", "--files-with-matches", "OU_TEST_PEBBLE", "--", "rust"],
      { cwd: REPO_ROOT, encoding: "utf8" },
    );
    const crates = found.stdout
      .trim()
      .split("\n")
      .map((file) => {
        const folder = file.split("/").slice(0, 3).join("/");
        return /^name = "([^"]+)"/m.exec(read(`${folder}/Cargo.toml`))[1];
      });
    expect(crates).toContain("ou-app");
    expect(cratesOf(part)).toEqual(expect.arrayContaining(crates));
  });

  // Without packages/Common installed, ou-realtime's live-update client test
  // fails under OU_TEST_REQUIRE_SERVICES=1 (#21817).
  test("install packages/Common wherever a crate's tests run the Dashboard live-update client", () => {
    const install = job.steps.findIndex((step) => {
      return (
        step.uses === "./.github/actions/npm-install" &&
        step.with &&
        step.with["working-directory"] === "packages/Common"
      );
    });
    expect(install).toBeGreaterThanOrEqual(0);
    const [, part] = /^matrix\.part == '([^']+)'$/.exec(job.steps[install].if);
    expect(install).toBeLessThan(job.steps.indexOf(testStep));

    const found = spawnSync(
      "git",
      [
        "grep",
        "--files-with-matches",
        "RealtimeAgainstRustServer.test.ts",
        "--",
        "rust",
      ],
      { cwd: REPO_ROOT, encoding: "utf8" },
    );
    const crates = found.stdout
      .trim()
      .split("\n")
      .map((file) => {
        const folder = file.split("/").slice(0, 3).join("/");
        return /^name = "([^"]+)"/m.exec(read(`${folder}/Cargo.toml`))[1];
      });
    expect(crates).toContain("ou-realtime");
    expect(cratesOf(part)).toEqual(expect.arrayContaining(crates));
  });

  test("hand their coverage to the job that adds it up", () => {
    const kept = job.steps.find((step) => {
      return /^actions\/upload-artifact@/.test(step.uses || "");
    });
    const fetched = jobs["rust-coverage"].steps.find((step) => {
      return /^actions\/download-artifact@/.test(step.uses || "");
    });
    expect(kept.with.name).toBe("rust-coverage-${{ matrix.part }}");
    expect(fetched.with.pattern).toBe("rust-coverage-*");
    expect(jobs["rust-coverage"].needs).toBe("check-and-test");
  });
});

describe("the coverage of the parts together", () => {
  const source = "/home/runner/work/oneuptime/oneuptime/rust";
  const lcov = (file, lines) => {
    return [
      `SF:${source}/${file}`,
      ...lines.map(([line, count]) => {
        return `DA:${line},${count}`;
      }),
      "end_of_record",
      "",
    ].join("\n");
  };

  test("counts a line as run when the tests of any part ran it", () => {
    const files = new Map();
    addPart(
      files,
      lcov("crates/ou-app/src/lib.rs", [
        [1, 3],
        [2, 0],
        [3, 0],
      ]),
    );
    addPart(
      files,
      lcov("crates/ou-app/src/lib.rs", [
        [1, 0],
        [2, 5],
        [3, 0],
        [4, 1],
      ]) + lcov("bins/oneuptime/src/main.rs", [[1, 0]]),
    );

    expect(table(files).split("\n").slice(2)).toEqual([
      "| ou-app | 4 | 1 | 75.0% |",
      "| oneuptime | 1 | 1 | 0.0% |",
      "| **All** | 5 | 2 | 60.0% |",
    ]);
  });

  test("names the crate a file belongs to", () => {
    expect(crateOf(`${source}/crates/ou-db-pg/src/rbac/mod.rs`)).toBe(
      "ou-db-pg",
    );
    expect(crateOf("/rustc/1234/library/core/src/option.rs")).toBe(
      "other files",
    );
  });
});

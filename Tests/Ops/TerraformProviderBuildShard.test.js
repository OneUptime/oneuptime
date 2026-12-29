"use strict";

/**
 * Tests for sharded Terraform provider builds and prebuilt-asset publishing:
 *
 *  - Scripts/TerraformProvider/GoreleaserTargets.js: parses the real
 *    .goreleaser.yml matrix, renders per-shard configs by adding non-shard
 *    targets to `ignore:`, verifies collected prebuilt zip archives against
 *    .goreleaser.yml, and writes GoReleaser-compatible SHA256SUMS.
 *  - Scripts/TerraformProvider/build-release-shard.sh: builds a shard of
 *    targets with a deterministic commit timestamp and copies only that
 *    shard's archives to --output-dir.
 *  - Scripts/TerraformProvider/publish-terraform-provider.sh with
 *    --prebuilt-provider-dir and --prebuilt-zips-dir: publishes without
 *    regenerating or running GoReleaser again, while still refusing missing
 *    archives before pushing and falling back to building from the tagged
 *    commit in heal and --republish-from modes.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
  parseTargetsFromConfig,
  renderShardConfig,
  verifyPrebuiltZips,
  writeSha256Sums,
} = require("../../Scripts/TerraformProvider/GoreleaserTargets");
const { parseSums } = require("../../Scripts/TerraformProvider/ProviderRelease");
const {
  PLATFORMS,
  PROVIDER,
  ProviderPublishWorld,
  callsOf,
  providerTree,
  writesToGitHub,
} = require("./Utils/ProviderPublishWorld");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TARGETS_HELPER = path.join(
  REPO_ROOT,
  "Scripts/TerraformProvider/GoreleaserTargets.js",
);
const SHARD_SCRIPT = path.join(
  REPO_ROOT,
  "Scripts/TerraformProvider/build-release-shard.sh",
);
const GENERATOR_TS = path.join(
  REPO_ROOT,
  "Scripts/TerraformProvider/Core/TerraformProviderGenerator.ts",
);

const RELEASE_SHARDS = [
  "linux_amd64,linux_arm64,linux_386,linux_arm,solaris_amd64",
  "darwin_amd64,darwin_arm64,windows_amd64,windows_arm64,windows_386",
  "freebsd_amd64,freebsd_arm64,freebsd_386,freebsd_arm",
  "openbsd_amd64,openbsd_arm64,openbsd_386,openbsd_arm",
];

const RUN_TIMEOUT = 60000;

function realGoreleaserTemplate() {
  const source = fs.readFileSync(GENERATOR_TS, "utf8");
  const match = source.match(
    /const goReleaserContent: string = `([\s\S]*?)`\.trim\(\);/,
  );
  if (!match) {
    throw new Error(`Could not extract .goreleaser.yml from ${GENERATOR_TS}`);
  }
  return match[1]
    .replace(/\$\{this\.config\.providerName\}/g, "oneuptime")
    .replace(/\\\$\{/g, "${")
    .trim();
}

function sha256(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function writeFiles(dir, files) {
  for (const [rel, content] of Object.entries(files)) {
    const full = path.join(dir, rel);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content);
  }
}

describe("GoreleaserTargets.js", () => {
  const realYaml = realGoreleaserTemplate();

  test("extracts all 18 release targets from TerraformProviderGenerator.ts's .goreleaser.yml (ignoring Go-dropped windows/arm)", () => {
    const targets = parseTargetsFromConfig(realYaml);
    expect(targets).toEqual([
      "darwin_amd64",
      "darwin_arm64",
      "freebsd_386",
      "freebsd_amd64",
      "freebsd_arm",
      "freebsd_arm64",
      "linux_386",
      "linux_amd64",
      "linux_arm",
      "linux_arm64",
      "openbsd_386",
      "openbsd_amd64",
      "openbsd_arm",
      "openbsd_arm64",
      "solaris_amd64",
      "windows_386",
      "windows_amd64",
      "windows_arm64",
    ]);
  });

  test("the 4 release shards partition all 18 targets with no overlap and valid GoReleaser YAML", () => {
    const allTargets = parseTargetsFromConfig(realYaml);
    const seen = new Set();

    for (const shardCsv of RELEASE_SHARDS) {
      const requested = shardCsv.split(",").sort();
      const rendered = renderShardConfig(realYaml, requested);
      const parsedYaml = yaml.load(rendered);

      expect(parsedYaml.version).toBe(2);
      expect(parsedYaml.builds[0].flags).toEqual([
        "-trimpath",
        "-buildvcs=false",
      ]);
      expect(parsedYaml.builds[0].mod_timestamp).toBe("{{ .CommitTimestamp }}");
      expect(parsedYaml.archives[0].files[0].info.mtime).toBe(
        "{{ .CommitDate }}",
      );

      expect(parseTargetsFromConfig(rendered)).toEqual(requested);
      for (const target of requested) {
        expect(seen.has(target)).toBe(false);
        seen.add(target);
      }
    }

    expect(Array.from(seen).sort()).toEqual(allTargets);
  });

  test("release.yml terraform-provider-build matrix shards partition all 18 targets with no overlap", () => {
    const release = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github/workflows/release.yml"),
        "utf8",
      ),
    );
    const matrix =
      release.jobs["terraform-provider-build"].strategy.matrix.include;
    const allTargets = parseTargetsFromConfig(realYaml);
    const seen = [];
    for (const entry of matrix) {
      const shardTargets = entry.targets.split(",").map((t) => {
        return t.trim();
      });
      seen.push(...shardTargets);
    }
    expect(new Set(seen).size).toBe(seen.length);
    expect([...seen].sort()).toEqual(allTargets);
  });

  test("release.yml generate-terraform-provider upload includes hidden files so .goreleaser.yml is preserved", () => {
    const release = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github/workflows/release.yml"),
        "utf8",
      ),
    );
    const generateJob = release.jobs["generate-terraform-provider"];
    expect(generateJob).toBeDefined();
    const uploadStep = (generateJob.steps || []).find((step) => {
      return step.name === "Upload generated Terraform provider";
    });
    expect(uploadStep).toBeDefined();
    expect(uploadStep.uses).toMatch(/^actions\/upload-artifact@/);
    expect(uploadStep.with["include-hidden-files"]).toBe(true);
  });

  test("terraform-provider-e2e.yml builds terraform-provider-oneuptime before validate-docs-examples.sh when using provider_artifact", () => {
    const e2eWorkflow = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github/workflows/terraform-provider-e2e.yml"),
        "utf8",
      ),
    );
    const steps = e2eWorkflow.jobs["terraform-e2e-tests"].steps || [];
    const buildIdx = steps.findIndex((step) => {
      return (
        step["working-directory"] === "Terraform/terraform-provider-oneuptime" &&
        typeof step.run === "string" &&
        step.run.includes("go build -o terraform-provider-oneuptime") &&
        typeof step.if === "string" &&
        step.if.includes("inputs.provider_artifact != ''")
      );
    });
    const validateIdx = steps.findIndex((step) => {
      return (
        typeof step.run === "string" &&
        step.run.includes("validate-docs-examples.sh")
      );
    });
    expect(buildIdx).toBeGreaterThan(-1);
    expect(validateIdx).toBeGreaterThan(-1);
    expect(buildIdx).toBeLessThan(validateIdx);
  });

  test("renderShardConfig rejects unknown or empty targets and handles configs without ignore:", () => {
    expect(() => {
      renderShardConfig(realYaml, []);
    }).toThrow(/At least one target/);
    expect(() => {
      renderShardConfig(realYaml, ["plan9_amd64"]);
    }).toThrow(/Unknown target.*plan9_amd64/);

    const withoutIgnore = [
      "version: 2",
      "builds:",
      "  - binary: terraform-provider-oneuptime",
      "    goos:",
      "      - linux",
      "    goarch:",
      "      - amd64",
      "      - arm64",
      "    flags:",
      "      - -trimpath",
      "",
    ].join("\n");
    const rendered = renderShardConfig(withoutIgnore, ["linux_amd64"]);
    expect(yaml.load(rendered).builds[0].ignore).toEqual([
      { goos: "linux", goarch: "arm64" },
    ]);
    expect(parseTargetsFromConfig(rendered)).toEqual(["linux_amd64"]);
  });

  test("verifyPrebuiltZips detects exact match, missing, extra, and empty archives", () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "tf-targets-"));
    try {
      const configPath = path.join(tmp, ".goreleaser.yml");
      const zipsDir = path.join(tmp, "zips");
      fs.writeFileSync(configPath, realYaml);
      fs.mkdirSync(zipsDir);

      const allTargets = parseTargetsFromConfig(realYaml);
      for (const target of allTargets) {
        fs.writeFileSync(
          path.join(zipsDir, `terraform-provider-oneuptime_1.2.3_${target}.zip`),
          `zip-bytes-${target}`,
        );
      }

      expect(verifyPrebuiltZips(configPath, zipsDir, "oneuptime", "1.2.3")).toEqual(
        {
          expected: allTargets
            .map((t) => {
              return `terraform-provider-oneuptime_1.2.3_${t}.zip`;
            })
            .sort(),
          missing: [],
          extra: [],
          empty: [],
        },
      );

      // Remove one, empty another, add an extra zip.
      fs.rmSync(
        path.join(zipsDir, "terraform-provider-oneuptime_1.2.3_solaris_amd64.zip"),
      );
      fs.writeFileSync(
        path.join(zipsDir, "terraform-provider-oneuptime_1.2.3_linux_amd64.zip"),
        "",
      );
      fs.writeFileSync(
        path.join(zipsDir, "terraform-provider-oneuptime_1.2.3_plan9_amd64.zip"),
        "unexpected",
      );

      const result = verifyPrebuiltZips(
        configPath,
        zipsDir,
        "oneuptime",
        "1.2.3",
      );
      expect(result.missing).toEqual([
        "terraform-provider-oneuptime_1.2.3_solaris_amd64.zip",
      ]);
      expect(result.extra).toEqual([
        "terraform-provider-oneuptime_1.2.3_plan9_amd64.zip",
      ]);
      expect(result.empty).toEqual([
        "terraform-provider-oneuptime_1.2.3_linux_amd64.zip",
      ]);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });

  test("writeSha256Sums writes GoReleaser-format SHA256SUMS matching ProviderRelease.parseSums", () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "tf-sums-"));
    try {
      const zipA = Buffer.from("zip-a-bytes");
      const zipB = Buffer.from("zip-b-bytes");
      const manifest = Buffer.from('{"version":1}\n');
      fs.writeFileSync(
        path.join(tmp, "terraform-provider-oneuptime_2.0.0_darwin_arm64.zip"),
        zipA,
      );
      fs.writeFileSync(
        path.join(tmp, "terraform-provider-oneuptime_2.0.0_linux_amd64.zip"),
        zipB,
      );
      fs.writeFileSync(
        path.join(tmp, "terraform-provider-oneuptime_2.0.0_manifest.json"),
        manifest,
      );
      fs.writeFileSync(path.join(tmp, "ignored.txt"), "not checksummed");

      const sumsPath = writeSha256Sums(tmp, "oneuptime", "2.0.0");
      expect(path.basename(sumsPath)).toBe(
        "terraform-provider-oneuptime_2.0.0_SHA256SUMS",
      );
      const parsed = parseSums(fs.readFileSync(sumsPath, "utf8"));
      expect(parsed).toEqual(
        new Map([
          ["terraform-provider-oneuptime_2.0.0_darwin_arm64.zip", sha256(zipA)],
          ["terraform-provider-oneuptime_2.0.0_linux_amd64.zip", sha256(zipB)],
          [
            "terraform-provider-oneuptime_2.0.0_manifest.json",
            sha256(manifest),
          ],
        ]),
      );
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });

  test("CLI subcommands work and exit non-zero on verification failures", () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "tf-cli-"));
    try {
      const configPath = path.join(tmp, ".goreleaser.yml");
      const shardOut = path.join(tmp, "shard.yml");
      const zipsDir = path.join(tmp, "zips");
      fs.writeFileSync(configPath, realYaml);
      fs.mkdirSync(zipsDir);

      const listRes = spawnSync(
        process.execPath,
        [TARGETS_HELPER, "list", configPath],
        { encoding: "utf8" },
      );
      expect(listRes.status).toBe(0);
      expect(listRes.stdout.trim().split("\n")).toHaveLength(18);

      const shardRes = spawnSync(
        process.execPath,
        [
          TARGETS_HELPER,
          "shard-config",
          configPath,
          "linux_amd64,solaris_amd64",
          shardOut,
        ],
        { encoding: "utf8" },
      );
      expect(shardRes.status).toBe(0);
      expect(
        parseTargetsFromConfig(fs.readFileSync(shardOut, "utf8")),
      ).toEqual(["linux_amd64", "solaris_amd64"]);

      const badVerify = spawnSync(
        process.execPath,
        [TARGETS_HELPER, "verify-zips", configPath, zipsDir, "oneuptime", "1.0.0"],
        { encoding: "utf8" },
      );
      expect(badVerify.status).toBe(1);
      expect(badVerify.stderr).toContain("missing expected archive");
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});

describe("build-release-shard.sh", () => {
  function setupFakeToolchain(workDir, { omitTarget = "" } = {}) {
    const binDir = path.join(workDir, "bin");
    const logFile = path.join(workDir, "goreleaser.log");
    fs.mkdirSync(binDir, { recursive: true });
    fs.writeFileSync(
      path.join(binDir, "go"),
      '#!/bin/sh\necho "go version go1.25.4 linux/amd64"\n',
      { mode: 0o755 },
    );
    const fakeGoreleaser = `#!/usr/bin/env node
"use strict";
const fs = require("fs");
const path = require("path");
const { execFileSync } = require("child_process");
const { parseTargetsFromConfig } = require(${JSON.stringify(TARGETS_HELPER)});

const args = process.argv.slice(2);
const configIdx = args.indexOf("--config");
const configPath = args[configIdx + 1];
const targets = parseTargetsFromConfig(fs.readFileSync(configPath, "utf8"));
const tag = process.env.GORELEASER_CURRENT_TAG || "";
const commitDate = execFileSync("git", ["show", "-s", "--format=%cI", "HEAD"], { encoding: "utf8" }).trim();
const remoteUrl = execFileSync("git", ["ls-remote", "--get-url"], { encoding: "utf8" }).trim();
fs.writeFileSync(${JSON.stringify(logFile)}, JSON.stringify({ args, tag, commitDate, remoteUrl, targets }, null, 2));

const version = tag.replace(/^v/, "");
const dist = path.join(process.cwd(), "dist");
fs.mkdirSync(dist, { recursive: true });
for (const target of targets) {
  if (target === ${JSON.stringify(omitTarget)}) {
    continue;
  }
  fs.writeFileSync(path.join(dist, "terraform-provider-oneuptime_" + version + "_" + target + ".zip"), "built-" + target);
}
`;
    fs.writeFileSync(path.join(binDir, "goreleaser"), fakeGoreleaser, {
      mode: 0o755,
    });
    return { binDir, logFile };
  }

  test("builds only the requested shard targets with the given commit date and copies them to --output-dir", () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "tf-shard-e2e-"));
    try {
      const providerDir = path.join(tmp, "provider");
      const outputDir = path.join(tmp, "out");
      writeFiles(providerDir, {
        ".goreleaser.yml": realGoreleaserTemplate(),
        "go.mod": "module example.com/test\n\ngo 1.24\n",
        "main.go": "package main\nfunc main() {}\n",
        LICENSE: "Apache-2.0\n",
        "README.md": "# Test\n",
      });
      const { binDir, logFile } = setupFakeToolchain(tmp);

      const commitDate = "2026-11-28T12:34:56+00:00";
      const result = spawnSync(
        "bash",
        [
          SHARD_SCRIPT,
          "--version",
          "18.1.0",
          "--targets",
          "linux_amd64,solaris_amd64",
          "--provider-dir",
          providerDir,
          "--output-dir",
          outputDir,
          "--commit-date",
          commitDate,
          "--parallelism",
          "2",
        ],
        {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${binDir}${path.delimiter}${process.env.PATH}`,
          },
        },
      );

      expect(result.status).toBe(0);
      const recorded = JSON.parse(fs.readFileSync(logFile, "utf8"));
      expect(recorded.tag).toBe("v18.1.0");
      // Git 2.56+ formats %cI UTC timestamps with "Z" instead of "+00:00".
      expect(recorded.commitDate).toMatch(
        /^2026-11-28T12:34:56(?:\+00:00|Z)$/,
      );
      expect(new Date(recorded.commitDate).toISOString()).toBe(
        new Date(commitDate).toISOString(),
      );
      expect(recorded.targets).toEqual(["linux_amd64", "solaris_amd64"]);
      expect(recorded.remoteUrl).toBe(
        "https://github.com/OneUptime/terraform-provider-oneuptime.git",
      );
      expect(recorded.args).toContain("--parallelism");
      expect(recorded.args).toContain("2");
      expect(recorded.args).toContain("--skip=publish,sign,validate");

      expect(fs.readdirSync(outputDir).sort()).toEqual([
        "terraform-provider-oneuptime_18.1.0_linux_amd64.zip",
        "terraform-provider-oneuptime_18.1.0_solaris_amd64.zip",
      ]);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });

  test("fails when an expected shard archive is missing", () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "tf-shard-missing-"));
    try {
      const providerDir = path.join(tmp, "provider");
      const outputDir = path.join(tmp, "out");
      writeFiles(providerDir, {
        ".goreleaser.yml": realGoreleaserTemplate(),
        "go.mod": "module example.com/test\n\ngo 1.24\n",
      });
      const { binDir } = setupFakeToolchain(tmp, {
        omitTarget: "solaris_amd64",
      });

      const result = spawnSync(
        "bash",
        [
          SHARD_SCRIPT,
          "--version",
          "18.1.0",
          "--targets",
          "linux_amd64,solaris_amd64",
          "--provider-dir",
          providerDir,
          "--output-dir",
          outputDir,
        ],
        {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${binDir}${path.delimiter}${process.env.PATH}`,
          },
        },
      );

      expect(result.status).toBe(1);
      expect(result.stderr).toContain(
        "terraform-provider-oneuptime_18.1.0_solaris_amd64.zip",
      );
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});

describe("publish-terraform-provider.sh with --prebuilt-provider-dir and --prebuilt-zips-dir", () => {
  let world;

  beforeEach(async () => {
    world = await new ProviderPublishWorld().start();
  });

  afterEach(async () => {
    if (world) {
      await world.remove();
      world = null;
    }
  });

  function stagePrebuiltProvider(version) {
    const dir = path.join(world.work, "prebuilt-provider");
    writeFiles(dir, providerTree(version));
    return dir;
  }

  function stagePrebuiltZips(version, platforms = PLATFORMS) {
    const dir = path.join(world.work, "prebuilt-zips");
    fs.mkdirSync(dir, { recursive: true });
    const hashes = new Map();
    for (const platform of platforms) {
      const name = `${PROVIDER}_${version}_${platform}.zip`;
      const bytes = Buffer.from(`prebuilt-zip-${platform}-${version}\n`);
      fs.writeFileSync(path.join(dir, name), bytes);
      hashes.set(name, sha256(bytes));
    }
    return { dir, hashes };
  }

  test(
    "publishes whole from prebuilt provider + zips without running npm generate or goreleaser release",
    async () => {
      const version = "1.1.0";
      const prebuiltProvider = stagePrebuiltProvider(version);
      const { dir: prebuiltZips, hashes } = stagePrebuiltZips(version);

      const result = await world.run([
        "--version",
        version,
        "--prebuilt-provider-dir",
        prebuiltProvider,
        "--prebuilt-zips-dir",
        prebuiltZips,
      ]);

      expect(result.status).toBe(0);
      expect(callsOf(result, "npm")).toEqual([]);
      expect(callsOf(result, "goreleaser")).toEqual([]);
      expect(
        callsOf(result, "gpg").some((call) => {
          return call.args.includes("--detach-sig");
        }),
      ).toBe(true);
      expect(
        callsOf(result, "gpg").some((call) => {
          return call.args.includes("--verify");
        }),
      ).toBe(true);

      const [release] = world.releasesOf(`v${version}`);
      expect(release.draft).toBe(false);
      for (const [name, expectedHash] of hashes.entries()) {
        const uploaded = release.assets.find((asset) => {
          return asset.name === name;
        });
        expect(uploaded).toBeDefined();
        expect(uploaded.digest).toBe(`sha256:${expectedHash}`);
      }
      expect(
        release.assets.some((a) => {
          return a.name === `${PROVIDER}_${version}_SHA256SUMS`;
        }),
      ).toBe(true);
      expect(
        release.assets.some((a) => {
          return a.name === `${PROVIDER}_${version}_SHA256SUMS.sig`;
        }),
      ).toBe(true);
      expect(
        release.assets.some((a) => {
          return a.name === `${PROVIDER}_${version}_manifest.json`;
        }),
      ).toBe(true);

      // The pushed provider commit carries the same committer date as OneUptime HEAD
      // so rebuilding from the tag later reproduces the exact zip timestamps.
      const rootDate = world.git(
        world.root,
        "show",
        "-s",
        "--format=%cI",
        "HEAD",
      );
      const providerDate = world.git(
        world.work,
        "--git-dir",
        world.remote,
        "show",
        "-s",
        "--format=%cI",
        `v${version}^{commit}`,
      );
      expect(providerDate).toBe(rootDate);
    },
    RUN_TIMEOUT,
  );

  test(
    "aborts before pushing anything when a prebuilt zip is missing",
    async () => {
      const version = "1.1.0";
      const prebuiltProvider = stagePrebuiltProvider(version);
      const { dir: prebuiltZips } = stagePrebuiltZips(version, [PLATFORMS[0]]);

      const result = await world.run([
        "--version",
        version,
        "--prebuilt-provider-dir",
        prebuiltProvider,
        "--prebuilt-zips-dir",
        prebuiltZips,
      ]);

      expect(result.status).not.toBe(0);
      expect(result.output).toContain("do not match .goreleaser.yml");
      expect(world.remoteRefOrNull(`refs/tags/v${version}`)).toBeNull();
      expect(writesToGitHub(result)).toEqual([]);
    },
    RUN_TIMEOUT,
  );

  test(
    "ignores --prebuilt-zips-dir in heal mode and rebuilds from the tagged commit",
    async () => {
      const version = "1.1.0";
      // Seed a remote tag without a published GitHub release (an earlier run
      // stopped after pushing its tag).
      world.seedRelease(version, providerTree(version));
      world.changeState((state) => {
        state.releases = [];
      });

      const prebuiltProvider = stagePrebuiltProvider(version);
      const { dir: prebuiltZips } = stagePrebuiltZips(version);

      const result = await world.run([
        "--version",
        version,
        "--prebuilt-provider-dir",
        prebuiltProvider,
        "--prebuilt-zips-dir",
        prebuiltZips,
      ]);

      expect(result.status).toBe(0);
      expect(result.output).toContain("Ignoring --prebuilt-zips-dir");
      expect(callsOf(result, "goreleaser")).toHaveLength(1);
      const [release] = world.releasesOf(`v${version}`);
      expect(release.draft).toBe(false);
    },
    RUN_TIMEOUT,
  );

  test(
    "ignores --prebuilt-zips-dir in --republish-from mode and rebuilds from the republished tag",
    async () => {
      world.seedRelease("1.0.0", providerTree("1.0.0"));
      const { dir: prebuiltZips } = stagePrebuiltZips("1.0.1");

      const result = await world.run([
        "--republish-from",
        "v1.0.0",
        "--version",
        "1.0.1",
        "--prebuilt-zips-dir",
        prebuiltZips,
      ]);

      expect(result.status).toBe(0);
      expect(result.output).toContain("Ignoring --prebuilt-zips-dir");
      expect(callsOf(result, "goreleaser")).toHaveLength(1);
      const [release] = world.releasesOf("v1.0.1");
      expect(release.draft).toBe(false);
    },
    RUN_TIMEOUT,
  );
});

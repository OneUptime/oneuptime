"use strict";

/**
 * Verifies #14070: releases compile and ship the native Rust `oneuptime-agent`
 * binary across all six host platforms (linux/darwin/windows x amd64/arm64),
 * package deterministic backward-compatible `oneuptime-infrastructure-agent`
 * archives, .deb/.rpm packages, Windows .msi installers, CycloneDX 1.6 SBOMs,
 * checksums, Homebrew cask, and winget manifests, attach them to GitHub
 * Releases with `--when-published verify-checksums`, and publish them to
 * packages.oneuptime.com, OneUptime/homebrew-tap, and microsoft/winget-pkgs.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
  needsOf,
  ancestorsOf,
  afterEveryNeedSucceeded,
  stepCommand,
} = require("./Utils/ReleaseWorkflow");
const { parseXml, childrenNamed } = require("./Utils/Xml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RELEASE = ".github/workflows/release.yml";
const SCRIPTS = "Scripts/PackageManagers";
const WXS = `${SCRIPTS}/windows/oneuptime-infrastructure-agent.wxs`;
const ENVIRONMENT = "package-managers";
const PACKAGES_ARTIFACT = "release-infrastructure-agent";
const MANIFESTS_ARTIFACT = "infrastructure-agent-package-manifests";
const VERSION_EXPRESSION = "${{ needs.read-version.outputs.major_minor }}";

// Preserved from legacy Go MSI so existing Windows fleets upgrade in place.
const UPGRADE_CODE = "ABCDDCBA-7349-453F-94F6-BCB5110BA8FD";
const COMPONENT_GUID = "ABCDDCBA-83F1-4F22-985B-FDB3C8ABD474";

const E2E_JOBS = [
  "test-e2e-release-saas",
  "test-e2e-release-self-hosted",
  "test-e2e-release-enterprise",
];

const PUBLISH_JOBS = {
  "publish-infrastructure-agent-apt-yum": {
    script: `${SCRIPTS}/PublishPackageRepository.sh`,
    secrets: ["PACKAGE_REPOSITORY_DEPLOY_KEY", "GPG_PRIVATE_KEY"],
    env: ["PACKAGE_VERSION", "PACKAGES_DIR"],
    artifact: PACKAGES_ARTIFACT,
  },
  "publish-infrastructure-agent-homebrew": {
    script: `${SCRIPTS}/PublishHomebrewCask.sh`,
    secrets: ["HOMEBREW_TAP_DEPLOY_KEY"],
    env: ["PACKAGE_VERSION", "CASK_FILE"],
    artifact: MANIFESTS_ARTIFACT,
  },
  "publish-infrastructure-agent-winget": {
    script: `${SCRIPTS}/PublishWingetManifests.sh`,
    secrets: ["WINGET_GITHUB_TOKEN"],
    env: ["PACKAGE_VERSION", "WINGET_MANIFESTS", "WINGET_FORK_OWNER"],
    artifact: MANIFESTS_ARTIFACT,
  },
};

const PUBLISH_JOB_NAMES = Object.keys(PUBLISH_JOBS);

const ISOLATED_GIT = {
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_TERMINAL_PROMPT: "0",
};

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function sha256File(filePath) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(filePath))
    .digest("hex");
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    timeout: 120000,
    ...options,
  });
  if (result.error) {
    throw result.error;
  }
  return result;
}

function runStepScript(script, options = {}) {
  const result = spawnSync("bash", ["--norc", "-e", "-c", script], {
    encoding: "utf8",
    timeout: 120000,
    ...options,
  });
  if (result.error) {
    throw result.error;
  }
  return result;
}

function stepsUsing(job, action) {
  return (job.steps || []).filter((step) => {
    return (step.uses || "").startsWith(`${action}@`);
  });
}

function downloadOf(job, artifact) {
  return stepsUsing(job, "actions/download-artifact").find((step) => {
    return step.with.name === artifact;
  });
}

function only(node, name) {
  const matches = childrenNamed(node, name);
  if (matches.length !== 1) {
    throw new Error(
      `<${node.name}> has ${matches.length} <${name}> elements; expected one`,
    );
  }
  return matches[0];
}

function descendants(node, name) {
  return node.children.flatMap((child) => {
    return [
      ...(child.name === name ? [child] : []),
      ...descendants(child, name),
    ];
  });
}

function makeFakeAgentBinaries(dir) {
  const targets = [
    ["linux", "amd64", "oneuptime-agent"],
    ["linux", "arm64", "oneuptime-agent"],
    ["darwin", "amd64", "oneuptime-agent"],
    ["darwin", "arm64", "oneuptime-agent"],
    ["freebsd", "amd64", "oneuptime-agent"],
    ["windows", "amd64", "oneuptime-agent.exe"],
    ["windows", "arm64", "oneuptime-agent.exe"],
  ];
  for (const [osName, arch, bin] of targets) {
    const sub = path.join(dir, `oneuptime-agent-binary-${osName}-${arch}`);
    fs.mkdirSync(sub, { recursive: true });
    const file = path.join(sub, bin);
    if (osName === "windows") {
      fs.writeFileSync(file, `MZ-fake-oneuptime-agent-${osName}-${arch}\n`);
    } else {
      fs.writeFileSync(
        file,
        `#!/bin/sh\necho "oneuptime-agent ${osName}/${arch}"\n`,
        { mode: 0o755 },
      );
    }
  }
}

function installFakeRpmbuild(binDir, specLogFile) {
  const script = path.join(binDir, "rpmbuild");
  fs.writeFileSync(
    script,
    [
      "#!/usr/bin/env bash",
      "set -euo pipefail",
      'target=""',
      'topdir=""',
      'spec=""',
      "while (($# > 0)); do",
      '  case "$1" in',
      '    --target) target="$2"; shift 2 ;;',
      "    --define)",
      '      if [[ "$2" == _topdir* ]]; then topdir="${2#_topdir }"; fi',
      "      shift 2 ;;",
      "    -bb|--quiet) shift ;;",
      '    *) spec="$1"; shift ;;',
      "  esac",
      "done",
      'arch="${target%%-*}"',
      'name="$(awk \'/^Name:/ { print $2 }\' "$spec")"',
      'version="$(awk \'/^Version:/ { print $2 }\' "$spec")"',
      'release="$(awk \'/^Release:/ { print $2 }\' "$spec")"',
      `cp "$spec" "${specLogFile}.$arch"`,
      'mkdir -p "$topdir/RPMS/$arch"',
      'out="$topdir/RPMS/$arch/${name}-${version}-${release}.${arch}.rpm"',
      'printf "FAKE-RPM %s %s %s %s %s\\n" "$name" "$version" "$release" "$arch" "${SOURCE_DATE_EPOCH:-}" >"$out"',
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
}

function installFakeSyft(binDir, { emptyComponents = false } = {}) {
  const script = path.join(binDir, "syft");
  const componentsJson = emptyComponents
    ? "[]"
    : '[{"name":"ou-agent","version":"18.8.0","type":"library"}]';
  fs.writeFileSync(
    script,
    [
      "#!/usr/bin/env bash",
      "set -euo pipefail",
      'target="$1"',
      "shift",
      'out=""',
      "while (($# > 0)); do",
      '  case "$1" in',
      '    --output) out="${2#cyclonedx-json@1.6=}"; shift 2 ;;',
      "    *) shift ;;",
      "  esac",
      "done",
      'rand_uuid="$(python3 -c "import uuid; print(uuid.uuid4())")"',
      'now="$(python3 -c "import datetime; print(datetime.datetime.now(datetime.timezone.utc).isoformat())")"',
      `printf '{"bomFormat":"CycloneDX","specVersion":"1.6","serialNumber":"urn:uuid:%s","metadata":{"timestamp":"%s","component":{"name":"%s"}},"components":%s}' "$rand_uuid" "$now" "$target" '${componentsJson}' >"$out"`,
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
}

const jobs = yaml.load(read(RELEASE)).jobs;

// A program built out of the whole workspace has libraries with what every other
// package asks of them too: the agent and the command line tool had the server's
// OpenSSL, which each system has to be able to compile.
describe("the programs people install are built from their own package", () => {
  test.each([
    RELEASE,
    ".github/workflows/test.cli.yaml",
    ".github/workflows/test.infrastructure-agent-service.yaml",
    "rust/Dockerfile.oneuptime-agent",
    "rust/Dockerfile.resource-ai-agent",
  ])("%s", (file) => {
    const builds = read(file)
      .split("\n")
      .filter((line) => {
        return /cargo build .*oneuptime-(agent|cli)\b/.test(line);
      });

    expect(builds).not.toHaveLength(0);
    for (const build of builds) {
      expect(build).toMatch(/ -p oneuptime-(agent|cli)\b/);
    }
  });
});

describe(`${RELEASE}: native Rust oneuptime-agent build and packaging jobs`, () => {
  const build = jobs["oneuptime-agent-build"];
  const pkg = jobs["infrastructure-agent-build"];

  test("compiles rust/bins/oneuptime-agent for all 7 host targets with --locked", () => {
    expect(build).toBeDefined();
    expect(build.if).toBe("github.ref == 'refs/heads/release'");
    expect(build.permissions).toEqual({ contents: "read" });
    expect(needsOf(build)).toEqual(["read-version"]);
    expect(Number.isInteger(build["timeout-minutes"])).toBe(true);

    const targets = build.strategy.matrix.include.map((leg) => {
      return `${leg.os}/${leg.arch}:${leg.target}`;
    });
    expect(targets).toEqual([
      "linux/amd64:x86_64-unknown-linux-musl",
      "linux/arm64:aarch64-unknown-linux-musl",
      "darwin/amd64:x86_64-apple-darwin",
      "darwin/arm64:aarch64-apple-darwin",
      "freebsd/amd64:x86_64-unknown-freebsd",
      "windows/amd64:x86_64-pc-windows-msvc",
      "windows/arm64:aarch64-pc-windows-msvc",
    ]);

    const buildStep = build.steps.find((step) => {
      return step.name === "Build native oneuptime-agent binary";
    });
    expect(buildStep["working-directory"]).toBe("rust");
    expect(buildStep.env).toEqual(
      expect.objectContaining({
        APP_VERSION: VERSION_EXPRESSION,
      }),
    );
    expect(buildStep.run).toBe(
      "cargo build --release --locked -p oneuptime-agent --target ${{ matrix.target }}",
    );

    const upload = stepsUsing(build, "actions/upload-artifact");
    expect(upload).toHaveLength(1);
    expect(upload[0].with.name).toBe(
      "oneuptime-agent-binary-${{ matrix.os }}-${{ matrix.arch }}",
    );
    expect(upload[0].with["if-no-files-found"]).toBe("error");
  });

  test("infrastructure-agent-build packages the 6 Rust binaries with PackageRustAgentRelease.sh and BuildMsi.sh", () => {
    expect(pkg).toBeDefined();
    expect([...needsOf(pkg)].sort()).toEqual([
      "oneuptime-agent-build",
      "read-version",
    ]);
    expect(pkg.if).toBe("github.ref == 'refs/heads/release'");
    expect(pkg.permissions).toEqual({ contents: "read" });
    expect(Number.isInteger(pkg["timeout-minutes"])).toBe(true);

    const commands = pkg.steps.map(stepCommand).join("\n");
    expect(commands).toContain(
      "bash ./Scripts/PackageManagers/PackageRustAgentRelease.sh",
    );
    expect(commands).toContain("--with-sboms");
    expect(commands).toContain("bash ./Scripts/PackageManagers/BuildMsi.sh");
    expect(commands).not.toContain("goreleaser");
    expect(commands).not.toContain("agents/InfrastructureAgent");

    const uploads = stepsUsing(pkg, "actions/upload-artifact");
    expect(
      uploads.map((step) => {
        return step.with.name;
      }),
    ).toEqual([PACKAGES_ARTIFACT, MANIFESTS_ARTIFACT]);

    // Values handed to scripts come from env, never ${{ }} in run:.
    const interpolatedRuns = pkg.steps
      .filter((step) => {
        return stepCommand(step).includes("${{");
      })
      .map((step) => {
        return step.name || step.uses;
      });
    expect(interpolatedRuns).toEqual([]);
  });

  test("neither oneuptime-agent-build nor infrastructure-agent-build waits for E2E or draft jobs", () => {
    for (const jobName of [
      "oneuptime-agent-build",
      "infrastructure-agent-build",
    ]) {
      const ancestors = ancestorsOf(jobs, jobName);
      for (const late of [
        ...E2E_JOBS,
        "push-release-tags",
        "draft-github-release",
        "publish-npm-packages",
      ]) {
        expect({ jobName, late, waited: ancestors.has(late) }).toEqual({
          jobName,
          late,
          waited: false,
        });
      }
    }
  });

  /*
   * Only the release compiled the agent for Windows and macOS, so a crate it
   * depends on that names errors only Unix has would have broken it on
   * release day (#14564). Rust Test compiles it for each of those targets on
   * every pull request that changes rust/, on the system the release builds
   * it on, and lints the code each system alone builds.
   */
  test("every target it builds is compiled on pull requests (rust.yml's agent-platforms)", () => {
    const rust = yaml.load(read(".github/workflows/rust.yml"));
    expect(rust.on.pull_request.paths).toContain("rust/**");

    const platforms = rust.jobs["agent-platforms"];
    expect(platforms).toBeDefined();
    expect(Number.isInteger(platforms["timeout-minutes"])).toBe(true);
    expect(platforms.strategy["fail-fast"]).toBe(false);

    const releaseRunners = Object.fromEntries(
      build.strategy.matrix.include.map((leg) => {
        return [leg.target, leg.runner];
      }),
    );
    const checkedRunners = Object.fromEntries(
      platforms.strategy.matrix.include.map((leg) => {
        return [leg.target, leg.runner];
      }),
    );
    expect(checkedRunners).toEqual(releaseRunners);

    // One target of each system is linted, warnings denied.
    const linted = platforms.strategy.matrix.include
      .filter((leg) => {
        return leg.lint === "true";
      })
      .map((leg) => {
        return leg.target;
      })
      .sort();
    expect(linted).toEqual([
      "aarch64-apple-darwin",
      "x86_64-pc-windows-msvc",
      "x86_64-unknown-freebsd",
      "x86_64-unknown-linux-musl",
    ]);
    expect(platforms.env.RUSTFLAGS).toBe("-D warnings");

    // The allocator of the static Linux programs is C code.
    const musl = platforms.steps.find((step) => {
      return stepCommand(step).includes("musl-tools");
    });
    expect(musl.if).toBe("endsWith(matrix.target, '-linux-musl')");

    const commands = platforms.steps.map(stepCommand).join("\n");
    expect(commands).toContain(
      'cargo clippy --locked -p oneuptime-agent --all-targets --target "$TARGET" -- -D warnings',
    );
    expect(commands).toContain(
      'cargo check --locked -p oneuptime-agent --target "$TARGET"',
    );
    const toolchain = stepsUsing(platforms, "dtolnay/rust-toolchain");
    expect(toolchain).toHaveLength(1);
    expect(toolchain[0].with.targets).toBe("${{ matrix.target }}");

    // The static Linux programs have a C library of their own, so the agent's
    // tests run with it too, on both of their runners (#22180).
    const tests = platforms.steps.filter((step) => {
      return stepCommand(step).includes("cargo nextest run");
    });
    expect(tests).toHaveLength(1);
    expect(tests[0].if).toBe("endsWith(matrix.target, '-linux-musl')");
    expect(tests[0]["continue-on-error"]).toBeUndefined();
    const words = stepCommand(tests[0]).split(/[\s\\]+/);
    expect(words.join(" ")).toMatch(
      /^cargo nextest run --locked --no-fail-fast --target "\$TARGET" /,
    );
    for (const crate of ["oneuptime-agent", "ou-agent", "ou-connect"]) {
      expect(words).toContain(crate);
    }
  });

  // The packages installed, started, upgraded and removed as a service on
  // each system, as before #14322 (#14469): the release's own MSIs on
  // Windows x64 and Arm, and the docs' commands on Linux and macOS.
  describe("test.infrastructure-agent-service.yaml", () => {
    const SERVICE_TEST =
      ".github/workflows/test.infrastructure-agent-service.yaml";
    const serviceTest = yaml.load(read(SERVICE_TEST));
    const serviceJobs = serviceTest.jobs;
    const windowsLegs = build.strategy.matrix.include.filter((leg) => {
      return leg.os === "windows";
    });

    test("runs for every pull request that changes the agent, its MSI or its checks", () => {
      for (const trigger of [
        serviceTest.on.pull_request,
        serviceTest.on.push,
      ]) {
        expect(trigger.paths).toEqual(
          expect.arrayContaining([
            "rust/bins/oneuptime-agent/**",
            "rust/crates/ou-agent/**",
            "rust/Cargo.lock",
            `${SCRIPTS}/BuildMsi.sh`,
            `${SCRIPTS}/StandInOneUptime.py`,
            `${SCRIPTS}/TestServiceLifecycle.sh`,
            `${SCRIPTS}/windows/**`,
            SERVICE_TEST,
          ]),
        );
      }
      expect(serviceTest.on.push.branches).toEqual(["main"]);
    });

    test("builds every Windows program the release builds, for two versions, and the MSIs with BuildMsi.sh", () => {
      const built = serviceJobs["windows-build"].strategy.matrix.include.map(
        (leg) => {
          return [leg.target, leg.arch];
        },
      );
      expect(built).toEqual(
        windowsLegs.map((leg) => {
          return [leg.target, leg.arch];
        }),
      );
      const buildCommands = serviceJobs["windows-build"].steps
        .map(stepCommand)
        .join("\n");
      expect(buildCommands).toContain("for version in 1.0.0 1.0.1; do");
      expect(buildCommands).toContain(
        'APP_VERSION="$version" cargo build --locked -p oneuptime-agent --target "$TARGET"',
      );
      const msiCommands = serviceJobs["msi-build"].steps
        .map(stepCommand)
        .join("\n");
      expect(msiCommands).toContain(
        "bash ./Scripts/PackageManagers/BuildMsi.sh",
      );
      expect(msiCommands).toContain('--amd64-exe "$programs/agent-amd64.exe"');
      expect(msiCommands).toContain('--arm64-exe "$programs/agent-arm64.exe"');
    });

    test("installs each MSI on its own Windows, and the service on Linux and macOS", () => {
      const windows = serviceJobs.windows;
      expect(windows.needs).toBe("msi-build");
      expect(
        windows.strategy.matrix.include.map((leg) => {
          return [leg.arch, leg.runner];
        }),
      ).toEqual([
        ["amd64", "windows-latest"],
        ["arm64", "windows-11-arm"],
      ]);
      expect(windows.steps.map(stepCommand).join("\n")).toContain(
        "./Scripts/PackageManagers/windows/TestMsiUpgrade.ps1 -Arch $env:ARCH",
      );
      expect(
        fs.existsSync(
          path.join(REPO_ROOT, SCRIPTS, "windows", "TestMsiUpgrade.ps1"),
        ),
      ).toBe(true);

      const unix = serviceJobs.unix;
      expect(
        unix.strategy.matrix.include.map((leg) => {
          return leg.runner;
        }),
      ).toEqual(["ubuntu-latest", "macos-latest"]);
      expect(unix.steps.map(stepCommand).join("\n")).toContain(
        "sudo bash ./Scripts/PackageManagers/TestServiceLifecycle.sh rust/target/debug/oneuptime-agent",
      );
      for (const job of Object.values(serviceJobs)) {
        expect(Number.isInteger(job["timeout-minutes"])).toBe(true);
      }
    });
  });
});

describe.each(PUBLISH_JOB_NAMES)(`${RELEASE}: %s`, (name) => {
  const job = jobs[name];
  const expected = PUBLISH_JOBS[name];
  const steps = job.steps || [];
  const check = steps[0];
  const publish = steps[steps.length - 1];

  test("waits for read-version, infrastructure-agent-build and finalize-github-release with afterEveryNeedSucceeded", () => {
    expect([...needsOf(job)].sort()).toEqual([
      "finalize-github-release",
      "infrastructure-agent-build",
      "read-version",
    ]);
    expect(job.if).toBe(afterEveryNeedSucceeded(job));
  });

  test("uses the package-managers environment, read-only permissions, and a positive timeout", () => {
    expect(job.environment).toBe(ENVIRONMENT);
    expect(job.permissions).toEqual({ contents: "read" });
    expect(Number.isInteger(job["timeout-minutes"])).toBe(true);
    expect(job["timeout-minutes"]).toBeGreaterThan(0);
  });

  test("checks its secrets first, skips with a notice when unset, and gates all later steps", () => {
    expect(check.id).toBe("secrets");
    expect(Object.keys(check.env).sort()).toEqual([...expected.secrets].sort());
    for (const secret of expected.secrets) {
      expect(check.env[secret]).toBe(`\${{ secrets.${secret} }}`);
    }
    for (const step of steps.slice(1)) {
      expect({ step: step.name || step.uses, if: step.if }).toEqual({
        step: step.name || step.uses,
        if: "steps.secrets.outputs.publish == 'true'",
      });
    }

    const work = fs.mkdtempSync(path.join(os.tmpdir(), "agent-secret-check-"));
    try {
      const outcome = (values) => {
        const output = path.join(
          work,
          `out-${Object.values(values).join("-")}`,
        );
        const res = runStepScript(check.run, {
          env: { PATH: process.env.PATH, GITHUB_OUTPUT: output, ...values },
        });
        expect(res.status).toBe(0);
        return {
          output: fs.readFileSync(output, "utf8").trim(),
          notice: /^::notice /m.test(res.stdout),
        };
      };
      const all = Object.fromEntries(
        expected.secrets.map((secret) => {
          return [secret, "set"];
        }),
      );
      expect(outcome(all)).toEqual({ output: "publish=true", notice: false });
      for (const secret of expected.secrets) {
        expect(outcome({ ...all, [secret]: "" })).toEqual({
          output: "publish=false",
          notice: true,
        });
      }
    } finally {
      fs.rmSync(work, { recursive: true, force: true });
    }
  });

  test("runs its script with env vars only and downloads the expected artifact", () => {
    expect(publish.run).toBe(`bash ./${expected.script}`);
    expect(fs.existsSync(path.join(REPO_ROOT, expected.script))).toBe(true);
    expect(Object.keys(publish.env).sort()).toEqual(
      [...expected.env, ...expected.secrets].sort(),
    );
    expect(publish.env.PACKAGE_VERSION).toBe(VERSION_EXPRESSION);
    expect(downloadOf(job, expected.artifact)).toBeDefined();
    expect(
      steps.filter((step) => {
        return stepCommand(step).includes("${{");
      }),
    ).toEqual([]);
  });

  test("is the only job reading its deploy key or winget token", () => {
    const own = expected.secrets.filter((secret) => {
      return secret !== "GPG_PRIVATE_KEY";
    });
    for (const [other, definition] of Object.entries(jobs)) {
      if (other === name) {
        continue;
      }
      for (const secret of own) {
        expect({
          other,
          secret,
          reads: JSON.stringify(definition).includes(secret),
        }).toEqual({ other, secret, reads: false });
      }
    }
  });
});

describe(`${SCRIPTS}: scripts and stale-path hygiene`, () => {
  const scripts = fs
    .readdirSync(path.join(REPO_ROOT, SCRIPTS))
    .filter((file) => {
      return file.endsWith(".sh");
    })
    .sort();

  test("includes all packaging, MSI, SBOM, publish, and status scripts", () => {
    expect(scripts).toEqual([
      "BuildMsi.sh",
      "BuildPackageRepository.sh",
      "GenerateAgentSbom.sh",
      "GitHubDeployKey.sh",
      "InstallFromHomebrew.sh",
      "InstallFromPackageRepository.sh",
      "PackageRustAgentRelease.sh",
      "PublishHomebrewCask.sh",
      "PublishPackageRepository.sh",
      "PublishWingetManifests.sh",
      "ReleaseStatus.sh",
      "TestServiceLifecycle.sh",
    ]);
  });

  test.each(scripts)("%s parses cleanly with bash -n", (script) => {
    const res = run("bash", ["-n", path.join(REPO_ROOT, SCRIPTS, script)]);
    expect(res.status).toBe(0);
  });

  test("no script or doc in Scripts/PackageManagers references retired agents/InfrastructureAgent", () => {
    for (const entry of fs.readdirSync(path.join(REPO_ROOT, SCRIPTS))) {
      const full = path.join(REPO_ROOT, SCRIPTS, entry);
      if (!fs.statSync(full).isFile()) {
        continue;
      }
      expect({
        entry,
        stale: fs
          .readFileSync(full, "utf8")
          .includes("agents/InfrastructureAgent"),
      }).toEqual({ entry, stale: false });
    }
  });

  test("winget publish job timeout covers CLA bot waits plus 15 minutes", () => {
    const script = read(`${SCRIPTS}/PublishWingetManifests.sh`);
    const defaultSeconds = (setting) => {
      const match = script.match(new RegExp(`"\\$\\{${setting}:-(\\d+)\\}"`));
      return match ? Number(match[1]) : NaN;
    };
    const waits =
      defaultSeconds("WINGET_CLA_WAIT_SECONDS") +
      defaultSeconds("WINGET_CLA_CLEAR_WAIT_SECONDS");
    expect(waits).toBe(1200);
    expect(
      jobs["publish-infrastructure-agent-winget"]["timeout-minutes"] * 60,
    ).toBeGreaterThanOrEqual(waits + 15 * 60);
  });
});

describe(`${SCRIPTS}/PackageRustAgentRelease.sh end-to-end packaging and determinism`, () => {
  let work = "";

  beforeEach(() => {
    work = fs.mkdtempSync(path.join(os.tmpdir(), "rust-agent-pkg-"));
  });

  afterEach(() => {
    if (work) {
      fs.rmSync(work, { recursive: true, force: true });
    }
  });

  test("builds deterministic archives, .deb, .rpm, SBOMs, checksums, Homebrew cask, and winget manifests", () => {
    const bins = path.join(work, "bins");
    const fakeBin = path.join(work, "fake-bin");
    const specBase = path.join(work, "captured.spec");
    fs.mkdirSync(fakeBin, { recursive: true });
    makeFakeAgentBinaries(bins);
    installFakeRpmbuild(fakeBin, specBase);
    installFakeSyft(fakeBin);

    const env = {
      ...process.env,
      PATH: `${fakeBin}${path.delimiter}${process.env.PATH}`,
    };

    const runOnce = (suffix) => {
      const outDir = path.join(work, `out-${suffix}`);
      const manifestsDir = path.join(work, `manifests-${suffix}`);
      const res = run(
        "bash",
        [
          path.join(REPO_ROOT, SCRIPTS, "PackageRustAgentRelease.sh"),
          "--version",
          "18.8.0",
          "--binaries-dir",
          bins,
          "--out-dir",
          outDir,
          "--manifests-dir",
          manifestsDir,
          "--source-date-epoch",
          "1700000000",
          "--with-sboms",
        ],
        { cwd: REPO_ROOT, env },
      );
      expect(res.stderr).toBe("");
      expect(res.status).toBe(0);
      return { outDir, manifestsDir };
    };

    const first = runOnce("1");
    const second = runOnce("2");

    // Verify every expected release asset exists and is byte-for-byte identical across runs.
    const expectedAssets = [
      "oneuptime-infrastructure-agent_amd64.apk",
      "oneuptime-infrastructure-agent_amd64.deb",
      "oneuptime-infrastructure-agent_amd64.rpm",
      "oneuptime-infrastructure-agent_arm64.apk",
      "oneuptime-infrastructure-agent_arm64.deb",
      "oneuptime-infrastructure-agent_arm64.rpm",
      "oneuptime-infrastructure-agent_darwin_amd64.tar.gz",
      "oneuptime-infrastructure-agent_darwin_amd64.tar.gz.cdx.json",
      "oneuptime-infrastructure-agent_darwin_arm64.tar.gz",
      "oneuptime-infrastructure-agent_darwin_arm64.tar.gz.cdx.json",
      "oneuptime-infrastructure-agent_freebsd_amd64.tar.gz",
      "oneuptime-infrastructure-agent_freebsd_amd64.tar.gz.cdx.json",
      "oneuptime-infrastructure-agent_linux_amd64.tar.gz",
      "oneuptime-infrastructure-agent_linux_amd64.tar.gz.cdx.json",
      "oneuptime-infrastructure-agent_linux_arm64.tar.gz",
      "oneuptime-infrastructure-agent_linux_arm64.tar.gz.cdx.json",
      "oneuptime-infrastructure-agent_windows_amd64.zip",
      "oneuptime-infrastructure-agent_windows_amd64.zip.cdx.json",
      "oneuptime-infrastructure-agent_windows_arm64.zip",
      "oneuptime-infrastructure-agent_windows_arm64.zip.cdx.json",
      "oneuptime_18.8.0_checksums.txt",
    ];
    expect(fs.readdirSync(first.outDir).sort()).toEqual(expectedAssets);
    for (const file of expectedAssets) {
      expect(sha256File(path.join(first.outDir, file))).toBe(
        sha256File(path.join(second.outDir, file)),
      );
    }

    // Checksums file verifies every listed file.
    const sumsPath = path.join(first.outDir, "oneuptime_18.8.0_checksums.txt");
    const checkSums = run("sha256sum", ["-c", sumsPath], { cwd: first.outDir });
    expect(checkSums.status).toBe(0);

    // .deb packages satisfy BuildPackageRepository.sh checks and carry both binary names.
    for (const arch of ["amd64", "arm64"]) {
      const deb = path.join(
        first.outDir,
        `oneuptime-infrastructure-agent_${arch}.deb`,
      );
      const show = run("dpkg-deb", [
        "--show",
        "--showformat",
        "${Package} ${Version} ${Architecture}\n",
        deb,
      ]);
      expect(show.status).toBe(0);
      expect(show.stdout.trim()).toBe(
        `oneuptime-infrastructure-agent 18.8.0 ${arch}`,
      );
      const contents = run("dpkg-deb", ["--contents", deb]);
      expect(contents.stdout).toContain("drwxr-xr-x root/root");
      expect(contents.stdout).toContain(
        "./usr/bin/oneuptime-infrastructure-agent",
      );
      expect(contents.stdout).toContain(
        "./usr/bin/oneuptime-agent -> oneuptime-infrastructure-agent",
      );
    }

    // Generated RPM specs disable host arch strip/elfdeps and set reproducible macros.
    for (const rpmArch of ["x86_64", "aarch64"]) {
      const spec = fs.readFileSync(`${specBase}.${rpmArch}`, "utf8");
      expect(spec).toContain("Name:           oneuptime-infrastructure-agent");
      expect(spec).toContain("Version:        18.8.0");
      expect(spec).toContain("Release:        1");
      expect(spec).toContain("AutoReqProv:    no");
      expect(spec).toContain("%define clamp_mtime_to_source_date_epoch 1");
      expect(spec).toContain("%define use_source_date_epoch_as_buildtime 1");
      expect(spec).toContain("%define _binary_payload w9.gzdio");
      // Not rpm 6's own format, for the rpm of RHEL 8 and 9.
      expect(spec).toContain("%define _rpmformat 4");
      expect(spec).toContain("/usr/bin/oneuptime-infrastructure-agent");
      expect(spec).toContain("/usr/bin/oneuptime-agent");
      expect(spec).not.toContain("git");
      expect(spec).not.toContain("systemd");
    }

    // Alpine .apk v2 packages carry two concatenated gzipped tar streams:
    // control (.PKGINFO with matching datahash and arch) + data (/usr/bin binaries).
    for (const [arch, apkArch] of [
      ["amd64", "x86_64"],
      ["arm64", "aarch64"],
    ]) {
      const apkPath = path.join(
        first.outDir,
        `oneuptime-infrastructure-agent_${arch}.apk`,
      );
      const inspect = run("python3", [
        "-c",
        [
          "import hashlib, io, json, sys, tarfile, zlib",
          "raw = open(sys.argv[1], 'rb').read()",
          "d1 = zlib.decompressobj(16 + zlib.MAX_WBITS)",
          "c_tar = d1.decompress(raw)",
          "data_gz = d1.unused_data",
          "d2 = zlib.decompressobj(16 + zlib.MAX_WBITS)",
          "d_tar = d2.decompress(data_gz)",
          "assert d2.unused_data == b''",
          "with tarfile.open(fileobj=io.BytesIO(c_tar), mode='r:') as tf:",
          "    pkginfo = tf.extractfile('.PKGINFO').read().decode('utf-8')",
          "with tarfile.open(fileobj=io.BytesIO(d_tar), mode='r:') as tf:",
          "    names = [(m.name, m.linkname) for m in tf.getmembers()]",
          "print(json.dumps({'pkginfo': pkginfo, 'datahash': hashlib.sha256(data_gz).hexdigest(), 'names': names}))",
        ].join("\n"),
        apkPath,
      ]);
      expect(inspect.status).toBe(0);
      const parsed = JSON.parse(inspect.stdout);
      expect(parsed.pkginfo).toContain(
        "pkgname = oneuptime-infrastructure-agent\n",
      );
      expect(parsed.pkginfo).toContain("pkgver = 18.8.0-r0\n");
      expect(parsed.pkginfo).toContain(`arch = ${apkArch}\n`);
      expect(parsed.pkginfo).toContain(`datahash = ${parsed.datahash}\n`);
      expect(parsed.pkginfo).not.toContain("systemd");
      expect(parsed.names).toContainEqual([
        "usr/bin/oneuptime-infrastructure-agent",
        "",
      ]);
      expect(parsed.names).toContainEqual([
        "usr/bin/oneuptime-agent",
        "oneuptime-infrastructure-agent",
      ]);
    }

    // SBOMs are deterministic CycloneDX 1.6 with pinned commit timestamp.
    const sbom = JSON.parse(
      fs.readFileSync(
        path.join(
          first.outDir,
          "oneuptime-infrastructure-agent_linux_amd64.tar.gz.cdx.json",
        ),
        "utf8",
      ),
    );
    expect(sbom.specVersion).toBe("1.6");
    expect(sbom.metadata.timestamp).toBe("2023-11-14T22:13:20Z");
    expect(sbom.serialNumber).toMatch(/^urn:uuid:[0-9a-f-]{36}$/);

    // Homebrew 7 cask matches ReleaseStatus.sh and PublishHomebrewCask.sh expectations.
    const caskFile = path.join(
      first.manifestsDir,
      "homebrew",
      "Casks",
      "oneuptime-infrastructure-agent.rb",
    );
    const caskText = fs.readFileSync(caskFile, "utf8");
    expect(caskText).toBe(
      fs.readFileSync(
        path.join(
          second.manifestsDir,
          "homebrew",
          "Casks",
          "oneuptime-infrastructure-agent.rb",
        ),
        "utf8",
      ),
    );
    expect(caskText).toContain('  version "18.8.0"');
    expect(caskText).toContain(
      `sha256 "${sha256File(path.join(first.outDir, "oneuptime-infrastructure-agent_darwin_amd64.tar.gz"))}"`,
    );
    expect(caskText).toContain(
      `sha256 "${sha256File(path.join(first.outDir, "oneuptime-infrastructure-agent_darwin_arm64.tar.gz"))}"`,
    );
    expect(caskText).toContain("caveats <<~EOS");
    expect(caskText).toContain("postflight_steps do");
    expect(caskText).toContain(
      '"{{staged_path}}/oneuptime-infrastructure-agent"',
    );
    expect(caskText).not.toMatch(/^\s*postflight do/m);
    expect(caskText).not.toContain("verified:");

    // Generated cask publishes cleanly to a bare git tap and refuses downgrades.
    const tap = path.join(work, "homebrew-tap.git");
    expect(run("git", ["init", "--bare", "--quiet", tap]).status).toBe(0);
    const publishCask = (version, file) => {
      return run(
        "bash",
        [path.join(REPO_ROOT, SCRIPTS, "PublishHomebrewCask.sh")],
        {
          cwd: REPO_ROOT,
          env: {
            ...process.env,
            ...ISOLATED_GIT,
            PACKAGE_VERSION: version,
            CASK_FILE: file,
            HOMEBREW_TAP_DEPLOY_KEY: "unused-for-local-path",
            HOMEBREW_TAP_REPOSITORY: tap,
            HOMEBREW_TAP_BRANCH: "main",
          },
        },
      );
    };
    expect(publishCask("18.8.0", caskFile).status).toBe(0);
    // Re-running same version is idempotent.
    const rerun = publishCask("18.8.0", caskFile);
    expect(rerun.status).toBe(0);
    expect(rerun.stdout).toContain("already has");

    // Winget manifests carry uppercase InstallerSha256 and repo-root LICENSE.
    const wingetDir = path.join(
      first.manifestsDir,
      "winget",
      "manifests",
      "o",
      "OneUptime",
      "InfrastructureAgent",
      "18.8.0",
    );
    const installerYamlText = fs.readFileSync(
      path.join(wingetDir, "OneUptime.InfrastructureAgent.installer.yaml"),
      "utf8",
    );
    const installerYaml = yaml.load(installerYamlText);
    expect(installerYaml.PackageVersion).toBe("18.8.0");
    expect(installerYamlText).toContain("ReleaseDate: 2023-11-14");
    expect(installerYaml.Installers).toEqual([
      {
        Architecture: "x64",
        InstallerUrl:
          "https://github.com/OneUptime/oneuptime/releases/download/18.8.0/oneuptime-infrastructure-agent_windows_amd64.zip",
        InstallerSha256: sha256File(
          path.join(
            first.outDir,
            "oneuptime-infrastructure-agent_windows_amd64.zip",
          ),
        ).toUpperCase(),
      },
      {
        Architecture: "arm64",
        InstallerUrl:
          "https://github.com/OneUptime/oneuptime/releases/download/18.8.0/oneuptime-infrastructure-agent_windows_arm64.zip",
        InstallerSha256: sha256File(
          path.join(
            first.outDir,
            "oneuptime-infrastructure-agent_windows_arm64.zip",
          ),
        ).toUpperCase(),
      },
    ]);
    const localeYaml = yaml.load(
      fs.readFileSync(
        path.join(wingetDir, "OneUptime.InfrastructureAgent.locale.en-US.yaml"),
        "utf8",
      ),
    );
    // The release's tag, never a branch, whose files may move (#14914).
    expect(localeYaml.LicenseUrl).toBe(
      "https://github.com/OneUptime/oneuptime/blob/18.8.0/LICENSE",
    );
    expect(localeYaml.ReleaseNotesUrl).toBe(
      "https://github.com/OneUptime/oneuptime/releases/tag/18.8.0",
    );
  });

  test("rejects snapshot or malformed version strings and zero-component SBOMs", () => {
    const bins = path.join(work, "bins");
    const fakeBin = path.join(work, "fake-bin");
    fs.mkdirSync(fakeBin, { recursive: true });
    makeFakeAgentBinaries(bins);
    installFakeSyft(fakeBin, { emptyComponents: true });

    const badVer = run(
      "bash",
      [
        path.join(REPO_ROOT, SCRIPTS, "PackageRustAgentRelease.sh"),
        "--version",
        "18.8.0-SNAPSHOT",
        "--binaries-dir",
        bins,
        "--out-dir",
        path.join(work, "out-bad"),
        "--manifests-dir",
        path.join(work, "man-bad"),
        "--source-date-epoch",
        "1700000000",
        "--no-sboms",
        "--skip-rpm",
      ],
      { cwd: REPO_ROOT },
    );
    expect(badVer.status).not.toBe(0);
    expect(badVer.stderr).toContain("--version must be numbers");

    const zeroSbom = run(
      "bash",
      [
        path.join(REPO_ROOT, SCRIPTS, "PackageRustAgentRelease.sh"),
        "--version",
        "18.8.0",
        "--binaries-dir",
        bins,
        "--out-dir",
        path.join(work, "out-zero"),
        "--manifests-dir",
        path.join(work, "man-zero"),
        "--source-date-epoch",
        "1700000000",
        "--with-sboms",
        "--skip-rpm",
      ],
      {
        cwd: REPO_ROOT,
        env: {
          ...process.env,
          PATH: `${fakeBin}${path.delimiter}${process.env.PATH}`,
        },
      },
    );
    expect(zeroSbom.status).not.toBe(0);
    expect(zeroSbom.stderr).toContain("zero components");
  });
});

describe(`${WXS} and ${SCRIPTS}/BuildMsi.sh`, () => {
  const wix = parseXml(read(WXS), WXS);
  const product = only(wix, "Product");
  const sequence = Object.fromEntries(
    childrenNamed(only(product, "InstallExecuteSequence"), "Custom").map(
      (custom) => {
        return [custom.attributes.Action, custom];
      },
    ),
  );

  test("preserves UpgradeCode, component Guid, per-machine install, MajorUpgrade, and service lifecycle actions", () => {
    expect(product.attributes.UpgradeCode).toBe(UPGRADE_CODE);
    expect(product.attributes.Id).toBe("$(var.ProductCode)");
    expect(product.attributes.Version).toBe("$(var.Version)");

    const pkg = only(product, "Package");
    expect(pkg.attributes.Id).toBe("$(var.PackageCode)");
    expect(pkg.attributes.InstallScope).toBe("perMachine");

    const majorUpgrade = only(product, "MajorUpgrade");
    expect(majorUpgrade.attributes.AllowSameVersionUpgrades).toBe("yes");

    const component = descendants(product, "Component")[0];
    expect(component.attributes.Guid).toBe(COMPONENT_GUID);

    const file = only(component, "File");
    expect(file.attributes.Name).toBe("oneuptime-infrastructure-agent.exe");
    expect(file.attributes.Source).toBe("$(var.Binary)");

    const serviceControl = only(component, "ServiceControl");
    expect(serviceControl.attributes.Name).toBe(
      "oneuptime-infrastructure-agent",
    );
    expect(serviceControl.attributes.Stop).toBe("both");

    expect(Number(sequence.DeleteAgentService.attributes.Sequence)).toBe(1950);
    expect(sequence.DeleteAgentService.text.trim()).toBe(
      'REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE',
    );
    expect(Number(sequence.StartAgentService.attributes.Sequence)).toBe(4010);
    expect(sequence.StartAgentService.text.trim()).toBe('NOT REMOVE~="ALL"');
  });

  test("BuildMsi.sh derives deterministic UUIDv5 ProductCode and PackageCode and generates SBOMs", () => {
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "rust-agent-msi-"));
    try {
      const fakeBin = path.join(work, "fake-bin");
      fs.mkdirSync(fakeBin, { recursive: true });
      installFakeSyft(fakeBin);

      // Stand-in wixl/msibuild/msiinfo implementing the exact tables BuildMsi.sh checks.
      fs.writeFileSync(
        path.join(fakeBin, "wixl"),
        [
          "#!/usr/bin/env bash",
          "set -euo pipefail",
          'if [ "${1:-}" = "--version" ]; then echo "0.103"; exit 0; fi',
          'out=""; arch=""; ver=""; pc=""; pkg=""; bin=""',
          "while (($# > 0)); do",
          '  case "$1" in',
          '    -a) arch="$2"; shift 2 ;;',
          '    -o) out="$2"; shift 2 ;;',
          "    -D)",
          '      case "$2" in',
          '        Version=*) ver="${2#Version=}" ;;',
          '        ProductCode=*) pc="${2#ProductCode=}" ;;',
          '        PackageCode=*) pkg="${2#PackageCode=}" ;;',
          '        Binary=*) bin="${2#Binary=}" ;;',
          "      esac",
          "      shift 2 ;;",
          "    *) shift ;;",
          "  esac",
          "done",
          'bin_sha="$(sha256sum "$bin" | awk \'{print $1}\')"',
          'printf "MSI|%s|%s|%s\\nProperty|ProductCode\\t{%s}\\n_SummaryInformation|9\\t{%s}\\n_SummaryInformation|12\\t1970/01/01 00:00:00\\n_SummaryInformation|13\\t1970/01/01 00:00:00\\n" "$arch" "$ver" "$bin_sha" "$pc" "$pkg" >"$out"',
          "",
        ].join("\n"),
        { mode: 0o755 },
      );

      fs.writeFileSync(
        path.join(fakeBin, "msibuild"),
        [
          "#!/usr/bin/env python3",
          "import re, sys",
          "msi = sys.argv[1]",
          "args = sys.argv[2:]",
          "lines = open(msi, 'r', encoding='utf-8').read().splitlines()",
          "i = 0",
          "while i < len(args):",
          "    if args[i] == '-i':",
          "        idt = open(args[i+1], 'r', encoding='utf-8').read().splitlines()[3:]",
          "        for row in idt:",
          "            if not row.strip(): continue",
          "            pid, val = row.split('\\t', 1)",
          "            prefix = f'_SummaryInformation|{pid}\\t'",
          "            lines = [l for l in lines if not l.startswith(prefix)] + [f'{prefix}{val}']",
          "        i += 2",
          "    elif args[i] == '-q':",
          "        m = re.search(r\"SET `Value` = '([^']+)' WHERE `Property` = 'ProductCode'\", args[i+1])",
          "        if m:",
          "            lines = [l for l in lines if not l.startswith('Property|ProductCode\\t')] + [f'Property|ProductCode\\t{m.group(1)}']",
          "        i += 2",
          "    else:",
          "        i += 1",
          "open(msi, 'w', encoding='utf-8').write('\\n'.join(sorted(lines)) + '\\n')",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );

      fs.writeFileSync(
        path.join(fakeBin, "msiinfo"),
        [
          "#!/usr/bin/env bash",
          "set -euo pipefail",
          'msi="$2"; table="$3"',
          'grep "^${table}|" "$msi" | sed "s/^${table}|//"',
          "",
        ].join("\n"),
        { mode: 0o755 },
      );

      const amd64Exe = path.join(work, "amd64.exe");
      const arm64Exe = path.join(work, "arm64.exe");
      fs.writeFileSync(amd64Exe, "MZ-amd64-rust-agent");
      fs.writeFileSync(arm64Exe, "MZ-arm64-rust-agent");

      const runMsi = (suffix) => {
        const outDir = path.join(work, `msi-${suffix}`);
        const res = run(
          "bash",
          [
            path.join(REPO_ROOT, SCRIPTS, "BuildMsi.sh"),
            "--version",
            "18.8.0",
            "--amd64-exe",
            amd64Exe,
            "--arm64-exe",
            arm64Exe,
            "--out-dir",
            outDir,
            "--source-date-epoch",
            "1700000000",
          ],
          {
            cwd: REPO_ROOT,
            env: {
              ...process.env,
              PATH: `${fakeBin}${path.delimiter}${process.env.PATH}`,
            },
          },
        );
        expect(res.stderr).toBe("");
        expect(res.status).toBe(0);
        return outDir;
      };

      const out1 = runMsi("1");
      const out2 = runMsi("2");

      const expectedFiles = [
        "oneuptime-infrastructure-agent-amd64.msi",
        "oneuptime-infrastructure-agent-amd64.msi.cdx.json",
        "oneuptime-infrastructure-agent-arm64.msi",
        "oneuptime-infrastructure-agent-arm64.msi.cdx.json",
      ];
      expect(fs.readdirSync(out1).sort()).toEqual(expectedFiles);
      for (const file of expectedFiles) {
        expect(sha256File(path.join(out1, file))).toBe(
          sha256File(path.join(out2, file)),
        );
      }

      // amd64 and arm64 MSIs get distinct non-nil UUIDv5 ProductCodes.
      const amd64Msi = fs.readFileSync(
        path.join(out1, "oneuptime-infrastructure-agent-amd64.msi"),
        "utf8",
      );
      const arm64Msi = fs.readFileSync(
        path.join(out1, "oneuptime-infrastructure-agent-arm64.msi"),
        "utf8",
      );
      expect(amd64Msi).not.toContain("00000000-0000-0000-0000-000000000000");
      expect(amd64Msi).not.toBe(arm64Msi);
    } finally {
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
});

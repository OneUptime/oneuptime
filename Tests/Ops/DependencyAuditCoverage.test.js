"use strict";

/**
 * Dependency vulnerability audit coverage across all ecosystems and pipelines:
 *
 *   - release.yml runs npm (`npm-audit-check.sh`) and Rust (`cargo deny --locked
 *     check advisories` for `rust/` and `ee/Rust/`) in `dependency-audit`,
 *     gating `publish-npm-packages`, `push-release-tags`, and
 *     `finalize-github-release`;
 *   - dependency-audit.yml and release.yml audit Android Gradle runtime
 *     dependencies (`agents/AndroidAgent`) as a CycloneDX SBOM scanned with
 *     Grype (`GradleDependencyAudit.js` + `gradle-audit-check.sh`), failing
 *     only on unexcepted fixable Critical, High, or CISA KEV vulnerabilities;
 *   - terraform-provider-generation.yml and release.yml audit the generated Go
 *     Terraform provider with `govulncheck` (`CheckGoVulncheck.js` +
 *     `run-govulncheck.sh`), failing only on unexcepted reachable fixable
 *     vulnerabilities.
 */

const childProcess = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");

const GoAudit = require("../../Scripts/Security/CheckGoVulncheck");
const GradleAudit = require("../../Scripts/Security/GradleDependencyAudit");
const { ancestorsOf, needsOf } = require("./Utils/ReleaseWorkflow");
const { stepCommand } = require("./Utils/WorkflowStep");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const GO_SCRIPT = path.join(REPO_ROOT, "Scripts/Security/CheckGoVulncheck.js");
const GO_WRAPPER = path.join(REPO_ROOT, "Scripts/Security/run-govulncheck.sh");
const GRADLE_WRAPPER = path.join(
  REPO_ROOT,
  "Scripts/Security/gradle-audit-check.sh",
);
const TODAY = "2026-12-29";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function readYaml(relativePath) {
  return yaml.load(read(relativePath));
}

// ─── Go govulncheck evaluator ──────────────────────────────────────────────

describe("Scripts/Security/CheckGoVulncheck.js", () => {
  const sampleStream = [
    JSON.stringify(
      {
        config: {
          protocol_version: "v1.0.0",
          scanner_name: "govulncheck",
          go_version: "go1.27.5",
          scan_level: "symbol",
          scan_mode: "source",
        },
      },
      null,
      2,
    ),
    JSON.stringify(
      {
        osv: {
          id: "GO-2026-9001",
          aliases: ["CVE-2026-9001", "GHSA-aaaa-bbbb-cccc"],
          summary: 'Escaped "braces" { and } in summary text',
        },
      },
      null,
      2,
    ),
    JSON.stringify(
      {
        osv: {
          id: "GO-2026-9002",
          aliases: ["CVE-2026-9002"],
          summary: "Unfixable reachable issue",
        },
      },
      null,
      2,
    ),
    JSON.stringify(
      {
        osv: {
          id: "GO-2026-9003",
          aliases: ["CVE-2026-9003"],
          summary: "Uncalled module-only issue",
        },
      },
      null,
      2,
    ),
    // Module-level finding for GO-2026-9003 (not called -> ignored).
    JSON.stringify(
      {
        finding: {
          osv: "GO-2026-9003",
          fixed_version: "v1.2.3",
          trace: [{ module: "example.com/unused", version: "v1.2.2" }],
        },
      },
      null,
      2,
    ),
    // Reachable but unfixable finding (no fixed_version -> ignored).
    JSON.stringify(
      {
        finding: {
          osv: "GO-2026-9002",
          trace: [
            {
              module: "example.com/nofix",
              version: "v0.5.0",
              package: "example.com/nofix/pkg",
              function: "Parse",
            },
            {
              module: "github.com/oneuptime/terraform-provider-oneuptime",
              package:
                "github.com/oneuptime/terraform-provider-oneuptime/internal/provider",
              function: "Configure",
            },
          ],
        },
      },
      null,
      2,
    ),
    // Reachable and fixable finding (fails unless excepted).
    JSON.stringify(
      {
        finding: {
          osv: "GO-2026-9001",
          fixed_version: "v0.64.0",
          trace: [
            {
              module: "golang.org/x/net",
              version: "v0.63.0",
              package: "golang.org/x/net/http2",
              receiver: "*Framer",
              function: "ReadFrame",
            },
            {
              module: "github.com/oneuptime/terraform-provider-oneuptime",
              package:
                "github.com/oneuptime/terraform-provider-oneuptime/internal/provider",
              function: "New",
            },
          ],
        },
      },
      null,
      2,
    ),
  ].join("\n");

  test("parses concatenated multi-line JSON objects with braces inside strings", () => {
    const objects = GoAudit.parseJsonStream(sampleStream);
    expect(objects).toHaveLength(7);

    const parsed = GoAudit.parseFindings(objects);
    expect(parsed.goVersion).toBe("go1.27.5");
    expect(parsed.fixable).toEqual([
      expect.objectContaining({
        id: "GO-2026-9001",
        aliases: ["CVE-2026-9001", "GHSA-aaaa-bbbb-cccc"],
        module: "golang.org/x/net",
        version: "v0.63.0",
        fixed: true,
        fixedVersion: "v0.64.0",
        symbols: ["golang.org/x/net/http2.*Framer.ReadFrame"],
      }),
    ]);
    expect(parsed.unfixable).toHaveLength(1);
    expect(parsed.unfixable[0].id).toBe("GO-2026-9002");
    expect(parsed.uncalledOnlyIds).toEqual(["GO-2026-9003"]);
  });

  test("rejects truncated JSON or streams missing a config object", () => {
    expect(() => {
      return GoAudit.parseJsonStream('{"config": {');
    }).toThrow(/Truncated JSON/);
    expect(() => {
      return GoAudit.parseFindings([]);
    }).toThrow(/no config message/);
  });

  test("CLI passes on unfixable/uncalled-only streams, fails on reachable fixable, and honors non-expired exceptions", () => {
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "go-vuln-cli-"));
    try {
      const none = path.join(work, "none.json");
      fs.writeFileSync(none, JSON.stringify({ exceptions: [] }));

      const cleanStream = path.join(work, "clean.json");
      fs.writeFileSync(
        cleanStream,
        [
          JSON.stringify({
            config: { scan_level: "symbol", go_version: "go1.27.5" },
          }),
          JSON.stringify({
            finding: {
              osv: "GO-2026-9002",
              trace: [
                {
                  module: "example.com/nofix",
                  version: "v1.0.0",
                  package: "example.com/nofix",
                  function: "Run",
                },
              ],
            },
          }),
          JSON.stringify({
            finding: {
              osv: "GO-2026-9003",
              fixed_version: "v1.2.3",
              trace: [{ module: "example.com/unused", version: "v1.2.2" }],
            },
          }),
        ].join("\n"),
      );

      const cleanRun = childProcess.spawnSync(
        process.execPath,
        [
          GO_SCRIPT,
          "--input",
          cleanStream,
          "--exceptions",
          none,
          "--today",
          TODAY,
        ],
        { encoding: "utf8" },
      );
      expect(cleanRun.status).toBe(0);
      expect(cleanRun.stdout).toContain(
        "✅ No reachable fixable Go vulnerabilities found",
      );

      const vulnStream = path.join(work, "vuln.json");
      fs.writeFileSync(vulnStream, sampleStream);

      const failRun = childProcess.spawnSync(
        process.execPath,
        [
          GO_SCRIPT,
          "--input",
          vulnStream,
          "--exceptions",
          none,
          "--today",
          TODAY,
        ],
        { encoding: "utf8" },
      );
      expect(failRun.status).toBe(1);
      expect(failRun.stdout).toContain("GO-2026-9001");
      expect(failRun.stdout).toContain("`v0.64.0`");

      const excepted = path.join(work, "excepted.json");
      fs.writeFileSync(
        excepted,
        JSON.stringify({
          exceptions: [
            {
              ids: ["CVE-2026-9001"],
              module: "golang.org/x/net",
              expires: "2027-02-01",
              reason: "Waiting on upstream terraform-plugin-framework release.",
            },
          ],
        }),
      );
      const acceptedRun = childProcess.spawnSync(
        process.execPath,
        [
          GO_SCRIPT,
          "--input",
          vulnStream,
          "--exceptions",
          excepted,
          "--today",
          TODAY,
        ],
        { encoding: "utf8" },
      );
      expect(acceptedRun.status).toBe(0);

      const expired = path.join(work, "expired.json");
      fs.writeFileSync(
        expired,
        JSON.stringify({
          exceptions: [
            {
              ids: ["GO-2026-9001"],
              module: "golang.org/x/net",
              expires: "2026-12-28",
              reason: "Expired.",
            },
          ],
        }),
      );
      const expiredRun = childProcess.spawnSync(
        process.execPath,
        [
          GO_SCRIPT,
          "--input",
          vulnStream,
          "--exceptions",
          expired,
          "--today",
          TODAY,
        ],
        { encoding: "utf8" },
      );
      expect(expiredRun.status).toBe(1);
      expect(expiredRun.stdout).toContain("expired on 2026-12-28");
    } finally {
      fs.rmSync(work, { recursive: true, force: true });
    }
  });

  test("the committed go-vuln-exceptions.json file is valid", () => {
    const raw = JSON.parse(read(GoAudit.EXCEPTIONS_FILE));
    const today = new Date().toISOString().slice(0, 10);
    const { errors } = GoAudit.readExceptions(raw, { today });
    expect(errors).toEqual([]);
  });

  test("run-govulncheck.sh runs govulncheck -format json with pinned version (no @latest) and gates on fixable findings", () => {
    const wrapperSource = read("Scripts/Security/run-govulncheck.sh");
    expect(wrapperSource).not.toContain("@latest");
    expect(wrapperSource).toMatch(
      /GOVULNCHECK_VERSION="\$\{GOVULNCHECK_VERSION:-v\d+\.\d+\.\d+\}"/,
    );

    const work = fs.mkdtempSync(path.join(os.tmpdir(), "run-govulncheck-"));
    try {
      const binDir = path.join(work, "bin");
      const modDir = path.join(work, "provider");
      fs.mkdirSync(binDir, { recursive: true });
      fs.mkdirSync(modDir, { recursive: true });
      fs.writeFileSync(path.join(modDir, "go.mod"), "module example.com/p\n");

      fs.writeFileSync(
        path.join(binDir, "go"),
        [
          "#!/usr/bin/env bash",
          'if [ "$1" = "env" ] && [ "$2" = "GOBIN" ]; then echo ""; exit 0; fi',
          `if [ "$1" = "env" ] && [ "$2" = "GOPATH" ]; then echo "${work}"; exit 0; fi`,
          "exit 0",
        ].join("\n"),
        { mode: 0o755 },
      );
      fs.writeFileSync(
        path.join(binDir, "govulncheck"),
        [
          "#!/usr/bin/env bash",
          'printf "%s\\n" "$*" >> "$FAKE_GOVULN_ARGS"',
          'cat "$FAKE_GOVULN_OUT"',
        ].join("\n"),
        { mode: 0o755 },
      );

      const argsFile = path.join(work, "args.txt");
      const outFile = path.join(work, "out.json");
      fs.writeFileSync(
        outFile,
        JSON.stringify({
          config: { scan_level: "symbol", go_version: "go1.27.5" },
        }),
      );

      const passRun = childProcess.spawnSync(
        "bash",
        [GO_WRAPPER, "--dir", modDir],
        {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${binDir}${path.delimiter}${process.env.PATH}`,
            FAKE_GOVULN_ARGS: argsFile,
            FAKE_GOVULN_OUT: outFile,
            GITHUB_STEP_SUMMARY: "",
            RETRY_WITH_BACKOFF_DELAYS: "0",
          },
        },
      );
      expect(passRun.status).toBe(0);
      expect(fs.readFileSync(argsFile, "utf8").trim()).toBe(
        "-format json ./...",
      );

      fs.writeFileSync(outFile, sampleStream);
      const failRun = childProcess.spawnSync(
        "bash",
        [GO_WRAPPER, "--dir", modDir],
        {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${binDir}${path.delimiter}${process.env.PATH}`,
            FAKE_GOVULN_ARGS: argsFile,
            FAKE_GOVULN_OUT: outFile,
            GITHUB_STEP_SUMMARY: "",
            RETRY_WITH_BACKOFF_DELAYS: "0",
          },
        },
      );
      expect(failRun.status).toBe(1);
      expect(failRun.stdout).toContain("GO-2026-9001");
    } finally {
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
});

// ─── Android Gradle SBOM + Grype evaluator ─────────────────────────────────

describe("Scripts/Security/GradleDependencyAudit.js", () => {
  const sampleGradleTree = [
    "> Task :app:dependencies",
    "",
    "releaseRuntimeClasspath - Runtime classpath of compilation 'release'.",
    "+--- androidx.core:core-ktx:1.18.0",
    "|    +--- androidx.annotation:annotation:1.9.1",
    "|    +--- androidx.core:core:1.18.0",
    "|    |    +--- androidx.annotation:annotation:1.9.1 (*)",
    "|    |    \\--- org.jetbrains.kotlin:kotlin-stdlib:2.0.20 -> 2.4.21",
    "|    \\--- org.jetbrains.kotlin:kotlin-stdlib:2.4.21 (*)",
    "+--- org.jetbrains.kotlinx:kotlinx-coroutines-android:1.11.0",
    "|    \\--- org.jetbrains.kotlinx:kotlinx-coroutines-bom:1.11.0",
    "|         +--- org.jetbrains.kotlinx:kotlinx-coroutines-core:1.11.0 (c)",
    "|         \\--- org.jetbrains.kotlinx:kotlinx-coroutines-android:1.11.0 (c)",
    "+--- org.jetbrains.kotlin:kotlin-stdlib:{strictly 2.4.21} -> 2.4.21",
    "+--- com.example:bom-managed -> 3.2.1",
    "+--- com.old:legacy:1.0.0 -> com.new:modern:2.0.0",
    "+--- com.example:unresolved:1.0.0 (n)",
    "\\--- project :shared",
  ].join("\n");

  test("parses resolved Maven coordinates, resolves arrows, deduplicates, and skips constraints/projects", () => {
    const deps = GradleAudit.parseGradleDependencies(sampleGradleTree);
    expect(deps).toEqual([
      {
        group: "androidx.annotation",
        artifact: "annotation",
        version: "1.9.1",
      },
      { group: "androidx.core", artifact: "core", version: "1.18.0" },
      { group: "androidx.core", artifact: "core-ktx", version: "1.18.0" },
      { group: "com.example", artifact: "bom-managed", version: "3.2.1" },
      { group: "com.new", artifact: "modern", version: "2.0.0" },
      {
        group: "org.jetbrains.kotlin",
        artifact: "kotlin-stdlib",
        version: "2.4.21",
      },
      {
        group: "org.jetbrains.kotlinx",
        artifact: "kotlinx-coroutines-android",
        version: "1.11.0",
      },
      {
        group: "org.jetbrains.kotlinx",
        artifact: "kotlinx-coroutines-bom",
        version: "1.11.0",
      },
    ]);

    const bom = GradleAudit.toCycloneDx(deps, { name: "android-agent" });
    expect(bom.bomFormat).toBe("CycloneDX");
    expect(bom.components).toHaveLength(deps.length);
    expect(bom.components[0]).toEqual({
      type: "library",
      group: "androidx.annotation",
      name: "annotation",
      version: "1.9.1",
      purl: "pkg:maven/androidx.annotation/annotation@1.9.1",
      "bom-ref": "pkg:maven/androidx.annotation/annotation@1.9.1",
    });
  });

  test("refuses to emit an empty SBOM when Gradle produced no dependencies", () => {
    expect(() => {
      return GradleAudit.toCycloneDx([]);
    }).toThrow(/No resolved Maven dependencies/);
  });

  test("gate fails only on unexcepted fixable Critical/High/KEV findings, never on unfixable or non-KEV Medium", () => {
    const grypeMatch = ({
      id,
      severity = "High",
      state = "fixed",
      versions = ["2.12.1"],
      name = "work-runtime",
      purl = "pkg:maven/androidx.work/work-runtime@2.12.0",
      version = "2.12.0",
      knownExploited = null,
    }) => {
      return {
        vulnerability: {
          id,
          severity,
          fix: { state, versions },
          ...(knownExploited ? { knownExploited } : {}),
        },
        artifact: { name, version, purl },
      };
    };

    const unfixableAndMedium = {
      matches: [
        grypeMatch({
          id: "CVE-2026-7001",
          severity: "Critical",
          state: "not-fixed",
          versions: [],
        }),
        grypeMatch({
          id: "CVE-2026-7002",
          severity: "Medium",
          state: "fixed",
          versions: ["2.12.1"],
        }),
      ],
    };
    expect(
      GradleAudit.evaluateGate({
        report: unfixableAndMedium,
        exceptions: [],
        today: TODAY,
      }).passed,
    ).toBe(true);

    const fixableHigh = {
      matches: [grypeMatch({ id: "CVE-2026-7003", severity: "High" })],
    };
    const failResult = GradleAudit.evaluateGate({
      report: fixableHigh,
      exceptions: [],
      today: TODAY,
    });
    expect(failResult.passed).toBe(false);
    expect(failResult.failing[0].coordinate).toBe("androidx.work:work-runtime");

    // Accepted by coordinate exception until future date.
    const { exceptions, errors } = GradleAudit.readExceptions(
      {
        exceptions: [
          {
            ids: ["CVE-2026-7003"],
            package: "androidx.work:work-runtime",
            expires: "2027-02-01",
            reason: "Waiting on AndroidX release.",
          },
        ],
      },
      { today: TODAY },
    );
    expect(errors).toEqual([]);
    expect(
      GradleAudit.evaluateGate({
        report: fixableHigh,
        exceptions,
        today: TODAY,
      }).passed,
    ).toBe(true);

    // Fixable CISA KEV fails even at Medium severity.
    const kevMedium = {
      matches: [
        grypeMatch({
          id: "CVE-2026-7004",
          severity: "Medium",
          knownExploited: [{ dateAdded: "2026-12-01" }],
        }),
      ],
    };
    expect(
      GradleAudit.evaluateGate({
        report: kevMedium,
        exceptions: [],
        today: TODAY,
      }).passed,
    ).toBe(false);
  });

  test("the committed gradle-vuln-exceptions.json file is valid", () => {
    const raw = JSON.parse(read(GradleAudit.EXCEPTIONS_FILE));
    const today = new Date().toISOString().slice(0, 10);
    const { errors } = GradleAudit.readExceptions(raw, { today });
    expect(errors).toEqual([]);
  });

  test("gradle-audit-check.sh resolves dependencies, builds CycloneDX SBOM, scans with Grype, and fails only on fixable High/Critical/KEV", () => {
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "gradle-audit-e2e-"));
    try {
      const binDir = path.join(work, "bin");
      const projDir = path.join(work, "android");
      fs.mkdirSync(binDir, { recursive: true });
      fs.mkdirSync(projDir, { recursive: true });

      const treeFile = path.join(work, "tree.txt");
      fs.writeFileSync(treeFile, sampleGradleTree);
      fs.writeFileSync(
        path.join(projDir, "gradlew"),
        ["#!/usr/bin/env bash", 'cat "$FAKE_GRADLE_TREE"'].join("\n"),
        { mode: 0o755 },
      );

      const grypeReport = path.join(work, "grype-out.json");
      fs.writeFileSync(
        path.join(binDir, "grype"),
        [
          "#!/usr/bin/env bash",
          'if [ "$1" = "db" ]; then exit 0; fi',
          'cat "$FAKE_GRYPE_REPORT"',
        ].join("\n"),
        { mode: 0o755 },
      );

      // Unfixable critical -> passes.
      fs.writeFileSync(
        grypeReport,
        JSON.stringify({
          matches: [
            {
              vulnerability: {
                id: "CVE-2026-7100",
                severity: "Critical",
                fix: { state: "not-fixed", versions: [] },
              },
              artifact: {
                name: "core-ktx",
                version: "1.18.0",
                purl: "pkg:maven/androidx.core/core-ktx@1.18.0",
              },
            },
          ],
        }),
      );
      const passRun = childProcess.spawnSync(
        "bash",
        [GRADLE_WRAPPER, "--project-dir", projDir],
        {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${binDir}${path.delimiter}${process.env.PATH}`,
            FAKE_GRADLE_TREE: treeFile,
            FAKE_GRYPE_REPORT: grypeReport,
            GITHUB_STEP_SUMMARY: "",
            RETRY_WITH_BACKOFF_DELAYS: "0",
          },
        },
      );
      expect(passRun.status).toBe(0);
      expect(passRun.stdout).toContain(
        "✅ No Android Gradle runtime dependency",
      );

      // Fixable High -> fails.
      fs.writeFileSync(
        grypeReport,
        JSON.stringify({
          matches: [
            {
              vulnerability: {
                id: "CVE-2026-7101",
                severity: "High",
                fix: { state: "fixed", versions: ["1.18.1"] },
              },
              artifact: {
                name: "core-ktx",
                version: "1.18.0",
                purl: "pkg:maven/androidx.core/core-ktx@1.18.0",
              },
            },
          ],
        }),
      );
      const failRun = childProcess.spawnSync(
        "bash",
        [GRADLE_WRAPPER, "--project-dir", projDir],
        {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${binDir}${path.delimiter}${process.env.PATH}`,
            FAKE_GRADLE_TREE: treeFile,
            FAKE_GRYPE_REPORT: grypeReport,
            GITHUB_STEP_SUMMARY: "",
            RETRY_WITH_BACKOFF_DELAYS: "0",
          },
        },
      );
      expect(failRun.status).toBe(1);
      expect(failRun.stdout).toContain("CVE-2026-7101");
      expect(failRun.stdout).toContain("androidx.core:core-ktx");
    } finally {
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
});

// ─── Workflow wiring ───────────────────────────────────────────────────────

describe("workflow wiring for npm, Rust, Gradle, and Go dependency audits", () => {
  const release = readYaml(".github/workflows/release.yml");
  const dependencyAudit = readYaml(".github/workflows/dependency-audit.yml");
  const rustWorkflow = readYaml(".github/workflows/rust.yml");
  const tfGen = readYaml(".github/workflows/terraform-provider-generation.yml");

  test("release.yml runs npm and Rust dependency audits directly with the same pinned cargo-deny and gates publishing", () => {
    const depJob = release.jobs["dependency-audit"];
    expect(depJob).toBeDefined();
    expect(depJob.if).toBe("github.ref == 'refs/heads/release'");
    expect(depJob.permissions).toEqual({ contents: "read" });

    const commands = depJob.steps.map(stepCommand).join("\n");
    expect(commands).toContain("bash Scripts/Security/npm-audit-check.sh");
    expect(depJob.steps).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          "working-directory": "rust",
          run: "cargo deny --locked check advisories",
        }),
        expect.objectContaining({
          "working-directory": "ee/Rust",
          run: "cargo deny --locked check advisories",
        }),
      ]),
    );

    const cargoDenyPin = (job) => {
      const install = job.steps.find((step) => {
        return step.name === "Install cargo-deny";
      }).run;
      return {
        version: /cargo-deny-([0-9.]+)-x86_64-unknown-linux-musl/.exec(
          install,
        )[1],
        digest: /([0-9a-f]{64})\s+\$RUNNER_TEMP\/cargo-deny\.tar\.gz/.exec(
          install,
        )[1],
      };
    };
    expect(cargoDenyPin(depJob)).toEqual(cargoDenyPin(rustWorkflow.jobs.lint));

    expect(needsOf(release.jobs["publish-npm-packages"])).toContain(
      "dependency-audit",
    );
    expect(needsOf(release.jobs["push-release-tags"])).toContain(
      "dependency-audit",
    );
    expect(needsOf(release.jobs["finalize-github-release"])).toContain(
      "dependency-audit",
    );
    expect(release.jobs["finalize-github-release"].if).toContain(
      "needs.dependency-audit.result == 'success'",
    );
  });

  test("release.yml and dependency-audit.yml audit Android Gradle dependencies and gate release publishing", () => {
    const releaseGradle = release.jobs["gradle-dependency-audit"];
    expect(releaseGradle).toBeDefined();
    expect(releaseGradle.if).toBe("github.ref == 'refs/heads/release'");
    expect(releaseGradle.permissions).toEqual({ contents: "read" });
    expect(releaseGradle.steps.map(stepCommand).join("\n")).toContain(
      "Scripts/Security/gradle-audit-check.sh",
    );

    expect(needsOf(release.jobs["push-release-tags"])).toContain(
      "gradle-dependency-audit",
    );
    expect(needsOf(release.jobs["finalize-github-release"])).toContain(
      "gradle-dependency-audit",
    );
    expect(release.jobs["finalize-github-release"].if).toContain(
      "needs.gradle-dependency-audit.result == 'success'",
    );
    expect(
      ancestorsOf(release.jobs, "publish-android-agent-to-google-play").has(
        "gradle-dependency-audit",
      ),
    ).toBe(true);

    const prGradle = dependencyAudit.jobs["gradle-audit"];
    expect(prGradle).toBeDefined();
    expect(prGradle.steps.map(stepCommand).join("\n")).toContain(
      "Scripts/Security/gradle-audit-check.sh",
    );
    for (const trigger of [
      dependencyAudit.on.pull_request,
      dependencyAudit.on.push,
    ]) {
      expect(trigger.paths).toEqual(
        expect.arrayContaining([
          "agents/AndroidAgent/gradle/libs.versions.toml",
          "agents/AndroidAgent/**/build.gradle.kts",
          "Scripts/Security/GradleDependencyAudit.js",
          "Scripts/Security/gradle-audit-check.sh",
          "Scripts/Security/gradle-vuln-exceptions.json",
        ]),
      );
    }
  });

  test("terraform-provider-generation.yml and release.yml audit the generated Go provider with govulncheck", () => {
    const prTf = tfGen.jobs["generate-terraform-provider"];
    const prTestIndex = prTf.steps.findIndex((step) => {
      return stepCommand(step).includes("go test ./...");
    });
    const prVulnIndex = prTf.steps.findIndex((step) => {
      return stepCommand(step).includes(
        "Scripts/Security/run-govulncheck.sh --dir ./Terraform/terraform-provider-oneuptime",
      );
    });
    expect(prTestIndex).toBeGreaterThan(-1);
    expect(prVulnIndex).toBeGreaterThan(prTestIndex);

    const relTf = release.jobs["generate-terraform-provider"];
    const relGenIndex = relTf.steps.findIndex((step) => {
      return stepCommand(step).includes("npm run generate-terraform-provider");
    });
    const relVulnIndex = relTf.steps.findIndex((step) => {
      return stepCommand(step).includes(
        "Scripts/Security/run-govulncheck.sh --dir ./Terraform/terraform-provider-oneuptime",
      );
    });
    const relUploadIndex = relTf.steps.findIndex((step) => {
      return String(step.uses || "").startsWith("actions/upload-artifact@");
    });
    expect(relGenIndex).toBeGreaterThan(-1);
    expect(relVulnIndex).toBeGreaterThan(relGenIndex);
    expect(relUploadIndex).toBeGreaterThan(relVulnIndex);
    expect(
      ancestorsOf(release.jobs, "publish-terraform-provider").has(
        "generate-terraform-provider",
      ),
    ).toBe(true);
  });
});

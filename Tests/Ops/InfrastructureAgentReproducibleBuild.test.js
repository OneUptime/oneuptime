/*
 * The infrastructure agent's GoReleaser build makes the same files every
 * time it builds the same commit (#11466): every archive, package, SBOM and
 * the checksums file that lists them.
 *
 * The apt and yum indexes, the Homebrew cask and the winget manifest record
 * the SHA-256 of what they point to, as the Terraform and OpenTofu registries
 * did of the provider's zips. A second release run of a provider version
 * built its zips again, and GoReleaser stamped each file in them with when it
 * was built, so `terraform init` failed for 14.3.0 to 17.2.0 (#11016). The
 * agent's config had the same gap, and more: the build's time in each binary
 * (the default ldflags' main.date, which the linker hashes into the build
 * ID even with no such variable), each archived file, each package and each
 * SBOM; the checkout's path in each binary; the builder's user and umask in
 * each archive; and syft's random serial number in each SBOM.
 *
 * The build below needs goreleaser, go, syft, git and python3, as the
 * Infrastructure Agent Test workflow's reproducible-build job installs them
 * (.github/actions/setup-release-toolchain, the release's own). Without them
 * it is skipped, saying so; with RUN_AGENT_REPRODUCIBLE_BUILD=1, as that job
 * runs it, it fails instead.
 */

"use strict";

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const AGENT_DIR = path.join(REPO_ROOT, "agents", "InfrastructureAgent");
const CONFIG_FILE = path.join(AGENT_DIR, ".goreleaser.yaml");
const SBOM_SCRIPT = path.join(AGENT_DIR, "sbom.sh");
const TAG = "1.2.3";

const configText = fs.readFileSync(CONFIG_FILE, "utf8");
const config = yaml.load(configText);

const scratchDirs = [];
afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
function scratch(prefix = "agent-reproducible-") {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  scratchDirs.push(dir);
  return dir;
}

function sha256(buffer) {
  return crypto.createHash("sha256").update(buffer).digest("hex");
}

/* ------------------------------------------------------------- the config */

describe("the agent's .goreleaser.yaml", () => {
  const build = config.builds[0];
  const archive = config.archives[0];

  test("names the project, so the checksums file and the build directories are named the same from any clone", () => {
    // build-msi.sh reads ./dist/oneuptime_windows_<arch>_*/.
    expect(config.project_name).toBe("oneuptime");
    expect(
      fs.readFileSync(path.join(AGENT_DIR, "build-msi.sh"), "utf8"),
    ).toContain(
      "./dist/oneuptime_windows_amd64_v1/oneuptime-infrastructure-agent.exe",
    );
  });

  test("stamps each binary with the commit's time, and builds it with no path of the machine", () => {
    expect(build.mod_timestamp).toBe("{{ .CommitTimestamp }}");
    expect(build.flags).toContain("-trimpath");
  });

  test("gives the linker the commit's date, never the build's", () => {
    expect(build.ldflags).toEqual([
      "-s -w -X main.version={{ .Version }} -X main.commit={{ .Commit }} -X main.date={{ .CommitDate }} -X main.builtBy=goreleaser",
    ]);
  });

  /*
   * The modes as written: GoReleaser reads `mode: 0755` as octal, as Go's
   * YAML does (the archives built below hold -rwxr-xr-x and -rw-r--r--),
   * where js-yaml, reading YAML 1.2, has the decimal 755.
   */
  test("archives each file as root's, with a fixed mode and the commit's time", () => {
    expect(configText).toContain(
      '    builds_info:\n      owner: root\n      group: root\n      mode: 0755\n      mtime: "{{ .CommitDate }}"\n',
    );
    for (const src of ["LICENSE", "README.md"]) {
      expect(configText).toContain(
        `      - src: ${src}\n        info:\n          owner: root\n          group: root\n          mode: 0644\n          mtime: "{{ .CommitDate }}"\n`,
      );
      expect(fs.existsSync(path.join(AGENT_DIR, src))).toBe(true);
    }
    // Those two and nothing else: without `files`, GoReleaser adds every
    // README*, LICENSE* and CHANGELOG* it finds, with their times on disk.
    expect(
      archive.files.map((file) => {
        return file.src;
      }),
    ).toEqual(["LICENSE", "README.md"]);
    expect(archive.builds_info).toMatchObject({
      owner: "root",
      group: "root",
      mtime: "{{ .CommitDate }}",
    });
  });

  test("stamps each package with the commit's time", () => {
    expect(config.nfpms).toHaveLength(1);
    expect(config.nfpms[0].mtime).toBe("{{ .CommitDate }}");
  });

  test("makes each SBOM through sbom.sh, with the commit's time", () => {
    expect(
      config.sboms.map((sbom) => {
        return sbom.id;
      }),
    ).toEqual(["archives", "binaries"]);
    for (const sbom of config.sboms) {
      expect(sbom).toMatchObject({
        cmd: "../sbom.sh",
        env: ["SBOM_TIMESTAMP={{ .CommitDate }}"],
        args: ["$artifact", "$document"],
        disable: false,
      });
    }
  });

  test("puts no build time anywhere: no .Date, .Now or .Timestamp", () => {
    expect(configText).not.toMatch(/\{\{\s*\.(Date|Now|Timestamp)\b/);
  });

  test("sbom.sh is executable, as GoReleaser runs it", () => {
    expect(fs.statSync(SBOM_SCRIPT).mode & 0o111).toBe(0o111);
    const tracked = spawnSync(
      "git",
      ["ls-files", "-s", "agents/InfrastructureAgent/sbom.sh"],
      {
        cwd: REPO_ROOT,
        encoding: "utf8",
      },
    );
    expect(tracked.stdout).toMatch(/^100755 /);
  });
});

/* ----------------------------------------------------------------- sbom.sh */

/*
 * A stand-in syft: the CycloneDX document syft writes, on one line, with a
 * random serial number and the time it ran, as syft does, and the artifact's
 * SHA-256 so another artifact makes another document. It reads a `file:`
 * source as syft does (build-msi.sh names its programs so). Like syft
 * v1.57.2, it writes the CycloneDX version it is asked for, and 1.7 when it
 * is not (#13141).
 */
const FAKE_SYFT = `#!/usr/bin/env python3
import hashlib, sys, uuid, datetime
artifact, output = sys.argv[1], sys.argv[3]
form, _, document = output.partition("=")
assert sys.argv[2] == "--output" and form in ("cyclonedx-json", "cyclonedx-json@1.6", "cyclonedx-json@1.7"), sys.argv
spec = form.partition("@")[2] or "1.7"
source = artifact[len("file:"):] if artifact.startswith("file:") else artifact
digest = hashlib.sha256(open(source, "rb").read()).hexdigest()
now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
open(document, "w").write(
    '{"$schema":"http://cyclonedx.org/schema/bom-' + spec + '.schema.json","bomFormat":"CycloneDX","specVersion":"' + spec + '",'
    '"serialNumber":"' + uuid.uuid4().urn + '","version":1,'
    '"metadata":{"timestamp":"' + now + '","tools":{"components":[{"type":"application","author":"anchore","name":"syft","version":"1.57.2"}]},'
    '"component":{"bom-ref":"x","type":"file","name":"agent \\\\u003cbinary\\\\u003e"}},'
    '"components":[{"type":"library","name":"golang.org/x/sys","version":"v0.44.0","hashes":[{"alg":"SHA-256","content":"' + digest + '"}]}]}\\n'
)
`;

function sbomTools() {
  const bin = path.join(scratch("agent-sbom-"), "bin");
  fs.mkdirSync(bin);
  fs.writeFileSync(path.join(bin, "syft"), FAKE_SYFT, { mode: 0o755 });
  return bin;
}

function runSbom(args, { env = {}, bin = sbomTools(), cwd } = {}) {
  return spawnSync("bash", [SBOM_SCRIPT, ...args], {
    cwd,
    encoding: "utf8",
    env: { PATH: `${bin}:${process.env.PATH}`, ...env },
  });
}

describe("sbom.sh: syft's SBOM, the same bytes for the same file", () => {
  const TIMESTAMP = "2026-11-28T09:54:12Z";

  function sbomOf(artifactText, dir = scratch("agent-sbom-")) {
    const artifact = path.join(
      dir,
      "oneuptime-infrastructure-agent_linux_amd64.tar.gz",
    );
    fs.writeFileSync(artifact, artifactText);
    const document = path.join(dir, `${path.basename(artifact)}.cdx.json`);
    const result = runSbom([artifact, document], {
      env: { SBOM_TIMESTAMP: TIMESTAMP },
    });
    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    return fs.readFileSync(document, "utf8");
  }

  test("twice for one file is the same document, though syft wrote two", () => {
    const first = sbomOf("the same archive");
    const second = sbomOf("the same archive");
    expect(second).toBe(first);
  });

  test("with the commit's time, and a serial number of everything else in it", () => {
    const text = sbomOf("an archive");
    const document = JSON.parse(text);
    expect(document.metadata.timestamp).toBe(TIMESTAMP);
    // urn:uuid of version 5: a name-based UUID, not a random one.
    expect(document.serialNumber).toMatch(
      /^urn:uuid:[0-9a-f]{8}-[0-9a-f]{4}-5[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
    );
  });

  /*
   * The version the Grype of the Vulnerability gate, the release's scan and
   * the nightly Vulnerability Re-scan reads, as the image SBOMs are. It
   * refuses the 1.7 syft v1.57.2 writes unless told, and from 18.1.0 the
   * re-scan read none of the agent's SBOMs (#13141).
   */
  test("is CycloneDX 1.6, which the scans' Grype reads, not the 1.7 syft writes unless told", () => {
    const document = JSON.parse(sbomOf("an archive"));
    expect(document.specVersion).toBe("1.6");
    expect(document.$schema).toBe(
      "http://cyclonedx.org/schema/bom-1.6.schema.json",
    );
  });

  test("another file is another document, with another serial number", () => {
    const one = JSON.parse(sbomOf("one archive"));
    const other = JSON.parse(sbomOf("another archive"));
    expect(other.serialNumber).not.toBe(one.serialNumber);
    expect(other.components[0].hashes[0].content).toBe(
      sha256(Buffer.from("another archive")),
    );
  });

  test("keeps every other byte syft wrote: its order, its escapes, its one line", () => {
    const text = sbomOf("an archive");
    expect(text.endsWith("}\n")).toBe(true);
    expect(text.split("\n")).toHaveLength(2);
    expect(text).toContain('"name":"agent \\u003cbinary\\u003e"');
    expect(text.indexOf('"serialNumber"')).toBeLessThan(
      text.indexOf('"metadata"'),
    );
    expect(text).toMatch(
      /^\{"\$schema":"http:\/\/cyclonedx\.org\/schema\/bom-1\.6\.schema\.json","bomFormat":"CycloneDX","specVersion":"1\.6","serialNumber":"urn:uuid:/,
    );
  });

  test.each([
    [[], { SBOM_TIMESTAMP: TIMESTAMP }],
    [["one"], { SBOM_TIMESTAMP: TIMESTAMP }],
    [["one", "two"], {}],
  ])("refuses to run as %j with %j", (args, env) => {
    const result = runSbom(args, { env });
    expect(result.status).toBe(2);
    expect(result.stderr).toContain(
      "Usage: SBOM_TIMESTAMP=<RFC 3339 time> sbom.sh <artifact> <document>",
    );
  });

  test("fails when syft fails, and on a document that is not the one syft writes", () => {
    const dir = scratch("agent-sbom-");
    const artifact = path.join(dir, "agent");
    fs.writeFileSync(artifact, "binary");

    const failing = path.join(dir, "failing-bin");
    fs.mkdirSync(failing);
    fs.writeFileSync(
      path.join(failing, "syft"),
      "#!/bin/sh\necho 'syft: no catalogers' >&2\nexit 3\n",
      { mode: 0o755 },
    );
    const failed = runSbom([artifact, path.join(dir, "a.cdx.json")], {
      env: { SBOM_TIMESTAMP: TIMESTAMP },
      bin: failing,
    });
    expect(failed.status).toBe(3);

    const other = path.join(dir, "other-bin");
    fs.mkdirSync(other);
    fs.writeFileSync(
      path.join(other, "syft"),
      `#!/bin/sh\nprintf '%s\\n' '{"bomFormat":"CycloneDX","metadata":{"timestamp":"now"}}' > "\${3#*=}"\n`,
      { mode: 0o755 },
    );
    const refused = runSbom([artifact, path.join(dir, "b.cdx.json")], {
      env: { SBOM_TIMESTAMP: TIMESTAMP },
      bin: other,
    });
    expect(refused.status).toBe(1);
    expect(refused.stderr).toContain(
      "is not the CycloneDX document syft writes",
    );
  });
});

/* --------------------------------------------------- what the release takes */

describe("what the release attaches from dist/", () => {
  const release = yaml.load(
    fs.readFileSync(
      path.join(REPO_ROOT, ".github", "workflows", "release.yml"),
      "utf8",
    ),
  );
  const collect = release.jobs["infrastructure-agent-build"].steps.find(
    (step) => {
      return step.name === "Collect the files the release attaches";
    },
  );

  test("is the agent's files and the checksums file, and none of GoReleaser's own", () => {
    const work = scratch("agent-collect-");
    const dist = path.join(work, "agents", "InfrastructureAgent", "dist");
    fs.mkdirSync(path.join(dist, "oneuptime_linux_amd64_v1"), {
      recursive: true,
    });
    fs.mkdirSync(path.join(dist, "homebrew", "Casks"), { recursive: true });
    const agentFiles = [
      "oneuptime-infrastructure-agent_linux_amd64.tar.gz",
      "oneuptime-infrastructure-agent_linux_amd64.tar.gz.cdx.json",
      "oneuptime-infrastructure-agent_linux_amd64.cdx.json",
      "oneuptime-infrastructure-agent_windows_amd64.zip",
      "oneuptime-infrastructure-agent_amd64.deb",
      "oneuptime-infrastructure-agent_amd64.rpm",
      "oneuptime-infrastructure-agent_amd64.apk",
      "oneuptime-infrastructure-agent_amd64.archlinux.pkg.tar.zst",
      "oneuptime-infrastructure-agent-amd64.msi",
      "oneuptime-infrastructure-agent-amd64.msi.cdx.json",
      `oneuptime_${TAG}_checksums.txt`,
    ];
    for (const file of [
      ...agentFiles,
      "artifacts.json",
      "metadata.json",
      "config.yaml",
      ".hidden",
      "oneuptime_linux_amd64_v1/oneuptime-infrastructure-agent",
      "homebrew/Casks/oneuptime-infrastructure-agent.rb",
    ]) {
      fs.writeFileSync(path.join(dist, file), file);
    }
    const runnerTemp = path.join(work, "runner-temp");
    fs.mkdirSync(runnerTemp);

    const result = spawnSync("bash", ["--norc", "-e", "-c", collect.run], {
      cwd: work,
      encoding: "utf8",
      env: { PATH: process.env.PATH, RUNNER_TEMP: runnerTemp },
    });

    expect(result.status).toBe(0);
    expect(
      fs
        .readdirSync(path.join(runnerTemp, "release-infrastructure-agent"))
        .sort(),
    ).toEqual([...agentFiles].sort());
  });
});

/* ------------------------------------------------ built twice, for real */

function run(command, args, cwd, env = {}) {
  return spawnSync(command, args, {
    cwd,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    env: {
      ...process.env,
      GIT_CONFIG_GLOBAL: "/dev/null",
      GIT_CONFIG_NOSYSTEM: "1",
      GIT_AUTHOR_NAME: "Test",
      GIT_AUTHOR_EMAIL: "test@example.com",
      GIT_COMMITTER_NAME: "Test",
      GIT_COMMITTER_EMAIL: "test@example.com",
      ...env,
    },
  });
}

function runOrThrow(command, args, cwd, env = {}) {
  const result = run(command, args, cwd, env);
  if (result.status !== 0) {
    throw new Error(
      `${command} ${args.join(" ")} failed: ${result.stdout}\n${result.stderr}`,
    );
  }
  return result.stdout;
}

function missingTools() {
  return ["goreleaser", "go", "syft", "git", "python3"].filter((tool) => {
    const probe = {
      go: ["version"],
      syft: ["version"],
    }[tool] || ["--version"];
    return run(tool, probe, os.tmpdir()).error;
  });
}

/* ------------------------------------------------------- the MSIs' helpers */

const BUILD_MSI = "build-msi.sh";
const WXS_FILE = path.join(
  AGENT_DIR,
  "windows",
  "oneuptime-infrastructure-agent.wxs",
);
// msitools: wixl builds the MSIs, msibuild sets their summary, msiinfo reads them.
const MSI_TOOLS = ["wixl", "msibuild", "msiinfo"];
const MSI_ARCHES = ["amd64", "arm64"];
// Where GoReleaser puts each Windows program, and build-msi.sh reads it.
const WINDOWS_PROGRAMS = {
  amd64: "dist/oneuptime_windows_amd64_v1/oneuptime-infrastructure-agent.exe",
  arm64: "dist/oneuptime_windows_arm64_v8.0/oneuptime-infrastructure-agent.exe",
};
const MSI_FILES = MSI_ARCHES.flatMap((arch) => {
  return [
    `oneuptime-infrastructure-agent-${arch}.msi`,
    `oneuptime-infrastructure-agent-${arch}.msi.cdx.json`,
  ];
});
// A name-based UUID, uppercase in braces, as Windows Installer has codes.
const MSI_CODE =
  /^\{[0-9A-F]{8}-[0-9A-F]{4}-5[0-9A-F]{3}-[89AB][0-9A-F]{3}-[0-9A-F]{12}\}$/;
// The commit time the MSI-only builds below are made at.
const MSI_COMMIT_TIME = "2026-11-28T09:54:12Z";

function missingMsiTools() {
  return [...MSI_TOOLS, "git", "python3"].filter((tool) => {
    return spawnSync("sh", ["-c", `command -v ${tool}`]).status !== 0;
  });
}

/*
 * Where build-msi.sh runs in a test: syft (the stand-in, unless the real one
 * is asked for) and a sudo that refuses, so the script can never install
 * anything here. It installs msitools only where wixl or msibuild is missing,
 * and the tests that run it have both.
 */
function msiBin({ realSyft = false } = {}) {
  const bin = path.join(scratch("agent-msi-bin-"), "bin");
  fs.mkdirSync(bin);
  if (!realSyft) {
    fs.writeFileSync(path.join(bin, "syft"), FAKE_SYFT, { mode: 0o755 });
  }
  fs.writeFileSync(
    path.join(bin, "sudo"),
    '#!/bin/sh\necho "build-msi.sh ran sudo $*" >&2\nexit 97\n',
    { mode: 0o755 },
  );
  return bin;
}

// The bytes of a stand-in Windows program: the same for the same seed.
function programBytes(seed, size = 96 * 1024) {
  const chunks = [];
  for (let index = 0; chunks.length * 32 < size; index++) {
    chunks.push(
      crypto.createHash("sha256").update(`${seed}:${index}`).digest(),
    );
  }
  return Buffer.concat(chunks).subarray(0, size);
}

/*
 * The agent's directory as a commit of its own, made at MSI_COMMIT_TIME, as
 * build-msi.sh reads the commit's time from git. `wxs` replaces the
 * installer's source.
 */
function msiOrigin({ wxs } = {}) {
  const origin = path.join(scratch("agent-msi-origin-"), "origin");
  fs.cpSync(AGENT_DIR, origin, {
    recursive: true,
    filter: (source) => {
      return !source.includes(`${path.sep}dist`);
    },
  });
  if (wxs !== undefined) {
    fs.writeFileSync(
      path.join(origin, "windows", "oneuptime-infrastructure-agent.wxs"),
      wxs,
    );
  }
  const at = {
    GIT_AUTHOR_DATE: MSI_COMMIT_TIME,
    GIT_COMMITTER_DATE: MSI_COMMIT_TIME,
  };
  runOrThrow("git", ["init", "-q", "-b", "master"], origin, at);
  runOrThrow("git", ["add", "-A"], origin, at);
  runOrThrow("git", ["commit", "-q", "-m", "agent"], origin, at);
  return origin;
}

/*
 * A clone of the origin, in a directory of its own, with the Windows
 * programs GoReleaser would have built (stand-ins: build-msi.sh packages
 * whatever is there).
 */
function msiCheckout(origin, programs) {
  const clone = path.join(scratch("agent-msi-clone-"), "agent");
  runOrThrow("git", ["clone", "-q", origin, clone], path.dirname(clone));
  for (const arch of MSI_ARCHES) {
    const program = path.join(clone, WINDOWS_PROGRAMS[arch]);
    fs.mkdirSync(path.dirname(program), { recursive: true });
    fs.writeFileSync(program, programs[arch]);
  }
  return clone;
}

function buildMsis(checkout, version, { bin = msiBin(), env = {} } = {}) {
  return run("bash", [path.join(checkout, BUILD_MSI), version], checkout, {
    PATH: `${bin}:${process.env.PATH}`,
    SOURCE_DATE_EPOCH: "",
    ...env,
  });
}

function buildMsisOrThrow(checkout, version, options) {
  const result = buildMsis(checkout, version, options);
  if (result.status !== 0) {
    throw new Error(
      `build-msi.sh ${version} failed: ${result.stdout}\n${result.stderr}`,
    );
  }
  return result;
}

// The rows of one table of an MSI, as msiinfo exports them, past the header.
function msiTable(msi, table) {
  return runOrThrow("msiinfo", ["export", msi, table], path.dirname(msi), {
    TZ: "UTC",
  })
    .replace(/\r/g, "")
    .trim()
    .split("\n")
    .slice(3)
    .map((line) => {
      return line.split("\t");
    });
}

// An MSI's codes and summary times, as Windows Installer reads them.
function msiFacts(msi) {
  const summary = new Map(msiTable(msi, "_SummaryInformation"));
  const property = new Map(msiTable(msi, "Property"));
  return {
    productCode: property.get("ProductCode"),
    upgradeCode: property.get("UpgradeCode"),
    productVersion: property.get("ProductVersion"),
    packageCode: summary.get("9"),
    created: summary.get("12"),
    lastSaved: summary.get("13"),
  };
}

/*
 * The time the MSI's cabinet keeps of its one file (a DOS date and time: its
 * CFFILE entry, where CFHEADER's coffFiles points).
 */
function cabinetFileTime(msi) {
  const result = spawnSync("msiinfo", ["extract", msi, "agent.cab"], {
    cwd: path.dirname(msi),
    maxBuffer: 256 * 1024 * 1024,
  });
  if (result.status !== 0) {
    throw new Error(`msiinfo extract failed: ${result.stderr}`);
  }
  const cabinet = result.stdout;
  expect(cabinet.subarray(0, 4).toString("latin1")).toBe("MSCF");
  const file = cabinet.readUInt32LE(16);
  const date = cabinet.readUInt16LE(file + 10);
  const time = cabinet.readUInt16LE(file + 12);
  const pad = (number) => {
    return String(number).padStart(2, "0");
  };
  return `${(date >> 9) + 1980}-${pad((date >> 5) & 15)}-${pad(date & 31)}T${pad(time >> 11)}:${pad((time >> 5) & 63)}:${pad((time & 31) * 2)}Z`;
}

// A time as the summary information gives it back (in UTC).
function summaryTime(isoTime) {
  return isoTime.replace(/^(\d+)-(\d+)-(\d+)T([\d:]+)Z$/, "$1/$2/$3 $4");
}

// A time as a cabinet keeps it: a DOS time, to the even second below.
function cabinetTime(isoTime) {
  return isoTime.replace(/:(\d\d)Z$/, (_whole, seconds) => {
    return `:${String(Number(seconds) - (Number(seconds) % 2)).padStart(2, "0")}Z`;
  });
}

/*
 * The config for linux/amd64, windows/amd64 and windows/arm64 only: a tar.gz,
 * two zips and the four packages, which take what makes a file the same twice
 * from the same settings as every other target, and the two Windows programs
 * build-msi.sh makes the MSIs of. They build in a few minutes.
 */
function forThreeTargets(goreleaserConfig) {
  const narrowed = goreleaserConfig.replace(
    /^ {4}goos:\n(?: {6}- .*\n)+ {4}goarch:\n(?: {6}- .*\n)+ {4}goarm:\n(?: {6}- .*\n)+/m,
    "    goos:\n      - linux\n      - windows\n    goarch:\n      - amd64\n      - arm64\n    ignore:\n      - goos: linux\n        goarch: arm64\n",
  );
  if (narrowed === goreleaserConfig) {
    throw new Error("Could not narrow .goreleaser.yaml to three targets");
  }
  return narrowed;
}

/*
 * The config as it was before #11466: the project named after the clone, no
 * mod_timestamp, no -trimpath, GoReleaser's own ldflags, no builds_info or
 * files, no package mtime, and syft run straight.
 */
function asBefore(goreleaserConfig) {
  const before = goreleaserConfig
    // Its comments say what each setting does: they go, with the settings.
    .replace(/^[ \t]*#.*\n/gm, "")
    .replace(/^project_name: .*\n/m, "")
    .replace(/^ {4}mtime: "\{\{ \.CommitDate \}\}"\n/m, "")
    .replace(/^ {4}mod_timestamp: .*\n/m, "")
    .replace(/^ {4}flags:\n {6}- -trimpath\n/m, "")
    .replace(/^ {4}ldflags:\n {6}- .*\n/m, "")
    .replace(/^ {4}builds_info:\n(?: {6}.*\n)+/m, "")
    .replace(/^ {4}files:\n(?: {6}.*\n| {8}.*\n| {10}.*\n)+/m, "")
    .replace(
      /^ {4}cmd: \.\.\/sbom\.sh\n {4}env:\n {6}- SBOM_TIMESTAMP=.*\n/gm,
      "",
    )
    .replace(
      /args: \["\$artifact", "\$document"\]/g,
      'args: ["$artifact", "--output", "cyclonedx-json=$document"]',
    );
  for (const setting of [
    "project_name",
    "mod_timestamp",
    "-trimpath",
    "ldflags",
    "builds_info",
    "- src:",
    "sbom.sh",
    "{{ .CommitDate }}",
  ]) {
    if (before.includes(setting)) {
      throw new Error(`Could not take ${setting} out of .goreleaser.yaml`);
    }
  }
  return before;
}

// The files release.yml attaches from dist/ (the collect step above).
function attachedFiles(dist) {
  return fs
    .readdirSync(dist)
    .filter((file) => {
      return (
        fs.statSync(path.join(dist, file)).isFile() &&
        (file.startsWith("oneuptime-infrastructure-agent") ||
          /^[a-z0-9-]+_.+_checksums\.txt$/.test(file))
      );
    })
    .sort();
}

/*
 * Builds TAG of the agent with this config twice, each from a clone of its
 * own made a few seconds after the other, as a second release run on a fresh
 * runner does. With `msis`, each build then runs build-msi.sh, as the
 * release's infrastructure-agent-build does, the second in another time zone
 * and with its Windows programs carrying another time on disk, as a program
 * built otherwise would. Returns each build's attached files, name to
 * SHA-256, and each build's dist/ and commit time.
 */
function buildTwice(goreleaserConfig, { msis = false } = {}) {
  const work = scratch("agent-double-build-");
  const origin = path.join(work, "origin");
  fs.cpSync(AGENT_DIR, origin, {
    recursive: true,
    filter: (source) => {
      return !source.includes(`${path.sep}dist`);
    },
  });
  fs.writeFileSync(path.join(origin, ".goreleaser.yaml"), goreleaserConfig);
  runOrThrow("git", ["init", "-q", "-b", "master"], origin);
  runOrThrow("git", ["add", "-A"], origin);
  runOrThrow("git", ["commit", "-q", "-m", "agent"], origin);
  runOrThrow("git", ["tag", "-a", TAG, "-m", `Release ${TAG}`], origin);

  const commitTime = runOrThrow(
    "git",
    ["log", "-1", "--format=%cI"],
    origin,
  ).trim();
  const dists = [];
  const builds = ["a", "b"].map((name, index) => {
    if (index > 0) {
      // A later checkout: its files' times on disk are later too.
      spawnSync("sleep", ["2"]);
    }
    const clone = path.join(work, name);
    runOrThrow("git", ["clone", "-q", origin, clone], work);
    runOrThrow("git", ["checkout", "-q", TAG], clone);
    runOrThrow(
      "goreleaser",
      ["release", "--clean", "--snapshot", "--parallelism", "1"],
      clone,
      { GORELEASER_CURRENT_TAG: TAG, GOFLAGS: "-modcacherw" },
    );
    if (msis) {
      if (index > 0) {
        for (const arch of MSI_ARCHES) {
          const program = path.join(clone, WINDOWS_PROGRAMS[arch]);
          fs.utimesSync(
            program,
            new Date("2001-02-03T04:05:06Z"),
            new Date("2001-02-03T04:05:06Z"),
          );
        }
      }
      buildMsisOrThrow(clone, TAG, {
        bin: msiBin({ realSyft: true }),
        env: { TZ: index > 0 ? "Pacific/Kiritimati" : "UTC" },
      });
    }
    const dist = path.join(clone, "dist");
    dists.push(dist);
    return new Map(
      attachedFiles(dist).map((file) => {
        return [file, sha256(fs.readFileSync(path.join(dist, file)))];
      }),
    );
  });
  return Object.assign(builds, { dists, commitTime });
}

describe("the agent built twice from the same commit", () => {
  const missing = missingTools();
  const missingForMsis = missingMsiTools();
  const required = process.env["RUN_AGENT_REPRODUCIBLE_BUILD"] === "1";
  const canBuild = missing.length === 0;
  const canBuildMsis = missingForMsis.length === 0;
  const buildTest = canBuild || required ? test : test.skip;

  if (!canBuild) {
    // eslint-disable-next-line no-console
    console.warn(
      `InfrastructureAgentReproducibleBuild: ${missing.join(", ")} not on PATH, so the agent is not built twice here${
        required ? " (and with RUN_AGENT_REPRODUCIBLE_BUILD=1 that fails)" : ""
      }.`,
    );
  } else if (!canBuildMsis) {
    // eslint-disable-next-line no-console
    console.warn(
      `InfrastructureAgentReproducibleBuild: ${missingForMsis.join(", ")} not on PATH, so the agent's MSIs are not built twice here${
        required ? " (and with RUN_AGENT_REPRODUCIBLE_BUILD=1 that fails)" : ""
      }.`,
    );
  }

  buildTest(
    "is the same archives, packages, MSIs, SBOMs and checksums file",
    () => {
      expect(missing).toEqual([]);
      if (required) {
        expect(missingForMsis).toEqual([]);
      }
      const builds = buildTwice(forThreeTargets(configText), {
        msis: canBuildMsis,
      });
      const [first, second] = builds;

      expect([...first.keys()]).toEqual([
        ...(canBuildMsis ? MSI_FILES : []),
        "oneuptime-infrastructure-agent_amd64.apk",
        "oneuptime-infrastructure-agent_amd64.archlinux.pkg.tar.zst",
        "oneuptime-infrastructure-agent_amd64.deb",
        "oneuptime-infrastructure-agent_amd64.rpm",
        "oneuptime-infrastructure-agent_linux_amd64.cdx.json",
        "oneuptime-infrastructure-agent_linux_amd64.tar.gz",
        "oneuptime-infrastructure-agent_linux_amd64.tar.gz.cdx.json",
        "oneuptime-infrastructure-agent_windows_amd64.cdx.json",
        "oneuptime-infrastructure-agent_windows_amd64.zip",
        "oneuptime-infrastructure-agent_windows_amd64.zip.cdx.json",
        "oneuptime-infrastructure-agent_windows_arm64.cdx.json",
        "oneuptime-infrastructure-agent_windows_arm64.zip",
        "oneuptime-infrastructure-agent_windows_arm64.zip.cdx.json",
        `oneuptime_${TAG}_checksums.txt`,
      ]);
      expect(second).toEqual(first);

      if (canBuildMsis) {
        // The MSIs: the commit's time, in the summary and in the cabinet,
        // and codes of their own, never the nil UUID they were built with.
        const committed = new Date(builds.commitTime)
          .toISOString()
          .replace(/\.\d+Z$/, "Z");
        const facts = MSI_ARCHES.map((arch) => {
          const msi = path.join(
            builds.dists[0],
            `oneuptime-infrastructure-agent-${arch}.msi`,
          );
          expect(cabinetFileTime(msi)).toBe(cabinetTime(committed));
          return msiFacts(msi);
        });
        for (const fact of facts) {
          expect(fact).toEqual(
            expect.objectContaining({
              productVersion: TAG,
              upgradeCode: "{ABCDDCBA-7349-453F-94F6-BCB5110BA8FD}",
              created: summaryTime(committed),
              lastSaved: summaryTime(committed),
            }),
          );
          expect(fact.productCode).toMatch(MSI_CODE);
          expect(fact.packageCode).toMatch(MSI_CODE);
        }
        expect(facts[0].productCode).not.toBe(facts[1].productCode);
        expect(facts[0].packageCode).not.toBe(facts[1].packageCode);
      }

      // What is in an archive: root's files, with fixed modes and the
      // commit's time, never the builder's or the checkout's.
      const listing = runOrThrow(
        "tar",
        [
          "--list",
          "--verbose",
          "--numeric-owner",
          "--full-time",
          "--gzip",
          "--file",
          path.join(
            builds.dists[0],
            "oneuptime-infrastructure-agent_linux_amd64.tar.gz",
          ),
        ],
        os.tmpdir(),
        { TZ: "UTC" },
      );
      const commitTime = new Date(builds.commitTime)
        .toISOString()
        .replace("T", " ")
        .replace(/\.\d+Z$/, "");
      const entries = listing
        .trim()
        .split("\n")
        .map((line) => {
          const [mode, owner, , day, time, name] = line.trim().split(/\s+/);
          return { mode, owner, time: `${day} ${time}`, name };
        });
      expect(entries).toEqual([
        { mode: "-rw-r--r--", owner: "0/0", time: commitTime, name: "LICENSE" },
        {
          mode: "-rw-r--r--",
          owner: "0/0",
          time: commitTime,
          name: "README.md",
        },
        {
          mode: "-rwxr-xr-x",
          owner: "0/0",
          time: commitTime,
          name: "oneuptime-infrastructure-agent",
        },
      ]);

      // Every SBOM, the archives', the binaries' and the MSIs', as the
      // pinned syft writes it: CycloneDX 1.6, which the scans' Grype reads,
      // whatever that syft writes unless told (#13141).
      const sboms = [...first.keys()].filter((file) => {
        return file.endsWith(".cdx.json");
      });
      expect(sboms.length).toBeGreaterThan(0);
      for (const file of sboms) {
        const document = JSON.parse(
          fs.readFileSync(path.join(builds.dists[0], file), "utf8"),
        );
        expect({
          file,
          specVersion: document.specVersion,
          schema: document.$schema,
        }).toEqual({
          file,
          specVersion: "1.6",
          schema: "http://cyclonedx.org/schema/bom-1.6.schema.json",
        });
      }
    },
    900000,
  );

  buildTest(
    "was other archives, packages, SBOMs and checksums, with the config as it was before #11466",
    () => {
      expect(missing).toEqual([]);
      const [first, second] = buildTwice(asBefore(forThreeTargets(configText)));

      const differ = [...first.keys()].filter((file) => {
        return second.get(file) !== first.get(file);
      });
      // Every one of them: not one file of the release was the same twice.
      expect(differ).toEqual([...first.keys()]);
      expect(differ).toEqual(
        expect.arrayContaining([
          "oneuptime-infrastructure-agent_linux_amd64.tar.gz",
          "oneuptime-infrastructure-agent_windows_amd64.zip",
          "oneuptime-infrastructure-agent_amd64.deb",
          "oneuptime-infrastructure-agent_amd64.rpm",
        ]),
      );
    },
    900000,
  );
});

/* ------------------------------------------------------------ build-msi.sh */

/*
 * build-msi.sh's own checks, before it builds anything: these run anywhere.
 * wixl and msibuild are stand-ins here that say so if they are run, and sudo
 * refuses.
 */
describe("build-msi.sh, before it builds anything", () => {
  function standInBin() {
    const bin = msiBin();
    const ran = path.join(path.dirname(bin), "ran");
    // Each answers --version, as the real ones do, and says when it is run
    // for anything else.
    for (const tool of MSI_TOOLS) {
      fs.writeFileSync(
        path.join(bin, tool),
        `#!/bin/sh\nif [ "$1" = --version ]; then echo 0.103; exit 0; fi\necho ${tool} >> '${ran}'\nexit 98\n`,
        { mode: 0o755 },
      );
    }
    return { bin, ran };
  }

  // The agent's directory, with its programs, copied where no git
  // repository is.
  function copyOutsideGit() {
    const dir = path.join(scratch("agent-msi-nogit-"), "agent");
    fs.cpSync(AGENT_DIR, dir, {
      recursive: true,
      filter: (source) => {
        return !source.includes(`${path.sep}dist`);
      },
    });
    for (const arch of MSI_ARCHES) {
      const program = path.join(dir, WINDOWS_PROGRAMS[arch]);
      fs.mkdirSync(path.dirname(program), { recursive: true });
      fs.writeFileSync(program, programBytes(arch));
    }
    return dir;
  }

  test("needs the version", () => {
    const result = run("bash", [path.join(AGENT_DIR, BUILD_MSI)], os.tmpdir());

    expect(result.status).toBe(2);
    expect(result.stderr).toContain("Usage: build-msi.sh <version>");
  });

  test.each([
    ["outside a git checkout, with no SOURCE_DATE_EPOCH", {}, "''"],
    [
      "with a SOURCE_DATE_EPOCH that is no time",
      { SOURCE_DATE_EPOCH: "yesterday" },
      "'yesterday'",
    ],
  ])(
    "stops %s, before wixl runs, and never installs anything",
    (_name, env, got) => {
      const dir = copyOutsideGit();
      const { bin, ran } = standInBin();

      const result = buildMsis(dir, TAG, {
        bin,
        env: { GIT_CEILING_DIRECTORIES: path.dirname(dir), ...env },
      });

      expect(result.status).toBe(1);
      expect(result.stderr).toContain(
        `Error: build-msi.sh needs the commit's time: run it in a git checkout, or set SOURCE_DATE_EPOCH (got ${got}).`,
      );
      expect(fs.existsSync(ran)).toBe(false);
      expect(result.stderr).not.toContain("ran sudo");
    },
  );

  test("stops when GoReleaser built no Windows program, before wixl runs", () => {
    const clone = msiCheckout(msiOrigin(), {
      amd64: programBytes("amd64"),
      arm64: programBytes("arm64"),
    });
    fs.rmSync(path.join(clone, WINDOWS_PROGRAMS.amd64));
    const { bin, ran } = standInBin();

    const result = buildMsis(clone, TAG, { bin });

    expect(result.status).toBe(1);
    expect(result.stderr).toContain(
      `Error: ./${WINDOWS_PROGRAMS.amd64} is missing: build the agent with GoReleaser first.`,
    );
    expect(fs.existsSync(ran)).toBe(false);
  });
});

/*
 * build-msi.sh with the real msitools (the Infrastructure Agent Test
 * workflow's reproducible-build job installs them, as the release does), on
 * stand-in programs: it packages whatever GoReleaser put in dist/.
 */
describe("build-msi.sh with msitools", () => {
  const missing = missingMsiTools();
  const required = process.env["RUN_AGENT_REPRODUCIBLE_BUILD"] === "1";
  const msiTest = missing.length === 0 || required ? test : test.skip;

  if (missing.length > 0) {
    // eslint-disable-next-line no-console
    console.warn(
      `InfrastructureAgentReproducibleBuild: ${missing.join(", ")} not on PATH, so build-msi.sh is not run here${
        required ? " (and with RUN_AGENT_REPRODUCIBLE_BUILD=1 that fails)" : ""
      }.`,
    );
  }

  const programs = {
    amd64: programBytes("the amd64 program"),
    arm64: programBytes("the arm64 program"),
  };

  function built(checkout) {
    return new Map(
      MSI_FILES.map((file) => {
        return [
          file,
          sha256(fs.readFileSync(path.join(checkout, "dist", file))),
        ];
      }),
    );
  }

  // The .wxs as it was before #11504: wixl made both codes up (Id='*').
  function wxsAsBefore() {
    const now = fs.readFileSync(WXS_FILE, "utf8");
    // Each code's attribute, once: both are replaced.
    expect(now.match(/Id='\$\(var\.(ProductCode|PackageCode)\)'/g)).toEqual([
      "Id='$(var.ProductCode)'",
      "Id='$(var.PackageCode)'",
    ]);
    const before = now
      .replace("Id='$(var.ProductCode)'", "Id='*'")
      .replace("Id='$(var.PackageCode)'", "Id='*'");
    expect(before).not.toMatch(/Id='\$\(var\.(ProductCode|PackageCode)\)'/);
    return before;
  }

  msiTest(
    "builds the same MSIs and SBOMs twice from one commit, whatever the time, the zone, the program's time on disk and the checkout",
    () => {
      expect(missing).toEqual([]);
      const origin = msiOrigin();
      const one = msiCheckout(origin, programs);
      const other = msiCheckout(origin, programs);
      // A program built otherwise (`go build`) has another time on disk.
      for (const arch of MSI_ARCHES) {
        const program = path.join(other, WINDOWS_PROGRAMS[arch]);
        fs.utimesSync(
          program,
          new Date("2001-02-03T04:05:06Z"),
          new Date("2001-02-03T04:05:06Z"),
        );
      }

      buildMsisOrThrow(one, TAG, { env: { TZ: "UTC" } });
      spawnSync("sleep", ["2"]);
      buildMsisOrThrow(other, TAG, { env: { TZ: "Asia/Kolkata" } });

      expect(built(other)).toEqual(built(one));
      // Nothing of the build is left in dist/ but the MSIs and SBOMs.
      expect(
        fs
          .readdirSync(path.join(one, "dist"))
          .filter((file) => {
            return fs.statSync(path.join(one, "dist", file)).isFile();
          })
          .sort(),
      ).toEqual([...MSI_FILES].sort());
    },
    300000,
  );

  msiTest(
    "gives each MSI the commit's time, in its summary and its cabinet, and codes of its own that it names",
    () => {
      expect(missing).toEqual([]);
      const checkout = msiCheckout(msiOrigin(), programs);

      const result = buildMsisOrThrow(checkout, TAG);

      expect(result.stderr).not.toContain("ran sudo");
      for (const arch of MSI_ARCHES) {
        const msi = path.join(
          checkout,
          "dist",
          `oneuptime-infrastructure-agent-${arch}.msi`,
        );
        const facts = msiFacts(msi);
        expect(facts.created).toBe(summaryTime(MSI_COMMIT_TIME));
        expect(facts.lastSaved).toBe(summaryTime(MSI_COMMIT_TIME));
        expect(cabinetFileTime(msi)).toBe(cabinetTime(MSI_COMMIT_TIME));
        expect(facts.productCode).toMatch(MSI_CODE);
        expect(facts.packageCode).toMatch(MSI_CODE);
        expect(facts.productCode).not.toBe(facts.packageCode);
        expect(result.stdout).toContain(
          `MSI successfully created: ./dist/oneuptime-infrastructure-agent-${arch}.msi (ProductCode ${facts.productCode}, PackageCode ${facts.packageCode})`,
        );
      }
      expect(result.stdout).toMatch(/^Using wixl \d+\.\d+/m);
    },
    300000,
  );

  /*
   * So every build that is not the same still upgrades another, as when
   * wixl made the codes up: builds that differ only in a fourth version
   * field too (Windows compares three, and AllowSameVersionUpgrades replaces
   * them), which needs another ProductCode.
   */
  msiTest(
    "gives another version, a fourth field too, or another program, other codes",
    () => {
      expect(missing).toEqual([]);
      const origin = msiOrigin();
      const checkout = msiCheckout(origin, programs);
      const codes = (version, at = checkout) => {
        buildMsisOrThrow(at, version);
        return Object.fromEntries(
          MSI_ARCHES.map((arch) => {
            const facts = msiFacts(
              path.join(
                at,
                "dist",
                `oneuptime-infrastructure-agent-${arch}.msi`,
              ),
            );
            return [arch, [facts.productCode, facts.packageCode]];
          }),
        );
      };

      const release = codes(TAG);
      const fourthField = codes(`${TAG}.1`);
      const otherProgram = codes(
        TAG,
        msiCheckout(origin, {
          ...programs,
          amd64: programBytes("another program"),
        }),
      );
      const again = codes(TAG);

      for (const arch of MSI_ARCHES) {
        expect(fourthField[arch][0]).not.toBe(release[arch][0]);
        expect(fourthField[arch][1]).not.toBe(release[arch][1]);
      }
      expect(otherProgram.amd64[0]).not.toBe(release.amd64[0]);
      expect(otherProgram.amd64[1]).not.toBe(release.amd64[1]);
      // Each MSI's codes are of its own package: the arm64 one is the same.
      expect(otherProgram.arm64).toEqual(release.arm64);
      expect(again).toEqual(release);
    },
    300000,
  );

  msiTest(
    "takes SOURCE_DATE_EPOCH, when it is set, for the commit's time",
    () => {
      expect(missing).toEqual([]);
      const checkout = msiCheckout(msiOrigin(), programs);
      const at = "2025-01-02T03:04:06Z";

      buildMsisOrThrow(checkout, TAG, {
        env: { SOURCE_DATE_EPOCH: String(Date.parse(at) / 1000) },
      });

      const msi = path.join(
        checkout,
        "dist",
        "oneuptime-infrastructure-agent-amd64.msi",
      );
      expect(msiFacts(msi).created).toBe(summaryTime(at));
      expect(cabinetFileTime(msi)).toBe(cabinetTime(at));
    },
    300000,
  );

  msiTest(
    "refuses an installer source that makes its own ProductCode, before it gives the MSI codes",
    () => {
      expect(missing).toEqual([]);
      const checkout = msiCheckout(msiOrigin({ wxs: wxsAsBefore() }), programs);

      const result = buildMsis(checkout, TAG);

      expect(result.status).toBe(1);
      expect(result.stderr).toContain(
        "Error: the amd64 MSI has another ProductCode than the one it was given: ./windows/oneuptime-infrastructure-agent.wxs must take it from $(var.ProductCode).",
      );
      expect(
        fs.existsSync(
          path.join(
            checkout,
            "dist",
            "oneuptime-infrastructure-agent-amd64.msi",
          ),
        ),
      ).toBe(false);
    },
    300000,
  );

  msiTest(
    "was two MSIs of one program with wixl alone, as build-msi.sh ran it before #11504",
    () => {
      expect(missing).toEqual([]);
      const dir = scratch("agent-msi-before-");
      const wxs = path.join(dir, "oneuptime-infrastructure-agent.wxs");
      fs.writeFileSync(wxs, wxsAsBefore());
      const program = path.join(dir, "oneuptime-infrastructure-agent.exe");
      fs.writeFileSync(program, programs.amd64);
      const wixl = (name) => {
        const msi = path.join(dir, name);
        runOrThrow(
          "wixl",
          [
            "-a",
            "x64",
            "-D",
            "Arch=amd64",
            "-D",
            `Version=${TAG}`,
            "-D",
            `Binary=${program}`,
            "-o",
            msi,
            wxs,
          ],
          dir,
        );
        return msi;
      };

      const first = wixl("first.msi");
      spawnSync("sleep", ["2"]);
      const second = wixl("second.msi");

      expect(sha256(fs.readFileSync(second))).not.toBe(
        sha256(fs.readFileSync(first)),
      );
      const [a, b] = [msiFacts(first), msiFacts(second)];
      // Each made up its own codes, and wrote the time it ran.
      expect(b.productCode).not.toBe(a.productCode);
      expect(b.packageCode).not.toBe(a.packageCode);
      expect(b.created).not.toBe(a.created);
    },
    300000,
  );
});

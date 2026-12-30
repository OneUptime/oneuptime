import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { SpawnSyncReturns, spawnSync } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * The infrastructure agent's install script, served at
 * /docs/static/scripts/infrastructure-agent/install.sh and run as
 * `curl ... | sudo bash`. It is run here for real, against stand-ins for
 * curl, wget and the release, so nothing is downloaded and nothing is
 * installed outside a temporary folder.
 *
 * Run with sudo it used to install the agent in $HOME/bin - /root/bin - which
 * is not on sudo's path, so the next step, `sudo oneuptime-infrastructure-agent
 * configure`, was not found. Without wget it ran `apt-get install wget`, with
 * no -y, on any distribution, though it had just used curl itself.
 *
 * On a system no agent is built for, such as FreeBSD, it asked for an archive
 * no release has and said "Failed to download", which reads like a network
 * problem; on a Linux without systemd, such as Alpine Linux, it installed an
 * agent whose `configure` then failed (#14712). It says now that the system
 * is not supported, and stops before it downloads or installs anything.
 */

const INSTALL_SH: string = path.join(
  __dirname,
  "../../../FeatureSet/Docs/Static/scripts/infrastructure-agent/install.sh",
);

// The page the script sends people to on a system the agent does not run on.
const SERVER_MONITOR_DOCS: string = path.join(
  __dirname,
  "../../../FeatureSet/Docs/Content/en/monitor/server-monitor.md",
);

const TAG: string = "14.0.1234";
const RELEASE_BASE: string = `https://github.com/oneuptime/oneuptime/releases/download/${TAG}`;
const RELEASE_URL: string = `${RELEASE_BASE}/oneuptime-infrastructure-agent_linux_amd64.tar.gz`;
const LATEST_RELEASE_URL: string =
  "https://api.github.com/repos/oneuptime/oneuptime/releases/latest";

// What the script says on every system the agent does not run on, after why.
const NOT_SUPPORTED: string = [
  "The agent runs on Linux (systemd, OpenRC, or SysV), FreeBSD (x86-64), macOS and Windows (x86-64 and ARM64). Nothing was downloaded or installed.",
  "See https://oneuptime.com/docs/monitor/server-monitor#supported-systems",
  "",
].join("\n");

// The programs the script runs besides the stand-ins, found on the host.
const HOST_TOOLS: Array<string> = [
  "sh",
  "tr",
  "grep",
  "sed",
  "mktemp",
  "rm",
  "tar",
  "gzip",
  "cp",
  "chmod",
  "mv",
  "mkdir",
  "cat",
  "dirname",
];

let workDir: string;
let releaseArchive: string;

function hostTool(name: string): string | null {
  for (const directory of ["/usr/bin", "/bin", "/usr/local/bin"]) {
    const candidate: string = path.join(directory, name);

    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  return null;
}

function writeExecutable(file: string, content: string): void {
  fs.writeFileSync(file, content, { mode: 0o755 });
}

/*
 * A folder of programs for the script's PATH: the host tools it needs, an
 * `id` that answers uid, a `uname` of the system given (a Linux x86-64
 * machine unless told otherwise), curl and wget stand-ins when asked for,
 * which serve the release, and an apt-get that only records that it ran.
 */
function makeBin(options: {
  uid: number;
  curl: boolean;
  wget: boolean;
  refuseToCreate?: string | undefined;
  // What `uname -s`, `uname -m` and `uname -o` print.
  system?: string | undefined;
  machine?: string | undefined;
  operatingSystem?: string | undefined;
}): string {
  const bin: string = fs.mkdtempSync(path.join(workDir, "bin-"));

  for (const tool of HOST_TOOLS) {
    const found: string | null = hostTool(tool);

    if (found && !(tool === "mkdir" && options.refuseToCreate)) {
      fs.symlinkSync(found, path.join(bin, tool));
    }
  }

  if (options.refuseToCreate) {
    // Stops the script before it creates the folder, and so before it installs anything.
    writeExecutable(
      path.join(bin, "mkdir"),
      `#!/bin/sh\nfor arg in "$@"; do if [ "$arg" = "${options.refuseToCreate}" ]; then echo "refused to create $arg" >&2; exit 1; fi; done\nexec ${hostTool("mkdir")} "$@"\n`,
    );
  }

  writeExecutable(
    path.join(bin, "id"),
    `#!/bin/sh\nif [ "$1" = "-u" ]; then echo ${options.uid}; else echo agent-test; fi\n`,
  );
  writeExecutable(
    path.join(bin, "uname"),
    [
      "#!/bin/sh",
      'case "$1" in',
      `  -m) echo '${options.machine || "x86_64"}' ;;`,
      `  -o) echo '${options.operatingSystem || "GNU/Linux"}' ;;`,
      `  *) echo '${options.system || "Linux"}' ;;`,
      "esac",
      "",
    ].join("\n"),
  );
  writeExecutable(
    path.join(bin, "apt-get"),
    '#!/bin/sh\necho "apt-get $*" >> "$CALLS"\nexit 1\n',
  );

  // Answers the latest release, then serves its archives.
  const serve: string = [
    'echo "$url" >> "$CALLS"',
    'case "$url" in',
    `  *api.github.com*) printf '{\\n  "tag_name": "${TAG}",\\n  "name": "${TAG}"\\n}\\n' ;;`,
    `  ${RELEASE_BASE}/oneuptime-infrastructure-agent_*.tar.gz) if [ "$out" = "-" ]; then cat "$RELEASE"; else cat "$RELEASE" > "$out"; fi ;;`,
    "  *) exit 22 ;;",
    "esac",
  ].join("\n");

  if (options.curl) {
    writeExecutable(
      path.join(bin, "curl"),
      [
        "#!/bin/sh",
        'url=""; out="-"',
        'while [ $# -gt 0 ]; do case "$1" in -o) out="$2"; shift 2 ;; -*) shift ;; *) url="$1"; shift ;; esac; done',
        serve,
        "",
      ].join("\n"),
    );
  }

  if (options.wget) {
    writeExecutable(
      path.join(bin, "wget"),
      [
        "#!/bin/sh",
        'url=""; out="-"',
        'while [ $# -gt 0 ]; do case "$1" in -qO-) out="-"; shift ;; -O) out="$2"; shift 2 ;; -*) shift ;; *) url="$1"; shift ;; esac; done',
        serve,
        "",
      ].join("\n"),
    );
  }

  return bin;
}

interface Run {
  status: number | null;
  stdout: string;
  stderr: string;
  calls: Array<string>;
}

/*
 * Runs the script. Unless told otherwise, systemd runs the system (the
 * folder systemd makes when it does is there), whatever the machine running
 * the tests runs; osRelease is the os-release file's content, or null for a
 * system without one.
 */
function runInstaller(data: {
  bin: string;
  home: string;
  args?: Array<string> | undefined;
  extraPath?: string | undefined;
  systemd?: boolean | undefined;
  openrc?: boolean | undefined;
  sysv?: boolean | undefined;
  osRelease?: string | null | undefined;
}): Run {
  const name: string = path.basename(data.bin);
  const calls: string = path.join(workDir, `calls-${name}`);
  const systemdDir: string = path.join(workDir, `systemd-${name}`);
  const openrcDir: string = path.join(workDir, `openrc-${name}`);
  const openrcRun: string = path.join(workDir, `openrc-run-${name}`);
  const sysvDir: string = path.join(workDir, `sysv-${name}`);
  const osRelease: string = path.join(workDir, `os-release-${name}`);

  fs.writeFileSync(calls, "");

  if (data.systemd !== false) {
    fs.mkdirSync(systemdDir, { recursive: true });
  }

  if (data.openrc === true) {
    fs.mkdirSync(openrcDir, { recursive: true });
  }

  if (data.sysv === true) {
    fs.mkdirSync(sysvDir, { recursive: true });
  }

  if (typeof data.osRelease === "string") {
    fs.writeFileSync(osRelease, data.osRelease);
  }

  const result: SpawnSyncReturns<string> = spawnSync(
    path.join(data.bin, "sh"),
    [INSTALL_SH, ...(data.args || [])],
    {
      encoding: "utf8",
      env: {
        HOME: data.home,
        PATH: [data.bin, data.extraPath].filter(Boolean).join(path.delimiter),
        CALLS: calls,
        RELEASE: releaseArchive,
        TMPDIR: workDir,
        ONEUPTIME_SYSTEMD_DIR: systemdDir,
        ONEUPTIME_OPENRC_DIR: openrcDir,
        ONEUPTIME_OPENRC_RUN: openrcRun,
        ONEUPTIME_SYSV_DIR: sysvDir,
        ONEUPTIME_OS_RELEASE: osRelease,
      },
      timeout: 20000,
    },
  );

  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    calls: fs.readFileSync(calls, "utf8").split("\n").filter(Boolean),
  };
}

beforeAll(() => {
  workDir = fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "infrastructure-agent-install-")),
  );

  // The release's archive: the agent, with the README and LICENSE beside it.
  const release: string = path.join(workDir, "release");
  fs.mkdirSync(release);
  writeExecutable(
    path.join(release, "oneuptime-infrastructure-agent"),
    "#!/bin/sh\necho agent\n",
  );
  fs.writeFileSync(path.join(release, "README.md"), "readme");
  fs.writeFileSync(path.join(release, "LICENSE"), "license");

  releaseArchive = path.join(workDir, "release.tar.gz");
  const tar: SpawnSyncReturns<string> = spawnSync(
    "tar",
    [
      "-czf",
      releaseArchive,
      "-C",
      release,
      "oneuptime-infrastructure-agent",
      "README.md",
      "LICENSE",
    ],
    { encoding: "utf8" },
  );
  expect(tar.status).toBe(0);
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

describe("the infrastructure agent's install script", () => {
  test("run as root, installs the agent in /usr/local/bin, which sudo finds", () => {
    const run: Run = runInstaller({
      bin: makeBin({
        uid: 0,
        curl: true,
        wget: false,
        refuseToCreate: "/usr/local/bin",
      }),
      home: path.join(workDir, "root-home"),
    });

    // Stopped by the stand-in mkdir before anything was downloaded or installed.
    expect(run.stdout).toContain("Installing to /usr/local/bin\n");
    expect(run.stderr).toContain("refused to create /usr/local/bin");
    expect(run.status).not.toBe(0);
    expect(run.calls).toEqual([]);
  });

  test("run as another user, installs only the agent in $HOME/bin, and prints the commands by its full path", () => {
    const home: string = path.join(workDir, "user-home");
    const run: Run = runInstaller({
      bin: makeBin({ uid: 1000, curl: true, wget: false }),
      home: home,
    });
    const binDir: string = path.join(home, "bin");

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.stdout).toContain(`Installing to ${binDir}\n`);
    expect(run.calls).toEqual([
      "https://api.github.com/repos/oneuptime/oneuptime/releases/latest",
      RELEASE_URL,
    ]);
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
    expect(
      fs.statSync(path.join(binDir, "oneuptime-infrastructure-agent")).mode &
        0o111,
    ).not.toBe(0);
    expect(run.stdout).toContain(
      `oneuptime-infrastructure-agent ${TAG} has been installed to ${binDir}`,
    );
    // $HOME/bin is not on the path, so the commands name the agent by its path.
    expect(run.stdout).toContain(
      `  sudo ${binDir}/oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com\n  sudo ${binDir}/oneuptime-infrastructure-agent start\n`,
    );
    // No shell's start-up file is written to.
    expect(fs.readdirSync(home)).toEqual(["bin"]);
  });

  test("installs where -b says, and names the agent alone when that is on the path", () => {
    const binDir: string = path.join(workDir, "on-path");
    const run: Run = runInstaller({
      bin: makeBin({ uid: 0, curl: true, wget: false }),
      home: path.join(workDir, "b-home"),
      args: ["-b", binDir],
      extraPath: binDir,
    });

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.stdout).toContain(`Installing to ${binDir}\n`);
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
    expect(run.stdout).toContain(
      "  sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com\n",
    );
  });

  test("replaces the agent an earlier run installed", () => {
    const binDir: string = path.join(workDir, "upgrade");
    fs.mkdirSync(binDir);
    writeExecutable(
      path.join(binDir, "oneuptime-infrastructure-agent"),
      "#!/bin/sh\necho old agent\n",
    );

    const run: Run = runInstaller({
      bin: makeBin({ uid: 0, curl: true, wget: false }),
      home: path.join(workDir, "upgrade-home"),
      args: ["-b", binDir],
    });

    expect(run.status).toBe(0);
    expect(
      fs.readFileSync(
        path.join(binDir, "oneuptime-infrastructure-agent"),
        "utf8",
      ),
    ).toBe("#!/bin/sh\necho agent\n");
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
  });

  test("downloads with wget where there is no curl, and installs no package", () => {
    const binDir: string = path.join(workDir, "with-wget");
    const run: Run = runInstaller({
      bin: makeBin({ uid: 0, curl: false, wget: true }),
      home: path.join(workDir, "wget-home"),
      args: ["-b", binDir],
    });

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.calls).toEqual([
      "https://api.github.com/repos/oneuptime/oneuptime/releases/latest",
      RELEASE_URL,
    ]);
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
  });

  test("with neither curl nor wget, says so and installs nothing", () => {
    const binDir: string = path.join(workDir, "no-download");
    const run: Run = runInstaller({
      bin: makeBin({ uid: 0, curl: false, wget: false }),
      home: path.join(workDir, "none-home"),
      args: ["-b", binDir],
    });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain(
      "Neither curl nor wget is installed. Install one of them, then run this script again.",
    );
    // apt-get is not run - on any distribution.
    expect(run.calls).toEqual([]);
    expect(fs.readdirSync(binDir)).toEqual([]);
  });

  test("on macOS, installs the macOS agent: it runs as a launchd job, with no systemd", () => {
    const binDir: string = path.join(workDir, "on-macos");
    const run: Run = runInstaller({
      bin: makeBin({
        uid: 0,
        curl: true,
        wget: false,
        system: "Darwin",
        machine: "arm64",
      }),
      home: path.join(workDir, "macos-home"),
      args: ["-b", binDir],
      systemd: false,
    });

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.calls).toEqual([
      LATEST_RELEASE_URL,
      `${RELEASE_BASE}/oneuptime-infrastructure-agent_darwin_arm64.tar.gz`,
    ]);
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
  });

  test("on Linux on ARM64 with systemd, installs the ARM64 agent", () => {
    const binDir: string = path.join(workDir, "on-arm64");
    const run: Run = runInstaller({
      bin: makeBin({ uid: 0, curl: true, wget: false, machine: "aarch64" }),
      home: path.join(workDir, "arm64-home"),
      args: ["-b", binDir],
    });

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.calls).toEqual([
      LATEST_RELEASE_URL,
      `${RELEASE_BASE}/oneuptime-infrastructure-agent_linux_arm64.tar.gz`,
    ]);
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
  });

  test("on FreeBSD x86-64, installs the FreeBSD agent", () => {
    const binDir: string = path.join(workDir, "on-freebsd-amd64");
    const run: Run = runInstaller({
      bin: makeBin({
        uid: 0,
        curl: true,
        wget: false,
        system: "FreeBSD",
        machine: "amd64",
      }),
      home: path.join(workDir, "freebsd-home"),
      args: ["-b", binDir],
      systemd: false,
    });

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.calls).toEqual([
      LATEST_RELEASE_URL,
      `${RELEASE_BASE}/oneuptime-infrastructure-agent_freebsd_amd64.tar.gz`,
    ]);
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
  });

  test("on Alpine Linux with OpenRC (no systemd), installs the Linux agent", () => {
    const binDir: string = path.join(workDir, "on-alpine-openrc");
    const run: Run = runInstaller({
      bin: makeBin({ uid: 0, curl: true, wget: false }),
      home: path.join(workDir, "alpine-openrc-home"),
      args: ["-b", binDir],
      systemd: false,
      openrc: true,
      osRelease:
        'NAME="Alpine Linux"\nID=alpine\nPRETTY_NAME="Alpine Linux v3.20"\n',
    });

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.calls).toEqual([LATEST_RELEASE_URL, RELEASE_URL]);
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
  });

  test("on non-systemd Linux with SysV init (/etc/init.d), installs the Linux agent", () => {
    const binDir: string = path.join(workDir, "on-sysv-linux");
    const run: Run = runInstaller({
      bin: makeBin({ uid: 0, curl: true, wget: false }),
      home: path.join(workDir, "sysv-home"),
      args: ["-b", binDir],
      systemd: false,
      sysv: true,
      osRelease: 'NAME="Devuan GNU/Linux"\nID=devuan\n',
    });

    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
    expect(run.calls).toEqual([LATEST_RELEASE_URL, RELEASE_URL]);
    expect(fs.readdirSync(binDir)).toEqual(["oneuptime-infrastructure-agent"]);
  });
});

/*
 * On a system the agent does not run on, the script says why, naming the
 * system, says what the agent runs on and where the docs are, and stops
 * before it asks GitHub for anything or makes the folder to install in.
 */
describe("the infrastructure agent's install script, on a system the agent does not run on", () => {
  function runOn(data: {
    folder: string;
    system?: string | undefined;
    machine?: string | undefined;
    operatingSystem?: string | undefined;
    systemd?: boolean | undefined;
    osRelease?: string | null | undefined;
  }): Run & { binDir: string } {
    const binDir: string = path.join(workDir, data.folder);
    const run: Run = runInstaller({
      bin: makeBin({
        uid: 0,
        curl: true,
        wget: true,
        system: data.system,
        machine: data.machine,
        operatingSystem: data.operatingSystem,
      }),
      home: path.join(workDir, `${data.folder}-home`),
      args: ["-b", binDir],
      systemd: data.systemd,
      osRelease: data.osRelease,
    });

    return { ...run, binDir: binDir };
  }

  function expectNothingDone(run: Run & { binDir: string }): void {
    expect(run.status).toBe(1);
    expect(run.stderr).toBe("");
    // Neither the latest release nor an archive was asked for.
    expect(run.calls).toEqual([]);
    // Nor was the folder to install in made.
    expect(fs.existsSync(run.binDir)).toBe(false);
    expect(run.stdout).not.toContain("Installing to");
    expect(run.stdout).not.toContain("Failed to download");
  }

  test.each(["OpenBSD", "NetBSD"])(
    "on %s, says that no prebuilt agent archive is built for it",
    (system: string) => {
      const run: Run & { binDir: string } = runOn({
        folder: `on-${system.toLowerCase()}`,
        system: system,
        machine: "amd64",
        // As on a BSD: no systemd, and nothing to say that it should have.
        systemd: false,
      });

      expectNothingDone(run);
      expect(run.stdout).toBe(
        `No OneUptime infrastructure agent is built for ${system}.\n${NOT_SUPPORTED}`,
      );
    },
  );

  test("on a Linux without systemd, OpenRC, or SysV init, names the system and stops", () => {
    const run: Run & { binDir: string } = runOn({
      folder: "on-no-init-alpine",
      systemd: false,
      osRelease: [
        'NAME="Alpine Linux"',
        "ID=alpine",
        "VERSION_ID=3.20.3",
        'PRETTY_NAME="Alpine Linux v3.20"',
        'HOME_URL="https://alpinelinux.org/"',
        "",
      ].join("\n"),
    });

    expectNothingDone(run);
    expect(run.stdout).toBe(
      `This system (Alpine Linux v3.20) does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here.\n${NOT_SUPPORTED}`,
    );
  });

  test("names the system by NAME where its os-release file has no PRETTY_NAME, and reads a last line with no newline", () => {
    const run: Run & { binDir: string } = runOn({
      folder: "on-void",
      systemd: false,
      osRelease: "ID=void\nNAME='Void Linux'",
    });

    expectNothingDone(run);
    expect(run.stdout).toBe(
      `This system (Void Linux) does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here.\n${NOT_SUPPORTED}`,
    );
  });

  test("on Termux, which has no os-release file, names Android", () => {
    const run: Run & { binDir: string } = runOn({
      folder: "on-termux",
      machine: "aarch64",
      operatingSystem: "Android",
      systemd: false,
      osRelease: null,
    });

    expectNothingDone(run);
    expect(run.stdout).toBe(
      `This system (Android) does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here.\n${NOT_SUPPORTED}`,
    );
  });

  test("on a Linux without a supported init system that does not name itself, says this system", () => {
    const run: Run & { binDir: string } = runOn({
      folder: "on-unnamed",
      systemd: false,
      osRelease: null,
    });

    expectNothingDone(run);
    expect(run.stdout).toBe(
      `This system does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here.\n${NOT_SUPPORTED}`,
    );
  });

  test.each([
    ["Linux", "armv7l", "Linux"],
    ["Linux", "i686", "Linux"],
    ["Darwin", "i386", "macOS"],
    ["FreeBSD", "arm64", "FreeBSD"],
  ])(
    "on %s on %s, says that no agent is built for that processor",
    (system: string, machine: string, label: string) => {
      const run: Run & { binDir: string } = runOn({
        folder: `on-${system.toLowerCase()}-${machine}`,
        system: system,
        machine: machine,
      });

      expectNothingDone(run);
      expect(run.stdout).toBe(
        `No OneUptime infrastructure agent is built for ${label} on ${machine}.\n${NOT_SUPPORTED}`,
      );
    },
  );

  test.each(["MINGW64_NT-10.0-19045", "MSYS_NT-10.0-22631", "CYGWIN_NT-10.0"])(
    "on Windows (%s), gives the winget command that installs the agent there",
    (system: string) => {
      const run: Run & { binDir: string } = runOn({
        folder: `on-${system.toLowerCase()}`,
        system: system,
        systemd: false,
      });

      expectNothingDone(run);
      expect(run.stdout).toBe(
        [
          `This is Windows (${system}), where this script does not install the agent. Install it with winget, in an Administrator Command Prompt:`,
          "  winget install --id OneUptime.InfrastructureAgent --exact --scope machine",
          "Nothing was downloaded or installed. See https://oneuptime.com/docs/monitor/server-monitor#supported-systems",
          "",
        ].join("\n"),
      );
    },
  );

  test("sends people to a section the Server / VM Monitor page has", () => {
    expect(fs.readFileSync(SERVER_MONITOR_DOCS, "utf8")).toMatch(
      /^### Supported systems$/m,
    );
    expect(fs.readFileSync(INSTALL_SH, "utf8")).toContain(
      '"https://oneuptime.com/docs/monitor/server-monitor#supported-systems"',
    );
  });
});

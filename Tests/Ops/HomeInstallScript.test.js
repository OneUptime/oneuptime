"use strict";

/**
 * packages/Home/Scripts/Install.sh, the one-line installer behind
 * `curl -fsSL https://oneuptime.com/install.sh | bash`.
 *
 * It installs what is missing (Git, Node.js, Docker with its Compose plugin),
 * fetches the latest release, asks which address people will open OneUptime
 * at - HOST, the setting whose mismatch was the commonest way a new install
 * failed - and starts it with `npm start`, which does the rest (checks the
 * server, makes every secret, waits until OneUptime answers). Once it is up,
 * `npm run finish-setup` checks the admin account, HTTPS, email, the probe
 * and backups, and the install ends with its summary (#12847).
 *
 * It used to clone master rather than the release, replace the placeholders
 * with a GNU-only sed loop that npm start no longer needs, fetch Node.js for
 * RPM systems from NodeSource's Debian script, and leave a user Docker had
 * just been installed for without access to it.
 *
 * These tests run the real script under bash in a throwaway home, with every
 * command it would change the machine with replaced by a stub on PATH that
 * records how it was called: git, curl, sudo, the package managers, docker,
 * node, npm, sg, systemctl, usermod, id, uname and hostname. Only plain text
 * tools (sed, grep, cut, tr, ...) are the machine's own.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  ingressPortsAroundProxy,
  REVERSE_PROXY_DOCS_URL,
} = require("../../Scripts/Install/CheckIngressPorts");
const {
  followIngressPort,
  ingressRequestOf,
} = require("../../Scripts/Install/FollowIngressPort");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.join(
  REPO_ROOT,
  "packages",
  "Home",
  "Scripts",
  "Install.sh",
);
const TEMPLATE = path.join(REPO_ROOT, "config.example.env");
const REPOSITORY = "https://example.invalid/oneuptime.git";

// The machine's own text tools the script uses, linked into the sandbox's PATH.
const REAL_TOOLS = [
  "bash",
  "sh",
  "sed",
  "grep",
  "cut",
  "tr",
  "head",
  "tail",
  "cat",
  "mktemp",
  "rm",
  "cp",
  "mv",
  "readlink",
  "mkdir",
  "chmod",
  "dirname",
  "basename",
];

function realPathOf(tool) {
  const result = spawnSync("bash", ["--norc", "-c", `command -v ${tool}`], {
    encoding: "utf8",
  });

  return result.stdout.trim();
}

function writeStub(directory, name, body) {
  fs.writeFileSync(path.join(directory, name), `#!/bin/sh\n${body}\n`, {
    mode: 0o755,
  });
}

/*
 * A sandbox: a home to run in, real text tools, and stubs that record each
 * call as "<name> <arguments>" in calls.log. `options`:
 *
 *   uid           the user's id (1000; 0 for root)
 *   system        "Linux" or "Darwin"
 *   manager       the package manager on PATH: "apt-get", "dnf", or null
 *   node          the version node prints ("v22.11.0"), or null for none
 *   docker        "ok", "permission", "compose-missing" or "missing"
 *   answers       what the person types, or null for nobody to ask
 *   existing      "clone" (an earlier install), "folder" (not a clone) or null
 *   existingSettings  KEY: value lines the earlier install's config.env has
 *                 in place of the template's
 *   osId          the ID /etc/os-release gives ("ubuntu", "rocky", ...)
 *   systemctl     "ok", or "fails" as it does where systemd does not run
 *                 (and no /run/systemd/system then)
 *   atBoot        what `systemctl is-enabled docker.service` prints
 *                 ("enabled")
 *   active        what `systemctl is-active docker.service` prints
 *                 ("active")
 *   enableFails   `systemctl enable` fails (false)
 *   sudo          sudo is installed (true)
 *   memory        the bytes `docker info --format {{.MemTotal}}` prints, or
 *                 null for nothing
 *   npmExit       what npm start exits with (0)
 *   finishExit    what npm run finish-setup exits with (0)
 *   finishScript  whether the release has npm run finish-setup (true)
 *   before        a function run with the sandbox before the script runs
 *   after         a function run with the sandbox once the script has run:
 *                 what it returns is the run's `after`
 */
function sandbox(options) {
  const given = Object.assign(
    {
      uid: 1000,
      system: "Linux",
      manager: "apt-get",
      node: "v22.11.0",
      docker: "ok",
      answers: null,
      existing: null,
      existingHost: "oneuptime.example.com",
      existingSettings: {},
      osId: "ubuntu",
      systemctl: "ok",
      atBoot: "enabled",
      active: "active",
      enableFails: false,
      sudo: true,
      memory: null,
      npmExit: 0,
      finishExit: 0,
      finishScript: true,
    },
    options || {},
  );
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-install-"));
  const home = path.join(root, "home");
  const bin = path.join(root, "bin");
  const tools = path.join(root, "tools");
  const calls = path.join(root, "calls.log");
  const record = `echo "$(basename "$0") $*" >> "${calls}"`;
  // A release's package.json, with npm run finish-setup or from before it.
  const packageJson = given.finishScript
    ? '{"scripts":{"finish-setup":"node ./Scripts/Install/FinishSetup.js"}}'
    : "{}";

  fs.mkdirSync(home);
  fs.mkdirSync(bin);
  fs.mkdirSync(tools);

  for (const tool of REAL_TOOLS) {
    fs.symlinkSync(realPathOf(tool), path.join(tools, tool));
  }

  writeStub(bin, "uname", `echo ${given.system}`);
  writeStub(
    bin,
    "id",
    [
      'case "$1" in',
      `  -u) echo ${given.uid} ;;`,
      `  -un) echo ${given.uid === 0 ? "root" : "tester"} ;;`,
      "esac",
    ].join("\n"),
  );
  writeStub(
    bin,
    "hostname",
    'if [ "$1" = "-I" ]; then echo "10.0.0.5 172.17.0.1 fd00::5"; fi',
  );
  // sudo runs the command, marked so docker answers as for root.
  if (given.sudo) {
    writeStub(bin, "sudo", `${record}\nSUDO_USER=tester exec "$@"`);
  }
  /*
   * systemctl says whether Docker starts at boot as systemd does, its exit
   * status too (#12846); where systemd runs, /run/systemd/system is there.
   */
  writeStub(
    bin,
    "systemctl",
    given.systemctl === "fails"
      ? `${record}\necho "System has not been booted with systemd as init system (PID 1). Can't operate." >&2\nexit 1`
      : [
          record,
          `if [ "$1" = "is-enabled" ]; then echo "${given.atBoot}"; [ "${given.atBoot}" = "enabled" ]; exit $?; fi`,
          `if [ "$1" = "is-active" ]; then echo "${given.active}"; [ "${given.active}" = "active" ]; exit $?; fi`,
          given.enableFails
            ? 'if [ "$1" = "enable" ]; then echo "Failed to enable unit: Access denied" >&2; exit 1; fi'
            : "",
        ].join("\n"),
  );

  if (given.systemctl !== "fails") {
    fs.mkdirSync(path.join(root, "systemd"));
  }
  fs.writeFileSync(path.join(root, "os-release"), `ID=${given.osId}\n`);
  writeStub(bin, "usermod", record);
  // sg runs its command with the group the session lacks.
  writeStub(bin, "sg", `${record}\nIN_DOCKER_GROUP=1 exec bash -c "$3"`);

  const nodeStub = (version) => {
    writeStub(bin, "node", `echo ${version}`);
  };

  if (given.node) {
    nodeStub(given.node);
  }

  writeStub(
    bin,
    "npm",
    [
      record,
      `echo "npm-cwd $(pwd)" >> "${calls}"`,
      `echo "npm-host $(grep '^HOST=' config.env | tail -n 1)" >> "${calls}"`,
      // npm run finish-setup ends with its summary's last line, as the real one does.
      'if [ "$*" = "run finish-setup" ]; then',
      "  echo 'Everything looks right.'",
      `  exit ${given.finishExit}`,
      "fi",
      `exit ${given.npmExit}`,
    ].join("\n"),
  );

  /*
   * The package managers: installing nodejs puts a current node on PATH,
   * installing the Compose plugin makes `docker compose` answer.
   */
  const managerBody = [
    record,
    'case "$*" in',
    `  *nodejs*) printf '#!/bin/sh\\necho v22.11.0\\n' > "${bin}/node"; chmod 755 "${bin}/node" ;;`,
    `  *docker-ce*) cp "${root}/docker.stub" "${bin}/docker"; chmod 755 "${bin}/docker" ;;`,
    `  *compose*) : > "${root}/compose-installed" ;;`,
    "esac",
  ].join("\n");

  if (given.manager) {
    writeStub(bin, given.manager, managerBody);
  }

  // What `docker info` prints when it answers: the memory, when asked for it.
  const memoryLine = given.memory
    ? `if [ "$2" = "--format" ] && [ "$3" = "{{.MemTotal}}" ]; then echo ${given.memory}; fi;`
    : "";
  const dockerBody = [
    record,
    'case "$1" in',
    "  --version) echo 'Docker version 27.3.1, build ce12230'; exit 0 ;;",
    "  compose)",
    given.docker === "compose-missing"
      ? `    if [ -e "${root}/compose-installed" ]; then echo 'Docker Compose version v2.29.7'; exit 0; fi; echo "docker: 'compose' is not a docker command." >&2; exit 1 ;;`
      : "    echo 'Docker Compose version v2.29.7'; exit 0 ;;",
    "  info)",
    {
      permission: `    if [ -n "$SUDO_USER" ] || [ -n "$IN_DOCKER_GROUP" ]; then ${memoryLine} exit 0; fi; echo "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock" >&2; exit 1 ;;`,
      "not-running":
        '    echo "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?" >&2; exit 1 ;;',
    }[given.docker] || `    ${memoryLine} exit 0 ;;`,
    "esac",
  ].join("\n");

  fs.writeFileSync(
    path.join(root, "docker.stub"),
    `#!/bin/sh\n${dockerBody}\n`,
    { mode: 0o755 },
  );

  if (given.docker !== "missing") {
    fs.copyFileSync(path.join(root, "docker.stub"), path.join(bin, "docker"));
  }

  /*
   * curl prints a script for `| sh` / `| bash`: Docker's installer puts the
   * docker stub on PATH; NodeSource's adds nothing (the package manager
   * installs nodejs next).
   */
  writeStub(
    bin,
    "curl",
    [
      record,
      'case "$*" in',
      `  *get.docker.com*) echo 'cp "${root}/docker.stub" "${bin}/docker"; chmod 755 "${bin}/docker"' ;;`,
      "  *) echo 'true' ;;",
      "esac",
    ].join("\n"),
  );

  /*
   * git clone makes the folder a release clone would: a .git, the
   * config.example.env this repository ships, a package.json.
   */
  writeStub(
    bin,
    "git",
    [
      record,
      'if [ "$1" = "clone" ]; then',
      '  for target in "$@"; do :; done',
      '  mkdir -p "$target/.git"',
      `  cp "${TEMPLATE}" "$target/config.example.env"`,
      `  echo '${packageJson}' > "$target/package.json"`,
      "fi",
    ].join("\n"),
  );

  if (given.existing === "clone") {
    fs.mkdirSync(path.join(home, "oneuptime", ".git"), { recursive: true });
    fs.copyFileSync(
      TEMPLATE,
      path.join(home, "oneuptime", "config.example.env"),
    );
    fs.writeFileSync(
      path.join(home, "oneuptime", "config.env"),
      Object.entries(given.existingSettings).reduce(
        (contents, [key, value]) => {
          return contents.replace(
            new RegExp(`^${key}=.*$`, "m"),
            `${key}=${value}`,
          );
        },
        fs
          .readFileSync(TEMPLATE, "utf8")
          .replace("HOST=localhost", `HOST=${given.existingHost}`),
      ),
    );
    fs.writeFileSync(path.join(home, "oneuptime", "package.json"), packageJson);
  }

  if (given.existing === "folder") {
    fs.mkdirSync(path.join(home, "oneuptime"));
  }

  let input = path.join(root, "no-terminal");

  if (given.answers !== null) {
    input = path.join(root, "answers");
    fs.writeFileSync(input, given.answers);
  }

  return { root, home, bin, tools, calls, input, given };
}

function run(options, env) {
  const box = sandbox(options);

  try {
    if (box.given.before) {
      box.given.before(box);
    }

    const result = spawnSync("/bin/bash", [SCRIPT], {
      cwd: box.home,
      env: Object.assign(
        {
          PATH: `${box.bin}${path.delimiter}${box.tools}`,
          HOME: box.home,
          ONEUPTIME_REPOSITORY: REPOSITORY,
          ONEUPTIME_INSTALL_INPUT: box.input,
          ONEUPTIME_OS_RELEASE: path.join(box.root, "os-release"),
          ONEUPTIME_SYSTEMD_DIR: path.join(box.root, "systemd"),
        },
        env || {},
      ),
      encoding: "utf8",
      timeout: 60 * 1000,
    });
    const configPath = path.join(box.home, "oneuptime", "config.env");

    return {
      status: result.status,
      output: `${result.stdout || ""}${result.stderr || ""}`,
      calls: fs.existsSync(box.calls)
        ? fs.readFileSync(box.calls, "utf8").trim().split("\n")
        : [],
      config: fs.existsSync(configPath)
        ? fs.readFileSync(configPath, "utf8")
        : null,
      configMode: fs.existsSync(configPath)
        ? fs.statSync(configPath).mode & 0o777
        : null,
      home: box.home,
      after: box.given.after ? box.given.after(box) : undefined,
    };
  } finally {
    fs.rmSync(box.root, { recursive: true, force: true });
  }
}

function hostIn(config) {
  return config
    .split("\n")
    .filter((line) => {
      return line.startsWith("HOST=");
    })
    .pop();
}

function callsOf(result, command) {
  return result.calls.filter((call) => {
    return call.startsWith(`${command} `) || call === command;
  });
}

describe("a server with everything installed", () => {
  test("it clones the release, writes the address typed as HOST, and starts OneUptime there with npm start", () => {
    const result = run({ answers: "203.0.113.5\n" });

    expect(result.status).toBe(0);
    expect(callsOf(result, "git")).toEqual([
      `git clone --depth 1 --single-branch --branch release ${REPOSITORY} oneuptime`,
    ]);
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
    expect(result.calls).toContain(
      `npm-cwd ${path.join(result.home, "oneuptime")}`,
    );
    expect(result.calls).toContain("npm-host HOST=203.0.113.5");
    expect(hostIn(result.config)).toBe("HOST=203.0.113.5");
    expect(result.output).toContain("✓ HOST=203.0.113.5 in config.env");
    // Nothing installed, nothing run as root.
    for (const command of ["sudo", "curl", "apt-get", "sg"]) {
      expect({ command, calls: callsOf(result, command) }).toEqual({
        command,
        calls: [],
      });
    }
    // systemd is only asked whether Docker starts at boot, which needs no root; it does (#12846).
    expect(callsOf(result, "systemctl")).toEqual([
      "systemctl is-enabled docker.service",
    ]);
  });

  test("config.env is config.example.env, with HOST alone changed - npm start makes the secrets", () => {
    const result = run({ answers: "203.0.113.5\n" });
    const template = fs.readFileSync(TEMPLATE, "utf8");

    expect(result.config).toBe(
      template.replace("HOST=localhost", "HOST=203.0.113.5"),
    );
    expect(result.config).toContain("please-change-this-to-random-value");
  });

  test("config.env is its owner's alone, mode 600: it will hold every password and key (#12881)", () => {
    const result = run({ answers: "203.0.113.5\n" });

    expect(result.configMode).toBe(0o600);
  });

  test("it asks the question with this server's address as the answer to take", () => {
    const result = run({ answers: "\n" });

    expect(result.output).toContain(
      "Which address will people use to open OneUptime?",
    );
    expect(result.output).toContain("Address [10.0.0.5]: ");
    expect(hostIn(result.config)).toBe("HOST=10.0.0.5");
  });

  test.each([
    ["http://oneuptime.example.com/", "oneuptime.example.com"],
    [
      "https://oneuptime.example.com:8443/dashboard",
      "oneuptime.example.com:8443",
    ],
    ["  oneuptime.example.com  ", "oneuptime.example.com"],
    ["localhost", "localhost"],
    ["[2001:db8::5]", "[2001:db8::5]"],
    ["[2001:db8::5]:8080", "[2001:db8::5]:8080"],
    ["http://[2001:db8::5]:8080/", "[2001:db8::5]:8080"],
    ["203.0.113.5:8080", "203.0.113.5:8080"],
  ])("an answer of %p is written as HOST=%s", (answer, host) => {
    const result = run({ answers: `${answer}\n` });

    expect(result.status).toBe(0);
    expect(hostIn(result.config)).toBe(`HOST=${host}`);
  });

  test("an answer no browser can open stops before anything starts", () => {
    const result = run({ answers: "my server!\n" });

    expect(result.status).toBe(1);
    expect(result.output).toContain(
      '"myserver!" is not an address people can open.',
    );
    expect(callsOf(result, "npm")).toEqual([]);
  });

  test("the question says an IPv6 address goes in brackets", () => {
    const result = run({ answers: "\n" });

    expect(result.output).toContain(
      "A domain name (oneuptime.example.com) or this server's IP address, an IPv6 one in brackets ([2001:db8::1]).",
    );
  });

  /*
   * An IPv6 address without brackets never worked as HOST (#8022). The
   * installer does not bracket it either: 2001:db8::5:8080 is an address of
   * its own, and also 2001:db8::5 on port 8080.
   */
  test.each(["2001:db8::5", "::1", "2001:db8::5:8080", "fd00::7"])(
    "an IPv6 answer of %p without brackets stops before anything starts, and says to bracket it",
    (answer) => {
      const result = run({ answers: `${answer}\n` });

      expect(result.status).toBe(1);
      expect(result.output).toContain(
        `"${answer}" is an IPv6 address without brackets, which no browser can open. Run this again with it in brackets, such as ONEUPTIME_HOST=[${answer}], and any port after them, such as [2001:db8::1]:8080.`,
      );
      expect(hostIn(result.config)).toBe("HOST=localhost");
      expect(callsOf(result, "npm")).toEqual([]);
    },
  );

  test("ONEUPTIME_HOST without brackets stops the same way, without a question", () => {
    const result = run(
      { answers: "should-not-be-read\n" },
      { ONEUPTIME_HOST: "2001:db8::5" },
    );

    expect(result.status).toBe(1);
    expect(result.output).not.toContain("Which address");
    expect(result.output).toContain(
      '"2001:db8::5" is an IPv6 address without brackets',
    );
    expect(hostIn(result.config)).toBe("HOST=localhost");
    expect(callsOf(result, "npm")).toEqual([]);
  });

  test("a name with two colons is no address: only an IPv6 address has two", () => {
    const result = run({ answers: "oneuptime.example.com:8080:9090\n" });

    expect(result.status).toBe(1);
    expect(result.output).toContain(
      '"oneuptime.example.com:8080:9090" is not an address people can open: only an IPv6 address has two colons, and it goes in brackets.',
    );
    expect(callsOf(result, "npm")).toEqual([]);
  });

  test("ONEUPTIME_HOST answers without a question", () => {
    const result = run(
      { answers: "should-not-be-read\n" },
      { ONEUPTIME_HOST: "http://oneuptime.example.com/" },
    );

    expect(result.output).not.toContain("Which address");
    expect(hostIn(result.config)).toBe("HOST=oneuptime.example.com");
  });

  test("with nobody to ask (no terminal), HOST stays localhost and OneUptime starts", () => {
    const result = run({ answers: null });

    expect(result.status).toBe(0);
    expect(result.output).not.toContain("Which address");
    expect(hostIn(result.config)).toBe("HOST=localhost");
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
  });

  test("ONEUPTIME_DIR and ONEUPTIME_BRANCH say where and what to fetch", () => {
    const result = run(
      { answers: null },
      { ONEUPTIME_DIR: "my-oneuptime", ONEUPTIME_BRANCH: "14.0.87" },
    );

    expect(callsOf(result, "git")).toEqual([
      `git clone --depth 1 --single-branch --branch 14.0.87 ${REPOSITORY} my-oneuptime`,
    ]);
    expect(result.calls).toContain(
      `npm-cwd ${path.join(result.home, "my-oneuptime")}`,
    );
  });
});

describe("run again on an earlier install", () => {
  test("it updates the clone in place and keeps config.env, asking nothing", () => {
    const result = run({ existing: "clone", answers: "203.0.113.5\n" });

    expect(result.status).toBe(0);
    // How it moves a clone of one commit: UpdateFetch.test.js.
    expect(callsOf(result, "git")).toEqual([
      "git -C oneuptime rev-parse --abbrev-ref --symbolic-full-name @{u}",
      "git -C oneuptime pull --ff-only",
    ]);
    expect(result.output).not.toContain("Which address");
    expect(hostIn(result.config)).toBe("HOST=oneuptime.example.com");
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
  });

  test("an earlier install still on localhost is asked", () => {
    const result = run({
      existing: "clone",
      existingHost: "localhost",
      answers: "oneuptime.example.com\n",
    });

    expect(hostIn(result.config)).toBe("HOST=oneuptime.example.com");
  });

  test("a folder called oneuptime that is not a clone is never touched", () => {
    const result = run({ existing: "folder", answers: null });

    expect(result.status).toBe(1);
    expect(result.output).toContain(
      "oneuptime already exists and is not a OneUptime folder.",
    );
    expect(callsOf(result, "git")).toEqual([]);
    expect(callsOf(result, "npm")).toEqual([]);
  });
});

/*
 * config.env is written whole or not at all (#13235), as npm start's
 * scripts write it (Scripts/Install/WriteConfig.js): each change goes to a
 * draft beside it, which is renamed over it. Rewritten in place, it was
 * emptied first, so a write stopped or failed partway - Ctrl-C, a dropped
 * SSH session, a full disk - left it cut short or empty, and on an install
 * run again it holds ENCRYPTION_SECRET.
 */
describe("config.env is written whole or not at all (#13235)", () => {
  // A new address, and the admin account: both of the script's writers.
  const CHANGES = {
    ONEUPTIME_HOST: "status.example.com",
    ONEUPTIME_FIRST_ADMIN_EMAIL: "ops@example.com",
    ONEUPTIME_FIRST_ADMIN_PASSWORD: "violet river lantern",
  };

  // The earlier install's config.env, as the sandbox makes it.
  const earlierConfig = () => {
    return fs
      .readFileSync(TEMPLATE, "utf8")
      .replace("HOST=localhost", "HOST=oneuptime.example.com");
  };

  // What is left beside config.env: no draft.
  const besideConfig = (folder) => {
    return fs.readdirSync(folder).filter((name) => {
      return name.startsWith("config.env.");
    });
  };

  test("each change replaces config.env whole: a link made to the file before still holds the old text, and config.env keeps its mode", () => {
    const result = run(
      {
        existing: "clone",
        answers: null,
        before: (box) => {
          const configPath = path.join(box.home, "oneuptime", "config.env");

          fs.chmodSync(configPath, 0o640);
          fs.linkSync(configPath, path.join(box.root, "before.env"));
        },
        after: (box) => {
          return {
            before: fs.readFileSync(path.join(box.root, "before.env"), "utf8"),
            beside: besideConfig(path.join(box.home, "oneuptime")),
          };
        },
      },
      CHANGES,
    );

    expect(result.status).toBe(0);
    expect(hostIn(result.config)).toBe("HOST=status.example.com");
    expect(result.config).toContain(
      "\nONEUPTIME_FIRST_ADMIN_PASSWORD=violet river lantern\n",
    );
    // Rewritten in place, the file the link names would hold the new text too.
    expect(result.after.before).toBe(earlierConfig());
    expect(result.configMode).toBe(0o640);
    expect(result.after.beside).toEqual([]);
  });

  test("a disk that fills up as the change is written: it stops, saying config.env is as it was, leaves nothing beside it, and starts nothing", () => {
    const result = run(
      {
        existing: "clone",
        answers: null,
        before: (box) => {
          /*
           * cp copies config.env into the draft the change is written to:
           * half of it fits, then the disk is full.
           */
          writeStub(
            box.bin,
            "cp",
            [
              'for argument in "$@"; do source="$last"; last="$argument"; done',
              'case "$last" in',
              "  *config.env.tmp-*)",
              `    "${box.tools}/head" -c 2000 "$source" > "$last"`,
              "    echo \"cp: error writing '$last': No space left on device\" >&2",
              "    exit 1",
              "    ;;",
              "esac",
              `exec "${box.tools}/cp" "$@"`,
            ].join("\n"),
          );
        },
        after: (box) => {
          return besideConfig(path.join(box.home, "oneuptime"));
        },
      },
      CHANGES,
    );

    expect(result.status).toBe(1);
    expect(result.output).toContain(
      "config.env could not be written, so it is as it was: the error above says why. Free up space on its disk",
    );
    expect(result.config).toBe(earlierConfig());
    expect(result.after).toEqual([]);
    expect(callsOf(result, "npm")).toEqual([]);
  });

  test("a config.env that is a link to a file elsewhere: that file gets the change, and config.env stays a link", () => {
    const result = run(
      {
        existing: "clone",
        answers: null,
        before: (box) => {
          const configPath = path.join(box.home, "oneuptime", "config.env");

          fs.mkdirSync(path.join(box.root, "settings"));
          fs.renameSync(
            configPath,
            path.join(box.root, "settings", "config.env"),
          );
          fs.symlinkSync(
            path.join("..", "..", "settings", "config.env"),
            configPath,
          );
        },
        after: (box) => {
          return {
            link: fs
              .lstatSync(path.join(box.home, "oneuptime", "config.env"))
              .isSymbolicLink(),
            beside: besideConfig(path.join(box.root, "settings")).concat(
              besideConfig(path.join(box.home, "oneuptime")),
            ),
          };
        },
      },
      CHANGES,
    );

    expect(result.status).toBe(0);
    expect(result.after.link).toBe(true);
    // Read through the link: the file it points to.
    expect(hostIn(result.config)).toBe("HOST=status.example.com");
    expect(result.config).toContain(
      "\nONEUPTIME_FIRST_ADMIN_EMAIL=ops@example.com\n",
    );
    expect(result.after.beside).toEqual([]);
  });

  test("a new install's config.env is made whole beside it, then renamed in: its owner's alone, and nothing left beside it", () => {
    const result = run({
      answers: "203.0.113.5\n",
      after: (box) => {
        return besideConfig(path.join(box.home, "oneuptime"));
      },
    });

    expect(result.status).toBe(0);
    expect(result.configMode).toBe(0o600);
    expect(result.after).toEqual([]);
  });
});

/*
 * A project that adds a custom domain is told to point a CNAME record at
 * STATUS_PAGE_CNAME_RECORD or DASHBOARD_CNAME_RECORD, which
 * config.example.env ships as oneuptime.yourcompany.com, a name no
 * installation answers at (#12849). The installer knows HOST: while both
 * hold the placeholder, they become HOST's name, as npm start makes them
 * (Scripts/Install/PointCnameRecordsAtHost.js).
 */
describe("the address custom domains point their CNAME records at (#12849)", () => {
  const PLACEHOLDER = "oneuptime.yourcompany.com";

  function settingIn(config, key) {
    return config
      .split("\n")
      .filter((line) => {
        return line.startsWith(`${key}=`);
      })
      .pop();
  }

  test("ONEUPTIME_HOST=oneuptime.example.com: both are oneuptime.example.com in config.env, and nothing else changes but HOST", () => {
    const result = run(
      { answers: null },
      { ONEUPTIME_HOST: "oneuptime.example.com" },
    );
    const template = fs.readFileSync(TEMPLATE, "utf8");

    expect(result.status).toBe(0);
    expect(result.config).toBe(
      template
        .replace("HOST=localhost", "HOST=oneuptime.example.com")
        .replace(
          `STATUS_PAGE_CNAME_RECORD=${PLACEHOLDER}`,
          "STATUS_PAGE_CNAME_RECORD=oneuptime.example.com",
        )
        .replace(
          `DASHBOARD_CNAME_RECORD=${PLACEHOLDER}`,
          "DASHBOARD_CNAME_RECORD=oneuptime.example.com",
        ),
    );
    expect(result.output).toContain(
      "✓ STATUS_PAGE_CNAME_RECORD=oneuptime.example.com in config.env",
    );
    expect(result.output).toContain(
      "✓ DASHBOARD_CNAME_RECORD=oneuptime.example.com in config.env",
    );
  });

  test("a name typed with a port: the name alone", () => {
    const result = run({ answers: "oneuptime.example.com:8080\n" });

    expect(hostIn(result.config)).toBe("HOST=oneuptime.example.com:8080");
    expect(settingIn(result.config, "STATUS_PAGE_CNAME_RECORD")).toBe(
      "STATUS_PAGE_CNAME_RECORD=oneuptime.example.com",
    );
  });

  test.each(["203.0.113.5", "[2001:db8::1]", "localhost"])(
    "an address, %s, is no target for a CNAME record: both stay as the template has them",
    (host) => {
      const result = run({ answers: null }, { ONEUPTIME_HOST: host });

      expect(settingIn(result.config, "STATUS_PAGE_CNAME_RECORD")).toBe(
        `STATUS_PAGE_CNAME_RECORD=${PLACEHOLDER}`,
      );
      expect(settingIn(result.config, "DASHBOARD_CNAME_RECORD")).toBe(
        `DASHBOARD_CNAME_RECORD=${PLACEHOLDER}`,
      );
    },
  );

  test("a value the operator set is never changed", () => {
    const result = run({
      existing: "clone",
      existingHost: "localhost",
      existingSettings: {
        STATUS_PAGE_CNAME_RECORD: "custom-domains.example.net",
      },
      answers: "oneuptime.example.com\n",
    });

    expect(hostIn(result.config)).toBe("HOST=oneuptime.example.com");
    expect(settingIn(result.config, "STATUS_PAGE_CNAME_RECORD")).toBe(
      "STATUS_PAGE_CNAME_RECORD=custom-domains.example.net",
    );
    expect(settingIn(result.config, "DASHBOARD_CNAME_RECORD")).toBe(
      "DASHBOARD_CNAME_RECORD=oneuptime.example.com",
    );
    expect(result.output).not.toContain("✓ STATUS_PAGE_CNAME_RECORD=");
  });
});

describe("installing what is missing", () => {
  test("no Node.js on Debian or Ubuntu: NodeSource's Debian setup, then apt-get", () => {
    const result = run({ node: null, answers: null });

    expect(result.status).toBe(0);
    expect(callsOf(result, "curl")).toEqual([
      "curl -fsSL https://deb.nodesource.com/setup_lts.x",
    ]);
    expect(result.calls).toContain("sudo bash -");
    expect(result.calls).toContain("apt-get install -y nodejs");
    expect(result.output).toContain("✓ Node.js v22.11.0");
  });

  test("a Node.js older than 14 is replaced the same way", () => {
    const result = run({ node: "v12.22.9", answers: null });

    expect(callsOf(result, "curl")).toEqual([
      "curl -fsSL https://deb.nodesource.com/setup_lts.x",
    ]);
    expect(result.output).toContain("✓ Node.js v22.11.0");
  });

  test("no Node.js on a RedHat-like system: NodeSource's RPM setup, then dnf", () => {
    const result = run({ node: null, manager: "dnf", answers: null });

    expect(result.status).toBe(0);
    expect(callsOf(result, "curl")).toEqual([
      "curl -fsSL https://rpm.nodesource.com/setup_lts.x",
    ]);
    expect(result.calls).toContain("dnf install -y nodejs");
  });

  test("no Docker on Linux: Docker's own installer, run as root", () => {
    const result = run({ docker: "missing", answers: null });

    expect(result.status).toBe(0);
    expect(callsOf(result, "curl")).toEqual([
      "curl -fsSL https://get.docker.com",
    ]);
    expect(result.calls).toContain("sudo sh");
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
  });

  test.each(["rocky", "almalinux"])(
    "no Docker on %s: Docker's CentOS repository, which get.docker.com does not use there",
    (osId) => {
      const result = run({
        docker: "missing",
        manager: "dnf",
        osId: osId,
        answers: null,
      });

      expect(result.status).toBe(0);
      expect(result.calls).toContain("dnf install -y dnf-plugins-core");
      expect(result.calls).toContain(
        "sudo dnf config-manager --add-repo https://download.docker.com/linux/centos/docker-ce.repo",
      );
      expect(result.calls).toContain(
        "dnf install -y docker-ce docker-ce-cli containerd.io docker-compose-plugin",
      );
      expect(callsOf(result, "curl")).toEqual([]);
      expect(callsOf(result, "npm")).toEqual([
        "npm start",
        "npm run finish-setup",
      ]);
    },
  );

  test("no Docker on Fedora: Docker's own installer, which supports it", () => {
    const result = run({
      docker: "missing",
      manager: "dnf",
      osId: "fedora",
      answers: null,
    });

    expect(callsOf(result, "curl")).toEqual([
      "curl -fsSL https://get.docker.com",
    ]);
  });

  test("a Docker that does not run is started; one that cannot be is said so, and nothing starts", () => {
    const started = run({ docker: "ok", answers: null });

    // A running Docker is not started again: systemd is only asked whether it starts at boot (#12846).
    expect(callsOf(started, "systemctl")).toEqual([
      "systemctl is-enabled docker.service",
    ]);

    const result = run({
      docker: "not-running",
      systemctl: "fails",
      answers: null,
    });

    expect(result.status).toBe(1);
    expect(result.calls).toContain("sudo systemctl enable --now docker");
    // Started for this boot and every one after it (#12846).
    expect(result.output).toContain(
      "Docker is installed but could not be started. Start it, and have it start at every boot, with sudo systemctl enable --now docker, or open Docker Desktop, then run this again.",
    );
    expect(callsOf(result, "npm")).toEqual([]);
  });

  test("Docker without the Compose plugin: the plugin's package", () => {
    const result = run({ docker: "compose-missing", answers: null });

    expect(result.status).toBe(0);
    expect(result.calls).toContain("apt-get install -y docker-compose-plugin");
  });

  test("no Docker on a Mac: Docker Desktop, which the installer cannot install", () => {
    const result = run({
      docker: "missing",
      system: "Darwin",
      manager: null,
      answers: null,
    });

    expect(result.status).toBe(1);
    expect(result.output).toContain(
      "Docker is not installed. Install Docker Desktop",
    );
    expect(callsOf(result, "curl")).toEqual([]);
  });

  test("as root, nothing goes through sudo", () => {
    const result = run({ uid: 0, node: null, answers: null });

    expect(result.status).toBe(0);
    expect(callsOf(result, "sudo")).toEqual([]);
    expect(result.calls).toContain("apt-get install -y nodejs");
  });
});

describe("a user Docker refuses", () => {
  test("is added to the docker group, and this run starts OneUptime with that group", () => {
    const result = run({ docker: "permission", answers: null });

    expect(result.status).toBe(0);
    expect(result.calls).toContain("sudo usermod -aG docker tester");
    expect(callsOf(result, "sg")).toEqual([
      "sg docker -c npm start",
      "sg docker -c npm run finish-setup",
    ]);
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
    expect(result.output).toContain(
      "Sign out and back in once OneUptime is up",
    );
  });

  test("root that Docker refuses is told so, and nothing starts", () => {
    const result = run({ uid: 0, docker: "permission", answers: null });

    expect(result.status).toBe(1);
    expect(result.output).toContain("Docker does not answer");
    expect(callsOf(result, "npm")).toEqual([]);
  });
});

describe("Docker at boot (#12846)", () => {
  const AT_BOOT = "✓ Docker starts at every boot";

  test("a Docker that does not start at boot is enabled, saying so first, and OneUptime starts", () => {
    for (const atBoot of [
      "disabled",
      "enabled-runtime",
      "linked",
      "linked-runtime",
    ]) {
      const result = run({ atBoot: atBoot, answers: null });

      expect({ atBoot, status: result.status }).toEqual({ atBoot, status: 0 });
      expect(callsOf(result, "systemctl")).toEqual([
        "systemctl is-enabled docker.service",
        "systemctl is-active docker.service",
        "systemctl enable docker",
      ]);
      expect(callsOf(result, "sudo")).toEqual(["sudo systemctl enable docker"]);

      const said = result.output.indexOf(
        "==> Having Docker start at every boot, so OneUptime comes back after a reboot (systemctl enable docker)",
      );

      expect(said).toBeGreaterThan(-1);
      expect(result.output.indexOf(AT_BOOT)).toBeGreaterThan(said);
      // Once OneUptime is up, the installer checks its setup too (#12847).
      expect(callsOf(result, "npm")).toEqual([
        "npm start",
        "npm run finish-setup",
      ]);
    }
  });

  test("as root, it is enabled without sudo", () => {
    const result = run({ uid: 0, atBoot: "disabled", answers: null });

    expect(result.status).toBe(0);
    expect(result.calls).toContain("systemctl enable docker");
    expect(callsOf(result, "sudo")).toEqual([]);
  });

  test("a Docker that starts at boot needs nothing, and is said", () => {
    const result = run({ answers: null });

    expect(result.status).toBe(0);
    expect(result.output).toContain(AT_BOOT);
    expect(callsOf(result, "sudo")).toEqual([]);
  });

  test("one that cannot be enabled, or with no sudo, is said with the command, and OneUptime still starts", () => {
    const failed = run({
      atBoot: "disabled",
      enableFails: true,
      answers: null,
    });

    expect(failed.status).toBe(0);
    expect(failed.output).toContain(
      "Could not have Docker start at boot, so OneUptime will not come back after a reboot: run sudo systemctl enable docker.",
    );
    expect(failed.output).not.toContain(AT_BOOT);
    // Once OneUptime is up, the installer checks its setup too (#12847).
    expect(callsOf(failed, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);

    const noSudo = run({ atBoot: "disabled", sudo: false, answers: null });

    expect(noSudo.status).toBe(0);
    expect(noSudo.output).toContain(
      "Docker does not start at boot (docker.service is disabled), so OneUptime will not come back after a reboot: as root, run systemctl enable docker.",
    );
    expect(callsOf(noSudo, "systemctl")).toEqual([
      "systemctl is-enabled docker.service",
      "systemctl is-active docker.service",
    ]);
    expect(callsOf(noSudo, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
  });

  test("a masked docker.service is left as it is, with the commands that unmask and enable it", () => {
    const result = run({ atBoot: "masked", answers: null });

    expect(result.status).toBe(0);
    expect(callsOf(result, "systemctl")).toEqual([
      "systemctl is-enabled docker.service",
      "systemctl is-active docker.service",
    ]);
    expect(result.output).toContain(
      "Docker does not start at boot (docker.service is masked), so OneUptime will not come back after a reboot: run sudo systemctl unmask docker, then sudo systemctl enable docker.",
    );
  });

  test("where it cannot tell, it says so, and changes nothing", () => {
    const notFound = run({ atBoot: "not-found", answers: null });

    expect(notFound.status).toBe(0);
    expect(notFound.output).toContain(
      "Could not tell whether Docker starts at boot: systemd has no docker.service here, as with Docker from a snap or rootless Docker.",
    );
    expect(callsOf(notFound, "systemctl")).toEqual([
      "systemctl is-enabled docker.service",
    ]);

    const generated = run({ atBoot: "generated", answers: null });

    expect(generated.output).toContain(
      "Could not tell whether Docker starts at boot: docker.service is generated.",
    );
    expect(generated.calls).not.toContain("systemctl enable docker");
  });

  test("a docker.service turned off while Docker runs some other way, as rootless Docker, is left off", () => {
    const result = run({
      atBoot: "disabled",
      active: "inactive",
      answers: null,
    });

    expect(result.status).toBe(0);
    expect(callsOf(result, "systemctl")).toEqual([
      "systemctl is-enabled docker.service",
      "systemctl is-active docker.service",
    ]);
    expect(callsOf(result, "sudo")).toEqual([]);
    expect(result.output).toContain(
      "Could not tell whether Docker starts at boot: docker.service is disabled, and Docker runs some other way here, as rootless Docker does. Make sure it starts at every boot, or OneUptime will not come back after a reboot.",
    );
  });

  test("without systemd, it says what to do instead, and asks systemctl nothing", () => {
    const result = run({ systemctl: "fails", answers: null });

    expect(result.status).toBe(0);
    expect(callsOf(result, "systemctl")).toEqual([]);
    expect(result.output).toContain(
      "This server does not run systemd, so the installer cannot have Docker start at boot. Have your init system start it at every boot (on Alpine, sudo rc-update add docker default), or OneUptime will not come back after a reboot.",
    );
  });

  test("on a Mac, Docker Desktop is left alone", () => {
    const result = run({ system: "Darwin", manager: null, answers: null });

    expect(callsOf(result, "systemctl")).toEqual([]);
    expect(result.output).not.toContain("at boot");
  });
});

/*
 * npm start runs the doctor itself when Compose or its status check fails;
 * the installer then says how to run it again, with the folder, since the
 * person is in another folder (#12806).
 */
describe("when npm start fails", () => {
  test("it prints the exact command that runs the doctor, with the folder, and exits as npm start did", () => {
    const result = run({ answers: null, npmExit: 3 });

    expect(result.status).toBe(3);
    // OneUptime is not up: there is nothing to finish setting up.
    expect(callsOf(result, "npm")).toEqual(["npm start"]);
    expect(result.output).toContain(
      "✗ OneUptime did not start. To see what is wrong and how to fix it, run the doctor in the folder it is in:",
    );
    expect(result.output).toContain(
      `\n    cd ${path.join(result.home, "oneuptime")} && npm run doctor\n`,
    );
    expect(result.output).toContain(
      "Fix what it names, then run npm start in that folder, or this installer again.",
    );
  });

  test("a folder with a space in its name is written so the command still works", () => {
    const result = run(
      { answers: null, npmExit: 1 },
      { ONEUPTIME_DIR: "my oneuptime" },
    );

    expect(result.status).toBe(1);
    expect(result.output).toContain(
      `    cd ${path.join(result.home, "my\\ oneuptime")} && npm run doctor\n`,
    );
  });

  test("a user just added to the docker group is given the command with that group", () => {
    const result = run({ docker: "permission", answers: null, npmExit: 1 });

    expect(result.status).toBe(1);
    expect(callsOf(result, "sg")).toEqual(["sg docker -c npm start"]);
    expect(result.output).toContain(
      `    cd ${path.join(result.home, "oneuptime")} && sg docker -c "npm run doctor"\n`,
    );
    expect(result.output).toContain(
      'Fix what it names, then run sg docker -c "npm start" in that folder, or this installer again.',
    );
  });

  test("a start that works says nothing of the doctor", () => {
    const result = run({ answers: null });

    expect(result.status).toBe(0);
    expect(result.output).not.toContain("npm run doctor");
  });
});

describe("the script", () => {
  const source = fs.readFileSync(SCRIPT, "utf8");

  test("is valid bash", () => {
    const result = spawnSync("bash", ["-n", SCRIPT], { encoding: "utf8" });

    expect(result.status).toBe(0);
  });

  test("fetches the release, never main, and leaves the secrets to npm start", () => {
    expect(source).toContain('BRANCH="${ONEUPTIME_BRANCH:-release}"');
    expect(source).toContain(
      'git clone --depth 1 --single-branch --branch "$BRANCH" "$REPOSITORY" "$INSTALL_DIR"',
    );
    // No GNU-only sed, and no secret handling of its own.
    expect(source).not.toContain("0,/");
    expect(source).not.toContain("please-change-this");
    expect(source).not.toContain("openssl rand");
  });

  test("is the file the website serves at /install.sh", () => {
    expect(
      fs.readFileSync(
        path.join(
          REPO_ROOT,
          "rust",
          "bins",
          "oneuptime-home",
          "src",
          "main.rs",
        ),
        "utf8",
      ),
    ).toContain("HomeServerConfig::from_env(");
    expect(
      fs.readFileSync(
        path.join(REPO_ROOT, "rust", "crates", "ou-home", "src", "server.rs"),
        "utf8",
      ),
    ).toContain('"/usr/src/app/Scripts/Install.sh"');
  });
});

describe("interactive HTTPS and product profile wizard (#11687)", () => {
  test("multi-line answers configure built-in Let's Encrypt HTTPS, notification email, and monitoring-and-status-pages profile", () => {
    const result = run({
      answers: [
        "oneuptime.mycompany.io",
        "2",
        "ops@mycompany.io",
        "2",
        "",
      ].join("\n"),
    });

    expect(result.status).toBe(0);
    expect(result.config).toContain("HOST=oneuptime.mycompany.io\n");
    expect(result.config).toContain("HTTP_PROTOCOL=https\n");
    expect(result.config).toContain("PROVISION_SSL=true\n");
    expect(result.config).toContain(
      "LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@mycompany.io\n",
    );
    expect(result.config).toContain(
      "SERVER_PRODUCTS=monitoring-and-status-pages\n",
    );
  });

  /*
   * #14014: the email was written with sed's s#KEY=.*#KEY=VALUE#, which read
   * it as sed's: an & became the whole line, and a # or a \1 stopped sed.
   */
  test.each([
    ["an &", "ops&team@mycompany.io"],
    ["a #", "ops#1@mycompany.io"],
    ["a backslash before a digit", "ops\\1@mycompany.io"],
    ["a /", "ops/team@mycompany.io"],
  ])(
    "a notification email with %s is written as typed (#14014)",
    (_what, email) => {
      const answered = run({
        answers: ["oneuptime.mycompany.io", "2", email, "2", ""].join("\n"),
      });
      const fromEnvironment = run(
        { answers: null },
        {
          ONEUPTIME_HOST: "oneuptime.mycompany.io",
          ONEUPTIME_HTTPS_MODE: "letsencrypt",
          ONEUPTIME_LETS_ENCRYPT_EMAIL: email,
        },
      );

      for (const result of [answered, fromEnvironment]) {
        expect(result.status).toBe(0);
        const lines = result.config
          .split("\n")
          .filter((line) =>
            line.startsWith("LETS_ENCRYPT_NOTIFICATION_EMAIL="),
          );
        expect(lines).toEqual([`LETS_ENCRYPT_NOTIFICATION_EMAIL=${email}`]);
      }
    },
  );

  test("environment overrides ONEUPTIME_HTTPS_MODE and ONEUPTIME_PROFILE work non-interactively", () => {
    const result = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "status.mycompany.io",
        ONEUPTIME_HTTPS_MODE: "proxy",
        ONEUPTIME_PROFILE: "incidents-and-on-call",
      },
    );

    expect(result.status).toBe(0);
    expect(result.config).toContain("HOST=status.mycompany.io\n");
    expect(result.config).toContain("HTTP_PROTOCOL=https\n");
    expect(result.config).toContain("PROVISION_SSL=false\n");
    expect(result.config).toContain("TRUSTED_PROXY_HOPS=2\n");
    expect(result.config).toContain("SERVER_PRODUCTS=incident-response\n");
  });
});

/*
 * #12844: the reverse-proxy answer did the guide's last steps and skipped its
 * first. OneUptime stayed on ports 80 and 443 of every address, which a proxy
 * on the same server needs itself, and with TRUSTED_PROXY_HOPS=2 anyone who
 * reached it around a proxy elsewhere chose their own address. Now the
 * installer asks where the proxy runs: on this server, OneUptime moves to
 * the loopback ports the guide gives; elsewhere, it says to close ports 80
 * and 443 to all but the proxy.
 */
describe("your own reverse proxy (#12844)", () => {
  const GUIDE = path.join(
    REPO_ROOT,
    "packages",
    "App",
    "FeatureSet",
    "Docs",
    "Content",
    "en",
    "installation",
    "docker-compose.md",
  );
  const AROUND =
    "with your cloud provider's firewall: anyone who reaches OneUptime around the proxy can choose the address OneUptime counts them by";

  function linesOf(config, key) {
    return config.split("\n").filter((line) => {
      return line.startsWith(`${key}=`);
    });
  }

  test("a proxy on this server, the answer Enter gives: OneUptime moves to 127.0.0.1:8080 and 127.0.0.1:8443, and OTLP over gRPC to 127.0.0.1:4317, in the template's place, and the proxy is pointed at it", () => {
    const result = run({
      answers: ["oneuptime.mycompany.io", "3", "", "", ""].join("\n"),
    });

    expect(result.status).toBe(0);
    expect(result.output).toContain("Does the proxy run on this server?");
    expect(result.output).toContain("Proxy on this server? [Y/n]: ");
    expect(linesOf(result.config, "ONEUPTIME_HTTP_PORT")).toEqual([
      "ONEUPTIME_HTTP_PORT=127.0.0.1:8080",
    ]);
    expect(linesOf(result.config, "STATUS_PAGE_HTTPS_PORT")).toEqual([
      "STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443",
    ]);
    // Every way in passes the proxy, OTLP over gRPC too (#12977).
    expect(linesOf(result.config, "ONEUPTIME_OTLP_GRPC_PORT")).toEqual([
      "ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317",
    ]);
    expect(linesOf(result.config, "TRUSTED_PROXY_HOPS")).toEqual([
      "TRUSTED_PROXY_HOPS=2",
    ]);
    expect(result.config).toContain("HTTP_PROTOCOL=https\n");
    expect(result.config).toContain("PROVISION_SSL=false\n");
    expect(result.output).toContain(
      "Point your proxy at http://127.0.0.1:8080, passing on the host name people open",
    );
    expect(result.output).toContain(REVERSE_PROXY_DOCS_URL);
    expect(result.output).not.toContain(AROUND);
    // The product profile and the admin are still asked, after it.
    expect(result.output).toContain(
      "Which OneUptime products do you want to run?",
    );
    expect(result.output).toContain("Create the admin account now?");
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
  });

  test("without questions, ONEUPTIME_HTTPS_MODE=proxy with ONEUPTIME_PROXY_ON_THIS_SERVER=true writes the same ports", () => {
    const result = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "status.mycompany.io",
        ONEUPTIME_HTTPS_MODE: "proxy",
        ONEUPTIME_PROXY_ON_THIS_SERVER: "true",
      },
    );

    expect(result.status).toBe(0);
    expect(result.output).not.toContain("Does the proxy run on this server?");
    expect(linesOf(result.config, "ONEUPTIME_HTTP_PORT")).toEqual([
      "ONEUPTIME_HTTP_PORT=127.0.0.1:8080",
    ]);
    expect(linesOf(result.config, "STATUS_PAGE_HTTPS_PORT")).toEqual([
      "STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443",
    ]);
    expect(linesOf(result.config, "ONEUPTIME_OTLP_GRPC_PORT")).toEqual([
      "ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317",
    ]);
    expect(result.config).toContain("TRUSTED_PROXY_HOPS=2\n");
  });

  test("npm start then passes its check of ports around a proxy, points the probes at OneUptime's new port, and checks OneUptime there", () => {
    const result = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "status.mycompany.io",
        ONEUPTIME_HTTPS_MODE: "proxy",
        ONEUPTIME_PROXY_ON_THIS_SERVER: "true",
      },
    );
    const settings = readSettings(result.config);
    const followed = followIngressPort(result.config);

    // CheckIngressPorts.js says nothing: ports 80 and 443 are left to the proxy.
    expect(ingressPortsAroundProxy(settings)).toEqual([]);
    expect(followed.moved).toEqual([
      "GLOBAL_PROBE_1_ONEUPTIME_URL",
      "GLOBAL_PROBE_2_ONEUPTIME_URL",
    ]);
    expect(followed.url).toBe("http://localhost:8080");
    expect(ingressRequestOf(settings.get("ONEUPTIME_HTTP_PORT"))).toEqual({
      url: "http://127.0.0.1:8080",
      host: "localhost:8080",
      port: 8080,
    });
  });

  test.each([
    [
      "the answer n",
      { answers: ["oneuptime.mycompany.io", "3", "n", "", ""].join("\n") },
      {},
    ],
    [
      "ONEUPTIME_PROXY_ON_THIS_SERVER=false",
      { answers: null },
      {
        ONEUPTIME_HOST: "status.mycompany.io",
        ONEUPTIME_HTTPS_MODE: "proxy",
        ONEUPTIME_PROXY_ON_THIS_SERVER: "false",
      },
    ],
  ])(
    "a proxy on another machine (%s): OneUptime stays on ports 80 and 443, and only the proxy may reach them",
    (_name, options, env) => {
      const result = run(options, env);

      expect(result.status).toBe(0);
      expect(linesOf(result.config, "ONEUPTIME_HTTP_PORT")).toEqual([
        "ONEUPTIME_HTTP_PORT=80",
      ]);
      expect(linesOf(result.config, "STATUS_PAGE_HTTPS_PORT")).toEqual([
        "STATUS_PAGE_HTTPS_PORT=443",
      ]);
      expect(linesOf(result.config, "ONEUPTIME_OTLP_GRPC_PORT")).toEqual([
        "ONEUPTIME_OTLP_GRPC_PORT=4317",
      ]);
      expect(result.config).toContain("TRUSTED_PROXY_HOPS=2\n");
      expect(result.output).toContain(
        `OneUptime stays on ports 80 and 443 for your proxy on another machine. Let only the proxy reach them, ${AROUND}. See ${REVERSE_PROXY_DOCS_URL}`,
      );
    },
  );

  test.each([
    [
      "not set, as before the question",
      undefined,
      "OneUptime stays on ports 80 and 443.",
    ],
    [
      "neither yes nor no",
      "maybe",
      '"maybe" is neither yes nor no, so OneUptime stays on ports 80 and 443.',
    ],
  ])(
    "without questions and ONEUPTIME_PROXY_ON_THIS_SERVER %s, the ports stay as they are and both ways are said",
    (_name, value, said) => {
      const env = {
        ONEUPTIME_HOST: "status.mycompany.io",
        ONEUPTIME_HTTPS_MODE: "proxy",
      };

      if (value !== undefined) {
        env.ONEUPTIME_PROXY_ON_THIS_SERVER = value;
      }

      const result = run({ answers: null }, env);

      expect(result.status).toBe(0);
      expect(linesOf(result.config, "ONEUPTIME_HTTP_PORT")).toEqual([
        "ONEUPTIME_HTTP_PORT=80",
      ]);
      expect(linesOf(result.config, "STATUS_PAGE_HTTPS_PORT")).toEqual([
        "STATUS_PAGE_HTTPS_PORT=443",
      ]);
      expect(result.output).toContain(said);
      expect(result.output).toContain(
        "With the proxy on this server, set ONEUPTIME_HTTP_PORT=127.0.0.1:8080, STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443 and ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317 in config.env, then run npm start.",
      );
      expect(result.output).toContain(
        `With the proxy on another machine, let only the proxy reach ports 80 and 443, ${AROUND}. See ${REVERSE_PROXY_DOCS_URL}`,
      );
    },
  );

  test("Let's Encrypt and plain HTTP are not asked about a proxy", () => {
    for (const mode of ["1", "2"]) {
      const result = run({
        answers: ["oneuptime.mycompany.io", mode, "", "", "", ""].join("\n"),
      });

      expect(result.status).toBe(0);
      expect(result.output).not.toContain("Does the proxy run on this server?");
      expect(linesOf(result.config, "ONEUPTIME_HTTP_PORT")).toEqual([
        "ONEUPTIME_HTTP_PORT=80",
      ]);
    }
  });

  test("the ports it writes and the link it gives are the guide's", () => {
    const guide = fs.readFileSync(GUIDE, "utf8");
    const script = fs.readFileSync(SCRIPT, "utf8");

    expect(guide).toContain("### Use your own reverse proxy\n");
    expect(REVERSE_PROXY_DOCS_URL).toBe(
      "https://oneuptime.com/docs/installation/docker-compose#use-your-own-reverse-proxy",
    );
    expect(script).toContain(
      'DOCS_URL="https://oneuptime.com/docs/installation/docker-compose"',
    );
    expect(script).toContain('"${DOCS_URL}#use-your-own-reverse-proxy"');
    expect(guide).toContain(
      '```ini title="config.env"\nONEUPTIME_HTTP_PORT=127.0.0.1:8080\nSTATUS_PAGE_HTTPS_PORT=127.0.0.1:8443\nONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317\n```',
    );
  });
});

/*
 * #12848: where Docker has less memory than OneUptime needs to run
 * everything, the installer asks about the low-RAM profile before the
 * products, and keeps the answer in config.env, where npm start, npm run
 * update and the other npm scripts read it.
 */
describe("the low-RAM profile (#12848)", () => {
  const FOUR_GB = 4100000000;
  const QUESTION =
    "This server has 4.1 GB of memory for Docker, and OneUptime needs 8 GB to run everything.";
  const PRODUCTS_QUESTION = "Which OneUptime products do you want to run?";

  function settingOf(config, key) {
    return config
      .split("\n")
      .filter((line) => {
        return line.startsWith(`${key}=`);
      })
      .pop();
  }

  test("on a 4 GB server, yes (just Enter): the profile and its products in config.env, and the products not asked", () => {
    // The address, HTTP, the low-RAM profile, no admin account.
    const result = run({ memory: FOUR_GB, answers: "203.0.113.5\n\n\n\n" });

    expect(result.status).toBe(0);
    expect(result.output).toContain(QUESTION);
    expect(result.output).toContain("Run the low-RAM profile? [Y/n]: ");
    expect(result.output).not.toContain(PRODUCTS_QUESTION);
    expect(settingOf(result.config, "ONEUPTIME_COMPOSE_OVERLAY")).toBe(
      "ONEUPTIME_COMPOSE_OVERLAY=low-ram",
    );
    expect(settingOf(result.config, "SERVER_PRODUCTS")).toBe(
      "SERVER_PRODUCTS=monitoring-and-status-pages",
    );
    // In place: config.example.env's own line.
    expect(result.config.match(/^ONEUPTIME_COMPOSE_OVERLAY=/gm)).toHaveLength(
      1,
    );
    expect(callsOf(result, "npm")).toContain("npm start");
  });

  test("no: none in config.env, so npm start does not ask again, and the products asked as before", () => {
    const result = run({ memory: FOUR_GB, answers: "203.0.113.5\n\nn\n3\n\n" });

    expect(result.status).toBe(0);
    expect(result.output).toContain(PRODUCTS_QUESTION);
    expect(settingOf(result.config, "ONEUPTIME_COMPOSE_OVERLAY")).toBe(
      "ONEUPTIME_COMPOSE_OVERLAY=none",
    );
    expect(settingOf(result.config, "SERVER_PRODUCTS")).toBe(
      "SERVER_PRODUCTS=incident-response",
    );
  });

  test("asked through sg too, for a user just added to the docker group", () => {
    const result = run({
      docker: "permission",
      memory: FOUR_GB,
      answers: "203.0.113.5\n\n\n\n",
    });

    expect(result.status).toBe(0);
    expect(result.output).toContain(QUESTION);
    expect(settingOf(result.config, "ONEUPTIME_COMPOSE_OVERLAY")).toBe(
      "ONEUPTIME_COMPOSE_OVERLAY=low-ram",
    );
  });

  test.each([
    ["8 GB or more", { memory: 8100000000, answers: "203.0.113.5\n\n1\n\n" }],
    ["a Docker that does not say", { answers: "203.0.113.5\n\n1\n\n" }],
    ["nobody to ask", { memory: FOUR_GB, answers: null }],
  ])("not asked with %s: config.env's line stays empty", (_case, options) => {
    const result = run(options);

    expect(result.status).toBe(0);
    expect(result.output).not.toContain("low-RAM");
    expect(settingOf(result.config, "ONEUPTIME_COMPOSE_OVERLAY")).toBe(
      "ONEUPTIME_COMPOSE_OVERLAY=",
    );
  });

  test("ONEUPTIME_COMPOSE_OVERLAY answers without a question", () => {
    const on = run(
      { memory: FOUR_GB, answers: null },
      { ONEUPTIME_HOST: "203.0.113.5", ONEUPTIME_COMPOSE_OVERLAY: "low-ram" },
    );

    expect(on.status).toBe(0);
    expect(on.output).not.toContain(QUESTION);
    expect(settingOf(on.config, "ONEUPTIME_COMPOSE_OVERLAY")).toBe(
      "ONEUPTIME_COMPOSE_OVERLAY=low-ram",
    );
    expect(settingOf(on.config, "SERVER_PRODUCTS")).toBe(
      "SERVER_PRODUCTS=monitoring-and-status-pages",
    );

    const off = run(
      { memory: FOUR_GB, answers: "should-not-be-read\n" },
      { ONEUPTIME_HOST: "203.0.113.5", ONEUPTIME_COMPOSE_OVERLAY: "none" },
    );

    expect(off.status).toBe(0);
    expect(settingOf(off.config, "ONEUPTIME_COMPOSE_OVERLAY")).toBe(
      "ONEUPTIME_COMPOSE_OVERLAY=none",
    );
    expect(settingOf(off.config, "SERVER_PRODUCTS")).toBe(
      "SERVER_PRODUCTS=everything",
    );
  });

  test("its line is npm start's: the same 8 GB minimum, and a profile WithConfig.sh knows", () => {
    const { MINIMUM_MEMORY_BYTES } = require("../../Scripts/Install/Preflight");
    const { OVERLAYS } = require("../../Scripts/Install/ComposeFiles");
    const script = fs.readFileSync(SCRIPT, "utf8");

    expect(script).toContain(`MINIMUM_MEMORY_BYTES=${MINIMUM_MEMORY_BYTES}\n`);
    expect(Object.keys(OVERLAYS)).toContain("low-ram");
  });
});

/*
 * #1358, #12837: the admin account, created as OneUptime starts
 * (ONEUPTIME_FIRST_ADMIN_EMAIL and ONEUPTIME_FIRST_ADMIN_PASSWORD in
 * config.env), so nobody else can sign up first. Asked after the product
 * profile, or taken from the environment; without them, npm start prints
 * the sign-up link that creates it.
 */
describe("the admin account (#12837)", () => {
  const PASSWORD = "violet river lantern &#\\ 'quoted' word";

  function settingOf(config, key) {
    return config
      .split("\n")
      .filter((line) => {
        return line.startsWith(`${key}=`);
      })
      .pop();
  }

  test("an email and a password typed are written to config.env exactly as typed, in the template's place", () => {
    const result = run({
      answers: ["203.0.113.5", "", "", "Ada@Example.com", PASSWORD, ""].join(
        "\n",
      ),
    });
    const template = fs.readFileSync(TEMPLATE, "utf8");

    expect(result.status).toBe(0);
    expect(result.output).toContain("Create the admin account now?");
    expect(result.config).toBe(
      template
        .replace("HOST=localhost", "HOST=203.0.113.5")
        .replace("ONEUPTIME_FIRST_ADMIN_EMAIL=\n", () => {
          return "ONEUPTIME_FIRST_ADMIN_EMAIL=Ada@Example.com\n";
        })
        .replace("ONEUPTIME_FIRST_ADMIN_PASSWORD=\n", () => {
          return `ONEUPTIME_FIRST_ADMIN_PASSWORD=${PASSWORD}\n`;
        }),
    );
    expect(result.output).toContain(
      "OneUptime creates the admin account Ada@Example.com as it starts",
    );
    // The password is never shown.
    expect(result.output).not.toContain(PASSWORD);
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
  });

  test("passwords with $ or ' #' are single-quoted and newlines or unrepresentable quotes are refused", () => {
    const quoted = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "oneuptime.example.com",
        ONEUPTIME_FIRST_ADMIN_EMAIL: "admin@example.com",
        ONEUPTIME_FIRST_ADMIN_PASSWORD: "Strong$Pass #12345",
      },
    );

    expect(quoted.status).toBe(0);
    expect(settingOf(quoted.config, "ONEUPTIME_FIRST_ADMIN_PASSWORD")).toBe(
      "ONEUPTIME_FIRST_ADMIN_PASSWORD='Strong$Pass #12345'",
    );

    const injected = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "oneuptime.example.com",
        ONEUPTIME_FIRST_ADMIN_EMAIL: "admin@example.com",
        ONEUPTIME_FIRST_ADMIN_PASSWORD: "ValidPassword123\nINJECTED_KEY=evil",
      },
    );

    expect(injected.status).toBe(0);
    expect(injected.config).not.toContain("INJECTED_KEY=evil");
    expect(settingOf(injected.config, "ONEUPTIME_FIRST_ADMIN_PASSWORD")).toBe(
      "ONEUPTIME_FIRST_ADMIN_PASSWORD=",
    );

    const unrepresentable = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "oneuptime.example.com",
        ONEUPTIME_FIRST_ADMIN_EMAIL: "admin@example.com",
        ONEUPTIME_FIRST_ADMIN_PASSWORD: "it's$1234567890123",
      },
    );

    expect(unrepresentable.status).toBe(0);
    expect(
      settingOf(unrepresentable.config, "ONEUPTIME_FIRST_ADMIN_PASSWORD"),
    ).toBe("ONEUPTIME_FIRST_ADMIN_PASSWORD=");
  });

  test("pressing Enter leaves it to the sign-up link npm start prints", () => {
    const result = run({ answers: ["203.0.113.5", "", "", "", ""].join("\n") });

    expect(result.status).toBe(0);
    expect(result.output).toContain(
      "press Enter to create it in your browser with the sign-up link npm start prints",
    );
    expect(settingOf(result.config, "ONEUPTIME_FIRST_ADMIN_EMAIL")).toBe(
      "ONEUPTIME_FIRST_ADMIN_EMAIL=",
    );
    expect(settingOf(result.config, "ONEUPTIME_FIRST_ADMIN_PASSWORD")).toBe(
      "ONEUPTIME_FIRST_ADMIN_PASSWORD=",
    );
  });

  test.each([
    [
      "an email that is not one",
      "ada",
      "violet river lantern",
      '"ada" is not an email address',
    ],
    [
      "no password",
      "ada@example.com",
      "",
      "No password was given for the admin account ada@example.com",
    ],
    [
      "a short password",
      "ada@example.com",
      "short",
      "needs 15 to 100 characters",
    ],
    [
      "a password with a space at its end",
      "ada@example.com",
      "violet river lantern ",
      "starts or ends with a space",
    ],
  ])(
    "%s sets nothing up, says why, and OneUptime still starts",
    (_name, email, password, why) => {
      const result = run({
        answers: ["203.0.113.5", "", "", email, password, ""].join("\n"),
      });

      expect(result.status).toBe(0);
      expect(result.output).toContain(why);
      expect(result.output).toContain(
        "Create it with the sign-up link npm start prints.",
      );
      expect(settingOf(result.config, "ONEUPTIME_FIRST_ADMIN_EMAIL")).toBe(
        "ONEUPTIME_FIRST_ADMIN_EMAIL=",
      );
      expect(settingOf(result.config, "ONEUPTIME_FIRST_ADMIN_PASSWORD")).toBe(
        "ONEUPTIME_FIRST_ADMIN_PASSWORD=",
      );
      expect(callsOf(result, "npm")).toEqual([
        "npm start",
        "npm run finish-setup",
      ]);
    },
  );

  test("without questions, the environment's email and password are written", () => {
    const result = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "oneuptime.example.com",
        ONEUPTIME_FIRST_ADMIN_EMAIL: "ops@example.com",
        ONEUPTIME_FIRST_ADMIN_PASSWORD: "violet river lantern",
      },
    );

    expect(result.status).toBe(0);
    expect(settingOf(result.config, "ONEUPTIME_FIRST_ADMIN_EMAIL")).toBe(
      "ONEUPTIME_FIRST_ADMIN_EMAIL=ops@example.com",
    );
    expect(settingOf(result.config, "ONEUPTIME_FIRST_ADMIN_PASSWORD")).toBe(
      "ONEUPTIME_FIRST_ADMIN_PASSWORD=violet river lantern",
    );
  });

  test("run again on an earlier install, the environment's email and password are written once each", () => {
    const result = run(
      { existing: "clone", answers: null },
      {
        ONEUPTIME_FIRST_ADMIN_EMAIL: "ops@example.com",
        ONEUPTIME_FIRST_ADMIN_PASSWORD: "violet river lantern",
      },
    );
    const emails = result.config.split("\n").filter((line) => {
      return line.startsWith("ONEUPTIME_FIRST_ADMIN_EMAIL=");
    });

    expect(result.status).toBe(0);
    expect(emails).toEqual(["ONEUPTIME_FIRST_ADMIN_EMAIL=ops@example.com"]);
  });

  test("the settings it writes are the ones the server reads", () => {
    const server = fs.readFileSync(
      path.join(REPO_ROOT, "rust/crates/ou-config/src/setup.rs"),
      "utf8",
    );

    expect(server).toContain('"ONEUPTIME_FIRST_ADMIN_EMAIL"');
    expect(server).toContain('"ONEUPTIME_FIRST_ADMIN_PASSWORD"');
  });
});

/*
 * #12847: the installer used to end at "OneUptime is up!", with a server
 * that could not yet send an invitation or a page. Once OneUptime is up it
 * now runs npm run finish-setup, which checks the admin account, HTTPS,
 * email with a test email, the probe and backups, and ends with one summary
 * (Tests/Ops/FinishSetup.test.js).
 */
describe("the summary the install ends with (#12847)", () => {
  test("once OneUptime is up, npm run finish-setup checks it, in its folder, and its summary ends the install", () => {
    const result = run({ answers: null });

    expect(result.status).toBe(0);
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
    expect(result.calls.slice(-2)).toEqual([
      `npm-cwd ${path.join(result.home, "oneuptime")}`,
      "npm-host HOST=localhost",
    ]);
    expect(result.output.indexOf("Everything looks right.")).toBeGreaterThan(
      result.output.indexOf("Starting OneUptime."),
    );
  });

  test("a summary with something to fix still ends the install with 0: OneUptime is installed and up", () => {
    const result = run({ answers: null, finishExit: 1 });

    expect(result.status).toBe(0);
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
  });

  test("a release from before npm run finish-setup ends at npm start, as it did", () => {
    const result = run(
      { answers: null, finishScript: false },
      { ONEUPTIME_BRANCH: "14.0.87" },
    );

    expect(result.status).toBe(0);
    expect(callsOf(result, "npm")).toEqual(["npm start"]);
  });

  test("the script it runs is the repository's", () => {
    const rootPackage = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
    );

    expect(rootPackage.scripts["finish-setup"]).toBe(
      "node ./Scripts/Install/FinishSetup.js",
    );
  });
});

/*
 * #12847: the server's own email, asked after the admin account or taken
 * from the environment, and written to config.env as its GLOBAL_EMAIL_
 * settings before the first start - so OneUptime emails invitations,
 * password resets and alerts from the start, and npm run finish-setup sends
 * the admin a test email through it.
 */
describe("the server's email (#12847)", () => {
  const SMTP_PASSWORD = "mail &#\\ 'quoted' word";

  // The GLOBAL_EMAIL_ settings with a value, in config.env's order.
  function emailSettingsOf(config) {
    return config.split("\n").filter((line) => {
      return /^GLOBAL_EMAIL_[A-Z_]+=./.test(line);
    });
  }

  test("a mail server typed is written as the GLOBAL_EMAIL_ settings, in the template's place, and the password is never shown", () => {
    const result = run({
      answers: [
        "203.0.113.5",
        "",
        "",
        "",
        "smtp.example.com",
        "2525",
        "alerts@example.com",
        SMTP_PASSWORD,
        "",
      ].join("\n"),
    });
    const written = {
      GLOBAL_EMAIL_SERVER_TYPE: "custom-smtp",
      GLOBAL_EMAIL_FROM_EMAIL: "alerts@example.com",
      GLOBAL_EMAIL_FROM_NAME: "OneUptime",
      GLOBAL_EMAIL_SMTP_HOST: "smtp.example.com",
      GLOBAL_EMAIL_SMTP_PORT: "2525",
      GLOBAL_EMAIL_SMTP_USERNAME: "alerts@example.com",
      GLOBAL_EMAIL_SMTP_PASSWORD: SMTP_PASSWORD,
    };
    let expected = fs
      .readFileSync(TEMPLATE, "utf8")
      .replace("HOST=localhost", "HOST=203.0.113.5");

    for (const [key, value] of Object.entries(written)) {
      expected = expected.replace(`\n${key}=\n`, () => {
        return `\n${key}=${value}\n`;
      });
    }

    expect(result.status).toBe(0);
    expect(result.output).toContain("Set up email now?");
    // The username is an email address: it is the one to send from, unless another is typed.
    expect(result.output).toContain("Send email from [alerts@example.com]: ");
    expect(result.config).toBe(expected);
    expect(result.output).toContain(
      "✓ OneUptime emails through smtp.example.com:2525, from alerts@example.com (the GLOBAL_EMAIL_ settings in config.env). Once it is up, it sends the admin a test email.",
    );
    expect(result.output).not.toContain(SMTP_PASSWORD);
    expect(callsOf(result, "npm")).toEqual([
      "npm start",
      "npm run finish-setup",
    ]);
  });

  test("a mail server that takes email without signing in asks no password, and port 587 is Enter's", () => {
    const result = run({
      answers: [
        "203.0.113.5",
        "",
        "",
        "",
        "mail.internal",
        "",
        "",
        "oneuptime@example.com",
        "",
      ].join("\n"),
    });

    expect(result.status).toBe(0);
    expect(result.output).not.toContain("Password (not shown): ");
    expect(result.output).toContain(
      "Send email from (such as alerts@example.com): ",
    );
    expect(emailSettingsOf(result.config)).toEqual([
      "GLOBAL_EMAIL_SERVER_TYPE=custom-smtp",
      "GLOBAL_EMAIL_FROM_EMAIL=oneuptime@example.com",
      "GLOBAL_EMAIL_FROM_NAME=OneUptime",
      "GLOBAL_EMAIL_SMTP_HOST=mail.internal",
      "GLOBAL_EMAIL_SMTP_PORT=587",
    ]);
  });

  test.each([
    ["pressing Enter", ["203.0.113.5", "", "", "", "", ""]],
    ["answers that end before the question", ["203.0.113.5", "", "", "", ""]],
  ])(
    "%s leaves email to the Admin Dashboard, and config.env as it was",
    (_name, answers) => {
      const result = run({ answers: answers.join("\n") });

      expect(result.status).toBe(0);
      expect(result.output).toContain(
        "press Enter to set email up later in the Admin Dashboard",
      );
      expect(result.config).toBe(
        fs
          .readFileSync(TEMPLATE, "utf8")
          .replace("HOST=localhost", "HOST=203.0.113.5"),
      );
      expect(callsOf(result, "npm")).toEqual([
        "npm start",
        "npm run finish-setup",
      ]);
    },
  );

  test("without questions, the environment's ONEUPTIME_SMTP_ settings are written", () => {
    const result = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "oneuptime.example.com",
        ONEUPTIME_SMTP_HOST: "smtp.example.com",
        ONEUPTIME_SMTP_PORT: "465",
        ONEUPTIME_SMTP_USERNAME: "apikey",
        ONEUPTIME_SMTP_PASSWORD: SMTP_PASSWORD,
        ONEUPTIME_SMTP_FROM: "alerts@example.com",
        ONEUPTIME_SMTP_FROM_NAME: "Example Status",
      },
    );

    expect(result.status).toBe(0);
    expect(result.output).not.toContain("Set up email now?");
    expect(emailSettingsOf(result.config)).toEqual([
      "GLOBAL_EMAIL_SERVER_TYPE=custom-smtp",
      "GLOBAL_EMAIL_FROM_EMAIL=alerts@example.com",
      "GLOBAL_EMAIL_FROM_NAME=Example Status",
      "GLOBAL_EMAIL_SMTP_HOST=smtp.example.com",
      "GLOBAL_EMAIL_SMTP_PORT=465",
      "GLOBAL_EMAIL_SMTP_USERNAME=apikey",
      `GLOBAL_EMAIL_SMTP_PASSWORD=${SMTP_PASSWORD}`,
    ]);
    expect(result.output).not.toContain(SMTP_PASSWORD);
  });

  test("SMTP values with $ or ' #' are single-quoted and newlines are refused", () => {
    const quoted = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "oneuptime.example.com",
        ONEUPTIME_SMTP_HOST: "smtp.example.com",
        ONEUPTIME_SMTP_PORT: "587",
        ONEUPTIME_SMTP_USERNAME: "smtp$user",
        ONEUPTIME_SMTP_PASSWORD: "smtp$pass #99",
        ONEUPTIME_SMTP_FROM: "alerts@example.com",
        ONEUPTIME_SMTP_FROM_NAME: "Alerts #1 $Ops",
      },
    );

    expect(quoted.status).toBe(0);
    expect(emailSettingsOf(quoted.config)).toEqual([
      "GLOBAL_EMAIL_SERVER_TYPE=custom-smtp",
      "GLOBAL_EMAIL_FROM_EMAIL=alerts@example.com",
      "GLOBAL_EMAIL_FROM_NAME='Alerts #1 $Ops'",
      "GLOBAL_EMAIL_SMTP_HOST=smtp.example.com",
      "GLOBAL_EMAIL_SMTP_PORT=587",
      "GLOBAL_EMAIL_SMTP_USERNAME='smtp$user'",
      "GLOBAL_EMAIL_SMTP_PASSWORD='smtp$pass #99'",
    ]);

    const injected = run(
      { answers: null },
      {
        ONEUPTIME_HOST: "oneuptime.example.com",
        ONEUPTIME_SMTP_HOST: "smtp.example.com",
        ONEUPTIME_SMTP_PORT: "587",
        ONEUPTIME_SMTP_USERNAME: "user\nEVIL=1",
        ONEUPTIME_SMTP_PASSWORD: "smtp-password",
        ONEUPTIME_SMTP_FROM: "alerts@example.com",
      },
    );

    expect(injected.status).toBe(0);
    expect(injected.config).not.toContain("EVIL=1");
    expect(emailSettingsOf(injected.config)).toEqual([]);
  });

  test.each([
    [
      "a mail server's address with a slash",
      { ONEUPTIME_SMTP_HOST: "smtp.example.com/587" },
      '"smtp.example.com/587" is not a mail server\'s address',
    ],
    [
      "a port that is not a number",
      { ONEUPTIME_SMTP_PORT: "smtp" },
      '"smtp" is not a port',
    ],
    [
      "a port past 65535",
      { ONEUPTIME_SMTP_PORT: "70000" },
      '"70000" is not a port',
    ],
    [
      "no address to send from",
      { ONEUPTIME_SMTP_USERNAME: "apikey" },
      "it needs the address every email comes from, such as alerts@example.com.",
    ],
    [
      "an address to send from that is not one",
      { ONEUPTIME_SMTP_FROM: "alerts" },
      'such as alerts@example.com, and "alerts" is not one.',
    ],
    [
      "a user without a password",
      { ONEUPTIME_SMTP_PASSWORD: "" },
      "No password was given for the mail server's user alerts@example.com",
    ],
    [
      "a password with a space at its end",
      { ONEUPTIME_SMTP_PASSWORD: "violet river " },
      "starts or ends with a space",
    ],
  ])(
    "%s sets no email up, says why, and OneUptime still starts",
    (_name, wrong, why) => {
      const result = run(
        { answers: null },
        Object.assign(
          {
            ONEUPTIME_HOST: "oneuptime.example.com",
            ONEUPTIME_SMTP_HOST: "smtp.example.com",
            ONEUPTIME_SMTP_USERNAME: "alerts@example.com",
            ONEUPTIME_SMTP_PASSWORD: "violet river lantern",
          },
          wrong,
        ),
      );

      expect(result.status).toBe(0);
      expect(result.output).toContain(why);
      expect(result.output).toContain(
        "Set email up in the Admin Dashboard once OneUptime is up.",
      );
      expect(emailSettingsOf(result.config)).toEqual([]);
      expect(callsOf(result, "npm")).toEqual([
        "npm start",
        "npm run finish-setup",
      ]);
    },
  );

  test("the settings it writes are the ones the server reads", () => {
    const readServerFile = (name) => {
      return fs.readFileSync(
        path.join(REPO_ROOT, "rust/crates/ou-auth/src/server_email", name),
        "utf8",
      );
    };
    const variables = readServerFile("environment.rs");

    expect(readServerFile("mod.rs")).toContain(
      'Self::CustomSmtp => "custom-smtp",',
    );
    for (const key of [
      "GLOBAL_EMAIL_SERVER_TYPE",
      "GLOBAL_EMAIL_FROM_EMAIL",
      "GLOBAL_EMAIL_FROM_NAME",
      "GLOBAL_EMAIL_SMTP_HOST",
      "GLOBAL_EMAIL_SMTP_PORT",
      "GLOBAL_EMAIL_SMTP_USERNAME",
      "GLOBAL_EMAIL_SMTP_PASSWORD",
    ]) {
      expect({ key, isRead: variables.includes(`"${key}",`) }).toEqual({
        key,
        isRead: true,
      });
    }
  });
});

/*
 * #12847: who can create an account, from the first start. Not asked - sign-up
 * open is what most want until a team has its accounts, and npm run
 * finish-setup's summary says where to close it - but taken from the
 * environment, for an install set up from code.
 */
describe("who can sign up (#12847)", () => {
  function signupLinesOf(config) {
    return config.split("\n").filter((line) => {
      return line.startsWith("DISABLE_SIGNUP=");
    });
  }

  test.each([
    ["true", "DISABLE_SIGNUP=true"],
    ["YES", "DISABLE_SIGNUP=true"],
    ["false", "DISABLE_SIGNUP=false"],
  ])(
    "ONEUPTIME_DISABLE_SIGNUP=%s writes %s, in the template's place",
    (value, line) => {
      const result = run(
        { answers: null },
        {
          ONEUPTIME_HOST: "oneuptime.example.com",
          ONEUPTIME_DISABLE_SIGNUP: value,
        },
      );

      expect(result.status).toBe(0);
      expect(signupLinesOf(result.config)).toEqual([line]);
    },
  );

  test("turned off, it says that only people invited to a project can create an account, and the admin account is created either way", () => {
    const result = run({ answers: null }, { ONEUPTIME_DISABLE_SIGNUP: "true" });

    expect(result.output).toContain(
      "✓ DISABLE_SIGNUP=true in config.env: from OneUptime's first start, only people invited to a project can create an account. The admin account is created either way.",
    );
  });

  test("a value that is neither is said, and changes nothing", () => {
    const result = run(
      { answers: null },
      { ONEUPTIME_DISABLE_SIGNUP: "maybe" },
    );

    expect(result.status).toBe(0);
    expect(result.output).toContain(
      'ONEUPTIME_DISABLE_SIGNUP="maybe" is neither true nor false',
    );
    expect(signupLinesOf(result.config)).toEqual(["DISABLE_SIGNUP=false"]);
  });

  test("without it, nothing is asked, and sign-up stays as the template has it", () => {
    const result = run({
      answers: ["203.0.113.5", "", "", "", "", ""].join("\n"),
    });

    expect(result.output).not.toContain("DISABLE_SIGNUP");
    expect(signupLinesOf(result.config)).toEqual(["DISABLE_SIGNUP=false"]);
  });
});

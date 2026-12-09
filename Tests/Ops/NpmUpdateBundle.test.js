"use strict";

/**
 * A Docker Compose install with no internet access, installed and updated
 * from release bundles (#12978), with git, npm and air-gap.sh for real.
 *
 * On a machine that reaches GitHub and Docker Hub, `bash air-gap.sh save
 * --compose` saves a release - its images, and its files as a git
 * repository - into one folder. Inside the gap, `air-gap.sh load --install`
 * makes a new install of it, and `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run
 * update` updates an install to the release of a later one: Update.js takes
 * the release's files from the bundle, loads its images into Docker, and the
 * update skips docker compose pull. With no bundle, an update that cannot
 * reach GitHub says so, and names the bundle, instead of blaming files
 * changed by hand.
 *
 * Here a repository stands in for GitHub, with two releases of today's
 * install scripts and compose files, and stand-ins for crane and docker on
 * PATH record what they are asked; git and npm are real. Every git command
 * of a bundle's install and update is kept to local paths
 * (GIT_ALLOW_PROTOCOL=file), so one that reached for GitHub would fail it.
 *
 * In CI, the update-without-network job of test.ops.yaml runs this file
 * again in a network namespace of its own, with no interface up
 * (RUN_OFFLINE_UPDATE_TESTS=1): the suite checks first that GitHub cannot
 * be reached from there, and the update with no bundle then tries GitHub
 * itself. Elsewhere it tries an address on this machine that nothing
 * answers on.
 */

const fs = require("fs");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { gitEnvironment } = require("./Utils/DockerfileTemplate");
const { copyModulesOutsideInstall } = require("./Utils/InstallModules");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.join(REPO_ROOT, "HelmChart", "AirGap", "install.sh");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const OFFLINE = process.env.RUN_OFFLINE_UPDATE_TESTS === "1";
const GITHUB = "https://github.com/OneUptime/oneuptime.git";
// Port 9 (discard): nothing answers there, and it never leaves this machine.
const NOWHERE = "http://127.0.0.1:9/oneuptime.git";
const RELEASES = ["18.3.0", "18.4.0"];

// What a release's files need here: its install scripts and compose files.
const RELEASE_FILES = [
  "docker-compose.base.yml",
  "docker-compose.yml",
  "docker-compose.scale.yml",
  "docker-compose.low-ram.yml",
  "config.example.env",
];

// This machine's platform, as Docker names it: what each bundle is saved for.
const PLATFORM = `linux/${{ x64: "amd64", arm64: "arm64" }[os.arch()] || os.arch()}`;

// A proxy would answer for the address nothing answers on.
const PROXY_VARIABLES = [
  "http_proxy",
  "https_proxy",
  "all_proxy",
  "HTTP_PROXY",
  "HTTPS_PROXY",
  "ALL_PROXY",
];

let scratch;
let origin;
let bin;
let networkOff = false;
const commits = {};
const bundles = {};

const git = (cwd, args) => {
  const result = spawnSync("git", args, {
    cwd: cwd,
    env: Object.assign(gitEnvironment(), {
      HOME: scratch,
      GIT_CONFIG_NOSYSTEM: "1",
      GIT_AUTHOR_NAME: "OneUptime Tests",
      GIT_AUTHOR_EMAIL: "tests@example.com",
      GIT_COMMITTER_NAME: "OneUptime Tests",
      GIT_COMMITTER_EMAIL: "tests@example.com",
    }),
    encoding: "utf8",
  });

  expect({ args, status: result.status, stderr: result.stderr }).toEqual({
    args,
    status: 0,
    stderr: expect.any(String),
  });

  return result.stdout.trim();
};

/*
 * What air-gap.sh and npm run in: the stand-ins first on PATH, no proxy,
 * no git configuration but the repository's own, and the calls recorded in
 * `calls`.
 */
const environment = (calls, extra) => {
  const env = {};

  for (const [key, value] of Object.entries(gitEnvironment())) {
    if (
      !key.toLowerCase().startsWith("npm_") &&
      !PROXY_VARIABLES.includes(key)
    ) {
      env[key] = value;
    }
  }

  return Object.assign(
    env,
    {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      HOME: scratch,
      GIT_CONFIG_NOSYSTEM: "1",
      NO_PROXY: "*",
      npm_config_update_notifier: "false",
      ONEUPTIME_TEST_CALLS: calls,
    },
    extra || {},
  );
};

const writeExecutable = (file, lines) => {
  fs.writeFileSync(file, `${lines.join("\n")}\n`, { mode: 0o755 });
};

/*
 * crane saves an image as a file naming it; docker loads it under that
 * name (as crane writes it, under docker.io/library/ for a name with no
 * account), runs an app container of release $ONEUPTIME_TEST_RUNNING, and
 * reaches no registry: a pull fails, as it would with no network. curl
 * reaches nothing either.
 */
const writeStandIns = () => {
  fs.mkdirSync(bin, { recursive: true });
  writeExecutable(path.join(bin, "crane"), [
    "#!/bin/sh",
    'echo "crane $*" >> "$ONEUPTIME_TEST_CALLS"',
    'if [ "$1" = "pull" ]; then for last; do :; done; printf \'image %s\' "$4" > "$last"; fi',
  ]);
  writeExecutable(path.join(bin, "docker"), [
    "#!/bin/sh",
    'echo "docker $*" >> "$ONEUPTIME_TEST_CALLS"',
    'case "$*" in',
    '  "compose ps --all --quiet app") echo 0123456789ab ;;',
    `  "inspect 0123456789ab") echo '[{"State":{"Running":true},"Config":{"Env":["APP_VERSION='"$ONEUPTIME_TEST_RUNNING"'"],"Labels":{}}}]' ;;`,
    '  "compose run "*) echo oneuptime-database:created ;;',
    `  "compose config --format json") echo '{"services":{}}' ;;`,
    '  "load --input "*)',
    '    reference="$(sed \'s/^image //\' "$3")"',
    '    case "$reference" in',
    '      */*) echo "Loaded image: $reference" ;;',
    '      *) echo "Loaded image: docker.io/library/$reference" ;;',
    "    esac ;;",
    '  *pull*) echo "dial tcp: lookup registry-1.docker.io: no such host" >&2; exit 1 ;;',
    "esac",
    "exit 0",
  ]);
  writeExecutable(path.join(bin, "curl"), [
    "#!/bin/sh",
    'echo "curl $*" >> "$ONEUPTIME_TEST_CALLS"',
    'echo "curl: (6) Could not resolve host" >&2',
    "exit 6",
  ]);
};

// Each release's files, committed and tagged as GitHub has them.
const writeReleases = () => {
  git(origin, ["-c", "init.defaultBranch=release", "init", "--quiet"]);
  fs.writeFileSync(
    path.join(origin, ".gitignore"),
    "config.env\n/.oneuptime/\n",
  );

  for (const file of RELEASE_FILES) {
    fs.copyFileSync(path.join(REPO_ROOT, file), path.join(origin, file));
  }

  fs.cpSync(
    path.join(REPO_ROOT, "Scripts", "Install"),
    path.join(origin, "Scripts", "Install"),
    { recursive: true },
  );
  // And what they require from outside it, as a release's files hold it.
  copyModulesOutsideInstall(origin);

  for (const version of RELEASES) {
    fs.writeFileSync(
      path.join(origin, "package.json"),
      JSON.stringify({
        name: "oneuptime",
        version: version,
        private: true,
        scripts: {
          update: ROOT_PACKAGE.scripts.update,
          rollback: ROOT_PACKAGE.scripts.rollback,
          start: 'echo "npm start" >> "$ONEUPTIME_TEST_CALLS"',
        },
      }),
    );
    git(origin, ["add", "--all"]);
    git(origin, ["commit", "--quiet", "-m", `OneUptime ${version}`]);
    git(origin, ["tag", version]);
    commits[version] = git(origin, ["rev-parse", "HEAD"]);
  }
};

// bash air-gap.sh <args>, in the scratch folder.
const airGap = (args, calls) => {
  const result = spawnSync("bash", [SCRIPT].concat(args), {
    cwd: scratch,
    env: environment(calls, { GIT_ALLOW_PROTOCOL: "file" }),
    encoding: "utf8",
    timeout: 120 * 1000,
  });

  return {
    status: result.status,
    output: `${result.stdout || ""}${result.stderr || ""}`,
  };
};

const linesOf = (file) => {
  return fs
    .readFileSync(file, "utf8")
    .split("\n")
    .filter((line) => {
      return line.trim() !== "";
    });
};

// What `docker load` was asked for each image of the bundle of `version`.
const loadsOf = (version) => {
  return linesOf(path.join(bundles[version], "images.txt")).map((line) => {
    return `docker load --input ${path.join(bundles[version], line.split(" ")[0])}`;
  });
};

// A new install of the release in the bundle of `version`, made by load --install.
const installFrom = (version) => {
  const directory = fs.mkdtempSync(path.join(scratch, "server-"));
  const install = path.join(directory, "oneuptime");
  const calls = path.join(directory, "calls.log");

  fs.writeFileSync(calls, "");

  const result = airGap(
    ["load", "--bundle", bundles[version], "--install", install],
    calls,
  );

  return {
    status: result.status,
    output: result.output,
    install: install,
    calls: linesOf(calls),
  };
};

// npm run <script> in `install`, with the stand-ins, and what it ran.
const npmRun = (install, script, env) => {
  const calls = path.join(path.dirname(install), `${script}.log`);

  fs.writeFileSync(calls, "");

  const result = spawnSync("npm", ["run", script], {
    cwd: install,
    env: environment(calls, env),
    encoding: "utf8",
    timeout: 120 * 1000,
  });

  return {
    status: result.status,
    output: `${result.stdout || ""}${result.stderr || ""}`,
    calls: linesOf(calls),
    head: git(install, ["rev-parse", "HEAD"]),
    config: readSettings(
      fs.readFileSync(path.join(install, "config.env"), "utf8"),
    ),
  };
};

/*
 * Whether GitHub answers on its HTTPS port: with the network off, its name
 * does not resolve, or no route leads to the address it resolves to.
 */
const reachesGitHub = () => {
  return new Promise((resolve) => {
    const socket = net.connect({ host: "github.com", port: 443 });
    const done = (reached) => {
      socket.destroy();
      resolve(reached);
    };

    socket.setTimeout(10 * 1000, () => {
      done(false);
    });
    socket.once("connect", () => {
      done(true);
    });
    socket.once("error", () => {
      done(false);
    });
  });
};

beforeAll(async () => {
  scratch = fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-update-bundle-")),
  );
  origin = path.join(scratch, "github");
  bin = path.join(scratch, "bin");
  fs.mkdirSync(origin);
  writeStandIns();
  writeReleases();

  // Each release saved on the connected machine, from the stand-in for GitHub.
  for (const version of RELEASES) {
    bundles[version] = path.join(scratch, `oneuptime-air-gap-${version}`);

    const saved = airGap(
      [
        "save",
        "--compose",
        "--version",
        version,
        "--source",
        origin,
        "--tool",
        "crane",
        "--platform",
        PLATFORM,
        "--output",
        bundles[version],
      ],
      path.join(scratch, `save-${version}.log`),
    );

    expect({ version, saved }).toEqual({
      version,
      saved: { status: 0, output: expect.any(String) },
    });
  }

  networkOff = OFFLINE && !(await reachesGitHub());
});

afterAll(() => {
  if (scratch) {
    fs.rmSync(scratch, { recursive: true, force: true });
  }
});

(OFFLINE ? test : test.skip)(
  "the network is off: GitHub cannot be reached (RUN_OFFLINE_UPDATE_TESTS)",
  () => {
    expect(networkOff).toBe(true);
  },
);

describe("a Docker Compose install from a release bundle, with no network (#12978)", () => {
  test("air-gap.sh load --install loads every image and checks the release out into a new folder, pinned to it", () => {
    const result = installFrom("18.3.0");

    expect(result.status).toBe(0);
    expect(result.calls).toEqual(expect.arrayContaining(loadsOf("18.3.0")));
    expect(result.calls).toContain(
      "docker tag docker.io/library/postgres:15 postgres:15",
    );
    expect(git(result.install, ["rev-parse", "HEAD"])).toBe(commits["18.3.0"]);
    expect(git(result.install, ["remote", "get-url", "origin"])).toBe(GITHUB);
    expect(
      readSettings(
        fs.readFileSync(path.join(result.install, "config.env"), "utf8"),
      ).get("APP_TAG"),
    ).toBe("18.3.0");
  });

  test("ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update takes the next release's files and images from its bundle: no fetch, no pull, APP_TAG pinned", () => {
    const installed = installFrom("18.3.0");
    const result = npmRun(installed.install, "update", {
      ONEUPTIME_UPDATE_BUNDLE: bundles["18.4.0"],
      ONEUPTIME_TEST_RUNNING: "18.3.0",
      GIT_ALLOW_PROTOCOL: "file",
    });
    const files = linesOf(path.join(bundles["18.4.0"], "SHA256SUMS")).length;
    const images = loadsOf("18.4.0");

    expect({ status: result.status, output: result.output }).toEqual({
      status: 0,
      output: expect.any(String),
    });
    expect(result.output).toContain(
      `  ✓ The bundle in ${bundles["18.4.0"]} holds OneUptime 18.4.0, and each of its ${files} files matches SHA256SUMS.`,
    );
    expect(result.output).toContain("  ✓ Updating OneUptime 18.3.0 to 18.4.0.");
    expect(result.output).toContain(
      `  ✓ Loaded the ${images.length} images of OneUptime 18.4.0 into Docker, so nothing is pulled.`,
    );
    expect(result.calls).toEqual(expect.arrayContaining(images));
    expect(
      result.calls.filter((call) => {
        return / pull\b/.test(call);
      }),
    ).toEqual([]);
    // npm start, once every image is in.
    expect(result.calls.indexOf("npm start")).toBeGreaterThan(
      result.calls.indexOf(images[images.length - 1]),
    );
    expect(result.head).toBe(commits["18.4.0"]);
    expect(result.config.get("APP_TAG")).toBe("18.4.0");
  });

  test("ONEUPTIME_UPDATE_BUNDLE=<folder> npm run rollback goes back to the release of an earlier bundle, with no network either", () => {
    const installed = installFrom("18.3.0");

    expect(
      npmRun(installed.install, "update", {
        ONEUPTIME_UPDATE_BUNDLE: bundles["18.4.0"],
        ONEUPTIME_TEST_RUNNING: "18.3.0",
        GIT_ALLOW_PROTOCOL: "file",
      }).status,
    ).toBe(0);

    const result = npmRun(installed.install, "rollback", {
      ONEUPTIME_UPDATE_BUNDLE: bundles["18.3.0"],
      ONEUPTIME_ROLLBACK_TO: "18.3.0",
      ONEUPTIME_TEST_RUNNING: "18.4.0",
      GIT_ALLOW_PROTOCOL: "file",
    });

    expect({ status: result.status, output: result.output }).toEqual({
      status: 0,
      output: expect.any(String),
    });
    expect(result.calls).toEqual(expect.arrayContaining(loadsOf("18.3.0")));
    expect(
      result.calls.filter((call) => {
        return / pull\b/.test(call);
      }),
    ).toEqual([]);
    expect(result.head).toBe(commits["18.3.0"]);
    expect(result.config.get("APP_TAG")).toBe("18.3.0");
  });

  test("npm run update with no bundle, and no way to GitHub: says it could not reach it, and how to update from a bundle - not that files were changed by hand", () => {
    // An install that follows the release branch, as one cloned from GitHub does.
    const directory = fs.mkdtempSync(path.join(scratch, "server-"));
    const install = path.join(directory, "oneuptime");

    git(directory, [
      "clone",
      "--quiet",
      "--branch",
      "release",
      origin,
      install,
    ]);
    git(install, ["reset", "--quiet", "--hard", commits["18.3.0"]]);
    git(install, [
      "remote",
      "set-url",
      "origin",
      networkOff ? GITHUB : NOWHERE,
    ]);
    fs.writeFileSync(path.join(install, "config.env"), "APP_TAG=release\n");

    const result = npmRun(install, "update", {
      ONEUPTIME_TEST_RUNNING: "18.3.0",
    });

    expect(result.status).not.toBe(0);
    expect(result.output).toContain(
      `  ✗ git fetch could not reach ${networkOff ? "GitHub (github.com)" : "127.0.0.1"}, so nothing was updated or restarted: this server has no route to it, or not now. To update a server without internet access, bring the release across in a bundle: on a machine that reaches GitHub and Docker Hub, run bash air-gap.sh save --compose --version <version>, carry the folder it writes here, then run ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update. https://oneuptime.com/docs/installation/air-gapped#docker-compose`,
    );
    expect(result.output).not.toContain("Files changed in this folder by hand");
    expect(result.calls).not.toContain("npm start");
    expect(
      result.calls.filter((call) => {
        return / pull\b/.test(call);
      }),
    ).toEqual([]);
    expect(result.head).toBe(commits["18.3.0"]);
  });
});

describe("CI runs it with the network off (#12978)", () => {
  const workflow = yaml.load(
    fs.readFileSync(
      path.join(REPO_ROOT, ".github", "workflows", "test.ops.yaml"),
      "utf8",
    ),
  );
  const job = workflow.jobs["update-without-network"];

  test("the update-without-network job runs this suite as the runner's own user, in a network namespace with no interface up", () => {
    const steps = job.steps.filter((step) => {
      return String(step.run || "").includes("NpmUpdateBundle");
    });

    expect(steps).toHaveLength(1);
    expect(steps[0]["working-directory"]).toBe("Tests/Ops");
    expect(steps[0].run).toBe(
      'sudo unshare --net -- setpriv --reuid="$(id -u)" --regid="$(id -g)" --init-groups -- env PATH="$PATH" HOME="$HOME" RUN_OFFLINE_UPDATE_TESTS=1 ./node_modules/.bin/jest --config ./jest.config.json --runInBand NpmUpdateBundle',
    );
  });

  test("it installs the suite's dependencies first, and needs no image", () => {
    const uses = job.steps
      .map((step) => {
        return step.uses;
      })
      .filter(Boolean);

    expect(uses).toContain("./.github/actions/npm-install");
    expect(uses).not.toContain("./.github/actions/docker-hub-mirror");
  });
});

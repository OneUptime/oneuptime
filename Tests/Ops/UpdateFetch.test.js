"use strict";

/**
 * What an update fetches with git (Scripts/Install/FetchRelease.js, #20761).
 *
 * The Docker Compose guide and the installer clone one commit of the release
 * branch. git gives such a clone all that is behind a commit it fetches and
 * does not have, and behind a release that was merged from main is all of
 * OneUptime's history: 25 GB, for an update whose own files are 170 MB.
 *
 * Every way a checkout is moved is run here with git itself, on a copy of
 * that shape: a repository whose releases are merge commits, each with more
 * of main's line behind it, and clones of one commit of it. What is counted
 * is what came over, commits and objects, not what git was told.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { gitEnvironment } = require("./Utils/DockerfileTemplate");
const {
  scratchInstall,
  npmEnvironment,
  fakeDocker,
} = require("./Utils/NpmUpdateInstall");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const INSTALLER = path.join(
  REPO_ROOT,
  "packages",
  "Home",
  "Scripts",
  "Install.sh",
);

const RELEASES = [
  "14.0.108",
  "15.0.0",
  "15.2.0",
  "16.0.0",
  "17.3.0",
  "18.7.5",
  "18.7.6",
  "18.8.0",
];
const NEWEST = "18.8.0";
// The commits of main behind each release that the release before did not have.
const MERGED_WITH_EACH = 15;
// A release's commit, its folder, and the two files it changes.
const ONE_RELEASE = { commits: 1, objects: 4 };

let scratch;
let origin;
const commits = {};

const runGit = (cwd, args, input) => {
  return spawnSync("git", args, {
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
    input: input,
    maxBuffer: 64 * 1024 * 1024,
  });
};

const git = (cwd, args, input) => {
  const result = runGit(cwd, args, input);

  expect({ args, status: result.status, stderr: result.stderr }).toEqual({
    args,
    status: 0,
    stderr: expect.any(String),
  });

  return result.stdout.trim();
};

// More of main's line: commits that each add a file of their own.
const developMain = (count) => {
  const start = Number(git(origin, ["rev-list", "--count", "main"]));
  const stream = [];

  for (let index = start; index < start + count; index += 1) {
    const message = `Change ${index}`;

    stream.push(
      "commit refs/heads/main",
      "committer OneUptime Tests <tests@example.com> 1700000000 +0000",
      `data ${message.length}`,
      message,
      ...(index === start ? ["from refs/heads/main^0"] : []),
      `M 100644 inline packages/Change-${index}.txt`,
      `data ${message.length}`,
      message,
      "",
    );
  }

  git(origin, ["fast-import", "--quiet"], `${stream.join("\n")}\n`);
};

// The files that tell a release from the one before it.
const writeRelease = (folder, version) => {
  fs.writeFileSync(
    path.join(folder, "package.json"),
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
  fs.writeFileSync(
    path.join(folder, "docker-compose.yml"),
    `# OneUptime ${version}'s services\n`,
  );
};

// A commit with `version`'s files and `parents` behind it.
const commitRelease = (version, parents) => {
  writeRelease(origin, version);
  git(origin, ["add", "--all"]);

  return git(
    origin,
    ["commit-tree", git(origin, ["write-tree"])].concat(
      ...parents.map((parent) => {
        return ["-p", parent];
      }),
      ["-m", `OneUptime ${version}`],
    ),
  );
};

const releaseIsAt = (commit) => {
  git(origin, ["branch", "--force", "release", commit]);
};

beforeAll(() => {
  scratch = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-update-fetch-"));
  origin = path.join(scratch, "origin");
  fs.mkdirSync(origin);
  git(origin, ["init", "--quiet"]);
  git(origin, ["checkout", "--quiet", "-b", "main"]);
  scratchInstall(origin, {});
  fs.writeFileSync(
    path.join(origin, ".gitignore"),
    "config.env\nconfig.env.bak-*\n/.oneuptime/\n",
  );
  fs.copyFileSync(
    path.join(REPO_ROOT, "config.example.env"),
    path.join(origin, "config.example.env"),
  );
  fs.writeFileSync(
    path.join(origin, "backup.sh"),
    'echo "backup.sh: PostgreSQL did not answer" >&2\nexit 1\n',
  );
  writeRelease(origin, RELEASES[0]);
  git(origin, ["add", "--all"]);
  git(origin, ["commit", "--quiet", "-m", "OneUptime"]);
  git(origin, ["checkout", "--quiet", "--detach"]);

  let before = git(origin, ["rev-parse", "main"]);

  for (const version of RELEASES) {
    developMain(MERGED_WITH_EACH);
    commits[version] = commitRelease(version, [
      before,
      git(origin, ["rev-parse", "main"]),
    ]);
    git(origin, ["tag", version, commits[version]]);
    before = commits[version];
  }

  git(origin, ["branch", "stable", commits["18.7.6"]]);
});

beforeEach(() => {
  releaseIsAt(commits[NEWEST]);
});

afterAll(() => {
  fs.rmSync(scratch, { recursive: true, force: true });
});

/*
 * The guide's clone, made when `version` was the newest release, with a
 * config.env and a docker on PATH. `whole`: a clone with its history.
 */
const install = (version, options) => {
  const given = options || {};
  const directory = fs.mkdtempSync(path.join(scratch, "install-"));
  const folder = path.join(directory, "oneuptime");

  releaseIsAt(commits[version]);
  git(
    directory,
    ["clone", "--quiet"].concat(given.whole ? [] : ["--depth", "1"], [
      "--single-branch",
      "--branch",
      "release",
      `file://${origin}`,
      folder,
    ]),
  );
  releaseIsAt(commits[NEWEST]);
  fs.writeFileSync(
    path.join(folder, "config.env"),
    `APP_TAG=${given.appTag || "release"}\n`,
  );
  fakeDocker(path.join(directory, "bin"));

  expect(git(folder, ["rev-parse", "HEAD"])).toBe(commits[version]);
  expect(git(folder, ["rev-parse", "--is-shallow-repository"])).toBe(
    String(!given.whole),
  );

  return { directory: directory, folder: folder, running: version };
};

// How much a checkout's repository holds, whether anything points at it or not.
const heldIn = (folder) => {
  const types = git(folder, [
    "cat-file",
    "--batch-all-objects",
    "--batch-check=%(objecttype)",
  ]).split("\n");

  return {
    commits: types.filter((type) => {
      return type === "commit";
    }).length,
    objects: types.length,
  };
};

// Where the checkout is, and what `move` brought into its repository.
const after = (installed, move) => {
  const before = heldIn(installed.folder);
  const result = move();
  const now = heldIn(installed.folder);

  return {
    status: result.status,
    output: `${result.stdout || ""}${result.stderr || ""}`,
    came: {
      commits: now.commits - before.commits,
      objects: now.objects - before.objects,
    },
    head: git(installed.folder, ["rev-parse", "HEAD"]),
    branch: runGit(installed.folder, [
      "symbolic-ref",
      "--quiet",
      "--short",
      "HEAD",
    ]).stdout.trim(),
    changed: git(installed.folder, ["status", "--porcelain"]),
  };
};

// npm run update there, or another of package.json's scripts, with `env` set.
const npmRun = (installed, env, script) => {
  const calls = path.join(installed.directory, "calls.log");

  fs.writeFileSync(calls, "");

  const ran = after(installed, () => {
    return spawnSync("npm", ["run", script || "update"], {
      cwd: installed.folder,
      env: npmEnvironment(
        path.join(installed.directory, "bin"),
        Object.assign(
          {
            HOME: scratch,
            GIT_CONFIG_NOSYSTEM: "1",
            ONEUPTIME_TEST_CALLS: calls,
            ONEUPTIME_TEST_RUNNING: installed.running,
            ONEUPTIME_SKIP_BACKUP: "true",
          },
          env || {},
        ),
      ),
      encoding: "utf8",
      timeout: 120 * 1000,
    });
  });

  ran.calls = fs.readFileSync(calls, "utf8").trim().split("\n");
  ran.appTag = readSettings(
    fs.readFileSync(path.join(installed.folder, "config.env"), "utf8"),
  ).get("APP_TAG");

  return ran;
};

// An update that ends before the checkout moves, as with a backup that fails.
const stoppedUpdate = (installed) => {
  const stopped = npmRun(installed, {
    ONEUPTIME_SKIP_BACKUP: "",
    ONEUPTIME_RUN_BACKUP: "true",
  });

  expect(stopped.status).not.toBe(0);
  expect(stopped.output).toContain("Pre-update backup failed");

  return stopped;
};

// What the installer does with a checkout it finds, run again on it.
const installAgain = (installed) => {
  const script = fs.readFileSync(INSTALLER, "utf8").trimEnd().split("\n");

  expect(script.pop()).toBe('main "$@"');

  return after(installed, () => {
    return spawnSync(
      "bash",
      ["--norc", "-c", `${script.join("\n")}\nfetch_oneuptime\n`],
      {
        cwd: installed.directory,
        env: Object.assign(gitEnvironment(), {
          HOME: scratch,
          GIT_CONFIG_NOSYSTEM: "1",
        }),
        encoding: "utf8",
        timeout: 60 * 1000,
      },
    );
  });
};

const commitHere = (installed) => {
  fs.writeFileSync(path.join(installed.folder, "ours.txt"), "ours\n");
  git(installed.folder, ["add", "ours.txt"]);
  git(installed.folder, ["commit", "--quiet", "-m", "Our own file"]);

  return git(installed.folder, ["rev-parse", "HEAD"]);
};

test("the repository here has the shape that brings everything: a plain git fetch in the guide's clone does", () => {
  const installed = install("18.7.6");
  const fetched = after(installed, () => {
    return runGit(installed.folder, ["fetch"]);
  });

  expect(fetched.status).toBe(0);
  expect(fetched.came.commits).toBeGreaterThan(
    RELEASES.length * MERGED_WITH_EACH,
  );
});

/*
 * The two ways a checkout follows its branch: npm run update, and the
 * installer run again. Each has the same rule in its own language.
 */
describe.each([
  ["npm run update", npmRun, "  ✗ git pull could not bring release up to date"],
  ["the installer, run again", installAgain, "git could not update oneuptime"],
])("%s, in a clone of one commit", (_name, update, refusal) => {
  test("moves to the newest release, and brings its commit alone", () => {
    const installed = install("18.7.6");
    const updated = update(installed);

    expect(updated.output).not.toContain("✗");
    expect(updated).toMatchObject({
      status: 0,
      came: ONE_RELEASE,
      head: commits[NEWEST],
      branch: "release",
      changed: "",
    });
    expect(git(installed.folder, ["tag", "--list"]).split("\n")).toEqual([
      "18.7.6",
      NEWEST,
    ]);
  });

  test("again and again, from release to release", () => {
    const installed = install("17.3.0");

    for (const version of ["18.7.5", "18.7.6", "18.8.0"]) {
      releaseIsAt(commits[version]);
      installed.running = RELEASES[RELEASES.indexOf(version) - 1];

      expect(update(installed)).toMatchObject({
        status: 0,
        came: ONE_RELEASE,
        head: commits[version],
      });
    }
  });

  test("with nothing newer: nothing comes, and nothing moves", () => {
    expect(update(install(NEWEST))).toMatchObject({
      status: 0,
      came: { commits: 0, objects: 0 },
      head: commits[NEWEST],
      branch: "release",
    });
  });

  test("moves on after an update that stopped once it had fetched", () => {
    const installed = install("18.7.6");

    expect(stoppedUpdate(installed)).toMatchObject({
      came: ONE_RELEASE,
      head: commits["18.7.6"],
    });
    expect(update(installed)).toMatchObject({
      status: 0,
      came: { commits: 0, objects: 0 },
      head: commits[NEWEST],
      branch: "release",
    });
  });

  test("the same where no tag says which release the checkout is at", () => {
    // The release branch moves hours before its release has its tag.
    const next = commitRelease("18.8.1", [commits[NEWEST]]);
    const later = commitRelease("18.8.2", [
      next,
      git(origin, ["rev-parse", "main"]),
    ]);

    releaseIsAt(next);

    const installed = install("18.7.6");

    releaseIsAt(next);
    expect(update(installed)).toMatchObject({ status: 0, head: next });
    installed.running = "18.8.1";
    releaseIsAt(later);
    expect(stoppedUpdate(installed)).toMatchObject({ head: next });
    expect(update(installed)).toMatchObject({ status: 0, head: later });
  });

  test("the same after a git pull by hand, which leaves the release before behind the one the checkout is at", () => {
    const next = commitRelease("18.7.7", [commits["18.7.6"]]);
    const installed = install("18.7.6");

    git(origin, ["tag", "18.7.7", next]);
    releaseIsAt(next);

    try {
      git(installed.folder, ["pull", "--quiet", "--ff-only"]);
    } finally {
      git(origin, ["tag", "--delete", "18.7.7"]);
    }

    installed.running = "18.7.7";
    releaseIsAt(commits[NEWEST]);

    expect(stoppedUpdate(installed)).toMatchObject({
      came: ONE_RELEASE,
      head: next,
    });
    expect(update(installed)).toMatchObject({
      status: 0,
      head: commits[NEWEST],
    });
  });

  test("a commit made here is never dropped: the update stops, and says so", () => {
    const installed = install("18.7.6");
    const own = commitHere(installed);

    for (const _run of ["first", "again"]) {
      const refused = update(installed);

      expect(refused.status).not.toBe(0);
      expect(refused.output).toContain(refusal);
      expect(refused.head).toBe(own);
      expect(refused.came.commits).toBeLessThanOrEqual(1);
    }

    expect(fs.existsSync(path.join(installed.folder, "ours.txt"))).toBe(true);
  });

  test("a commit made here beside no newer release is no reason to stop", () => {
    const installed = install(NEWEST);
    const own = commitHere(installed);

    expect(update(installed)).toMatchObject({
      status: 0,
      came: { commits: 0, objects: 0 },
      head: own,
    });
  });

  test("a file changed by hand stays when the release does not touch it, and stops the update when it does", () => {
    const installed = install("18.7.6");
    const backup = path.join(installed.folder, "backup.sh");
    const compose = path.join(installed.folder, "docker-compose.yml");

    fs.writeFileSync(backup, "# ours\n");
    fs.writeFileSync(compose, "# our services\n");

    const refused = update(installed);

    expect(refused.status).not.toBe(0);
    expect(refused.output).toContain(refusal);
    expect(refused.head).toBe(commits["18.7.6"]);
    expect(fs.readFileSync(compose, "utf8")).toBe("# our services\n");

    git(installed.folder, ["checkout", "--quiet", "--", "docker-compose.yml"]);

    expect(update(installed)).toMatchObject({
      status: 0,
      head: commits[NEWEST],
      changed: "M backup.sh",
    });
    expect(fs.readFileSync(backup, "utf8")).toBe("# ours\n");
    expect(fs.readFileSync(compose, "utf8")).toContain(NEWEST);
  });

  test("a checkout copied from another server moves too, though none of its files is the one git wrote", () => {
    const installed = install("18.7.6");
    const copy = Object.assign({}, installed, {
      directory: fs.mkdtempSync(path.join(scratch, "copy-")),
    });

    copy.folder = path.join(copy.directory, "oneuptime");
    fs.cpSync(installed.folder, copy.folder, { recursive: true });
    fakeDocker(path.join(copy.directory, "bin"));

    expect(update(copy)).toMatchObject({
      status: 0,
      came: ONE_RELEASE,
      head: commits[NEWEST],
      changed: "",
    });
  });

  test("a clone with its history gets what is new of it, and keeps it", () => {
    const installed = install("18.7.6", { whole: true });
    const updated = update(installed);

    expect(updated).toMatchObject({
      status: 0,
      head: commits[NEWEST],
      branch: "release",
    });
    expect(updated.came.commits).toBe(MERGED_WITH_EACH + 1);
    expect(
      git(installed.folder, ["rev-parse", "--is-shallow-repository"]),
    ).toBe("false");
  });
});

test("on a disk without room for the release, nothing is fetched, and the checkout stays", () => {
  const installed = install("18.7.6");

  fs.writeFileSync(
    path.join(installed.directory, "bin", "df"),
    "#!/bin/sh\necho Filesystem 1024-blocks Used Available Capacity Mounted\necho /dev/sda1 20000000 19800000 200000 99% /\n",
    { mode: 0o755 },
  );

  const stopped = npmRun(installed);

  expect(stopped.status).not.toBe(0);
  expect(stopped.output).toContain(
    `✗ Only 0.2 GB is free at ${installed.folder}, where this checkout is`,
  );
  expect(stopped).toMatchObject({
    came: { commits: 0, objects: 0 },
    head: commits["18.7.6"],
    changed: "",
  });

  const anyway = npmRun(installed, { ONEUPTIME_SKIP_DISK_CHECK: "true" });

  expect({ status: anyway.status, head: anyway.head }).toEqual({
    status: 0,
    head: commits[NEWEST],
  });
});

describe("a clone of one commit moved another way", () => {
  test("APP_TAG pinned to a release: the branch's newest commit is all that comes", () => {
    const updated = npmRun(install("18.7.6", { appTag: "18.7.6" }));

    expect(updated.came).toEqual(ONE_RELEASE);
  });

  test.each([
    ["18.8.0", "18.8.0"],
    ["18", "18.8.0"],
    ["enterprise-18.8.0", "18.8.0"],
    ["v18.8.0", "18.8.0"],
  ])("ONEUPTIME_UPDATE_TO=%s: that release's commit alone", (wanted, tag) => {
    const updated = npmRun(install("18.7.5"), { ONEUPTIME_UPDATE_TO: wanted });

    expect(updated).toMatchObject({
      status: 0,
      came: ONE_RELEASE,
      head: commits[tag],
      branch: "",
    });
    expect(updated.output).toContain(`  ✓ Checked out ${tag}.`);
  });

  test("ONEUPTIME_UPDATE_TO a release in between, then back to the branch", () => {
    const installed = install("18.7.5");

    expect(npmRun(installed, { ONEUPTIME_UPDATE_TO: "18.7.6" })).toMatchObject({
      status: 0,
      came: ONE_RELEASE,
      head: commits["18.7.6"],
      appTag: "18.7.6",
    });

    // As npm run update says to follow the latest release again: switch
    // back to the release branch and unpin APP_TAG (#13098 / APP_TAG guard).
    git(installed.folder, ["checkout", "--quiet", "release"]);
    installed.running = "18.7.6";
    fs.writeFileSync(
      path.join(installed.folder, "config.env"),
      "APP_TAG=release\n",
    );

    expect(npmRun(installed)).toMatchObject({
      status: 0,
      came: ONE_RELEASE,
      head: commits[NEWEST],
      branch: "release",
    });
  });

  test("ONEUPTIME_UPDATE_TO a release the checkout has: git asks nobody", () => {
    const installed = install("18.7.5");

    npmRun(installed);
    installed.running = NEWEST;
    git(installed.folder, ["checkout", "--quiet", "18.7.5"]);
    installed.running = "18.7.5";
    git(installed.folder, [
      "remote",
      "set-url",
      "origin",
      `file://${scratch}/gone`,
    ]);

    const updated = npmRun(installed, { ONEUPTIME_UPDATE_TO: NEWEST });

    expect(updated).toMatchObject({ status: 0, head: commits[NEWEST] });
    expect(updated.output).not.toContain("failed");
  });

  test("ONEUPTIME_UPDATE_TO a release there is none of: stopped, naming where the list is", () => {
    for (const [wanted, said] of [
      [
        "18.9.9",
        "  ✗ OneUptime has no release 18.9.9 (git ls-remote --tags origin lists the ones it has), so nothing was updated or restarted.",
      ],
      [
        "19",
        "  ✗ OneUptime has no release of version 19 (git ls-remote --tags origin '19.*' lists them), so nothing was updated or restarted.",
      ],
    ]) {
      const updated = npmRun(install("18.7.6"), {
        ONEUPTIME_UPDATE_TO: wanted,
      });

      expect(updated.status).not.toBe(0);
      expect(updated.output).toContain(said);
      expect(updated).toMatchObject({
        came: { commits: 0, objects: 0 },
        head: commits["18.7.6"],
      });
    }
  });

  test("ONEUPTIME_UPDATE_TO with a remote that does not answer: git says why, and the checkout stays", () => {
    const installed = install("18.7.6");

    git(installed.folder, [
      "remote",
      "set-url",
      "origin",
      `file://${scratch}/gone`,
    ]);

    const updated = npmRun(installed, { ONEUPTIME_UPDATE_TO: NEWEST });

    expect(updated.status).not.toBe(0);
    expect(updated.output).toContain("/gone' does not appear to be a git");
    expect(updated.output).toContain(
      "  ! git ls-remote failed, so only the releases this checkout already has can be picked.",
    );
    expect(updated.output).toContain(
      `  ✗ This checkout has no release ${NEWEST} (git tag --list lists the ones it has), so nothing was updated or restarted.`,
    );
    expect(updated.head).toBe(commits["18.7.6"]);
  });

  test("the change to the stable channel, and back to the latest release", () => {
    const installed = install("18.7.5", { appTag: "stable" });

    expect(npmRun(installed)).toMatchObject({
      status: 0,
      came: ONE_RELEASE,
      head: commits["18.7.6"],
      branch: "stable",
    });

    fs.writeFileSync(
      path.join(installed.folder, "config.env"),
      "APP_TAG=release\n",
    );
    installed.running = "18.7.6";

    expect(npmRun(installed)).toMatchObject({
      status: 0,
      came: ONE_RELEASE,
      head: commits[NEWEST],
      branch: "release",
    });
  });

  test("npm run rollback to a release the clone never had: its commit alone", () => {
    const rolledBack = npmRun(
      install("18.7.6"),
      { ONEUPTIME_ROLLBACK_TO: "18.7.5" },
      "rollback",
    );

    expect(rolledBack).toMatchObject({
      status: 0,
      came: ONE_RELEASE,
      head: commits["18.7.5"],
      appTag: "18.7.5",
    });
  });

  test("a jump across major versions: the newest release of each one skipped comes too, so that the commands it lists work", () => {
    const installed = install("14.0.108");
    const stopped = npmRun(installed);

    expect(stopped.status).not.toBe(0);
    expect(stopped.output).toContain("skipping 15, 16 and 17");
    expect(stopped.head).toBe(commits["14.0.108"]);
    // The release branch's, 15.2.0, 16.0.0 and 17.3.0.
    expect(stopped.came.commits).toBe(4);

    const listed = Array.from(
      stopped.output.matchAll(/ONEUPTIME_UPDATE_TO=(\S+)|git checkout (\S+)/g),
      (match) => {
        return match[1] || match[2];
      },
    );

    expect(listed.slice(0, 4)).toEqual([
      "15.2.0",
      "16.0.0",
      "17.3.0",
      "release",
    ]);

    for (const step of listed.slice(0, 4)) {
      git(installed.folder, ["checkout", "--quiet", step]);
    }
  });
});

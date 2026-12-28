"use strict";

/**
 * `npm run update` and its first step, Scripts/Install/Update.js.
 *
 * It used to start with `npm run prerun`, a developer's setup
 * (Scripts/Install/configure.sh) that asked for the sudo password, installed
 * gomplate and ts-node machine-wide and rendered every Dockerfile.tpl - none of
 * which an install that pulls released images needs. It now does, as the
 * user who runs it, what an update needs - reads the release that runs here,
 * works out where the checkout goes without moving it, stops a jump across
 * major versions, offers a backup, then moves the checkout (a fast-forward
 * of the branch the install follows, or the release ONEUPTIME_UPDATE_TO
 * picks) and merges config.env - then pulls the images and runs npm start,
 * as before.
 *
 * With no way to GitHub, a fetch says so and names the release bundle to
 * update from; ONEUPTIME_UPDATE_BUNDLE takes the release from one, files and
 * images (#12978). NpmUpdateBundle.test.js runs that with git and npm.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  UPGRADING_DOCS_URL,
  channelBranchOf,
  parseUpdateFlags,
  parseMajorVersion,
  checkMajorVersionJump,
  upgradeSteps,
  describeUpgradeSteps,
  handlePreUpdateBackup,
  newestReleaseOf,
  planCheckout,
  moveCheckout,
  pinAppTag,
  mergeConfig,
  run,
} = require("../../Scripts/Install/Update");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const Upgrade = require("../../Scripts/Install/Upgrade");
const PreUpgradeBackup = require("../../Scripts/Install/PreUpgradeBackup");
const {
  NODE_MIGRATIONS_FILES,
  OWN_MIGRATIONS_FOLDER,
} = require("../../Scripts/Install/ReleaseMigrations");
const {
  LEDGER_PATH,
  RELEASES_URL,
  formatLedger,
} = require("../../Scripts/Install/BreakingChanges");
const { gitEnvironment } = require("./Utils/DockerfileTemplate");
const {
  OLD_IMAGES_CALLS,
  scratchInstall,
  npmEnvironment,
  fakeDocker,
} = require("./Utils/NpmUpdateInstall");
const { USERS, othersConfig, fullDisk } = require("./Utils/ConfigFileSystems");

// root reads every file: only another user can see a file it may not read.
const IS_ROOT = typeof process.getuid === "function" && process.getuid() === 0;

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const INSTALL_DIR = path.join(REPO_ROOT, "Scripts", "Install");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);

// The line the merge says what it added by: every name (#12878).
const ADDED_SETTINGS = expect.stringMatching(
  /^ {2}✓ Added \d+ settings config\.example\.env gained to config\.env, each with its default and the comment that explains it: [A-Z0-9_, ]+ and [A-Z0-9_]+\. Your own values stay\.$/,
);

// The copy of config.env an update that changed it keeps (#13029).
const BACKUP_KEPT = expect.stringMatching(
  /^ {2}✓ config\.env as it was before this update: config\.env\.bak-\d{8}-\d{6}(-\d+)?\.$/,
);
const backupsIn = (directory) => {
  return fs.readdirSync(directory).filter((name) => {
    return name.startsWith("config.env.bak-");
  });
};
const HEAD = "a".repeat(40);
const LATEST = "b".repeat(40);
const PIN = "node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG";

/*
 * A git stub: each call is answered by the first rule whose command is the
 * call's, or starts it; anything else succeeds and prints nothing.
 */
function gitScript(rules) {
  const calls = [];
  const runGit = (args, options) => {
    const command = args.join(" ");

    calls.push({
      command: command,
      inherit: Boolean(options && options.inherit),
    });

    for (const [prefix, answer] of rules) {
      if (command === prefix || command.startsWith(`${prefix} `)) {
        return typeof answer === "function" ? answer(args) : answer;
      }
    }

    return { status: 0, stdout: "" };
  };

  return {
    calls: calls,
    runGit: runGit,
    commands: () => {
      return calls.map((call) => {
        return call.command;
      });
    },
  };
}

const answer = (stdout) => {
  return { status: 0, stdout: stdout };
};

const failure = (status) => {
  return { status: status === undefined ? 1 : status, stdout: "" };
};

// The tags of the releases git knows, for `git tag --list <major>.*`.
const RELEASE_TAGS = [
  "14.0.108",
  "14.3.0",
  "15.0.0",
  "16.0.0",
  "17.0.0",
  "17.3.0",
  "18.0.0",
  "18.3.0",
];

const tagList = (args) => {
  const major = args[2].split(".")[0];

  return answer(
    RELEASE_TAGS.filter((tag) => {
      return tag.split(".")[0] === major;
    }).join("\n"),
  );
};

/*
 * A checkout on the release branch whose upstream has moved on to
 * `version`, as `git fetch` leaves it, with the releases above as tags.
 */
function behindUpstream(version, extra) {
  return (extra || []).concat([
    ["symbolic-ref", answer("release\n")],
    ["rev-parse --abbrev-ref", answer("origin/release\n")],
    ["rev-parse HEAD", answer(`${HEAD}\n`)],
    ["rev-parse @{u}", answer(`${LATEST}\n`)],
    [`merge-base --is-ancestor ${LATEST} HEAD`, failure()],
    [`merge-base --is-ancestor HEAD ${LATEST}`, answer("")],
    [`show ${LATEST}:package.json`, answer(JSON.stringify({ version }))],
    ["tag --list", tagList],
  ]);
}

// A checkout on the release branch that git fetch found nothing new for.
function upToDate(extra) {
  return (extra || []).concat([
    ["symbolic-ref", answer("release\n")],
    ["rev-parse --abbrev-ref", answer("origin/release\n")],
    ["rev-parse HEAD", answer(`${HEAD}\n`)],
    ["rev-parse @{u}", answer(`${HEAD}\n`)],
    ["tag --list", tagList],
  ]);
}

function logger() {
  const lines = [];

  return {
    lines,
    log: (line) => {
      lines.push(line);
    },
    text: () => {
      return lines.join("\n");
    },
  };
}

// A folder as a Compose install has it: package.json, the template, config.env.
function workspace(version, config) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-update-"));

  fs.writeFileSync(
    path.join(directory, "package.json"),
    JSON.stringify({ version: version }),
  );
  fs.writeFileSync(path.join(directory, "config.example.env"), TEMPLATE);

  if (config !== null) {
    fs.writeFileSync(
      path.join(directory, "config.env"),
      config === undefined ? "HOST=oneuptime.example.com\n" : config,
    );
  }

  return directory;
}

function inWorkspace(version, config, body) {
  const directory = workspace(version, config);

  return Promise.resolve()
    .then(() => {
      return body(directory);
    })
    .finally(() => {
      fs.rmSync(directory, { recursive: true, force: true });
    });
}

// What run() did, with git, the backup, the release that runs and the disk stubbed.
async function runUpdate(directory, options) {
  const given = options || {};
  const git = gitScript(given.rules || upToDate());
  const out = logger();
  const backups = [];
  const pulls = [];
  const code = await run({
    cwd: directory,
    log: out.log,
    runGit: git.runGit,
    getRunningVersion: () => {
      return given.running === undefined ? null : given.running;
    },
    /*
     * The pull, on the terminal (PullImages.js, #13109): when, what and
     * where, refused when a case says so; and docker info, a case's own.
     */
    pull: given.pull,
    runOnTerminal: (command, args, inFolder) => {
      pulls.push({
        at: git.calls.length,
        line: [command].concat(args).join(" "),
        cwd: inFolder.cwd,
        env: inFolder.env,
      });
      return { status: given.pullFails ? 1 : 0 };
    },
    runCommand: given.runCommand,
    // The disk and the images have their own suite (OldImages.test.js).
    checkBeforeUpdate:
      given.checkBeforeUpdate ||
      (() => {
        return true;
      }),
    hasRoomToPull:
      given.hasRoomToPull ||
      (() => {
        return true;
      }),
    isInteractive:
      given.isInteractive === undefined ? false : given.isInteractive,
    prompt: given.prompt,
    runBackup: () => {
      backups.push(git.calls.length);

      if (given.onBackup) {
        given.onBackup();
      }

      return { status: given.backupFails ? 1 : 0 };
    },
    // The Enterprise Edition's backup and npm run backup's schedule (#12908): a test's own, given git.
    preUpgradeBackup:
      typeof given.preUpgradeBackup === "function"
        ? given.preUpgradeBackup(git)
        : given.preUpgradeBackup,
    // npm run upgrade's heading, name and checks (Upgrade.js, #12894; its name, #13098).
    heading: given.heading,
    command: given.command,
    beforeChanges: given.beforeChanges,
    // A config.env as another user sees it (#13038): a file system and a user of the test's own.
    fileSystem: given.fileSystem,
    uid: given.uid,
    argv: given.argv || [],
    env: given.env || {},
    // A release bundle's (#12978): this server's processor, and Docker's load.
    arch: given.arch || "x64",
    loadBundleImages: (options) => {
      backups.loaded = (backups.loaded || []).concat({
        at: git.calls.length,
        version: options.bundle.version,
        registry: options.registry,
      });
      return !given.loadFails;
    },
  });

  return { code: code, git: git, out: out, backups: backups, pulls: pulls };
}

const moved = (git) => {
  return git.commands().filter((command) => {
    return (
      command.startsWith("merge --ff-only") || / checkout /.test(` ${command} `)
    );
  });
};

describe("finding where the checkout goes, without moving it", () => {
  test("on a branch: git fetch, with git's own output on the terminal, then the upstream's version - and no pull", () => {
    const git = gitScript(behindUpstream("18.3.0"));
    const out = logger();
    const plan = planCheckout({
      cwd: "/x",
      log: out.log,
      runGit: git.runGit,
      localVersion: "18.2.1",
    });

    expect(plan).toEqual({
      kind: "branch",
      branch: "release",
      upstream: "origin/release",
      target: "18.3.0",
      move: LATEST,
    });
    expect(git.commands()).toEqual([
      "rev-parse --is-inside-work-tree",
      "symbolic-ref --quiet --short HEAD",
      "rev-parse --abbrev-ref --symbolic-full-name @{u}",
      "rev-parse --is-shallow-repository",
      "fetch",
      "rev-parse HEAD",
      "rev-parse @{u}",
      `merge-base --is-ancestor ${LATEST} HEAD`,
      `merge-base --is-ancestor HEAD ${LATEST}`,
      `show ${LATEST}:package.json`,
    ]);
    expect(git.calls[4]).toEqual({ command: "fetch", inherit: true });
    expect(out.lines).toEqual([]);
  });

  test("then the fast-forward, and only it, moves the checkout", () => {
    const git = gitScript([]);
    const out = logger();

    expect(
      moveCheckout(
        { kind: "branch", branch: "release", move: LATEST },
        { cwd: "/x", log: out.log, runGit: git.runGit },
      ),
    ).toBe(true);
    expect(git.calls).toEqual([
      { command: `merge --ff-only --quiet ${LATEST}`, inherit: true },
    ]);
    expect(out.lines).toEqual(["  ✓ Pulled the latest release."]);
  });

  test("nothing new upstream: the target is the checkout's own version, and nothing moves", () => {
    const git = gitScript(upToDate());
    const out = logger();
    const plan = planCheckout({
      cwd: "/x",
      log: out.log,
      runGit: git.runGit,
      localVersion: "18.3.0",
    });

    expect(plan).toMatchObject({
      kind: "branch",
      target: "18.3.0",
      move: null,
    });

    moveCheckout(plan, { cwd: "/x", log: out.log, runGit: git.runGit });

    expect(moved(git)).toEqual([]);
    expect(out.lines).toEqual([
      "  ✓ This checkout already has the latest release.",
    ]);
  });

  test("commits of its own and nothing new upstream: nothing to pull, as git pull --ff-only said", () => {
    const git = gitScript(
      behindUpstream("18.3.0", [
        [`merge-base --is-ancestor ${LATEST} HEAD`, answer("")],
      ]),
    );
    const plan = planCheckout({
      cwd: "/x",
      log: () => {},
      runGit: git.runGit,
      localVersion: "18.3.0",
    });

    expect(plan).toMatchObject({
      kind: "branch",
      target: "18.3.0",
      move: null,
    });
  });

  test("commits of its own beside new ones stop the update, saying why and what to do", () => {
    const git = gitScript(
      behindUpstream("18.3.0", [
        [`merge-base --is-ancestor HEAD ${LATEST}`, failure()],
      ]),
    );
    const out = logger();

    expect(
      planCheckout({ cwd: "/x", log: out.log, runGit: git.runGit }),
    ).toEqual({ stopped: true });
    expect(out.lines).toEqual([
      "  ✗ git pull could not bring release up to date, so nothing was updated or restarted. Files changed in this folder by hand are the usual reason (git status shows them): put them in docker-compose.override.yml or config.env instead, then run npm run update again.",
    ]);
  });

  test("a fast-forward git refuses (files changed by hand) stops the update with the same words", () => {
    const git = gitScript([["merge", failure(128)]]);
    const out = logger();

    expect(
      moveCheckout(
        { kind: "branch", branch: "release", move: LATEST },
        { cwd: "/x", log: out.log, runGit: git.runGit },
      ),
    ).toBe(false);
    expect(out.lines[0]).toBe(
      "  ✗ git pull could not bring release up to date, so nothing was updated or restarted. Files changed in this folder by hand are the usual reason (git status shows them): put them in docker-compose.override.yml or config.env instead, then run npm run update again.",
    );
  });

  test("a fetch that fails stops the update before anything moves", () => {
    const git = gitScript(behindUpstream("18.3.0", [["fetch", failure(128)]]));
    const out = logger();

    expect(
      planCheckout({ cwd: "/x", log: out.log, runGit: git.runGit }),
    ).toEqual({ stopped: true });
    expect(out.lines[0]).toContain(
      "  ✗ git fetch could not get origin/release",
    );
    expect(git.commands()).not.toContain("rev-parse HEAD");
  });

  test("a branch that follows no remote branch stops the update, saying what to check out", () => {
    const git = gitScript([
      ["symbolic-ref", answer("my-changes\n")],
      ["rev-parse --abbrev-ref", failure(128)],
    ]);
    const out = logger();

    expect(
      planCheckout({ cwd: "/x", log: out.log, runGit: git.runGit }),
    ).toEqual({ stopped: true });
    expect(out.lines[0]).toContain("my-changes follows no branch of a remote");
    expect(out.lines[0]).toContain("git checkout release");
    expect(git.commands()).not.toContain("fetch");
  });

  test("at a fixed commit (a pinned release tag): nothing is fetched or pulled, and how to move it is said", () => {
    const git = gitScript([["symbolic-ref", failure()]]);
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: git.runGit,
        localVersion: "17.3.0",
      }),
    ).toEqual({ kind: "detached", target: "17.3.0", move: null });
    expect(git.commands()).toEqual([
      "rev-parse --is-inside-work-tree",
      "symbolic-ref --quiet --short HEAD",
    ]);
    expect(out.lines[0]).toContain(
      "This checkout is at a fixed commit, not on a branch, so it was not pulled.",
    );
    expect(out.lines[0]).toContain(
      "ONEUPTIME_UPDATE_TO=<version> npm run update",
    );
    expect(out.lines[0]).toContain("git checkout release");
  });

  test("not a git checkout: nothing is pulled, and the rest goes on", () => {
    const git = gitScript([["rev-parse --is-inside-work-tree", failure(128)]]);
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: git.runGit,
        localVersion: "18.3.0",
      }),
    ).toEqual({ kind: "not-a-checkout", target: "18.3.0", move: null });
    expect(git.calls).toHaveLength(1);
    expect(out.lines[0]).toContain("This folder is not a git checkout");
  });

  test("git missing altogether reads as not a checkout", () => {
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: () => {
          return { error: new Error("spawn git ENOENT"), status: null };
        },
      }).kind,
    ).toBe("not-a-checkout");
  });
});

describe("ONEUPTIME_UPDATE_TO: a release of one's choosing", () => {
  const releaseRules = (extra) => {
    return (extra || []).concat([
      [
        "rev-parse --verify --quiet",
        (args) => {
          const tag = args[3]
            .replace(/^refs\/tags\//, "")
            .replace("^{commit}", "");

          return RELEASE_TAGS.indexOf(tag) === -1
            ? failure()
            : answer(`${tag.replace(/\./g, "")}${"c".repeat(30)}\n`);
        },
      ],
      [
        "show",
        (args) => {
          return answer(
            JSON.stringify({
              version:
                args[1].split(":")[0].slice(0, 2) === "15"
                  ? "15.0.0"
                  : "17.3.0",
            }),
          );
        },
      ],
      ["tag --list", tagList],
    ]);
  };

  test("is an environment variable, as npm hands Update.js no arguments", () => {
    expect(
      parseUpdateFlags([], { ONEUPTIME_UPDATE_TO: " 17.3.0 " }).updateTo,
    ).toBe("17.3.0");
    expect(parseUpdateFlags([], {}).updateTo).toBe("");
  });

  test.each([["17.3.0"], ["v17.3.0"], ["enterprise-17.3.0"], ["17"]])(
    "%s: git fetch --tags, then that release's tag, checked to be one npm run update can move to",
    (wanted) => {
      const git = gitScript(releaseRules());
      const plan = planCheckout({
        cwd: "/x",
        log: () => {},
        runGit: git.runGit,
        updateTo: wanted,
      });
      const commit = `1730${"c".repeat(30)}`;

      expect(plan).toEqual({
        kind: "release",
        tag: "17.3.0",
        target: "17.3.0",
        move: commit,
      });
      expect(git.calls[2]).toEqual({ command: "fetch --tags", inherit: true });
      expect(git.commands()).toContain(
        `cat-file -e ${commit}:Scripts/Install/WithConfig.sh`,
      );
      expect(moved(git)).toEqual([]);
    },
  );

  test("the newest release of a major version is found by its numbers, not as text", () => {
    const git = gitScript([
      [
        "tag --list",
        answer("15.9.0\n15.10.0\n15.2.1\nbuild-number-9999\n15.10.0-rc\n"),
      ],
    ]);

    expect(newestReleaseOf(git.runGit, "/x", 15)).toBe("15.10.0");
    expect(
      newestReleaseOf(gitScript([["tag", answer("")]]).runGit, "/x", 15),
    ).toBe(null);
  });

  test("then the release's tag is checked out, and nothing else", () => {
    const git = gitScript([]);
    const out = logger();

    expect(
      moveCheckout(
        { kind: "release", tag: "17.3.0", move: "c".repeat(40) },
        { cwd: "/x", log: out.log, runGit: git.runGit },
      ),
    ).toBe(true);
    expect(git.calls).toEqual([
      {
        command: "-c advice.detachedHead=false checkout --quiet 17.3.0",
        inherit: true,
      },
    ]);
    expect(out.lines).toEqual(["  ✓ Checked out 17.3.0."]);
  });

  test.each([
    ["banana", "ONEUPTIME_UPDATE_TO is banana, which names no release"],
    ["17.9.9", "This checkout has no release 17.9.9"],
    ["12", "This checkout has no release of OneUptime 12"],
  ])("%s stops the update before anything moves", (wanted, said) => {
    const git = gitScript(releaseRules());
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: git.runGit,
        updateTo: wanted,
      }),
    ).toEqual({ stopped: true });
    expect(out.lines[out.lines.length - 1]).toContain(said);
    expect(out.lines[out.lines.length - 1]).toContain(
      "nothing was updated or restarted",
    );
  });

  test("a release from before WithConfig.sh (14.0.94) is one npm run update cannot move to", () => {
    const git = gitScript(releaseRules([["cat-file", failure(128)]]));
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: git.runGit,
        updateTo: "14.0.108",
      }),
    ).toEqual({ stopped: true });
    expect(out.lines[0]).toContain(
      "14.0.108 is older than the releases npm run update can move to",
    );
  });

  test("a folder that is no git checkout has no tags to pick from: the update stops", () => {
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: gitScript([["rev-parse", failure(128)]]).runGit,
        updateTo: "17.3.0",
      }),
    ).toEqual({ stopped: true });
    expect(out.lines[0]).toContain("this folder is not a git checkout");
  });

  test("APP_TAG follows the release, in place, with the template's settings when config.env is new", () => {
    return inWorkspace(
      "17.3.0",
      "# mine\nAPP_TAG=release\nHOST=x\n",
      (directory) => {
        const out = logger();

        pinAppTag({ cwd: directory, log: out.log, tag: "17.3.0" });

        expect(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).toBe("# mine\nAPP_TAG=17.3.0\nHOST=x\n");
        expect(out.lines).toEqual([
          "  ✓ APP_TAG in config.env is 17.3.0, so npm start runs its images.",
        ]);

        fs.rmSync(path.join(directory, "config.env"));
        pinAppTag({ cwd: directory, log: () => {}, tag: "enterprise-17.3.0" });

        const settings = readSettings(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        );

        expect(settings.get("APP_TAG")).toBe("enterprise-17.3.0");
        expect(settings.get("ONEUPTIME_HTTP_PORT")).toBe("80");
        // It holds every password and key: its owner's alone (#12881).
        expect(
          fs.statSync(path.join(directory, "config.env")).mode & 0o777,
        ).toBe(0o600);
      },
    );
  });
});

describe("the major-version guard", () => {
  test("parseMajorVersion parses semver, v-prefixed, and enterprise tags, and ignores floating tags", () => {
    expect(parseMajorVersion("18.1.0")).toBe(18);
    expect(parseMajorVersion("v14.0.108")).toBe(14);
    expect(parseMajorVersion("enterprise-15.2.3")).toBe(15);
    expect(parseMajorVersion("release")).toBeNull();
    expect(parseMajorVersion("enterprise-release")).toBeNull();
    expect(parseMajorVersion("")).toBeNull();
  });

  test("a jump across major versions is blocked, naming the ones it skips", () => {
    const blocked = checkMajorVersionJump("14.0.108", "18.1.0", false);

    expect(blocked).toMatchObject({
      blocked: true,
      warning: null,
      currentMajor: 14,
      targetMajor: 18,
      steps: ["v15", "v16", "v17", "v18"],
      skipped: [15, 16, 17],
    });
    expect(blocked.message).toContain("skipping 15, 16 and 17");
    expect(blocked.message).toContain("ONEUPTIME_ALLOW_MAJOR_SKIP=true");
    expect(blocked.message).toContain("--allow-major-skip");
  });

  test("one major version up warns, with the link to that version's notes", () => {
    const single = checkMajorVersionJump("17.3.0", "18.3.0", false);

    expect(single.blocked).toBe(false);
    expect(single.warning).toBe(
      "Major version upgrade: this update moves OneUptime from 17.3.0 to 18.3.0. Read what 18 asks of you before it starts: https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-17-18",
    );
  });

  test("the same major version, an older one, or nothing known: nothing to say", () => {
    for (const [from, to] of [
      ["18.0.1", "18.1.0"],
      ["18.3.0", "17.3.0"],
      [null, "18.3.0"],
      ["18.3.0", null],
    ]) {
      expect(checkMajorVersionJump(from, to, false)).toMatchObject({
        blocked: false,
        warning: null,
      });
    }
  });

  test("--allow-major-skip lets the jump through, with a warning", () => {
    const overridden = checkMajorVersionJump("14.0.108", "18.1.0", true);

    expect(overridden.blocked).toBe(false);
    expect(overridden.warning).toContain(
      "Skipping major versions 15, 16 and 17 (14.0.108 -> 18.1.0)",
    );
  });

  test("the upgrade guide has a section for each link the guard prints", () => {
    const page = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages/App/FeatureSet/Docs/Content/en/installation/upgrading.md",
      ),
      "utf8",
    );

    expect(UPGRADING_DOCS_URL).toBe(
      "https://oneuptime.com/docs/installation/upgrading",
    );

    for (let major = 15; major <= 18; major += 1) {
      expect(page).toContain(
        `\n## Upgrading from OneUptime ${major - 1} → ${major}\n`,
      );
      expect(page).toContain(
        `(#upgrading-from-oneuptime-${major - 1}-${major})`,
      );
    }
  });
});

describe("the steps a blocked update lists", () => {
  const releases = {
    15: "15.0.0",
    16: "16.0.0",
    17: "17.3.0",
    19: "19.4.0",
    20: "20.1.0",
  };
  const newestRelease = (major) => {
    return releases[major] || null;
  };

  test("one release of each major version, each run with its own files, the last back on the release branch", () => {
    const steps = upgradeSteps({
      currentMajor: 14,
      targetMajor: 18,
      targetVersion: "18.3.0",
      newestRelease: newestRelease,
      understandsUpdateTo: () => {
        return false;
      },
      branch: "release",
      tagPrefix: "",
    });

    expect(
      steps.map((step) => {
        return [step.version, step.notes, step.command];
      }),
    ).toEqual([
      [
        "15.0.0",
        `${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-14-15`,
        `git checkout 15.0.0 && ${PIN} 15.0.0 && npm run update`,
      ],
      [
        "16.0.0",
        `${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-15-16`,
        `git checkout 16.0.0 && ${PIN} 16.0.0 && npm run update`,
      ],
      [
        "17.3.0",
        `${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-16-17`,
        `git checkout 17.3.0 && ${PIN} 17.3.0 && npm run update`,
      ],
      [
        "18.3.0",
        `${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-17-18`,
        `git checkout release && ${PIN} release && npm run update`,
      ],
    ]);
    expect(describeUpgradeSteps(steps, true)).toEqual([
      "    Back up before each step and read its notes, then run each command from this folder in turn:",
      `    1. OneUptime 15.0.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-14-15`,
      `       git checkout 15.0.0 && ${PIN} 15.0.0 && npm run update`,
      `    2. OneUptime 16.0.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-15-16`,
      `       git checkout 16.0.0 && ${PIN} 16.0.0 && npm run update`,
      `    3. OneUptime 17.3.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-16-17`,
      `       git checkout 17.3.0 && ${PIN} 17.3.0 && npm run update`,
      `    4. OneUptime 18.3.0, back on the release branch. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-17-18`,
      `       git checkout release && ${PIN} release && npm run update`,
    ]);
  });

  test("the Enterprise Edition's steps pin its images", () => {
    const steps = upgradeSteps({
      currentMajor: 16,
      targetMajor: 18,
      targetVersion: "18.3.0",
      newestRelease: newestRelease,
      understandsUpdateTo: () => {
        return false;
      },
      branch: "release",
      tagPrefix: "enterprise-",
    });

    expect(
      steps.map((step) => {
        return step.command;
      }),
    ).toEqual([
      `git checkout 17.3.0 && ${PIN} enterprise-17.3.0 && npm run update`,
      `git checkout release && ${PIN} enterprise-release && npm run update`,
    ]);
  });

  test("an install pinned to a release ends pinned to the target", () => {
    const steps = upgradeSteps({
      currentMajor: 16,
      targetMajor: 18,
      targetVersion: "18.3.0",
      newestRelease: newestRelease,
      understandsUpdateTo: () => {
        return false;
      },
      branch: null,
      tagPrefix: "",
    });

    expect(steps[1].command).toBe(
      `git checkout 18.3.0 && ${PIN} 18.3.0 && npm run update`,
    );
    expect(describeUpgradeSteps(steps, true)[3]).toBe(
      `    2. OneUptime 18.3.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-17-18`,
    );
  });

  test("once every release that runs a step reads ONEUPTIME_UPDATE_TO, each step is that command", () => {
    const asked = [];
    const steps = upgradeSteps({
      currentMajor: 18,
      targetMajor: 21,
      targetVersion: "21.0.2",
      newestRelease: newestRelease,
      understandsUpdateTo: (version) => {
        asked.push(version);
        return true;
      },
      branch: null,
      tagPrefix: "",
    });

    expect(
      steps.map((step) => {
        return step.command;
      }),
    ).toEqual([
      "ONEUPTIME_UPDATE_TO=19.4.0 npm run update",
      "ONEUPTIME_UPDATE_TO=20.1.0 npm run update",
      "ONEUPTIME_UPDATE_TO=21.0.2 npm run update",
    ]);
    // This checkout runs the first; the releases before the last run the rest.
    expect(asked).toEqual(["19.4.0", "20.1.0"]);
  });

  test("a major version without a tag here is named, with git tag --list to find its newest release", () => {
    const steps = upgradeSteps({
      currentMajor: 20,
      targetMajor: 22,
      targetVersion: "22.0.0",
      newestRelease: () => {
        return null;
      },
      understandsUpdateTo: () => {
        return true;
      },
      branch: null,
      tagPrefix: "",
    });

    expect(steps[0].command).toBe(
      `git checkout <version> && ${PIN} <version> && npm run update`,
    );
    expect(describeUpgradeSteps(steps, true)[1]).toBe(
      `    1. The newest OneUptime 21 release, which git tag --list '21.*' lists. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-20-21`,
    );
  });

  test("a folder that is no git checkout is told to fetch each release's files by hand", () => {
    expect(describeUpgradeSteps([{ major: 15 }, { major: 16 }], false)).toEqual(
      [
        `    This folder is not a git checkout, so for 15 and 16 in turn: put that release's files here, set APP_TAG in config.env to it, read its notes (${UPGRADING_DOCS_URL}) and run npm run update.`,
      ],
    );
  });
});

describe("run: the release that runs, not the checkout, is where an update starts from (#12882)", () => {
  test("14.x runs, and a git pull by hand already moved the checkout to 18.x: stopped before anything moves, with a command for each major version", () => {
    return inWorkspace("18.3.0", undefined, async (directory) => {
      const before = fs.readFileSync(
        path.join(directory, "config.env"),
        "utf8",
      );
      const result = await runUpdate(directory, {
        running: "14.0.108",
        rules: upToDate(),
      });

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(0, 2)).toEqual([
        "Updating OneUptime:",
        "  ✗ OneUptime 14.0.108 runs here, and this update would take it to 18.3.0, skipping 15, 16 and 17. Upgrade one major version at a time, so each one's database migrations and setting changes run in turn. Nothing was updated or restarted, and the checkout is where it was.",
      ]);
      expect(result.out.lines.slice(-10)).toEqual([
        "    Back up before each step and read its notes, then run each command from this folder in turn:",
        `    1. OneUptime 15.0.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-14-15`,
        `       git checkout 15.0.0 && ${PIN} 15.0.0 && npm run update`,
        `    2. OneUptime 16.0.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-15-16`,
        `       git checkout 16.0.0 && ${PIN} 16.0.0 && npm run update`,
        `    3. OneUptime 17.3.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-16-17`,
        `       git checkout 17.3.0 && ${PIN} 17.3.0 && npm run update`,
        `    4. OneUptime 18.3.0, back on the release branch. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-17-18`,
        `       git checkout release && ${PIN} release && npm run update`,
        "    To skip them anyway, with a backup you have checked: ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run update",
      ]);
      expect(moved(result.git)).toEqual([]);
      expect(result.backups).toEqual([]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        before,
      );
    });
  });

  test("14.x runs and the update would fetch 18.x: stopped before the checkout moves or config.env changes", () => {
    return inWorkspace("14.0.108", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "14.0.108",
        rules: behindUpstream("18.3.0"),
      });

      expect(result.code).toBe(1);
      expect(result.out.text()).toContain("skipping 15, 16 and 17");
      expect(moved(result.git)).toEqual([]);
      expect(
        readSettings(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).has("ONEUPTIME_HTTP_PORT"),
      ).toBe(false);
    });
  });

  test("17.x runs and the checkout is at 18.x: the major version warning, with the link to the 17 → 18 notes, and the update goes on", () => {
    return inWorkspace("18.3.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "17.3.0",
        rules: upToDate(),
      });

      expect(result.code).toBe(0);
      expect(result.out.lines).toContain(
        "  ! Major version upgrade: this update moves OneUptime from 17.3.0 to 18.3.0. Read what 18 asks of you before it starts: https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-17-18",
      );
    });
  });

  test("the backup is offered before the checkout moves, and the config merge comes after it", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        argv: ["--run-backup"],
      });
      const commands = result.git.commands();

      expect(result.code).toBe(0);
      expect(result.out.lines).toContain(
        "  ✓ Updating OneUptime 18.2.1 to 18.3.0.",
      );
      // Every git call before the backup only looks; the fast-forward is after it.
      expect(result.backups).toEqual([commands.length - 1]);
      expect(commands[commands.length - 1]).toBe(
        `merge --ff-only --quiet ${LATEST}`,
      );
      expect(result.out.lines.slice(-4)).toEqual([
        "  ✓ Pre-update PostgreSQL backup completed.",
        "  ✓ Pulled the latest release.",
        ADDED_SETTINGS,
        BACKUP_KEPT,
      ]);
    });
  });

  test("the disk is checked for the new images before the backup and before the checkout moves; with too little room, nothing changes (#12845)", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const before = fs.readFileSync(
        path.join(directory, "config.env"),
        "utf8",
      );
      const asked = [];
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        argv: ["--run-backup"],
        env: { COMPOSE_PROJECT_NAME: "oneuptime" },
        checkBeforeUpdate: (options) => {
          asked.push(options);
          options.log("  ✗ Only 1 GB is free.");
          return false;
        },
      });

      expect(result.code).toBe(1);
      expect(asked.length).toBe(1);
      expect(asked[0].cwd).toBe(directory);
      expect(asked[0].env).toEqual({ COMPOSE_PROJECT_NAME: "oneuptime" });
      expect(result.out.lines.slice(-1)).toEqual(["  ✗ Only 1 GB is free."]);
      // Nor does git fetch the release first (#20761).
      expect(
        result.git.calls.filter((call) => {
          return /^(fetch|ls-remote|pull)\b/.test(call.command);
        }),
      ).toEqual([]);
      expect(result.backups).toEqual([]);
      expect(moved(result.git)).toEqual([]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        before,
      );
    });
  });

  test.each([
    ["the backup fails", { argv: ["--run-backup"], backupFails: true }],
    [
      "the operator aborts at the backup prompt",
      {
        isInteractive: true,
        prompt: () => {
          return "q";
        },
      },
    ],
  ])(
    "%s: the checkout stays at the commit it started from, config.env as it was",
    (_name, options) => {
      return inWorkspace("18.2.1", undefined, async (directory) => {
        const result = await runUpdate(
          directory,
          Object.assign(
            { running: "18.2.1", rules: behindUpstream("18.3.0") },
            options,
          ),
        );

        expect(result.code).toBe(1);
        expect(moved(result.git)).toEqual([]);
        expect(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).toBe("HOST=oneuptime.example.com\n");
      });
    },
  );

  test("--allow-major-skip lets the jump through, after the backup", () => {
    return inWorkspace("14.0.108", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "14.0.108",
        rules: behindUpstream("18.3.0"),
        env: {
          ONEUPTIME_ALLOW_MAJOR_SKIP: "true",
          ONEUPTIME_SKIP_BACKUP: "true",
        },
      });

      expect(result.code).toBe(0);
      expect(result.out.text()).toContain(
        "Skipping major versions 15, 16 and 17",
      );
      expect(moved(result.git)).toEqual([`merge --ff-only --quiet ${LATEST}`]);
    });
  });

  test("a non-interactive run reminds of the backup and goes on", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
      });

      expect(result.code).toBe(0);
      expect(result.out.text()).toContain("Reminder: back up PostgreSQL");
      expect(moved(result.git)).toEqual([`merge --ff-only --quiet ${LATEST}`]);
    });
  });

  test("ONEUPTIME_UPDATE_TO checks out the release and pins APP_TAG to it, the Enterprise Edition's tag for an Enterprise install", () => {
    return inWorkspace(
      "16.0.0",
      "APP_TAG=release\nIS_ENTERPRISE_EDITION=true\n",
      async (directory) => {
        const result = await runUpdate(directory, {
          running: "16.0.0",
          rules: [
            ["rev-parse --verify", answer(`${"c".repeat(40)}\n`)],
            ["show", answer(JSON.stringify({ version: "17.3.0" }))],
          ],
          env: { ONEUPTIME_UPDATE_TO: "17.3.0", ONEUPTIME_SKIP_BACKUP: "true" },
        });

        expect(result.code).toBe(0);
        expect(moved(result.git)).toEqual([
          "-c advice.detachedHead=false checkout --quiet 17.3.0",
        ]);
        expect(result.out.text()).toContain(
          "Major version upgrade: this update moves OneUptime from 16.0.0 to 17.3.0",
        );
        expect(
          readSettings(
            fs.readFileSync(path.join(directory, "config.env"), "utf8"),
          ).get("APP_TAG"),
        ).toBe("enterprise-17.3.0");
      },
    );
  });

  test("ONEUPTIME_UPDATE_TO across major versions is held to the guard too", () => {
    return inWorkspace("14.0.108", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "14.0.108",
        rules: [
          ["rev-parse --verify", answer(`${"c".repeat(40)}\n`)],
          ["show", answer(JSON.stringify({ version: "18.3.0" }))],
          ["tag --list", tagList],
        ],
        env: { ONEUPTIME_UPDATE_TO: "18" },
      });

      expect(result.code).toBe(1);
      // Pinned: the last step pins 18.3.0 rather than going back to a branch.
      expect(result.out.lines.slice(-2)[0]).toBe(
        `       git checkout 18.3.0 && ${PIN} 18.3.0 && npm run update`,
      );
      expect(moved(result.git)).toEqual([]);
    });
  });

  test("going back to an older release says its migrations are not undone", () => {
    return inWorkspace("18.3.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: [
          ["rev-parse --verify", answer(`${"c".repeat(40)}\n`)],
          ["show", answer(JSON.stringify({ version: "18.2.1" }))],
        ],
        env: { ONEUPTIME_UPDATE_TO: "18.2.1", ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      expect(result.out.text()).toContain(
        "  ! 18.2.1 is older than 18.3.0, which runs here. Going back does not undo 18.3.0's database migrations",
      );
    });
  });

  test("nothing running (a new install): the checkout's version before the update is where it starts from", () => {
    return inWorkspace("14.0.108", null, async (directory) => {
      const result = await runUpdate(directory, {
        running: null,
        rules: behindUpstream("18.3.0"),
      });

      expect(result.code).toBe(1);
      expect(result.out.text()).toContain(
        "  ✗ This update would take OneUptime from 14.0.108 to 18.3.0, skipping 15, 16 and 17.",
      );
      // No config.env: nothing ran here, so no word of what could not be read.
      expect(result.out.text()).not.toContain("Could not tell");
    });
  });

  test("nothing running and APP_TAG pinned: the pinned release is where it starts from, and the steps stay pinned", () => {
    return inWorkspace("18.3.0", "APP_TAG=16.0.0\n", async (directory) => {
      const result = await runUpdate(directory, {
        running: null,
        rules: upToDate(),
      });

      expect(result.code).toBe(1);
      expect(result.out.text()).toContain(
        "This update would take OneUptime from 16.0.0 to 18.3.0, skipping 17.",
      );
      expect(result.out.lines.slice(-2)[0]).toBe(
        `       git checkout 18.3.0 && ${PIN} 18.3.0 && npm run update`,
      );
    });
  });

  // As after npm run rollback, and where an operator stays at a release.
  test.each([
    ["18.2.1", "18.2.1", "release", "18.2.1"],
    ["enterprise-18.2.1", "18.2.1", "enterprise-release", "18.2.1"],
    // A release that is not the newest, set by hand to move to it.
    ["18.2.9", "18.2.9", "release", "18.2.1"],
  ])(
    "APP_TAG=%s on the branch of the newest release: its images are not left with that one's files",
    (appTag, pinned, channel, running) => {
      return inWorkspace("18.2.1", `APP_TAG=${appTag}\n`, async (directory) => {
        const result = await runUpdate(directory, {
          running,
          rules: behindUpstream("18.3.0"),
        });

        expect(result.code).toBe(1);
        expect(result.out.lines.slice(-1)).toEqual([
          `  ✗ APP_TAG in config.env is ${appTag}, so ${pinned}'s images run here, which this update would leave with 18.3.0's files. Nothing was updated or restarted, and the checkout is where it was. To update to the newest release and follow it from then on: ${PIN} ${channel}, then npm run update. To move to one release and stay on it: ONEUPTIME_UPDATE_TO=18.3.0 npm run update`,
        ]);
        expect(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).toBe(`APP_TAG=${appTag}\n`);
        expect(moved(result.git)).toEqual([]);
      });
    },
  );

  test("APP_TAG at the newest release's number: the update goes to it", () => {
    return inWorkspace("18.2.1", "APP_TAG=18.3.0\n", async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      expect(result.out.text()).toContain(
        "  ✓ Updating OneUptime 18.2.1 to 18.3.0.",
      );
    });
  });

  test("at a fixed commit, as npm run rollback leaves it, the way back to the newest release has APP_TAG follow it too", () => {
    return inWorkspace("18.2.1", "APP_TAG=18.2.1\n", async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: [["symbolic-ref", failure()]],
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.out.text()).toContain(
        `to follow the latest release, check out the release branch (git checkout release), run ${PIN} release and run npm run update again.`,
      );
    });
  });

  test("Docker not answering is said, with the version the check starts from instead", () => {
    return inWorkspace("18.3.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: {
          version: null,
          source: null,
          answered: false,
          containers: 0,
        },
        rules: upToDate(),
      });

      expect(result.code).toBe(0);
      expect(result.out.text()).toContain(
        "  ! Could not tell which release of OneUptime runs here (Docker did not answer), so the major-version check starts from 18.3.0. If a git pull has already moved this checkout, check the upgrade guide yourself: https://oneuptime.com/docs/installation/upgrading",
      );
    });
  });

  test("by default, the release is read from what runs (RunningVersion.js), never from the checkout", () => {
    const source = fs.readFileSync(path.join(INSTALL_DIR, "Update.js"), "utf8");

    expect(source).toContain('} = require("./RunningVersion");');
    expect(source).toContain(": await readRunningVersion({");
  });
});

/*
 * The backup before an update (#12908): with the Enterprise Edition's backups
 * on, theirs, taken while the app still runs and only when the release
 * updated to has migrations to run; else backup.sh, which npm run backup's
 * nightly schedule (#12897) makes the default when no one answers.
 */
describe("the backup before an update: the Enterprise Edition's, or npm run backup's (#12908)", () => {
  const ENTERPRISE =
    "APP_TAG=enterprise-release\nIS_ENTERPRISE_EDITION=true\nHOST=oneuptime.example.com\n";
  const MARK = PreUpgradeBackup.MARK;
  const RUN_ID = "6f1c3c4e-1d2b-4c3a-9a8b-7c6d5e4f3a2b";

  /*
   * The app that runs and its database, as the update sees them: whether
   * its backups are on, the migrations it ran, and what its worker does
   * with the run queued (`outcome`: succeeded, failed, or queued for ever).
   * Each statement is written down, and how many git calls came first.
   */
  const server = (options) => {
    const given = Object.assign(
      {
        on: true,
        applied: [1700000000000],
        // The server's own migrations it ran, by name.
        ownApplied: [],
        // Null: read from the release, as git shows it.
        target: { node: [1700000000000, 1700000000001], own: [] },
        outcome: "succeeded",
        error: null,
        nightly: false,
      },
      options,
    );
    const seen = { asked: 0, statements: [], queuedAfter: null };
    let nowMs = Date.UTC(2026, 11, 6, 9, 0, 0);
    let run = null;

    const effects = (git) => {
      const target = {
        targetMigrations: () => {
          return given.target;
        },
      };

      return Object.assign(given.target ? target : {}, {
        areScheduledBackupsOn: () => {
          seen.asked += 1;
          return given.on;
        },
        backupSchedule: () => {
          return {
            findings: given.nightly ? [{ id: "backup-scheduled" }] : [],
          };
        },
        now: () => {
          return nowMs;
        },
        sleep: (ms) => {
          nowMs += ms;
          return Promise.resolve();
        },
        runSql: (sql) => {
          if (sql === PreUpgradeBackup.READ_FACTS_SQL) {
            seen.statements.push("read");
            return {
              ok: true,
              output: [
                `${MARK}now:${nowMs}`,
                `${MARK}applied:${given.applied.join(",")}`,
                `${MARK}newest:AddFoo1700000000000`,
                `${MARK}own-applied:${given.ownApplied.join(",")}`,
                `${MARK}setting:{"isEnabled":true}`,
              ].join("\n"),
            };
          }

          if (sql.indexOf("WITH queued AS") === 0) {
            seen.statements.push("queue");
            seen.queuedAfter = git.calls.length;
            run = {
              id: RUN_ID,
              status: given.outcome,
              error: given.error,
              createdAtMs: nowMs,
              startedAtMs: nowMs,
              finishedAtMs: given.outcome === "queued" ? null : nowMs + 1000,
            };
            return { ok: true, output: `${MARK}queued:${RUN_ID}\n` };
          }

          if (sql.indexOf("WITH withdrawn AS") === 0) {
            seen.statements.push("withdraw");
            return { ok: true, output: `${MARK}withdrawn:1\n` };
          }

          seen.statements.push("poll");
          return {
            ok: true,
            output: `${MARK}run:${JSON.stringify(
              Object.assign({}, run, {
                nowMs: run.status === "queued" ? nowMs : nowMs + 1000,
              }),
            )}\n`,
          };
        },
      });
    };

    return { seen: seen, effects: effects };
  };

  /*
   * A database of this very release, and the release after it, which has
   * `more` migrations of the server's own besides this one's (#18706): the
   * files git shows at the commit the checkout moves to are this
   * checkout's, and the database has what this server lists.
   */
  const afterThisRelease = (more, options) => {
    const list = fs.readFileSync(
      path.join(REPO_ROOT, NODE_MIGRATIONS_FILES[0]),
      "utf8",
    );
    const files = fs
      .readdirSync(path.join(REPO_ROOT, OWN_MIGRATIONS_FOLDER))
      .concat(more);
    const registered = fs
      .readFileSync(
        path.join(REPO_ROOT, "rust/crates/ou-db-pg/src/release.rs"),
        "utf8",
      )
      .match(/name: "[^"]+"/g);

    return {
      rules: behindUpstream("18.9.0", [
        [`show ${LATEST}:${NODE_MIGRATIONS_FILES[0]}`, answer(list)],
        [
          `ls-tree --name-only ${LATEST} -- ${OWN_MIGRATIONS_FOLDER}/`,
          answer(
            files
              .map((file) => {
                return `${OWN_MIGRATIONS_FOLDER}/${file}\n`;
              })
              .join(""),
          ),
        ],
      ]),
      app: server(
        Object.assign(
          {
            applied: list.match(/^\d{13}/gm),
            ownApplied: registered.map((name) => {
              return name.slice('name: "'.length, -1);
            }),
            target: null,
          },
          options,
        ),
      ),
    };
  };
  const ONE_MORE = ["1900000000000-AddSomething.sql"];

  test("from this release to one with a migration more, theirs is taken before anything changes; to one with none, none is (#18706)", () => {
    return inWorkspace("18.8.0", ENTERPRISE, async (directory) => {
      const more = afterThisRelease(ONE_MORE);
      const result = await runUpdate(directory, {
        running: "18.8.0",
        rules: more.rules,
        preUpgradeBackup: more.app.effects,
      });

      expect(result.code).toBe(0);
      expect(more.app.seen.statements).toEqual(["read", "queue", "poll"]);
      expect(result.out.text()).toContain(
        "Backing up PostgreSQL before the 1 schema migration(s) of the new release, while OneUptime still runs",
      );
      expect(more.app.seen.queuedAfter).toBe(result.git.calls.length - 1);
    }).then(() => {
      return inWorkspace("18.8.0", ENTERPRISE, async (directory) => {
        const none = afterThisRelease([]);
        const result = await runUpdate(directory, {
          running: "18.8.0",
          rules: none.rules,
          preUpgradeBackup: none.app.effects,
        });

        expect(result.code).toBe(0);
        expect(none.app.seen.statements).toEqual(["read"]);
        expect(result.out.lines).toContain(
          "  ✓ The release updated to has no schema migration to run, so no backup is needed before this update.",
        );
      });
    });
  });

  test("so npm run backup is run where it runs every night, with no one to ask (#18706)", () => {
    return inWorkspace("18.8.0", undefined, async (directory) => {
      const more = afterThisRelease(ONE_MORE, { nightly: true });
      const result = await runUpdate(directory, {
        running: "18.8.0",
        rules: more.rules,
        preUpgradeBackup: more.app.effects,
      });

      expect(result.code).toBe(0);
      // Before the checkout moves, the last call of git.
      expect(result.backups).toEqual([result.git.calls.length - 1]);
    });
  });

  test("npm run upgrade says the migration that is coming, and has the backup taken before it (#18706)", () => {
    return inWorkspace("18.8.0", ENTERPRISE, async (directory) => {
      const more = afterThisRelease(ONE_MORE);
      const lines = [];
      const ran = [];
      const git = gitScript(more.rules);
      const answered = (command, args) => {
        ran.push([command].concat(args).join(" "));
        return { status: 0, stdout: '{"findings":[]}' };
      };
      const code = await Upgrade.run({
        cwd: directory,
        env: {},
        argv: [],
        log: (line) => {
          lines.push(line);
        },
        runCommand: answered,
        readCommand: answered,
        runUpdate: (options) => {
          return run(
            Object.assign(
              {
                runGit: git.runGit,
                getRunningVersion: () => {
                  return "18.8.0";
                },
                checkBeforeUpdate: () => {
                  return true;
                },
                runCommand: answered,
                isInteractive: false,
                preUpgradeBackup: more.app.effects(git),
              },
              options,
            ),
          );
        },
      });
      const text = lines.join("\n");
      const at = (words) => {
        expect(text).toContain(words);
        return text.indexOf(words);
      };

      expect(code).toBe(0);
      expect(more.app.seen.statements).toEqual([
        "read",
        "read",
        "queue",
        "poll",
      ]);
      expect(
        at("18.9.0 has 1 schema migration to apply, before it starts"),
      ).toBeLessThan(at("Backed up PostgreSQL before this update"));
      expect(at("Backed up PostgreSQL before this update")).toBeLessThan(
        at("4. Applying 18.9.0's migrations"),
      );
      expect(text).toContain("with 1 schema migration.");
      expect(more.app.seen.queuedAfter).toBe(git.calls.length - 1);
      expect(ran.length).toBeGreaterThan(0);
    });
  });

  test("with the Enterprise Edition's backups on and migrations to run, theirs is taken before the checkout moves, and backup.sh is not run", () => {
    return inWorkspace("18.2.1", ENTERPRISE, async (directory) => {
      const app = server({});
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: app.effects,
      });
      const commands = result.git.commands();

      expect(result.code).toBe(0);
      expect(app.seen.statements).toEqual(["read", "queue", "poll"]);
      // Every git call before the backup only looks; the fast-forward is after it.
      expect(app.seen.queuedAfter).toBe(commands.length - 1);
      expect(commands[commands.length - 1]).toBe(
        `merge --ff-only --quiet ${LATEST}`,
      );
      expect(result.backups).toEqual([]);
      expect(result.out.lines).toContain(
        `  ✓ Backed up PostgreSQL before this update in 1 s: backup ${RUN_ID}, in Settings > Backups in the Admin Dashboard, which the upgrade guide's way back restores. The new release finds it as it starts.`,
      );
    });
  });

  test("with no migration to run, no backup is taken at all: not theirs, not backup.sh", () => {
    return inWorkspace("18.2.1", ENTERPRISE, async (directory) => {
      const app = server({ applied: [1700000000000, 1700000000001] });
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: app.effects,
      });

      expect(result.code).toBe(0);
      expect(app.seen.statements).toEqual(["read"]);
      expect(result.backups).toEqual([]);
      expect(result.out.lines).toContain(
        "  ✓ The release updated to has no schema migration to run, so no backup is needed before this update.",
      );
      expect(moved(result.git)).toEqual([`merge --ff-only --quiet ${LATEST}`]);
    });
  });

  test("theirs failing stops the update with its error: the checkout stays where it was, config.env as it was", () => {
    return inWorkspace("18.2.1", ENTERPRISE, async (directory) => {
      const app = server({
        outcome: "failed",
        error: "The bucket oneuptime-backups does not exist (NoSuchBucket).",
      });
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: app.effects,
      });

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([
        "  ✗ Pre-update backup failed, so nothing new was pulled or started. The backup taken before the new release's migrations did not succeed, as it failed: The bucket oneuptime-backups does not exist (NoSuchBucket). Settings > Backups in the Admin Dashboard shows it. Fix what stopped it and run npm run update again, or skip that backup for this one update: SKIP_PRE_UPGRADE_BACKUP=true npm run update",
      ]);
      expect(moved(result.git)).toEqual([]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        ENTERPRISE,
      );
      expect(result.backups).toEqual([]);
    });
  });

  test("taken by no worker of the app that runs, it is withdrawn and said, and the update goes on to backup.sh's reminder", () => {
    return inWorkspace("18.2.1", ENTERPRISE, async (directory) => {
      const app = server({ outcome: "queued" });
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: app.effects,
      });

      expect(result.code).toBe(0);
      expect(app.seen.statements.slice(-1)).toEqual(["withdraw"]);
      expect(result.out.lines).toContain(
        "  ! No worker of the app that runs took the backup queued before this update in 3 min, so it was withdrawn, and the Enterprise Edition's backup was not taken.",
      );
      expect(result.out.text()).toContain("Reminder: back up PostgreSQL");
    });
  });

  test.each([
    [
      "SKIP_PRE_UPGRADE_BACKUP=true in the shell",
      ENTERPRISE,
      { SKIP_PRE_UPGRADE_BACKUP: "true" },
    ],
    [
      "SKIP_PRE_UPGRADE_BACKUP=true in config.env",
      `${ENTERPRISE}SKIP_PRE_UPGRADE_BACKUP=true\n`,
      {},
    ],
    ["a Community Edition install", "HOST=oneuptime.example.com\n", {}],
  ])(
    "%s: the app is not asked, and backup.sh's reminder is as before",
    (_name, config, env) => {
      return inWorkspace("18.2.1", config, async (directory) => {
        const app = server({});
        const result = await runUpdate(directory, {
          running: "18.2.1",
          rules: behindUpstream("18.3.0"),
          preUpgradeBackup: app.effects,
          env: env,
        });

        expect(result.code).toBe(0);
        expect(app.seen.asked).toBe(0);
        expect(app.seen.statements).toEqual([]);
        expect(result.out.text()).toContain("Reminder: back up PostgreSQL");
      });
    },
  );

  test("with the Enterprise Edition's backups off, nothing is queued: backup.sh's reminder, as before", () => {
    return inWorkspace("18.2.1", ENTERPRISE, async (directory) => {
      const app = server({ on: false });
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: app.effects,
      });

      expect(result.code).toBe(0);
      expect(app.seen.asked).toBe(1);
      expect(app.seen.statements).toEqual([]);
      expect(result.out.text()).toContain("Reminder: back up PostgreSQL");
    });
  });

  test("ONEUPTIME_SKIP_BACKUP=true skips every backup: the app is not asked", () => {
    return inWorkspace("18.2.1", ENTERPRISE, async (directory) => {
      const app = server({});
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: app.effects,
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      expect(app.seen.asked).toBe(0);
      expect(result.out.text()).not.toContain("Reminder");
    });
  });

  test("no one to answer, with npm run backup scheduled every night: the update backs up first", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const app = server({ nightly: true });
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: app.effects,
      });
      const commands = result.git.commands();

      expect(result.code).toBe(0);
      expect(result.backups).toEqual([commands.length - 1]);
      expect(result.out.lines).toContain(
        "  ✓ npm run backup runs every night here, so this update backs up first. ONEUPTIME_SKIP_BACKUP=true skips it.",
      );
      expect(result.out.text()).not.toContain("Reminder");
    });
  });

  test("no one to answer, scheduled every night, and no migration to run: no backup", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const app = server({
        nightly: true,
        applied: [1700000000000, 1700000000001],
      });
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: app.effects,
      });

      expect(result.code).toBe(0);
      expect(result.backups).toEqual([]);
      expect(result.out.lines).toContain(
        "  ✓ The release updated to has no schema migration to run, so no backup is needed before this update: npm run backup runs every night here.",
      );
    });
  });

  test("someone to answer, scheduled every night: the question, as before", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const asked = [];
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        preUpgradeBackup: server({ nightly: true }).effects,
        isInteractive: true,
        prompt: (question) => {
          asked.push(question);
          return "n";
        },
      });

      expect(result.code).toBe(0);
      expect(asked.length).toBe(1);
      expect(result.backups).toEqual([]);
    });
  });
});

describe("npm run upgrade's checks, the last before anything changes (#12894)", () => {
  const MARK = PreUpgradeBackup.MARK;

  // The database, as the update reads it: one of the new release's two migrations already run.
  const database = () => {
    return {
      targetMigrations: () => {
        return { node: [1700000000000, 1700000000001], own: [] };
      },
      backupSchedule: () => {
        return { findings: [] };
      },
      runSql: (sql) => {
        return sql === PreUpgradeBackup.READ_FACTS_SQL
          ? {
              ok: true,
              output: [
                `${MARK}now:${Date.UTC(2026, 11, 6, 9, 0, 0)}`,
                `${MARK}applied:1700000000000`,
              ].join("\n"),
            }
          : { ok: false, output: "" };
      },
    };
  };

  test("run after the disk check and before the backup, told the release that runs, the one it goes to and the migrations to apply", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const order = [];
      const asked = [];
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        argv: ["--run-backup"],
        preUpgradeBackup: database(),
        heading: false,
        checkBeforeUpdate: () => {
          order.push("disk");
          return true;
        },
        beforeChanges: async (facts) => {
          order.push("checks");
          asked.push({
            from: facts.from,
            runs: facts.runs,
            targetVersion: facts.targetVersion,
            pendingMigrations: facts.pendingMigrations(),
          });
          return true;
        },
        onBackup: () => {
          order.push("backup");
        },
      });

      expect(result.code).toBe(0);
      expect(order).toEqual(["disk", "checks", "backup"]);
      expect(asked).toEqual([
        {
          from: "18.2.1",
          runs: true,
          targetVersion: "18.3.0",
          pendingMigrations: 1,
        },
      ]);
      // npm run upgrade says its own heading.
      expect(result.out.lines).not.toContain("Updating OneUptime:");
      expect(moved(result.git).length).toBe(1);
    });
  });

  test("that stop it leave everything as it was: no backup, the checkout where it was, config.env unchanged", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const before = fs.readFileSync(
        path.join(directory, "config.env"),
        "utf8",
      );
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        argv: ["--run-backup"],
        preUpgradeBackup: database(),
        beforeChanges: async () => {
          return false;
        },
      });

      expect(result.code).toBe(1);
      expect(result.backups).toEqual([]);
      expect(moved(result.git)).toEqual([]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        before,
      );
    });
  });

  test("npm run update itself runs as before: with its heading, and no such checks", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        argv: ["--run-backup"],
        preUpgradeBackup: database(),
      });

      expect(result.code).toBe(0);
      expect(result.out.lines[0]).toBe("Updating OneUptime:");
      expect(result.backups.length).toBe(1);
    });
  });
});

/*
 * #12895: APP_TAG names the release channel the install follows - release
 * or stable, and the Enterprise Edition's enterprise-release and
 * enterprise-stable - and npm run update follows the channel's branch. A
 * checkout on the other channel's branch moves to this one's, forward only,
 * and git fetches that branch from then on, in a clone of one branch too.
 */
describe("the release channel APP_TAG names (#12895)", () => {
  const STABLE = "c".repeat(40);

  /*
   * A clone of the release branch alone, of one commit, as the Docker
   * Compose guide makes, whose APP_TAG names the stable channel: the stable
   * branch is at `version`.
   */
  const onReleaseForStable = (version, extra) => {
    return (extra || []).concat([
      ["symbolic-ref", answer("release\n")],
      ["rev-parse --abbrev-ref", answer("origin/release\n")],
      [
        "config --get-all remote.origin.fetch",
        answer("+refs/heads/release:refs/remotes/origin/release\n"),
      ],
      ["rev-parse --is-shallow-repository", answer("true\n")],
      ["rev-parse refs/remotes/origin/stable", answer(`${STABLE}\n`)],
      [`show ${STABLE}:package.json`, answer(JSON.stringify({ version }))],
      ["tag --list", tagList],
    ]);
  };

  test("the channel's branch: stable for stable and enterprise-stable, release for release, enterprise-release and nothing, none for a version", () => {
    expect(channelBranchOf("stable")).toBe("stable");
    expect(channelBranchOf("enterprise-stable")).toBe("stable");
    expect(channelBranchOf(" Stable ")).toBe("stable");
    expect(channelBranchOf("release")).toBe("release");
    expect(channelBranchOf("enterprise-release")).toBe("release");
    expect(channelBranchOf("")).toBe("release");
    expect(channelBranchOf(undefined)).toBe("release");
    expect(channelBranchOf("18.2.1")).toBe(null);
    expect(channelBranchOf("enterprise-18.2.1")).toBe(null);
    expect(channelBranchOf("my-own-build")).toBe(null);
  });

  test("on the release branch, APP_TAG=stable: the stable branch is fetched - its tip alone in a clone of one commit - and git fetches it from then on", () => {
    const git = gitScript(onReleaseForStable("18.2.1"));
    const out = logger();
    const plan = planCheckout({
      cwd: "/x",
      log: out.log,
      runGit: git.runGit,
      localVersion: "18.1.0",
      channelBranch: "stable",
    });

    expect(plan).toEqual({
      kind: "branch",
      branch: "stable",
      upstream: "origin/stable",
      switchFrom: "release",
      target: "18.2.1",
      move: STABLE,
    });
    // Added to what git fetches only once the fetch has found it.
    expect(git.commands()).toEqual([
      "rev-parse --is-inside-work-tree",
      "symbolic-ref --quiet --short HEAD",
      "rev-parse --abbrev-ref --symbolic-full-name @{u}",
      "rev-parse --is-shallow-repository",
      "fetch --depth=1 origin +refs/heads/stable:refs/remotes/origin/stable",
      "config --get-all remote.origin.fetch",
      "remote set-branches --add origin stable",
      "rev-parse refs/remotes/origin/stable",
      `show ${STABLE}:package.json`,
    ]);
    expect(git.calls[4].inherit).toBe(true);
    expect(out.lines).toEqual([]);
  });

  test("a clone of every branch, with all of its history, fetches the stable branch as it is", () => {
    const git = gitScript(
      onReleaseForStable("18.2.1", [
        [
          "config --get-all remote.origin.fetch",
          answer("+refs/heads/*:refs/remotes/origin/*\n"),
        ],
        ["rev-parse --is-shallow-repository", answer("false\n")],
      ]),
    );

    planCheckout({
      cwd: "/x",
      log: () => {},
      runGit: git.runGit,
      localVersion: "18.1.0",
      channelBranch: "stable",
    });

    expect(git.commands()).not.toContain(
      "remote set-branches --add origin stable",
    );
    expect(git.commands()).toContain(
      "fetch origin +refs/heads/stable:refs/remotes/origin/stable",
    );
  });

  test("on the stable branch, APP_TAG=release: back to the release branch", () => {
    const git = gitScript([
      ["symbolic-ref", answer("stable\n")],
      ["rev-parse --abbrev-ref", answer("origin/stable\n")],
      ["rev-parse refs/remotes/origin/release", answer(`${LATEST}\n`)],
      [`show ${LATEST}:package.json`, answer('{"version":"18.4.0"}')],
    ]);
    const plan = planCheckout({
      cwd: "/x",
      log: () => {},
      runGit: git.runGit,
      localVersion: "18.2.1",
      channelBranch: "release",
    });

    expect(plan).toEqual({
      kind: "branch",
      branch: "release",
      upstream: "origin/release",
      switchFrom: "stable",
      target: "18.4.0",
      move: LATEST,
    });
    expect(git.commands()).toContain(
      "fetch origin +refs/heads/release:refs/remotes/origin/release",
    );
  });

  test("on the channel's own branch, or a branch of one's own: the branch it is on is pulled, as before", () => {
    for (const [branch, channelBranch] of [
      ["release", "release"],
      ["my-changes", "stable"],
    ]) {
      const git = gitScript(
        behindUpstream("18.3.0", [
          ["symbolic-ref", answer(`${branch}\n`)],
          ["rev-parse --abbrev-ref", answer(`origin/${branch}\n`)],
        ]),
      );
      const plan = planCheckout({
        cwd: "/x",
        log: () => {},
        runGit: git.runGit,
        localVersion: "18.2.1",
        channelBranch: channelBranch,
      });

      expect(plan).toEqual({
        kind: "branch",
        branch: branch,
        upstream: `origin/${branch}`,
        target: "18.3.0",
        move: LATEST,
      });
      expect(git.commands()).toContain("fetch");
    }
  });

  test("a fetch of the channel's branch that fails stops the update before anything moves", () => {
    const git = gitScript(
      onReleaseForStable("18.2.1", [["fetch --depth=1 origin", failure(128)]]),
    );
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: git.runGit,
        localVersion: "18.1.0",
        channelBranch: "stable",
      }),
    ).toEqual({ stopped: true });
    // git's own words say which: no such branch yet, or no way to the remote.
    expect(out.lines).toEqual([
      "  ✗ git fetch could not get origin/stable, the branch of the stable channel APP_TAG names, so nothing was updated or restarted. git says why above. When it found no such branch, the stable channel has no release yet: set APP_TAG back to what it was until it has one. Once git can get it, run npm run update again.",
    ]);
    // A branch the remote may not have stays out of what git fetches.
    expect(git.commands()).not.toContain(
      "remote set-branches --add origin stable",
    );
  });

  test("a fetch of the channel's branch with no way to GitHub says so, and how to update from a bundle, not that the channel has no release yet (#12978)", () => {
    const git = gitScript(
      onReleaseForStable("18.2.1", [
        [
          "fetch --depth=1 origin",
          {
            status: 128,
            stdout: "",
            stderr:
              "fatal: unable to access 'https://github.com/OneUptime/oneuptime.git/': Could not resolve host: github.com\n",
          },
        ],
        [
          "remote get-url origin",
          answer("https://github.com/OneUptime/oneuptime.git\n"),
        ],
      ]),
    );
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: git.runGit,
        localVersion: "18.1.0",
        channelBranch: "stable",
      }),
    ).toEqual({ stopped: true });
    expect(out.lines).toEqual([
      "  ✗ git fetch could not reach GitHub (github.com), so nothing was updated or restarted: this server has no route to it, or not now. To update a server without internet access, bring the release across in a bundle: on a machine that reaches GitHub and Docker Hub, run bash air-gap.sh save --compose --version <version>, carry the folder it writes here, then run ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update. https://oneuptime.com/docs/installation/air-gapped#docker-compose",
    ]);
    // git's own words still reach the terminal, once git is done.
    expect(
      git.calls.find((call) => {
        return call.command.startsWith("fetch --depth=1 origin");
      }),
    ).toEqual({
      command:
        "fetch --depth=1 origin +refs/heads/stable:refs/remotes/origin/stable",
      inherit: true,
    });
  });

  test("at a fixed commit, APP_TAG=stable: how to follow the stable channel is said", () => {
    const git = gitScript([["symbolic-ref", failure()]]);
    const out = logger();

    planCheckout({
      cwd: "/x",
      log: out.log,
      runGit: git.runGit,
      localVersion: "18.2.1",
      channelBranch: "stable",
    });

    expect(out.lines[0]).toContain(
      "to follow the stable channel, check out the stable branch (git checkout stable)",
    );
  });

  test("at a fixed commit in a clone with no stable branch yet, APP_TAG=stable: the release branch is the way there", () => {
    const git = gitScript([
      ["symbolic-ref", failure()],
      ["rev-parse --verify --quiet refs/heads/stable", failure()],
    ]);
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: git.runGit,
        localVersion: "18.2.1",
        channelBranch: "stable",
      }),
    ).toEqual({ kind: "detached", target: "18.2.1", move: null });
    expect(out.lines[0]).toContain(
      "to follow the stable channel, check out the release branch (git checkout release) and run npm run update again, which moves it to the stable branch.",
    );
    expect(git.commands()).not.toContain("fetch");
  });

  test("on a branch of its own, APP_TAG=stable: the branch to check out is one this clone has", () => {
    const own = [
      ["symbolic-ref", answer("my-changes\n")],
      ["rev-parse --abbrev-ref", failure(128)],
    ];
    const withStable = gitScript(own);
    const withoutStable = gitScript(
      own.concat([["rev-parse --verify --quiet refs/heads/stable", failure()]]),
    );
    const first = logger();
    const second = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: first.log,
        runGit: withStable.runGit,
        channelBranch: "stable",
      }),
    ).toEqual({ stopped: true });
    expect(first.lines[0]).toContain(
      "Check out the stable branch (git checkout stable), then run npm run update again.",
    );

    expect(
      planCheckout({
        cwd: "/x",
        log: second.log,
        runGit: withoutStable.runGit,
        channelBranch: "stable",
      }),
    ).toEqual({ stopped: true });
    expect(second.lines[0]).toContain(
      "Check out the release branch (git checkout release), then run npm run update again, which moves it to the stable branch.",
    );
  });

  test("then the checkout moves to the channel's branch, which follows the remote's", () => {
    const git = gitScript([]);
    const out = logger();

    expect(
      moveCheckout(
        {
          kind: "branch",
          branch: "stable",
          upstream: "origin/stable",
          switchFrom: "release",
          move: STABLE,
        },
        { cwd: "/x", log: out.log, runGit: git.runGit },
      ),
    ).toBe(true);
    expect(git.calls).toEqual([
      {
        command: "checkout --quiet -B stable --track origin/stable",
        inherit: true,
      },
    ]);
    expect(out.lines).toEqual([
      "  ✓ Moved this checkout from the release branch to stable, which npm run update follows from now on.",
    ]);
  });

  test("a move git refuses (files changed by hand) stops the update, saying why", () => {
    const git = gitScript([["checkout", failure(1)]]);
    const out = logger();

    expect(
      moveCheckout(
        {
          kind: "branch",
          branch: "stable",
          upstream: "origin/stable",
          switchFrom: "release",
          move: STABLE,
        },
        { cwd: "/x", log: out.log, runGit: git.runGit },
      ),
    ).toBe(false);
    expect(out.lines).toEqual([
      "  ✗ git checkout could not move this checkout to the stable branch, so nothing was updated or restarted. Files changed in this folder by hand are the usual reason (git status shows them): put them in docker-compose.override.yml or config.env instead, then run npm run update again.",
    ]);
  });

  test("a clone of one commit on the stable branch, at its own release: a newer release moves it, though git cannot see the history in between", () => {
    // What a commit made here has not: a release's tag.
    const rules = (tags) => {
      return [
        ["symbolic-ref", answer("stable\n")],
        ["rev-parse --abbrev-ref", answer("origin/stable\n")],
        ["rev-parse HEAD", answer(`${HEAD}\n`)],
        ["rev-parse @{u}", answer(`${LATEST}\n`)],
        [`merge-base --is-ancestor ${LATEST} HEAD`, failure()],
        [`merge-base --is-ancestor HEAD ${LATEST}`, failure()],
        ["rev-parse --is-shallow-repository", answer("true\n")],
        ["merge-base --is-ancestor HEAD @{u}", failure()],
        ["rev-parse --verify --quiet HEAD^", answer(`${"e".repeat(40)}\n`)],
        ["tag --points-at HEAD", answer(tags)],
        [`show ${LATEST}:package.json`, answer('{"version":"18.4.0"}')],
      ];
    };
    const git = gitScript(rules("18.2.1\n"));
    const out = logger();
    const plan = planCheckout({
      cwd: "/x",
      log: out.log,
      runGit: git.runGit,
      localVersion: "18.2.1",
      channelBranch: "stable",
    });

    expect(plan).toEqual({
      kind: "branch",
      branch: "stable",
      upstream: "origin/stable",
      target: "18.4.0",
      move: LATEST,
      byReset: true,
    });
    expect(out.lines).toEqual([]);

    // git reset --keep: what was changed by hand stays, or git refuses.
    const moving = gitScript([]);

    expect(
      moveCheckout(plan, { cwd: "/x", log: out.log, runGit: moving.runGit }),
    ).toBe(true);
    expect(moving.calls).toEqual([
      { command: "update-index -q --refresh", inherit: false },
      { command: `reset --keep --quiet ${LATEST}`, inherit: true },
    ]);
    expect(out.lines).toEqual(["  ✓ Pulled the latest stable."]);

    // A commit made here is no release's: the update stops, as it did.
    const own = gitScript(rules("my-own-tag\n"));
    const stopped = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: stopped.log,
        runGit: own.runGit,
        localVersion: "18.2.1",
        channelBranch: "stable",
      }),
    ).toEqual({ stopped: true });
    expect(stopped.lines[0]).toContain(
      "  ✗ git pull could not bring stable up to date",
    );
  });

  test("run: a stable release older than the one that runs is a rollback, which APP_TAG=stable never starts", () => {
    return inWorkspace("18.4.0", "APP_TAG=stable\n", async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.4.0",
        rules: onReleaseForStable("18.2.1"),
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([
        `  ✗ APP_TAG in config.env is stable, whose newest release, 18.2.1 on the stable branch, is older than 18.4.0, which runs here. Going back to it would be a rollback, so nothing was updated or restarted, and the checkout is where it was. To stay on 18.4.0 until the stable channel passes it, set APP_TAG to it (${PIN} 18.4.0), then back to stable once it has. To go back to 18.2.1 anyway: ONEUPTIME_UPDATE_TO=18.2.1 npm run update`,
      ]);
      expect(moved(result.git)).toEqual([]);
      expect(result.backups).toEqual([]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        "APP_TAG=stable\n",
      );
    });
  });

  test("run: with nothing running, the checkout's own release is the one not to go back from", () => {
    return inWorkspace(
      "18.4.0",
      "APP_TAG=enterprise-stable\n",
      async (directory) => {
        const result = await runUpdate(directory, {
          running: null,
          rules: onReleaseForStable("18.2.1"),
        });

        expect(result.code).toBe(1);
        expect(result.out.text()).toContain(
          `is older than 18.4.0, this checkout's release. Going back to it would be a rollback, so nothing was updated or restarted, and the checkout is where it was. To stay on 18.4.0 until the stable channel passes it, set APP_TAG to it (${PIN} enterprise-18.4.0), then back to enterprise-stable once it has.`,
        );
        expect(moved(result.git)).toEqual([]);
      },
    );
  });

  test("run: a stable release newer than the one that runs moves the checkout to the stable branch, and APP_TAG stays stable", () => {
    return inWorkspace("18.4.0", "APP_TAG=stable\n", async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.1.0",
        rules: onReleaseForStable("18.2.1"),
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      expect(moved(result.git)).toEqual([
        "checkout --quiet -B stable --track origin/stable",
      ]);
      expect(result.out.text()).toContain(
        "  ✓ Moved this checkout from the release branch to stable, which npm run update follows from now on.",
      );
      expect(
        readSettings(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).get("APP_TAG"),
      ).toBe("stable");
    });
  });

  test("a blocked update's last step goes back to the stable branch, on the channel's tag", () => {
    for (const [tagPrefix, tag] of [
      ["", "stable"],
      ["enterprise-", "enterprise-stable"],
    ]) {
      const steps = upgradeSteps({
        currentMajor: 16,
        targetMajor: 18,
        targetVersion: "18.2.1",
        newestRelease: () => {
          return "17.3.0";
        },
        understandsUpdateTo: () => {
          return false;
        },
        branch: "stable",
        tagPrefix: tagPrefix,
      });

      expect(steps[steps.length - 1].command).toBe(
        `git checkout stable && ${PIN} ${tag} && npm run update`,
      );
      expect(describeUpgradeSteps(steps, true).slice(-2)[0]).toContain(
        "OneUptime 18.2.1, back on the stable branch.",
      );
    }
  });
});

/*
 * #12885: breaking changes ship in minor releases too (RELEASING.md). Before
 * it backs anything up, pulls an image or moves the checkout, npm run
 * update prints the breaking changes between the release that runs and the
 * one it updates to, with the titles their notes give them, from the list
 * that release ships - read with git, so no route to GitHub is needed - and
 * at a terminal asks whether to go on.
 */
describe("the breaking changes in between (#12885)", () => {
  // The list 18.4.0 ships.
  const LEDGER = formatLedger({
    through: "18.4.0",
    releases: [
      {
        version: "18.4.0",
        breakingChanges: [
          "Retention: A self-hosted server deletes notification logs after 30 days and run logs after 90 days, unless its admin keeps them longer (48cce9c)",
          "Deploy: On a server under 16 GB, npm start sizes each service's memory limit (#12131) (18022d3)",
        ],
      },
      {
        version: "18.1.0",
        breakingChanges: [
          "Docker Compose: The ingress listens on 127.0.0.1 unless ONEUPTIME_HTTP_HOST says otherwise (#12207)",
        ],
      },
      {
        version: "17.3.0",
        breakingChanges: ["RUM: Not between 18.0.0 and 18.4.0 (#11000)"],
      },
    ],
  });

  // The release branch, moved on to 18.4.0, which ships LEDGER.
  const toRelease = (ledger) => {
    return behindUpstream(
      "18.4.0",
      ledger === null
        ? []
        : [[`show ${LATEST}:${LEDGER_PATH}`, answer(ledger || LEDGER)]],
    );
  };

  const LISTED = [
    "  ! 3 breaking changes between 18.0.0 and 18.4.0. Each title says what to do:",
    "    18.4.0",
    "      - Retention: A self-hosted server deletes notification logs after 30 days and run logs after 90 days, unless its admin keeps them longer (48cce9c)",
    "      - Deploy: On a server under 16 GB, npm start sizes each service's memory limit (#12131) (18022d3)",
    "    18.1.0",
    "      - Docker Compose: The ingress listens on 127.0.0.1 unless ONEUPTIME_HTTP_HOST says otherwise (#12207)",
    `    Each release's notes say more: ${RELEASES_URL}`,
  ];

  test("prints each one, from the release it updates to, before the backup, the pull or the images", () => {
    return inWorkspace("18.0.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.0.0",
        rules: toRelease(),
      });
      const lines = result.out.lines;
      const first = lines.indexOf(LISTED[0]);

      expect(result.code).toBe(0);
      expect(lines.slice(first, first + LISTED.length)).toEqual(LISTED);
      // Read from git, before the checkout moves.
      expect(result.git.commands()).toContain(`show ${LATEST}:${LEDGER_PATH}`);
      expect(
        result.git.commands().indexOf(`show ${LATEST}:${LEDGER_PATH}`),
      ).toBeLessThan(
        result.git.commands().indexOf(`merge --ff-only --quiet ${LATEST}`),
      );
      // Then the backup's reminder and the pull.
      expect(
        lines.findIndex((line) => {
          return line.includes("Reminder: back up PostgreSQL");
        }),
      ).toBeGreaterThan(first);
      expect(lines.indexOf("  ✓ Pulled the latest release.")).toBeGreaterThan(
        first,
      );
    });
  });

  test("at a terminal, n stops the update before anything is backed up, pulled or moved", () => {
    return inWorkspace("18.0.0", undefined, async (directory) => {
      const asked = [];
      const result = await runUpdate(directory, {
        running: "18.0.0",
        rules: toRelease(),
        isInteractive: true,
        prompt: (question) => {
          asked.push(question);
          return "n";
        },
      });

      expect(result.code).toBe(1);
      expect(asked).toEqual(["Go on with the update? [Y/n]: "]);
      expect(result.out.lines.slice(-1)).toEqual([
        "  ✗ Update stopped before anything was backed up, pulled or restarted, and the checkout is where it was. Once the breaking changes are taken care of, run npm run update again.",
      ]);
      expect(result.backups).toEqual([]);
      expect(moved(result.git)).toEqual([]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        "HOST=oneuptime.example.com\n",
      );
    });
  });

  test("at a terminal, Enter goes on, to the backup's own question", () => {
    return inWorkspace("18.0.0", undefined, async (directory) => {
      const asked = [];
      const result = await runUpdate(directory, {
        running: "18.0.0",
        rules: toRelease(),
        isInteractive: true,
        prompt: (question) => {
          asked.push(question);
          return "";
        },
      });

      expect(result.code).toBe(0);
      expect(asked[0]).toBe("Go on with the update? [Y/n]: ");
      expect(asked[1]).toContain(
        "Back up PostgreSQL before pulling new images?",
      );
      expect(moved(result.git)).toEqual([`merge --ff-only --quiet ${LATEST}`]);
    });
  });

  test("none in between: nothing is said, and nothing is asked", () => {
    return inWorkspace("18.1.0", undefined, async (directory) => {
      const asked = [];
      const result = await runUpdate(directory, {
        running: "18.1.0",
        rules: toRelease(
          formatLedger({
            through: "18.4.0",
            releases: [{ version: "18.1.0", breakingChanges: ["Not above"] }],
          }),
        ),
        isInteractive: true,
        prompt: (question) => {
          asked.push(question);
          return "n";
        },
      });

      expect(result.out.text()).not.toContain("breaking change");
      expect(asked).toEqual([
        expect.stringContaining(
          "Back up PostgreSQL before pulling new images?",
        ),
      ]);
    });
  });

  test("a release from before the list: says to read each release's notes, and goes on", () => {
    return inWorkspace("18.0.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.0.0",
        rules: toRelease(null),
      });

      expect(result.code).toBe(0);
      expect(result.out.lines).toContain(
        `  ! 18.4.0 ships no list of the breaking changes since 18.0.0, so read each release's notes before you go on: ${RELEASES_URL}`,
      );
    });
  });

  test("a list that stops before the release says where", () => {
    return inWorkspace("18.0.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.0.0",
        rules: toRelease(
          formatLedger({
            through: "18.3.0",
            releases: [{ version: "18.1.0", breakingChanges: ["SSO: One"] }],
          }),
        ),
      });

      expect(result.out.lines).toContain(
        `  ! The list of breaking changes that 18.4.0 ships stops at 18.3.0: read the notes of the releases after it before you go on: ${RELEASES_URL}`,
      );
    });
  });

  test("a checkout git pull already moved: the list in its own files", () => {
    return inWorkspace("18.4.0", undefined, async (directory) => {
      fs.mkdirSync(path.dirname(path.join(directory, LEDGER_PATH)), {
        recursive: true,
      });
      fs.writeFileSync(path.join(directory, LEDGER_PATH), LEDGER);

      const result = await runUpdate(directory, {
        running: "18.0.0",
        rules: upToDate(),
      });

      expect(result.code).toBe(0);
      expect(result.out.lines).toContain(LISTED[0]);
    });
  });

  test("the same release, or going back: nothing to say of them", () => {
    return inWorkspace("18.4.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.4.0",
        rules: upToDate(),
      });

      expect(result.out.text()).not.toContain("breaking change");
      expect(result.git.commands().join("\n")).not.toContain(LEDGER_PATH);
    });
  });

  /*
   * npm run upgrade runs these checks first and passes its command
   * (Upgrade.js): "n" stops the upgrade, and says to run npm run upgrade
   * again, not npm run update, which skips the upgrade's own steps (#13098).
   */
  test("for npm run upgrade, n stops the upgrade and names npm run upgrade to run again", () => {
    return inWorkspace("18.0.0", undefined, async (directory) => {
      const asked = [];
      const result = await runUpdate(directory, {
        running: "18.0.0",
        rules: toRelease(),
        heading: false,
        command: "npm run upgrade",
        isInteractive: true,
        prompt: (question) => {
          asked.push(question);
          return "n";
        },
      });

      expect(result.code).toBe(1);
      expect(asked).toEqual(["Go on with the upgrade? [Y/n]: "]);
      expect(result.out.lines.slice(-1)).toEqual([
        "  ✗ Upgrade stopped before anything was backed up, pulled or restarted, and the checkout is where it was. Once the breaking changes are taken care of, run npm run upgrade again.",
      ]);
      expect(result.out.text()).not.toContain("npm run update");
      expect(result.backups).toEqual([]);
      expect(moved(result.git)).toEqual([]);
    });
  });
});

/*
 * npm run upgrade runs npm run update's steps first (Upgrade.js, #12894).
 * What they say to run again names npm run upgrade: told to run npm run
 * update, the person skipped the upgrade's checks of OneUptime Health, its
 * migrations while the old release serves, and its comparison afterwards
 * (#13098). npm run update's own words are as they were.
 */
describe("what npm run upgrade is told to run again (#13098)", () => {
  const UPGRADE = "npm run upgrade";

  test.each([
    [
      "a fetch that fails",
      { rules: behindUpstream("18.3.0", [["fetch", failure(128)]]) },
      "  ✗ git fetch could not get origin/release, so nothing was updated or restarted. git says why above; once it can reach it, run npm run upgrade again.",
    ],
    [
      "files changed by hand",
      {
        rules: behindUpstream("18.3.0", [
          [`merge-base --is-ancestor HEAD ${LATEST}`, failure()],
        ]),
      },
      "  ✗ git pull could not bring release up to date, so nothing was updated or restarted. Files changed in this folder by hand are the usual reason (git status shows them): put them in docker-compose.override.yml or config.env instead, then run npm run upgrade again.",
    ],
    [
      "a branch that follows no remote branch",
      {
        rules: [
          ["symbolic-ref", answer("my-changes\n")],
          ["rev-parse --abbrev-ref", failure(128)],
        ],
      },
      "  ✗ my-changes follows no branch of a remote, so npm run upgrade cannot tell which release to update to, and nothing was updated or restarted. Check out the release branch (git checkout release), then run npm run upgrade again.",
    ],
    [
      "a backup that fails",
      {
        rules: behindUpstream("18.3.0"),
        env: { ONEUPTIME_RUN_BACKUP: "true" },
        backupFails: true,
      },
      "  ✗ Pre-update backup failed, so nothing new was pulled or started. Fix the backup error first, or re-run with ONEUPTIME_SKIP_BACKUP=true npm run upgrade.",
    ],
  ])("%s", (_case, given, said) => {
    return inWorkspace("18.0.0", undefined, async (directory) => {
      const asUpgrade = await runUpdate(
        directory,
        Object.assign({ running: "18.0.0", command: UPGRADE }, given),
      );

      expect(asUpgrade.code).toBe(1);
      expect(asUpgrade.out.lines).toContain(said);
      expect(asUpgrade.out.text()).not.toContain("npm run update");

      // npm run update's own run says npm run update, as before.
      const asUpdate = await runUpdate(
        directory,
        Object.assign({ running: "18.0.0" }, given),
      );

      expect(asUpdate.out.lines).toContain(
        said.split(UPGRADE).join("npm run update"),
      );
    });
  });

  test("a disk with no room for the new images names it", () => {
    return inWorkspace("18.0.0", undefined, async (directory) => {
      const said = [];
      const result = await runUpdate(directory, {
        running: "18.0.0",
        rules: behindUpstream("18.3.0"),
        command: UPGRADE,
        checkBeforeUpdate: (options) => {
          said.push(options.command);
          return false;
        },
      });

      expect(result.code).toBe(1);
      expect(said).toEqual([UPGRADE]);
    });
  });

  /*
   * The major-version guard's steps each run with another release's files:
   * npm run upgrade where those files have it - this checkout's, which runs
   * it now, or a release's whose package.json does - and npm run update,
   * which every release has, elsewhere.
   */
  test("across major versions: each step runs npm run upgrade where its release has it, npm run update where not", () => {
    return inWorkspace("18.3.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "14.0.108",
        command: UPGRADE,
        rules: upToDate([
          [
            "show 18.3.0:package.json",
            answer(
              JSON.stringify({
                version: "18.3.0",
                scripts: { upgrade: "node ./Scripts/Install/Upgrade.js" },
              }),
            ),
          ],
          [
            "show 17.3.0:package.json",
            answer(
              JSON.stringify({
                version: "17.3.0",
                scripts: { update: "node ./Scripts/Install/Update.js" },
              }),
            ),
          ],
        ]),
      });

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-9)).toEqual([
        `    1. OneUptime 15.0.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-14-15`,
        `       git checkout 15.0.0 && ${PIN} 15.0.0 && npm run update`,
        `    2. OneUptime 16.0.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-15-16`,
        `       git checkout 16.0.0 && ${PIN} 16.0.0 && npm run update`,
        `    3. OneUptime 17.3.0. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-16-17`,
        `       git checkout 17.3.0 && ${PIN} 17.3.0 && npm run update`,
        `    4. OneUptime 18.3.0, back on the release branch. Its notes: ${UPGRADING_DOCS_URL}#upgrading-from-oneuptime-17-18`,
        `       git checkout release && ${PIN} release && npm run upgrade`,
        "    To skip them anyway, with a backup you have checked: ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade",
      ]);
    });
  });

  test("the short steps: the first runs in this checkout, which has npm run upgrade; each next one with the files the step before left", () => {
    const steps = upgradeSteps({
      currentMajor: 15,
      targetMajor: 18,
      targetVersion: "18.3.0",
      newestRelease: (major) => {
        return `${major}.2.0`;
      },
      understandsUpdateTo: () => {
        return true;
      },
      branch: null,
      tagPrefix: "",
      command: UPGRADE,
      hasCommand: (version) => {
        return version === "17.2.0";
      },
    });

    expect(
      steps.map((step) => {
        return step.command;
      }),
    ).toEqual([
      "ONEUPTIME_UPDATE_TO=16.2.0 npm run upgrade",
      "ONEUPTIME_UPDATE_TO=17.2.0 npm run update",
      "ONEUPTIME_UPDATE_TO=18.3.0 npm run upgrade",
    ]);
  });

  test("a folder that is no git checkout runs npm run upgrade in each release that has it", () => {
    expect(
      describeUpgradeSteps([{ major: 15 }, { major: 16 }], false, UPGRADE),
    ).toEqual([
      `    This folder is not a git checkout, so for 15 and 16 in turn: put that release's files here, set APP_TAG in config.env to it, read its notes (${UPGRADING_DOCS_URL}) and run npm run upgrade (npm run update in a release that has no npm run upgrade).`,
    ]);
  });
});

/*
 * The pull (PullImages.js, #13109). npm run update's chain ran it after
 * Update.js, and a pull that failed ended the update with Docker's words
 * alone, though the checkout and config.env were the new release's by then
 * and the old release still ran. Update.js runs it now, last, says where
 * things stand when it fails, and runs npm start's checks of what it needs
 * before anything changes.
 */
describe("the pull, and what one that fails leaves (#13109)", () => {
  const PULL = "sh ./Scripts/Install/WithConfig.sh docker compose pull";
  const DAEMON_PROXY = "docker info --format {{.HTTPProxy}}|{{.HTTPSProxy}}";
  const PROXY = "http://proxy.corp.example:3128";
  const PROXY_DOCS =
    "https://oneuptime.com/docs/installation/docker-compose#behind-an-outbound-proxy";

  // docker info as a Docker daemon answers it: with `proxies` ("|" for none), or, given null, not at all.
  const dockerAnswering = (proxies, asked) => {
    return (command, args, options) => {
      asked.push({
        line: [command].concat(args).join(" "),
        cwd: options.cwd,
        env: options.env,
      });

      return proxies === null
        ? {
            status: 1,
            stdout: "",
            stderr:
              "Cannot connect to the Docker daemon at unix:///var/run/docker.sock.",
          }
        : { status: 0, stdout: `${proxies}\n`, stderr: "" };
    };
  };

  test("one that works comes last, through WithConfig.sh in this folder, and adds nothing to what the update says", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      // Once git and config.env are done, in the shell's environment, as the chain ran it.
      expect(result.pulls).toEqual([
        {
          at: result.git.calls.length,
          line: PULL,
          cwd: directory,
          env: { ONEUPTIME_SKIP_BACKUP: "true" },
        },
      ]);
      expect(moved(result.git)).toEqual([`merge --ff-only --quiet ${LATEST}`]);
      expect(result.out.lines.slice(-3)).toEqual([
        "  ✓ Pulled the latest release.",
        ADDED_SETTINGS,
        BACKUP_KEPT,
      ]);
    });
  });

  test("one that fails says the release that ran still runs, the checkout and config.env are the new one's, and to run npm run update again", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
        pullFails: true,
      });

      expect(result.code).toBe(1);
      expect(result.pulls).toHaveLength(1);
      expect(result.out.lines.slice(-4)).toEqual([
        "  ✓ Pulled the latest release.",
        ADDED_SETTINGS,
        BACKUP_KEPT,
        "  ✗ 18.3.0's images could not be pulled, so OneUptime 18.2.1 still runs as it was; this checkout and config.env are 18.3.0's now. Once Docker can pull them (it says why above), run npm run update again.",
      ]);
      // As it says: config.env has the new settings, and npm start will know which release ran.
      expect(
        readSettings(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).has("ONEUPTIME_HTTP_PORT"),
      ).toBe(true);
      expect(
        fs.readFileSync(
          path.join(directory, ".oneuptime", "running-version"),
          "utf8",
        ),
      ).toBe("18.2.1\n");
    });
  });

  test.each([
    [
      "with nothing running: nothing was started",
      { running: null, rules: behindUpstream("18.3.0") },
      "18.2.1",
      "  ✗ 18.3.0's images could not be pulled, so nothing was started or restarted; this checkout and config.env are 18.3.0's now. Once Docker can pull them (it says why above), run npm run update again.",
    ],
    [
      "with the release that runs already the newest: nothing else moved",
      { running: "18.2.1" },
      "18.2.1",
      "  ✗ 18.2.1's images could not be pulled, so OneUptime 18.2.1 still runs as it was. Once Docker can pull them (it says why above), run npm run update again.",
    ],
    [
      "in a folder that is no git checkout: its files",
      {
        running: "18.2.1",
        rules: [["rev-parse --is-inside-work-tree", failure(128)]],
      },
      "18.3.0",
      "  ✗ 18.3.0's images could not be pulled, so OneUptime 18.2.1 still runs as it was; the files in this folder and config.env are 18.3.0's now. Once Docker can pull them (it says why above), run npm run update again.",
    ],
  ])("one that fails %s", (_case, given, version, said) => {
    return inWorkspace(version, undefined, async (directory) => {
      const result = await runUpdate(
        directory,
        Object.assign(
          { env: { ONEUPTIME_SKIP_BACKUP: "true" }, pullFails: true },
          given,
        ),
      );

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([said]);
    });
  });

  test("npm run upgrade's own run checks what the pull needs, and leaves the pull to it", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const asked = [];
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        env: { ONEUPTIME_SKIP_BACKUP: "true", HTTPS_PROXY: PROXY },
        command: "npm run upgrade",
        pull: false,
        runCommand: dockerAnswering("|", asked),
      });

      expect(result.code).toBe(0);
      expect(result.pulls).toEqual([]);
      expect(asked.map((call) => call.line)).toEqual([DAEMON_PROXY]);
      expect(result.out.text()).toContain(
        "restart Docker, then run npm run upgrade again.",
      );
    });
  });

  test("a disk the backup has left no room on: nothing is pulled, and where that leaves things is said (#20761)", () => {
    return inWorkspace("18.2.1", undefined, async (directory) => {
      const looks = [];
      const result = await runUpdate(directory, {
        running: "18.2.1",
        rules: behindUpstream("18.3.0"),
        argv: ["--run-backup"],
        hasRoomToPull: ({ command, stands }) => {
          looks.push({ command: command, stands: stands });
          return false;
        },
      });

      expect(result.code).toBe(1);
      expect(result.backups).toHaveLength(1);
      expect(result.pulls).toEqual([]);
      expect(looks).toEqual([
        {
          command: "npm run update",
          stands:
            "OneUptime 18.2.1 still runs as it was; this checkout and config.env are 18.3.0's now.",
        },
      ]);
    });
  });

  describe("what it needs, checked before anything changes", () => {
    test("a proxy the Docker daemon lacks is said before the backup and the checkout's move, naming npm run update, and the update goes on", () => {
      return inWorkspace("18.2.1", undefined, async (directory) => {
        const events = [];
        const asked = [];
        const daemon = dockerAnswering("|", asked);
        const result = await runUpdate(directory, {
          running: "18.2.1",
          rules: behindUpstream("18.3.0", [
            [
              `merge --ff-only --quiet ${LATEST}`,
              () => {
                events.push("merge");
                return answer("");
              },
            ],
          ]),
          argv: ["--run-backup"],
          onBackup: () => {
            events.push("backup");
          },
          env: { HTTPS_PROXY: PROXY },
          runCommand: (command, args, options) => {
            events.push("docker info");
            return daemon(command, args, options);
          },
        });

        expect(result.code).toBe(0);
        expect(events).toEqual(["docker info", "backup", "merge"]);
        expect(result.pulls).toHaveLength(1);
        // Docker as the pull reaches it: in this folder, with config.env's settings.
        expect(asked).toEqual([
          {
            line: DAEMON_PROXY,
            cwd: directory,
            env: expect.objectContaining({
              HTTPS_PROXY: PROXY,
              HOST: "oneuptime.example.com",
            }),
          },
        ]);
        expect(result.out.lines.slice(0, 3)).toEqual([
          "Updating OneUptime:",
          "  ✓ Updating OneUptime 18.2.1 to 18.3.0.",
          `  ! This server sends through a proxy (proxy.corp.example:3128), but the Docker daemon has none (docker info), and it is the daemon that pulls OneUptime's images: the pulls will time out. Give the daemon your proxy (sudo systemctl edit docker, as ${PROXY_DOCS} shows), restart Docker, then run npm run update again. If Docker reaches its registry another way, such as a registry mirror, ignore this.`,
        ]);
      });
    });

    test("a Docker that does not answer docker info is said, and never taken for a daemon with the proxy", () => {
      return inWorkspace("18.2.1", undefined, async (directory) => {
        const asked = [];
        const result = await runUpdate(directory, {
          running: "18.2.1",
          rules: behindUpstream("18.3.0"),
          env: { ONEUPTIME_SKIP_BACKUP: "true", HTTPS_PROXY: PROXY },
          runCommand: dockerAnswering(null, asked),
        });

        expect(result.code).toBe(0);
        expect(result.out.lines).toContain(
          `  ! Could not read the Docker daemon's proxy (docker info). If pulling OneUptime's images times out, give the daemon your proxy as ${PROXY_DOCS} shows, restart Docker, then run npm run update again.`,
        );
      });
    });

    test("with no proxy, Docker is not asked, and nothing is said", () => {
      return inWorkspace("18.2.1", undefined, async (directory) => {
        const asked = [];
        const result = await runUpdate(directory, {
          running: "18.2.1",
          rules: behindUpstream("18.3.0"),
          env: { ONEUPTIME_SKIP_BACKUP: "true" },
          runCommand: dockerAnswering("|", asked),
        });

        expect(result.code).toBe(0);
        expect(asked).toEqual([]);
        expect(result.out.text()).not.toContain("docker info");
        expect(result.out.text()).not.toContain("Docker daemon");
        expect(result.pulls).toHaveLength(1);
      });
    });

    test("an IMAGE_REGISTRY Docker Compose refuses stops the update before the backup, the checkout or config.env change, with the fix", () => {
      return inWorkspace(
        "18.2.1",
        "HOST=oneuptime.example.com\nIMAGE_REGISTRY=https://registry.example.com/\n",
        async (directory) => {
          const before = fs.readFileSync(
            path.join(directory, "config.env"),
            "utf8",
          );
          const result = await runUpdate(directory, {
            running: "18.2.1",
            rules: behindUpstream("18.3.0"),
            argv: ["--run-backup"],
          });

          expect(result.code).toBe(1);
          expect(result.out.lines.slice(-2)).toEqual([
            "  ✗ IMAGE_REGISTRY in config.env is https://registry.example.com/. Write the registry alone, without https://, as images name it: IMAGE_REGISTRY=registry.example.com. https://oneuptime.com/docs/installation/air-gapped#use-your-own-registry",
            "    Nothing was updated or restarted, and the checkout is where it was. Fix what is marked ✗, then run npm run update again. To run it without these checks: ONEUPTIME_SKIP_PREFLIGHT=true npm run update",
          ]);
          expect(result.backups).toEqual([]);
          expect(moved(result.git)).toEqual([]);
          expect(result.pulls).toEqual([]);
          expect(
            fs.readFileSync(path.join(directory, "config.env"), "utf8"),
          ).toBe(before);
          expect(backupsIn(directory)).toEqual([]);
        },
      );
    });

    test.each([
      ["for this update", { ONEUPTIME_SKIP_PREFLIGHT: "true" }, ""],
      // As npm start reads it: "on" too.
      ["in config.env", {}, "ONEUPTIME_SKIP_PREFLIGHT=on\n"],
    ])(
      "ONEUPTIME_SKIP_PREFLIGHT %s skips them, as it skips npm start's",
      (_case, env, setting) => {
        return inWorkspace(
          "18.2.1",
          `HOST=oneuptime.example.com\nIMAGE_REGISTRY=https://registry.example.com/\n${setting}`,
          async (directory) => {
            const asked = [];
            const result = await runUpdate(directory, {
              running: "18.2.1",
              rules: behindUpstream("18.3.0"),
              env: Object.assign(
                { ONEUPTIME_SKIP_BACKUP: "true", HTTPS_PROXY: PROXY },
                env,
              ),
              runCommand: dockerAnswering("|", asked),
            });

            expect(result.code).toBe(0);
            expect(asked).toEqual([]);
            expect(result.out.text()).not.toContain("IMAGE_REGISTRY");
            expect(result.pulls).toHaveLength(1);
          },
        );
      },
    );
  });
});

describe("merging config.env", () => {
  test("adds what config.example.env gained, with its defaults, and keeps the operator's values", () => {
    return inWorkspace(
      "18.3.0",
      "HOST=oneuptime.example.com\nDATABASE_PASSWORD=mine\n",
      (directory) => {
        const out = logger();

        expect(mergeConfig({ cwd: directory, log: out.log })).toBe(true);

        const settings = readSettings(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        );

        expect(settings.get("HOST")).toBe("oneuptime.example.com");
        expect(settings.get("DATABASE_PASSWORD")).toBe("mine");
        expect(settings.get("ONEUPTIME_HTTP_PORT")).toBe("80");
        expect(out.lines).toContainEqual(ADDED_SETTINGS);
      },
    );
  });

  test("names every setting it added, and adds each under the template's comment and one header naming the release", () => {
    return inWorkspace(
      "18.4.0",
      "HOST=oneuptime.example.com\nDATABASE_PASSWORD=mine\n",
      (directory) => {
        const out = logger();

        expect(
          mergeConfig({ cwd: directory, log: out.log, release: "18.4.0" }),
        ).toBe(true);

        const contents = fs.readFileSync(
          path.join(directory, "config.env"),
          "utf8",
        );
        const added = Array.from(readSettings(TEMPLATE).keys()).filter(
          (name) => {
            return name !== "HOST" && name !== "DATABASE_PASSWORD";
          },
        );
        const said = out.lines.find((line) => {
          return line.includes("settings config.example.env gained");
        });

        expect(said).toEqual(ADDED_SETTINGS);
        for (const name of added) {
          expect({ name, said: said.includes(` ${name}`) }).toEqual({
            name,
            said: true,
          });
        }
        expect(
          contents.startsWith(
            "HOST=oneuptime.example.com\nDATABASE_PASSWORD=mine\n\n# --- Added by npm run update to 18.4.0 ---\n\n",
          ),
        ).toBe(true);
        // ONEUPTIME_HTTP_PORT comes with the comment the template has above it.
        const template = TEMPLATE.split("\n");
        const at = template.indexOf("ONEUPTIME_HTTP_PORT=80");

        expect(at).toBeGreaterThan(0);
        expect(contents).toContain(
          `${template[at - 1]}\nONEUPTIME_HTTP_PORT=80\n`,
        );
        expect(template[at - 1].startsWith("#")).toBe(true);
      },
    );
  });

  test("names a setting config.env holds that a release removed, and leaves its line", () => {
    // 18.4.0, cut from its own branch, still ships it: the release after it does not.
    return inWorkspace(
      "18.5.0",
      `${TEMPLATE}\nFLUENT_LOGS_CONCURRENCY=100\n`,
      (directory) => {
        const out = logger();

        mergeConfig({ cwd: directory, log: out.log, release: "18.5.0" });

        expect(out.lines).toContain(
          "  ✓ FLUENT_LOGS_CONCURRENCY in config.env does nothing any more: Nothing in OneUptime read it. 18.4.0 was the last release with it. You can delete its line.",
        );
        expect(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).toContain("FLUENT_LOGS_CONCURRENCY=100\n");
      },
    );
  });

  test.each([
    ["18.4.0", "the one that had it last"],
    ["18.4.6", "a correction of that one"],
    ["18.3.1", "an earlier one"],
  ])(
    "going back to %s, %s, says nothing of a setting that release reads",
    (release) => {
      return inWorkspace(
        release,
        `${TEMPLATE}\nFLUENT_LOGS_CONCURRENCY=100\n`,
        (directory) => {
          const out = logger();

          mergeConfig({ cwd: directory, log: out.log, release });

          expect(out.lines.join("\n")).not.toContain("does nothing any more");
        },
      );
    },
  );

  test("a config.env with every setting is not written, and nothing is said", () => {
    return inWorkspace("18.3.0", TEMPLATE, (directory) => {
      const out = logger();
      const before = fs.statSync(path.join(directory, "config.env")).mtimeMs;

      expect(mergeConfig({ cwd: directory, log: out.log })).toBe(false);
      expect(fs.statSync(path.join(directory, "config.env")).mtimeMs).toBe(
        before,
      );
      expect(out.lines).toEqual([]);
    });
  });

  test("without config.env there is nothing to merge: npm start makes it", () => {
    return inWorkspace("18.3.0", null, (directory) => {
      expect(mergeConfig({ cwd: directory, log: () => {} })).toBe(false);
      expect(fs.existsSync(path.join(directory, "config.env"))).toBe(false);
    });
  });

  test("an Enterprise install's tag follows, as the merge has always done", () => {
    return inWorkspace(
      "18.3.0",
      "APP_TAG=release\nIS_ENTERPRISE_EDITION=true\n",
      (directory) => {
        const out = logger();

        mergeConfig({ cwd: directory, log: out.log });

        expect(
          readSettings(
            fs.readFileSync(path.join(directory, "config.env"), "utf8"),
          ).get("APP_TAG"),
        ).toBe("enterprise-release");
        expect(out.text()).toContain("enterprise-release");
      },
    );
  });

  test("run stops before the merge when the fetch failed", () => {
    return inWorkspace("18.3.0", "HOST=x\n", async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: upToDate([["fetch", failure(1)]]),
      });

      expect(result.code).toBe(1);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        "HOST=x\n",
      );
    });
  });
});

/*
 * #13038: config.env is its owner's alone (mode 600, #12881). Run by another
 * user, npm run update read it as empty - no APP_TAG, so neither the channel
 * nor the edition - moved the checkout, then stopped on a raw EACCES at the
 * merge: the checkout on the new release, config.env on the old one.
 */
describe("a config.env this user cannot read (#13038)", () => {
  const CONFIG = "APP_TAG=enterprise-release\nHOST=oneuptime.example.com\n";

  test("another user's: says whose it is and what to run, before anything is fetched or moved", () => {
    return inWorkspace("18.3.0", CONFIG, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: behindUpstream("18.4.0"),
        fileSystem: othersConfig(directory),
        uid: USERS.bob,
      });

      expect(result.code).toBe(1);
      expect(result.out.lines).toEqual([
        "Updating OneUptime:",
        "  ✗ config.env is here, but bob cannot read it: it belongs to alice, with mode 600. It holds OneUptime's passwords and keys, so only its owner reads it. Nothing was updated or restarted, and the checkout is where it was.",
        "    Run npm run update as alice, or make config.env yours: sudo chown bob config.env",
      ]);
      expect(result.git.commands()).toEqual([]);
      expect(result.backups).toEqual([]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        CONFIG,
      );
    });
  });

  test("npm run upgrade's: names npm run upgrade, under its own heading", () => {
    return inWorkspace("18.3.0", CONFIG, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: behindUpstream("18.4.0"),
        fileSystem: othersConfig(directory),
        uid: USERS.bob,
        heading: false,
        command: "npm run upgrade",
      });

      expect(result.code).toBe(1);
      expect(result.out.lines).toEqual([
        "  ✗ config.env is here, but bob cannot read it: it belongs to alice, with mode 600. It holds OneUptime's passwords and keys, so only its owner reads it. Nothing was updated or restarted, and the checkout is where it was.",
        "    Run npm run upgrade as alice, or make config.env yours: sudo chown bob config.env",
      ]);
      expect(result.git.commands()).toEqual([]);
    });
  });

  // root reads it whatever its mode.
  (IS_ROOT ? test.skip : test)(
    "this user's own, with a mode that lets nobody read it: says how to read it again",
    () => {
      return inWorkspace("18.3.0", CONFIG, async (directory) => {
        const configPath = path.join(directory, "config.env");

        fs.chmodSync(configPath, 0o000);

        try {
          const result = await runUpdate(directory, {
            running: "18.3.0",
            rules: behindUpstream("18.4.0"),
          });

          expect(result.code).toBe(1);
          expect(result.out.lines).toEqual([
            "Updating OneUptime:",
            "  ✗ config.env is here, but its mode, 000, lets nobody read it. Nothing was updated or restarted, and the checkout is where it was.",
            "    Run chmod 600 config.env: then only you can.",
          ]);
          expect(moved(result.git)).toEqual([]);
        } finally {
          fs.chmodSync(configPath, 0o600);
        }

        expect(fs.readFileSync(configPath, "utf8")).toBe(CONFIG);
      });
    },
  );

  test("one it can read goes on to move the checkout and merge config.env", () => {
    return inWorkspace("18.3.0", CONFIG, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: behindUpstream("18.4.0"),
      });

      expect(result.code).toBe(0);
      expect(moved(result.git)).toEqual([`merge --ff-only --quiet ${LATEST}`]);
    });
  });
});

/*
 * #13029: npm run update wrote config.env over itself, so a disk that
 * filled up on the way - or an update stopped halfway - left it cut short,
 * or empty, with every password and key it held.
 */
describe("config.env, written whole or not at all (#13029)", () => {
  const CONFIG = "APP_TAG=release\nHOST=oneuptime.example.com\n";
  const RELEASE = {
    running: "16.0.0",
    rules: [
      ["rev-parse --verify", answer(`${"c".repeat(40)}\n`)],
      ["show", answer(JSON.stringify({ version: "17.3.0" }))],
    ],
    env: { ONEUPTIME_UPDATE_TO: "17.3.0", ONEUPTIME_SKIP_BACKUP: "true" },
  };
  const leftOver = (directory) => {
    return fs.readdirSync(directory).filter((name) => {
      return /^config\.env\.(tmp|bak)-/.test(name);
    });
  };

  test("an update that changes it twice, APP_TAG and then the settings, keeps one copy of it as the update found it, private as it is", () => {
    return inWorkspace("16.0.0", CONFIG, async (directory) => {
      const configPath = path.join(directory, "config.env");

      fs.chmodSync(configPath, 0o600);

      const result = await runUpdate(directory, RELEASE);
      const copies = backupsIn(directory);
      const settings = readSettings(fs.readFileSync(configPath, "utf8"));

      expect(result.code).toBe(0);
      expect(copies).toHaveLength(1);
      expect(fs.readFileSync(path.join(directory, copies[0]), "utf8")).toBe(
        CONFIG,
      );
      expect(fs.statSync(path.join(directory, copies[0])).mode & 0o777).toBe(
        0o600,
      );
      expect(fs.statSync(configPath).mode & 0o777).toBe(0o600);
      expect(settings.get("APP_TAG")).toBe("17.3.0");
      expect(settings.get("HOST")).toBe("oneuptime.example.com");
      expect(settings.get("ONEUPTIME_HTTP_PORT")).toBe("80");
      expect(result.out.lines.slice(-1)).toEqual([
        `  ✓ config.env as it was before this update: ${copies[0]}.`,
      ]);
    });
  });

  test("an update that changes nothing in it keeps no copy, so copies do not pile up", () => {
    return inWorkspace("18.3.0", TEMPLATE, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: behindUpstream("18.4.0"),
      });

      expect(result.code).toBe(0);
      expect(leftOver(directory)).toEqual([]);
      expect(result.out.lines).not.toContainEqual(BACKUP_KEPT);
    });
  });

  test("a full disk: config.env is as it was, nothing of the write is left, and it says why and what to run", () => {
    return inWorkspace("18.3.0", CONFIG, async (directory) => {
      const disk = fullDisk();
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: behindUpstream("18.4.0"),
        fileSystem: disk,
      });

      expect(result.code).toBe(1);
      expect(disk.failed).toBe(1);
      expect(moved(result.git)).toEqual([`merge --ff-only --quiet ${LATEST}`]);
      expect(result.out.lines.slice(-2)).toEqual([
        "  ✗ config.env could not be changed, so it is as it was: the disk it is on is full (ENOSPC). The checkout has moved, and nothing was pulled or restarted.",
        "    Free up space on that disk, then run npm run update again.",
      ]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        CONFIG,
      );
      expect(leftOver(directory)).toEqual([]);
    });
  });

  test("a disk that fills up after APP_TAG was set: config.env has it, is otherwise as it was, and the copy is kept", () => {
    return inWorkspace("16.0.0", CONFIG, async (directory) => {
      const disk = fullDisk({ room: 2 });
      const result = await runUpdate(
        directory,
        Object.assign({}, RELEASE, { fileSystem: disk }),
      );
      const copies = backupsIn(directory);

      expect(result.code).toBe(1);
      expect(disk.failed).toBe(1);
      expect(result.out.lines.slice(-2)).toEqual([
        "  ✗ config.env has APP_TAG 17.3.0 now, but could not take the rest of this update's changes, so it is otherwise as it was: the disk it is on is full (ENOSPC). The checkout is at 17.3.0 now, and nothing was pulled or restarted.",
        "    Free up space on that disk, then run npm run update again.",
      ]);
      expect(fs.readFileSync(path.join(directory, "config.env"), "utf8")).toBe(
        "APP_TAG=17.3.0\nHOST=oneuptime.example.com\n",
      );
      expect(copies).toHaveLength(1);
      expect(fs.readFileSync(path.join(directory, copies[0]), "utf8")).toBe(
        CONFIG,
      );
      expect(leftOver(directory)).toEqual(copies);
    });
  });

  test("npm run upgrade's: names npm run upgrade", () => {
    return inWorkspace("18.3.0", CONFIG, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: behindUpstream("18.4.0"),
        fileSystem: fullDisk(),
        heading: false,
        command: "npm run upgrade",
      });

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([
        "    Free up space on that disk, then run npm run upgrade again.",
      ]);
    });
  });

  test("without config.env, a release's makes it whole from config.example.env, private, or not at all", () => {
    return inWorkspace("16.0.0", null, async (directory) => {
      const result = await runUpdate(
        directory,
        Object.assign({}, RELEASE, { fileSystem: fullDisk() }),
      );

      expect(result.code).toBe(1);
      expect(fs.existsSync(path.join(directory, "config.env"))).toBe(false);
      expect(leftOver(directory)).toEqual([]);

      const made = await runUpdate(directory, RELEASE);
      const configPath = path.join(directory, "config.env");

      expect(made.code).toBe(0);
      expect(fs.statSync(configPath).mode & 0o077).toBe(0);
      expect(
        readSettings(fs.readFileSync(configPath, "utf8")).get("APP_TAG"),
      ).toBe("17.3.0");
    });
  });
});

/*
 * #12836: config.env is a full copy of an older config.example.env, so a
 * default a release changed on purpose stayed at the old value, as if
 * someone had chosen it, and nothing said so.
 */
describe("defaults a release changed on purpose (#12836)", () => {
  const TELEMETRY_CHANGED =
    "  ✓ Changed TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env from false, the default up to OneUptime 18.0.0, to true: ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost.";

  const contentsIn = (directory) => {
    return fs.readFileSync(path.join(directory, "config.env"), "utf8");
  };

  test("--keep-old-defaults, or ONEUPTIME_KEEP_OLD_DEFAULTS, as npm hands Update.js no arguments", () => {
    expect(parseUpdateFlags(["--keep-old-defaults"], {}).keepOldDefaults).toBe(
      "true",
    );
    expect(
      parseUpdateFlags([], {
        ONEUPTIME_KEEP_OLD_DEFAULTS:
          " LOG_LEVEL,SESSION_REPLAY_ENABLED_BY_DEFAULT ",
      }).keepOldDefaults,
    ).toBe("LOG_LEVEL,SESSION_REPLAY_ENABLED_BY_DEFAULT");
    expect(parseUpdateFlags([], {}).keepOldDefaults).toBe("");
  });

  test("after the merge, a setting still at an old default moves to the new one, said with the old and new value and why", () => {
    return inWorkspace(
      "18.4.0",
      "HOST=oneuptime.example.com\nTELEMETRY_WAIT_FOR_ASYNC_INSERT=false\n",
      (directory) => {
        const out = logger();

        expect(
          mergeConfig({ cwd: directory, log: out.log, release: "18.4.0" }),
        ).toBe(true);
        expect(
          readSettings(contentsIn(directory)).get(
            "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
          ),
        ).toBe("true");
        expect(contentsIn(directory)).toContain(
          "# npm run update to 18.4.0 changed TELEMETRY_WAIT_FOR_ASYNC_INSERT from false:\n",
        );
        expect(out.lines.slice(-2)).toEqual([
          ADDED_SETTINGS,
          TELEMETRY_CHANGED,
        ]);
      },
    );
  });

  /*
   * #17210: REDIS_HOST, VALKEY_HOST's name before 13.0.0, stays in a
   * config.env of that time, and Compose starts no Valkey for it any more.
   */
  test("a config.env of 12.0.0: REDIS_HOST=redis is emptied as VALKEY_HOST=valkey is, and VALKEY_HOST is not added beside it", () => {
    const config = fs.readFileSync(
      path.join(__dirname, "Fixtures", "config.env.12.0.0"),
      "utf8",
    );

    expect(readSettings(config).get("REDIS_HOST")).toBe("redis");

    return inWorkspace("18.9.0", config, (directory) => {
      const out = logger();

      mergeConfig({ cwd: directory, log: out.log, release: "18.9.0" });

      const settings = readSettings(contentsIn(directory));

      expect(settings.get("REDIS_HOST")).toBe("");
      expect(settings.has("VALKEY_HOST")).toBe(false);
      expect(contentsIn(directory)).toContain(
        "# npm run update to 18.9.0 changed REDIS_HOST from redis: ",
      );
      expect(out.lines).toContainEqual(
        expect.stringMatching(
          /^ {2}✓ Changed REDIS_HOST in config\.env from redis, the default up to OneUptime 12\.0\.34, to empty: /,
        ),
      );

      // A second update has nothing more to say of it.
      const again = logger();

      mergeConfig({ cwd: directory, log: again.log, release: "18.9.0" });
      expect(
        again.lines.filter((line) => {
          return line.includes("Changed ");
        }),
      ).toEqual([]);
    });
  });

  test("a config.env with every setting, one at an old default: written, and only that one is said", () => {
    const config = TEMPLATE.replace(
      /^TELEMETRY_WAIT_FOR_ASYNC_INSERT=true$/m,
      "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false",
    );

    expect(config).not.toBe(TEMPLATE);

    return inWorkspace("18.4.0", config, (directory) => {
      const out = logger();

      expect(
        mergeConfig({ cwd: directory, log: out.log, release: "18.4.0" }),
      ).toBe(true);
      expect(out.lines).toEqual([TELEMETRY_CHANGED]);
    });
  });

  /*
   * The merge adds each setting config.env lacks with the comment above it
   * in config.example.env, so config.env holds nearly every comment of the
   * template afterwards: one that starts with "npm run update" is no note of
   * a changed default (#13071). The note is the comment npm run update
   * writes, which it reads back as isChangedBefore does.
   */
  const TEMPLATE_WITH_UPDATE_COMMENT = TEMPLATE.replace(
    /^ONEUPTIME_COMPOSE_OVERLAY=$/m,
    "# npm run update and every other npm script add it to docker-compose.yml\nONEUPTIME_COMPOSE_OVERLAY=",
  );

  const changeNotesOf = (contents, key) => {
    return contents.split("\n").filter((line) => {
      return new RegExp(
        `^\\s*#.*npm run update( to \\S+)? changed ${key} from `,
      ).test(line);
    });
  };

  test("a template comment that starts with npm run update is there to be merged", () => {
    expect(TEMPLATE_WITH_UPDATE_COMMENT).not.toBe(TEMPLATE);
  });

  test.each([
    ["config.example.env", TEMPLATE],
    [
      "a config.example.env with a comment that starts with npm run update",
      TEMPLATE_WITH_UPDATE_COMMENT,
    ],
  ])(
    "a value no release shipped is left as it is, and named where OneUptime reads it as the old default (%s)",
    (_name, template) => {
      return inWorkspace(
        "18.4.0",
        "HOST=oneuptime.example.com\nTELEMETRY_WAIT_FOR_ASYNC_INSERT=0\n",
        (directory) => {
          const out = logger();

          fs.writeFileSync(
            path.join(directory, "config.example.env"),
            template,
          );
          mergeConfig({ cwd: directory, log: out.log, release: "18.4.0" });

          // Its line, with nothing written above it: what the merge added comes after.
          expect(
            contentsIn(directory).startsWith(
              "HOST=oneuptime.example.com\nTELEMETRY_WAIT_FOR_ASYNC_INSERT=0\n",
            ),
          ).toBe(true);
          expect(
            changeNotesOf(
              contentsIn(directory),
              "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
            ),
          ).toEqual([]);
          expect(out.lines.slice(-1)).toEqual([
            "  ! TELEMETRY_WAIT_FOR_ASYNC_INSERT in config.env is 0, which OneUptime reads as false, the default up to OneUptime 18.0.0. OneUptime ships true now: ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost. To take the new default, set TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env. To keep 0, add ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT to config.env.",
          ]);
        },
      );
    },
  );

  test("the note the check looks for is the one npm run update writes", () => {
    return inWorkspace(
      "18.4.0",
      "HOST=oneuptime.example.com\nTELEMETRY_WAIT_FOR_ASYNC_INSERT=false\n",
      (directory) => {
        mergeConfig({ cwd: directory, log: () => {}, release: "18.4.0" });

        expect(
          changeNotesOf(
            contentsIn(directory),
            "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
          ),
        ).toEqual([
          "# npm run update to 18.4.0 changed TELEMETRY_WAIT_FOR_ASYNC_INSERT from false:",
        ]);
      },
    );
  });

  test("this update's ONEUPTIME_KEEP_OLD_DEFAULTS keeps it, and says how to keep it from now on", () => {
    return inWorkspace(
      "18.4.0",
      "TELEMETRY_WAIT_FOR_ASYNC_INSERT=false\n",
      (directory) => {
        const out = logger();

        mergeConfig({
          cwd: directory,
          log: out.log,
          release: "18.4.0",
          keep: "true",
        });

        expect(
          readSettings(contentsIn(directory)).get(
            "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
          ),
        ).toBe("false");
        expect(out.lines.slice(-1)).toEqual([
          "  ! Kept TELEMETRY_WAIT_FOR_ASYNC_INSERT at false in config.env for this update, as ONEUPTIME_KEEP_OLD_DEFAULTS asked. OneUptime ships true now: ClickHouse acknowledges telemetry, audit log entries and metrics once it has stored them, so a write it refuses is retried, not lost. To keep false from now on, add ONEUPTIME_KEEP_OLD_DEFAULTS=TELEMETRY_WAIT_FOR_ASYNC_INSERT to config.env.",
        ]);
      },
    );
  });

  test("the release that runs still has its queued jobs in Valkey: this update leaves VALKEY_HOST, and the next one empties it (#16933)", () => {
    // The checkout a git pull has moved already, as this Update.js runs.
    return inWorkspace(
      "18.8.0",
      "HOST=oneuptime.example.com\nVALKEY_HOST=valkey\n",
      async (directory) => {
        const valkeyHost = () => {
          return readSettings(contentsIn(directory)).get("VALKEY_HOST");
        };
        const first = await runUpdate(directory, { running: "18.7.6" });

        expect(first.code).toBe(0);
        expect(first.out.text()).toContain(
          "  ✓ Left VALKEY_HOST in config.env at valkey for this update: ",
        );
        expect(valkeyHost()).toBe("valkey");

        const next = await runUpdate(directory, { running: "18.8.0" });

        expect(next.code).toBe(0);
        expect(valkeyHost()).toBe("");
      },
    );
  });

  test("with nothing running, VALKEY_HOST is emptied at once: no Valkey would run for the app to reach", () => {
    return inWorkspace(
      "18.8.0",
      "HOST=oneuptime.example.com\nAPP_TAG=18.7.6\nVALKEY_HOST=valkey\n",
      async (directory) => {
        const result = await runUpdate(directory, {
          env: { ONEUPTIME_UPDATE_TO: "18.8.0" },
          rules: upToDate([
            [
              "rev-parse --verify --quiet refs/tags/18.8.0^{commit}",
              answer(`${LATEST}\n`),
            ],
            [
              "show 18.8.0:package.json",
              answer(JSON.stringify({ version: "18.8.0" })),
            ],
          ]),
        });

        expect(result.code).toBe(0);
        expect(readSettings(contentsIn(directory)).get("VALKEY_HOST")).toBe("");
      },
    );
  });

  test("run names the release the checkout is at, and hands on this update's ONEUPTIME_KEEP_OLD_DEFAULTS", () => {
    return inWorkspace(
      "18.3.0",
      "HOST=oneuptime.example.com\nTELEMETRY_WAIT_FOR_ASYNC_INSERT=false\nDATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}\n",
      async (directory) => {
        const result = await runUpdate(directory, {
          running: "18.3.0",
          rules: upToDate(),
          env: {
            ONEUPTIME_KEEP_OLD_DEFAULTS: "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
          },
        });
        const settings = readSettings(contentsIn(directory));

        expect(result.code).toBe(0);
        expect(settings.get("TELEMETRY_WAIT_FOR_ASYNC_INSERT")).toBe("false");
        expect(settings.get("DATABASE_BACKUP_PASSWORD")).toBe("");
        expect(contentsIn(directory)).toContain(
          "# npm run update to 18.3.0 changed DATABASE_BACKUP_PASSWORD from",
        );
        expect(result.out.text()).toContain(
          "  ! Kept TELEMETRY_WAIT_FOR_ASYNC_INSERT at false in config.env for this update,",
        );
      },
    );
  });
});

describe("npm run update", () => {
  test("pulls, merges and starts, as the user who runs it: no sudo, no developer setup", () => {
    const update = ROOT_PACKAGE.scripts.update;

    /*
     * Update.js pulls the images itself, last, and says where things stand
     * when it cannot (#13109); nothing with a release bundle, whose images
     * it loads (#12978).
     */
    expect(update).toBe(
      "node ./Scripts/Install/Update.js && npm run start && node ./Scripts/Install/OldImages.js --after-update",
    );
    expect(update).not.toContain("prerun");
    expect(update).not.toContain("configure.sh");
    expect(update).not.toContain("sudo");
  });

  test("the developer's setup keeps configure.sh, which npm run dev runs", () => {
    expect(ROOT_PACKAGE.scripts.prerun).toContain(
      "Scripts/Install/configure.sh",
    );
    expect(ROOT_PACKAGE.scripts.dev).toContain("npm run prerun");
  });

  /*
   * npm itself runs the root package's update script in a throwaway copy:
   * the install steps, a config.env from an older release (a setting
   * missing), and `git`, `docker` and `sudo` on PATH that record their calls.
   */
  test("in order: what runs, the plan, the pull, the merge, the images, then npm start - and nothing as root", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-npm-update-"),
    );
    const calls = path.join(directory, "calls.log");
    const bin = path.join(directory, "bin");

    try {
      scratchInstall(directory, {
        update: ROOT_PACKAGE.scripts.update,
        start: ROOT_PACKAGE.scripts.start,
        "status-check": "echo status-check >> calls.log",
      });
      fs.writeFileSync(path.join(directory, "config.example.env"), TEMPLATE);
      fs.writeFileSync(
        path.join(directory, "config.env"),
        TEMPLATE.split("\n")
          .filter((line) => {
            return !line.startsWith("HSTS_MAX_AGE_SECONDS=");
          })
          .join("\n"),
      );
      fakeDocker(bin);
      fs.writeFileSync(
        path.join(bin, "git"),
        [
          "#!/bin/sh",
          `echo "git $*" >> "${calls}"`,
          'case "$*" in',
          '  "symbolic-ref --quiet --short HEAD") echo release ;;',
          '  "rev-parse --abbrev-ref --symbolic-full-name @{u}") echo origin/release ;;',
          `  "rev-parse HEAD") echo ${HEAD} ;;`,
          `  "rev-parse @{u}") echo ${LATEST} ;;`,
          `  "merge-base --is-ancestor ${LATEST} HEAD") exit 1 ;;`,
          `  "show ${LATEST}:package.json") echo '{"version":"1.0.0"}' ;;`,
          "esac",
          "exit 0",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );
      fs.writeFileSync(
        path.join(bin, "sudo"),
        `#!/bin/sh\necho "sudo $*" >> "${calls}"\nexit 1\n`,
        { mode: 0o755 },
      );

      const result = spawnSync("npm", ["run", "update"], {
        cwd: directory,
        env: npmEnvironment(bin, {
          ONEUPTIME_TEST_CALLS: calls,
          ONEUPTIME_TEST_RUNNING: "1.0.0",
          // The checks of the server have suites of their own (Preflight.test.js).
          ONEUPTIME_SKIP_PREFLIGHT: "true",
        }),
        encoding: "utf8",
        timeout: 120 * 1000,
      });
      const recorded = fs.readFileSync(calls, "utf8").trim().split("\n");
      const output = `${result.stdout || ""}${result.stderr || ""}`;

      expect({ status: result.status, output }).toEqual({
        status: 0,
        output: expect.any(String),
      });
      expect(recorded.slice(0, 16)).toEqual([
        "docker compose ps --all --quiet app",
        "docker inspect 0123456789ab",
        // The images this install runs, before anything is fetched (OldImages.js, #12845, #20761).
        "docker compose ps --all --quiet",
        "git rev-parse --is-inside-work-tree",
        "git symbolic-ref --quiet --short HEAD",
        "git rev-parse --abbrev-ref --symbolic-full-name @{u}",
        "git rev-parse --is-shallow-repository",
        "git fetch",
        "git rev-parse HEAD",
        "git rev-parse @{u}",
        `git merge-base --is-ancestor ${LATEST} HEAD`,
        `git merge-base --is-ancestor HEAD ${LATEST}`,
        `git show ${LATEST}:package.json`,
        `git merge --ff-only --quiet ${LATEST}`,
        // Again, for the room there is once the backup is made.
        "docker compose ps --all --quiet",
        "docker compose pull",
      ]);
      /*
       * Compose starts the app, then npm start records the release it runs;
       * once it is up, a Valkey that no service reaches any more goes
       * (#18704), and the images of earlier releases (#12845).
       */
      expect(recorded.slice(-8)).toEqual(
        [
          "docker compose up --remove-orphans -d",
          "docker compose ps --all --quiet app",
          "docker inspect 0123456789ab",
          "status-check",
          "docker compose config --format json",
        ].concat(OLD_IMAGES_CALLS),
      );
      expect(output).toContain(
        ["Images of earlier releases:", "  ✓ None to remove."].join("\n"),
      );
      expect(
        fs.readFileSync(
          path.join(directory, ".oneuptime", "running-version"),
          "utf8",
        ),
      ).toBe("1.0.0\n");
      expect(
        recorded.filter((call) => {
          return call.startsWith("sudo");
        }),
      ).toEqual([]);
      expect(output).toContain("  ✓ Pulled the latest release.");
      expect(
        readSettings(
          fs.readFileSync(path.join(directory, "config.env"), "utf8"),
        ).get("HSTS_MAX_AGE_SECONDS"),
      ).toBe("31536000");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  /*
   * The Docker Compose guide's scale overlay, kept in config.env (#12928).
   * npm run update ends in npm start, whose `docker compose up
   * --remove-orphans` removed the worker containers the guide used to start
   * with -f and --profile, while config.env still left the queues to them.
   * With the guide's config.env lines, every Compose command of the update -
   * the pull, npm start's checks and its up - gets the overlay and its
   * profiles, so the workers are pulled and started with the new release.
   */
  test("keeps the scale overlay's tiers that config.env names, for the pull, npm start's checks and its up", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-npm-update-scale-"),
    );
    const calls = path.join(directory, "calls.log");
    const bin = path.join(directory, "bin");
    const guide = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages",
        "App",
        "FeatureSet",
        "Docs",
        "Content",
        "en",
        "installation",
        "docker-compose.md",
      ),
      "utf8",
    );
    const section = guide.slice(
      guide.indexOf("### Scale overlay and opt-in profiles"),
    );
    const open = '```ini title="config.env"\n';
    const start = section.indexOf(open) + open.length;
    const guideLines = section
      .slice(start, section.indexOf("\n```", start))
      .split("\n");
    const kept =
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer";

    try {
      scratchInstall(directory, {
        update: ROOT_PACKAGE.scripts.update,
        start: ROOT_PACKAGE.scripts.start,
        "status-check": "echo status-check >> calls.log",
      });
      fs.writeFileSync(path.join(directory, "config.example.env"), TEMPLATE);
      fs.writeFileSync(
        path.join(directory, "config.env"),
        `${TEMPLATE}\n${guideLines.join("\n")}\n`,
      );
      // The project Compose renders with them: the stock services and the four tiers.
      fs.writeFileSync(
        path.join(directory, "rendered.json"),
        JSON.stringify({
          services: {
            app: { environment: { PORT: "3002" } },
            postgres: {},
            valkey: {},
            clickhouse: {},
            worker: { deploy: { replicas: 2 } },
            "critical-worker": { deploy: { replicas: 2 } },
            "telemetry-writer": { deploy: { replicas: 2 } },
            pgbouncer: {},
          },
        }),
      );
      fs.mkdirSync(bin, { recursive: true });
      fs.writeFileSync(
        path.join(bin, "docker"),
        [
          "#!/bin/sh",
          'echo "docker $* | COMPOSE_FILE=$COMPOSE_FILE COMPOSE_PROFILES=$COMPOSE_PROFILES" >> "$ONEUPTIME_TEST_CALLS"',
          'case "$*" in',
          '  "info "*) echo "29.8.1|16000000000|/" ;;',
          '  "compose version"*) echo "5.5.1" ;;',
          `  "compose config --format json") cat "${path.join(directory, "rendered.json")}" ;;`,
          '  "compose ps --all --quiet app") echo 0123456789ab ;;',
          `  "inspect 0123456789ab") echo '[{"State":{"Running":true},"Config":{"Env":["APP_VERSION=1.0.0"],"Labels":{}}}]' ;;`,
          '  "compose run "*) echo oneuptime-database:created ;;',
          "esac",
          "exit 0",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );
      fs.writeFileSync(
        path.join(bin, "git"),
        [
          "#!/bin/sh",
          'case "$*" in',
          '  "symbolic-ref --quiet --short HEAD") echo release ;;',
          '  "rev-parse --abbrev-ref --symbolic-full-name @{u}") echo origin/release ;;',
          `  "rev-parse HEAD"|"rev-parse @{u}") echo ${HEAD} ;;`,
          "esac",
          "exit 0",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );

      const result = spawnSync("npm", ["run", "update"], {
        cwd: directory,
        env: npmEnvironment(bin, {
          ONEUPTIME_TEST_CALLS: calls,
          ONEUPTIME_SKIP_BACKUP: "true",
        }),
        encoding: "utf8",
        timeout: 120 * 1000,
      });
      const recorded = fs.readFileSync(calls, "utf8").trim().split("\n");
      const output = `${result.stdout || ""}${result.stderr || ""}`;
      const compose = (command) => {
        return recorded.filter((call) => {
          return call.startsWith(`docker compose ${command} `);
        });
      };

      expect({ status: result.status, output }).toEqual({
        status: 0,
        output: expect.any(String),
      });
      expect(compose("pull")).toEqual([`docker compose pull | ${kept}`]);
      /*
       * npm start's preflight, the services it starts, for the containers
       * of those it no longer does (#13069), the app it may start beside the
       * one that serves (#20787) and, once OneUptime is up, for its Valkey's
       * (#18704), then the images the compose files name, for the removal of
       * old ones (#12845).
       */
      expect(compose("config")).toEqual([
        `docker compose config --format json | ${kept}`,
        `docker compose config --format json | ${kept}`,
        `docker compose config app | ${kept}`,
        `docker compose config --format json | ${kept}`,
        `docker compose config --format json | ${kept}`,
      ]);
      expect(compose("up")).toEqual([
        `docker compose up --remove-orphans -d | ${kept}`,
      ]);
      expect(output).toContain(
        "  ✓ The worker, critical-worker, telemetry-writer and pgbouncer services that config.env hands work to start with OneUptime.",
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("as a script, a refused fast-forward exits 1, so npm run update stops before pulling images", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-update-script-"),
    );
    const bin = path.join(directory, "bin");

    try {
      scratchInstall(directory, {});
      fakeDocker(bin);
      fs.writeFileSync(
        path.join(bin, "git"),
        [
          "#!/bin/sh",
          'case "$*" in',
          '  "symbolic-ref --quiet --short HEAD") echo release ;;',
          '  "rev-parse --abbrev-ref --symbolic-full-name @{u}") echo origin/release ;;',
          `  "rev-parse HEAD") echo ${HEAD} ;;`,
          `  "rev-parse @{u}") echo ${LATEST} ;;`,
          `  "merge-base --is-ancestor ${LATEST} HEAD") exit 1 ;;`,
          `  "show ${LATEST}:package.json") echo '{"version":"1.0.0"}' ;;`,
          "  merge*) echo 'fatal: Not possible to fast-forward, aborting.' >&2; exit 128 ;;",
          "esac",
          "exit 0",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );

      const result = spawnSync(
        process.execPath,
        ["./Scripts/Install/Update.js"],
        {
          cwd: directory,
          env: npmEnvironment(bin, {
            ONEUPTIME_TEST_CALLS: path.join(directory, "calls.log"),
            ONEUPTIME_TEST_RUNNING: "1.0.0",
            ONEUPTIME_SKIP_BACKUP: "true",
          }),
          encoding: "utf8",
        },
      );

      expect(result.status).toBe(1);
      expect(result.stdout).toContain(
        "  ✗ git pull could not bring release up to date",
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

/*
 * The upgrade guide's Docker Compose steps, with real git: an origin whose
 * release branch went from 14.0.108 to 18.3.0, each release tagged, a clone
 * of it, and docker on PATH saying which release the app container runs.
 */
describe("the documented sequence, with git: git pull, then npm run update (#12882)", () => {
  const RELEASES = ["14.0.108", "15.0.0", "16.0.0", "17.3.0", "18.3.0"];
  let scratch;
  let origin;
  const commits = {};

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

  beforeAll(() => {
    scratch = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-update-git-"));
    origin = path.join(scratch, "origin");
    fs.mkdirSync(origin);
    git(origin, ["init", "--quiet"]);
    git(origin, ["checkout", "--quiet", "-b", "release"]);
    fs.writeFileSync(
      path.join(origin, ".gitignore"),
      "config.env\n/.oneuptime/\n",
    );
    fs.writeFileSync(path.join(origin, "config.example.env"), TEMPLATE);
    fs.writeFileSync(
      path.join(origin, "backup.sh"),
      'echo "backup.sh: PostgreSQL did not answer" >&2\nexit 1\n',
    );

    for (const version of RELEASES) {
      /*
       * Each release's own files: from 17.3.0, the npm run update under
       * test; before it, one that knows nothing of ONEUPTIME_UPDATE_TO.
       */
      if (version === "17.3.0") {
        scratchInstall(origin, {});
      } else if (version === "14.0.108") {
        fs.mkdirSync(path.join(origin, "Scripts", "Install"), {
          recursive: true,
        });
        fs.writeFileSync(
          path.join(origin, "Scripts", "Install", "Update.js"),
          "// An older release's npm run update.\n",
        );
      }

      fs.writeFileSync(
        path.join(origin, "package.json"),
        JSON.stringify({
          name: "oneuptime",
          version: version,
          private: true,
          scripts: {
            update: ROOT_PACKAGE.scripts.update,
            start: 'echo "npm start" >> "$ONEUPTIME_TEST_CALLS"',
          },
        }),
      );
      git(origin, ["add", "--all"]);
      git(origin, ["commit", "--quiet", "-m", `OneUptime ${version}`]);
      git(origin, ["tag", version]);
      commits[version] = git(origin, ["rev-parse", "HEAD"]);
    }
  });

  afterAll(() => {
    fs.rmSync(scratch, { recursive: true, force: true });
  });

  /*
   * A clone of origin as it was when `cloned` was the newest release, a
   * config.env, and the stubs: what npm run update ran, and where it left
   * the checkout.
   */
  const updateFrom = (cloned, options) => {
    const given = options || {};
    const directory = fs.mkdtempSync(path.join(scratch, "install-"));
    const install = path.join(directory, "oneuptime");
    const bin = path.join(directory, "bin");
    const calls = path.join(directory, "calls.log");

    git(directory, [
      "clone",
      "--quiet",
      "--branch",
      "release",
      origin,
      install,
    ]);
    git(install, ["reset", "--quiet", "--hard", commits[cloned]]);
    fs.writeFileSync(
      path.join(install, "config.env"),
      given.config || "APP_TAG=release\n",
    );
    fakeDocker(bin);
    fs.writeFileSync(calls, "");

    if (given.pullFirst) {
      // The guide's step before npm run update, as operators have run it.
      git(install, ["pull", "--quiet"]);
    }

    const startedAt = git(install, ["rev-parse", "HEAD"]);
    const result = spawnSync("npm", ["run", "update"], {
      cwd: install,
      env: npmEnvironment(
        bin,
        Object.assign(
          {
            HOME: scratch,
            GIT_CONFIG_NOSYSTEM: "1",
            ONEUPTIME_TEST_CALLS: calls,
            ONEUPTIME_TEST_RUNNING: given.running,
          },
          given.env || {},
        ),
      ),
      encoding: "utf8",
      timeout: 120 * 1000,
    });

    return {
      status: result.status,
      output: `${result.stdout || ""}${result.stderr || ""}`,
      startedAt: startedAt,
      head: git(install, ["rev-parse", "HEAD"]),
      branch: spawnSync("git", ["symbolic-ref", "--quiet", "--short", "HEAD"], {
        cwd: install,
        env: gitEnvironment(),
        encoding: "utf8",
      }).stdout.trim(),
      calls: fs.readFileSync(calls, "utf8").trim().split("\n"),
      config: readSettings(
        fs.readFileSync(path.join(install, "config.env"), "utf8"),
      ),
    };
  };

  test("14.x runs and git pull moved the checkout to 18.x: npm run update stops before docker compose pull, listing each major version's command", () => {
    const result = updateFrom("14.0.108", {
      running: "14.0.108",
      pullFirst: true,
    });

    expect(result.startedAt).toBe(commits["18.3.0"]);
    expect(result.status).not.toBe(0);
    expect(result.output).toContain(
      "  ✗ OneUptime 14.0.108 runs here, and this update would take it to 18.3.0, skipping 15, 16 and 17.",
    );

    for (const line of [
      `       git checkout 15.0.0 && ${PIN} 15.0.0 && npm run update`,
      `       git checkout 16.0.0 && ${PIN} 16.0.0 && npm run update`,
      `       git checkout 17.3.0 && ${PIN} 17.3.0 && npm run update`,
      `       git checkout release && ${PIN} release && npm run update`,
    ]) {
      expect(result.output).toContain(line);
    }

    expect(result.calls).not.toContain("docker compose pull");
    expect(result.calls).not.toContain("npm start");
    expect(result.head).toBe(result.startedAt);
  });

  test("17.x runs and git pull moved the checkout to 18.x: the major version warning, with the link to 17 → 18, then the images and npm start", () => {
    const result = updateFrom("17.3.0", {
      running: "17.3.0",
      pullFirst: true,
    });

    expect(result.status).toBe(0);
    expect(result.output).toContain(
      "  ! Major version upgrade: this update moves OneUptime from 17.3.0 to 18.3.0. Read what 18 asks of you before it starts: https://oneuptime.com/docs/installation/upgrading#upgrading-from-oneuptime-17-18",
    );
    expect(result.calls.slice(-5)).toEqual(
      ["docker compose pull", "npm start"].concat(OLD_IMAGES_CALLS),
    );
    expect(result.head).toBe(commits["18.3.0"]);
  });

  test("without the git pull, npm run update fetches and moves the checkout itself, once the guard has passed", () => {
    const result = updateFrom("17.3.0", { running: "17.3.0" });

    expect(result.startedAt).toBe(commits["17.3.0"]);
    expect(result.status).toBe(0);
    expect(result.output).toContain("  ✓ Pulled the latest release.");
    expect(result.head).toBe(commits["18.3.0"]);
    expect(result.branch).toBe("release");
  });

  test("when the guard stops it, the checkout stays at the commit it started from, though the release branch has moved on", () => {
    const result = updateFrom("17.3.0", { running: "14.0.108" });

    expect(result.status).not.toBe(0);
    expect(result.output).toContain("skipping 15, 16 and 17");
    expect(result.head).toBe(commits["17.3.0"]);
    expect(result.calls).not.toContain("docker compose pull");
  });

  test("when the backup stops it, the checkout stays at the commit it started from, and config.env as it was", () => {
    const result = updateFrom("17.3.0", {
      running: "17.3.0",
      env: { ONEUPTIME_RUN_BACKUP: "true" },
    });

    expect(result.status).not.toBe(0);
    expect(result.output).toContain("Pre-update backup failed");
    expect(result.head).toBe(commits["17.3.0"]);
    expect(Array.from(result.config.keys())).toEqual(["APP_TAG"]);
    expect(result.calls).not.toContain("docker compose pull");
  });

  test("ONEUPTIME_UPDATE_TO checks out that release's tag and pins APP_TAG to it before the images are pulled", () => {
    const result = updateFrom("17.3.0", {
      running: "17.3.0",
      env: { ONEUPTIME_UPDATE_TO: "18.3.0", ONEUPTIME_SKIP_BACKUP: "true" },
    });

    expect(result.status).toBe(0);
    expect(result.head).toBe(commits["18.3.0"]);
    expect(result.branch).toBe("");
    expect(result.config.get("APP_TAG")).toBe("18.3.0");
    expect(result.calls.slice(-5)).toEqual(
      ["docker compose pull", "npm start"].concat(OLD_IMAGES_CALLS),
    );
  });
});

describe("a fetch that cannot reach GitHub (#12978)", () => {
  const OFFLINE =
    "fatal: unable to access 'https://github.com/OneUptime/oneuptime.git/': Could not resolve host: github.com\n";
  const offline = { status: 128, stdout: "", stderr: OFFLINE };
  const ORIGIN = [
    "remote get-url origin",
    answer("https://github.com/OneUptime/oneuptime.git\n"),
  ];

  test("says GitHub could not be reached, and how to update from a bundle, not that files were changed by hand", () => {
    const git = gitScript(
      behindUpstream("18.3.0", [["fetch", offline], ORIGIN]),
    );
    const out = logger();

    expect(
      planCheckout({ cwd: "/x", log: out.log, runGit: git.runGit }),
    ).toEqual({ stopped: true });
    expect(out.lines).toEqual([
      "  ✗ git fetch could not reach GitHub (github.com), so nothing was updated or restarted: this server has no route to it, or not now. To update a server without internet access, bring the release across in a bundle: on a machine that reaches GitHub and Docker Hub, run bash air-gap.sh save --compose --version <version>, carry the folder it writes here, then run ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update. https://oneuptime.com/docs/installation/air-gapped#docker-compose",
    ]);
    // git's own words still reach the terminal, once git is done.
    expect(git.calls[4]).toEqual({ command: "fetch", inherit: true });
    expect(git.commands()).not.toContain("rev-parse HEAD");
  });

  test.each([
    [
      "ssh: Could not resolve hostname github.com: Temporary failure in name resolution",
    ],
    [
      "fatal: unable to access 'https://github.com/OneUptime/oneuptime.git/': Failed to connect to github.com port 443 after 129996 ms: Couldn't connect to server",
    ],
    ["ssh: connect to host github.com port 22: Network is unreachable"],
    [
      "fatal: unable to access 'https://github.com/OneUptime/oneuptime.git/': Received HTTP code 403 from proxy after CONNECT",
    ],
  ])("reads %j as no way to the network", (stderr) => {
    const git = gitScript(
      behindUpstream("18.3.0", [
        ["fetch", { status: 128, stdout: "", stderr: stderr }],
        ORIGIN,
      ]),
    );
    const out = logger();

    planCheckout({ cwd: "/x", log: out.log, runGit: git.runGit });

    expect(out.lines[0]).toContain("could not reach GitHub (github.com)");
  });

  test("names the host of a remote that is not GitHub, such as a mirror", () => {
    const git = gitScript(
      behindUpstream("18.3.0", [
        ["fetch", offline],
        [
          "remote get-url origin",
          answer("git@git.example.com:ops/oneuptime.git\n"),
        ],
      ]),
    );
    const out = logger();

    planCheckout({ cwd: "/x", log: out.log, runGit: git.runGit });

    expect(out.lines[0]).toContain(
      "  ✗ git fetch could not reach git.example.com, so nothing was updated or restarted",
    );
  });

  test("any other failure keeps git's own words, as before", () => {
    const git = gitScript(
      behindUpstream("18.3.0", [
        [
          "fetch",
          {
            status: 128,
            stdout: "",
            stderr: "fatal: couldn't find remote ref refs/heads/release\n",
          },
        ],
      ]),
    );
    const out = logger();

    planCheckout({ cwd: "/x", log: out.log, runGit: git.runGit });

    expect(out.lines).toEqual([
      "  ✗ git fetch could not get origin/release, so nothing was updated or restarted. git says why above; once it can reach it, run npm run update again.",
    ]);
  });

  test("ONEUPTIME_UPDATE_TO, with no way to GitHub and no such release here: says so, and how to bring it across", () => {
    const git = gitScript([
      ["fetch --tags", offline],
      ["config --get branch.release.remote", answer("origin\n")],
      ["symbolic-ref", answer("release\n")],
      ORIGIN,
      ["rev-parse --verify --quiet", failure()],
    ]);
    const out = logger();

    expect(
      planCheckout({
        cwd: "/x",
        log: out.log,
        runGit: git.runGit,
        updateTo: "18.4.0",
      }),
    ).toEqual({ stopped: true });
    expect(out.lines).toEqual([
      "  ! git fetch --tags could not reach GitHub (github.com), so only the releases this checkout already has can be picked.",
      "  ✗ This checkout has no release 18.4.0 (git tag --list lists the ones it has), so nothing was updated or restarted.",
      "    To update a server without internet access, bring 18.4.0 across in a bundle: on a machine that reaches GitHub and Docker Hub, run bash air-gap.sh save --compose --version 18.4.0, carry the folder it writes here, then run ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update. https://oneuptime.com/docs/installation/air-gapped#docker-compose",
    ]);
  });
});

// The sha256 of a file, as sha256sum writes it.
function sha256(file) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
}

/*
 * A release bundle as `bash air-gap.sh save --compose` writes it, in a
 * folder of its own: bundle.env (with `settings` over it), images.txt, an
 * archive for each image, the release's files and SHA256SUMS.
 */
function bundleFolder(options) {
  const given = options || {};
  const version = given.version || "18.4.0";
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-bundle-"));
  const images = [`oneuptime/app:${version}`, "postgres:15"];

  fs.mkdirSync(path.join(folder, "images"));
  fs.mkdirSync(path.join(folder, "files", "oneuptime.git"), {
    recursive: true,
  });
  fs.writeFileSync(
    path.join(folder, "files", "oneuptime.git", "HEAD"),
    "ref: refs/heads/release\n",
  );
  fs.writeFileSync(
    path.join(folder, "images.txt"),
    images
      .map((image) => {
        const file = `images/${image.replace(/[/:@]/g, "_")}.tar`;

        fs.writeFileSync(path.join(folder, file), `image ${image}`);
        return `${file} ${image}\n`;
      })
      .join(""),
  );

  const settings = Object.assign(
    {
      VERSION: version,
      EDITION: "community",
      PLATFORM: "linux/amd64",
      TARGET: "compose",
      APP_TAG: version,
      FILES: "files/oneuptime.git",
    },
    given.settings || {},
  );

  fs.writeFileSync(
    path.join(folder, "bundle.env"),
    Object.keys(settings)
      .filter((key) => {
        return settings[key] !== null;
      })
      .map((key) => {
        return `${key}=${settings[key]}\n`;
      })
      .join(""),
  );

  const files = ["bundle.env", "images.txt", "files/oneuptime.git/HEAD"].concat(
    images.map((image) => {
      return `images/${image.replace(/[/:@]/g, "_")}.tar`;
    }),
  );

  fs.writeFileSync(
    path.join(folder, "SHA256SUMS"),
    files
      .sort()
      .map((file) => {
        return `${sha256(path.join(folder, file))}  ${file}\n`;
      })
      .join(""),
  );

  return folder;
}

describe("ONEUPTIME_UPDATE_BUNDLE: a release from a bundle, with no network (#12978)", () => {
  const BUNDLE_COMMIT = "d".repeat(40);
  let bundles = [];

  afterEach(() => {
    for (const folder of bundles) {
      fs.rmSync(folder, { recursive: true, force: true });
    }
    bundles = [];
  });

  const bundleOf = (options) => {
    const folder = bundleFolder(options);

    bundles.push(folder);
    return folder;
  };

  // A checkout on the release branch, and the bundle's tag once it is fetched.
  const fromBundle = (version, extra) => {
    return (extra || []).concat([
      ["symbolic-ref", answer("release\n")],
      ["rev-parse --verify --quiet", answer(`${BUNDLE_COMMIT}\n`)],
      [
        `show ${BUNDLE_COMMIT}:package.json`,
        answer(JSON.stringify({ version })),
      ],
      ["tag --list", tagList],
    ]);
  };

  test("is an environment variable, as npm hands Update.js no arguments", () => {
    expect(
      parseUpdateFlags([], {
        ONEUPTIME_UPDATE_BUNDLE: "/srv/oneuptime-air-gap-18.4.0",
      }).bundle,
    ).toBe("/srv/oneuptime-air-gap-18.4.0");
    expect(parseUpdateFlags([], {}).bundle).toBeNull();
    expect(
      parseUpdateFlags([], { ONEUPTIME_UPDATE_BUNDLE: "" }).bundle,
    ).toBeNull();
  });

  test("checks every file, takes the release's tag from the bundle, loads its images before the checkout moves, and pins APP_TAG to it", () => {
    const bundle = bundleOf();

    return inWorkspace(
      "18.3.0",
      "HOST=oneuptime.example.com\nAPP_TAG=18.3.0\nIMAGE_REGISTRY=registry.example.com\n",
      async (directory) => {
        const result = await runUpdate(directory, {
          running: "18.3.0",
          rules: fromBundle("18.4.0"),
          env: {
            ONEUPTIME_UPDATE_BUNDLE: bundle,
            ONEUPTIME_SKIP_BACKUP: "true",
          },
        });
        const commands = result.git.commands();
        const fetch = commands.findIndex((command) => {
          return / fetch /.test(` ${command} `);
        });
        const checkout = commands.indexOf(
          "-c advice.detachedHead=false checkout --quiet 18.4.0",
        );

        expect(result.code).toBe(0);
        expect(result.out.lines.slice(0, 2)).toEqual([
          "Updating OneUptime:",
          `  ✓ The bundle in ${bundle} holds OneUptime 18.4.0, and each of its 5 files matches SHA256SUMS.`,
        ]);
        // From the bundle's own repository: no fetch from GitHub.
        expect(commands[fetch]).toBe(
          `-c safe.directory=${path.join(bundle, "files", "oneuptime.git")} fetch --quiet --no-tags --update-shallow ${path.join(bundle, "files", "oneuptime.git")} +refs/tags/18.4.0:refs/tags/18.4.0`,
        );
        expect(
          commands.filter((command) => {
            return command === "fetch" || command === "fetch --tags";
          }),
        ).toEqual([]);
        // The images, under IMAGE_REGISTRY too, before the checkout moves.
        expect(result.backups.loaded).toEqual([
          {
            at: expect.any(Number),
            version: "18.4.0",
            registry: "registry.example.com",
          },
        ]);
        expect(result.backups.loaded[0].at).toBeGreaterThan(fetch);
        expect(checkout).toBeGreaterThanOrEqual(result.backups.loaded[0].at);
        expect(result.out.text()).toContain(
          "  ✓ Updating OneUptime 18.3.0 to 18.4.0.",
        );
        expect(
          readSettings(
            fs.readFileSync(path.join(directory, "config.env"), "utf8"),
          ).get("APP_TAG"),
        ).toBe("18.4.0");
        // Loaded, so nothing is pulled (#13109).
        expect(result.pulls).toEqual([]);
      },
    );
  });

  test("pulls nothing, and asks Docker nothing a pull would need, even behind a proxy the daemon lacks (#13109)", () => {
    const bundle = bundleOf();

    return inWorkspace(
      "18.3.0",
      "HOST=oneuptime.example.com\nAPP_TAG=18.3.0\n",
      async (directory) => {
        const asked = [];
        const result = await runUpdate(directory, {
          running: "18.3.0",
          rules: fromBundle("18.4.0"),
          env: {
            ONEUPTIME_UPDATE_BUNDLE: bundle,
            ONEUPTIME_SKIP_BACKUP: "true",
            HTTPS_PROXY: "http://proxy.corp.example:3128",
          },
          runCommand: (command, args) => {
            asked.push([command].concat(args).join(" "));
            return { status: 0, stdout: "|\n", stderr: "" };
          },
        });

        expect(result.code).toBe(0);
        expect(result.backups.loaded).toHaveLength(1);
        expect(result.pulls).toEqual([]);
        expect(asked).toEqual([]);
        expect(result.out.text()).not.toContain("Docker daemon");
      },
    );
  });

  test("an image Docker cannot load stops the update with the checkout where it was", () => {
    const bundle = bundleOf();

    return inWorkspace("18.3.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: fromBundle("18.4.0"),
        env: { ONEUPTIME_UPDATE_BUNDLE: bundle, ONEUPTIME_SKIP_BACKUP: "true" },
        loadFails: true,
      });

      expect(result.code).toBe(1);
      expect(moved(result.git)).toEqual([]);
    });
  });

  test("a file that no longer matches SHA256SUMS stops it before anything runs or moves", () => {
    const bundle = bundleOf();

    fs.appendFileSync(
      path.join(bundle, "images", "postgres_15.tar"),
      "changed",
    );

    return inWorkspace("18.3.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: fromBundle("18.4.0"),
        env: { ONEUPTIME_UPDATE_BUNDLE: bundle },
      });

      expect(result.code).toBe(1);
      expect(result.out.lines).toEqual([
        "Updating OneUptime:",
        "  ✗ A file of the bundle does not match SHA256SUMS (images/postgres_15.tar), so nothing was updated or restarted. Copy the folder across again.",
      ]);
      expect(result.git.calls).toEqual([]);
      expect(result.backups.loaded).toBeUndefined();
    });
  });

  test.each([
    [
      "a bundle of the Helm chart's images",
      { settings: { TARGET: null } },
      {},
      (bundle) => {
        return `  ✗ ${bundle} holds what the Helm chart runs, not Docker Compose, so nothing was updated or restarted. Save the release for Docker Compose: bash air-gap.sh save --compose --version 18.4.0`;
      },
    ],
    [
      "the Community Edition's images, for an install that runs the Enterprise Edition",
      {},
      { config: "APP_TAG=enterprise-release\n" },
      () => {
        return "  ✗ The bundle holds the Community Edition of OneUptime 18.4.0, and this install runs the Enterprise Edition (APP_TAG in config.env), so nothing was updated or restarted. Save the release again with --edition enterprise.";
      },
    ],
    [
      "images for another processor",
      { settings: { PLATFORM: "linux/arm64" } },
      {},
      () => {
        return "  ✗ The bundle holds images for linux/arm64, and this server is linux/amd64, where none of them would run, so nothing was updated or restarted. Save the release again with --platform linux/amd64.";
      },
    ],
    [
      "another release than ONEUPTIME_UPDATE_TO names",
      {},
      { env: { ONEUPTIME_UPDATE_TO: "18.5.0" } },
      () => {
        return "  ✗ ONEUPTIME_UPDATE_TO is 18.5.0, and the bundle holds 18.4.0, so nothing was updated or restarted. The bundle picks the release: leave ONEUPTIME_UPDATE_TO out, or bring 18.5.0 across in a bundle of its own.";
      },
    ],
  ])(
    "%s stops it before anything moves",
    (_case, bundleOptions, extra, said) => {
      const bundle = bundleOf(bundleOptions);

      return inWorkspace("18.3.0", extra.config, async (directory) => {
        const result = await runUpdate(directory, {
          running: "18.3.0",
          rules: fromBundle("18.4.0"),
          env: Object.assign(
            { ONEUPTIME_UPDATE_BUNDLE: bundle },
            extra.env || {},
          ),
        });

        expect(result.code).toBe(1);
        expect(result.out.lines).toContain(said(bundle));
        expect(result.git.calls).toEqual([]);
      });
    },
  );

  test("a folder that is not a bundle stops it, saying what is missing", () => {
    return inWorkspace("18.3.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        env: { ONEUPTIME_UPDATE_BUNDLE: directory },
      });

      expect(result.code).toBe(1);
      expect(result.out.lines[1]).toBe(
        `  ✗ ${directory} is not a folder air-gap.sh save wrote (bundle.env, images.txt and SHA256SUMS are missing), so nothing was updated or restarted.`,
      );
    });
  });

  test("a folder that is not a git checkout cannot take the bundle's files", () => {
    const bundle = bundleOf();

    return inWorkspace("18.3.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "18.3.0",
        rules: [["rev-parse --is-inside-work-tree", failure(128)]],
        env: { ONEUPTIME_UPDATE_BUNDLE: bundle },
      });

      expect(result.code).toBe(1);
      expect(result.out.text()).toContain(
        "This folder is not a git checkout, so the files of 18.4.0 in the bundle cannot replace its own, and nothing was updated or restarted.",
      );
      expect(result.backups.loaded).toBeUndefined();
    });
  });

  test("a jump across major versions is stopped as from GitHub, with a bundle for each one in turn", () => {
    const bundle = bundleOf();

    return inWorkspace("16.0.0", undefined, async (directory) => {
      const result = await runUpdate(directory, {
        running: "16.0.0",
        rules: fromBundle("18.4.0"),
        env: { ONEUPTIME_UPDATE_BUNDLE: bundle },
      });

      expect(result.code).toBe(1);
      expect(result.out.text()).toContain("skipping 17");
      expect(result.out.lines).toContain(
        "    Without internet access, bring each one across in a bundle of its own (bash air-gap.sh save --compose --version <version>) and update from each in turn: ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update",
      );
      expect(moved(result.git)).toEqual([]);
      expect(result.backups.loaded).toBeUndefined();
    });
  });
});

/*
 * #12895, with git: the Docker Compose guide's clone - the release branch's
 * newest commit alone - set to the stable channel by APP_TAG, then the
 * stable branch moving on, past the commit the clone began at, which git
 * holds no history before.
 */
describe("the stable channel, with git: a clone of one commit moves to the stable branch and follows it (#12895)", () => {
  let scratch;
  let origin;
  const commits = {};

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

  // A release on origin's release branch, tagged as OneUptime tags them.
  const release = (version) => {
    fs.writeFileSync(
      path.join(origin, "package.json"),
      JSON.stringify({
        name: "oneuptime",
        version: version,
        private: true,
        scripts: {
          update: ROOT_PACKAGE.scripts.update,
          start: 'echo "npm start" >> "$ONEUPTIME_TEST_CALLS"',
        },
      }),
    );
    git(origin, ["add", "--all"]);
    git(origin, ["commit", "--quiet", "-m", `OneUptime ${version}`]);
    git(origin, ["tag", version]);
    commits[version] = git(origin, ["rev-parse", "HEAD"]);
  };

  // What Scripts/Release/StableChannel.js's workflow does: a fast-forward.
  const promote = (version) => {
    git(origin, ["branch", "--force", "stable", commits[version]]);
  };

  beforeAll(() => {
    scratch = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-update-stable-"),
    );
    origin = path.join(scratch, "origin");
    fs.mkdirSync(origin);
    git(origin, ["init", "--quiet"]);
    git(origin, ["checkout", "--quiet", "-b", "release"]);
    fs.writeFileSync(
      path.join(origin, ".gitignore"),
      "config.env\n/.oneuptime/\n",
    );
    fs.writeFileSync(path.join(origin, "config.example.env"), TEMPLATE);
    scratchInstall(origin, {});

    for (const version of ["18.1.0", "18.2.0", "18.3.0", "18.4.0"]) {
      release(version);
    }

    git(origin, ["branch", "stable", commits["18.2.0"]]);
  });

  afterAll(() => {
    fs.rmSync(scratch, { recursive: true, force: true });
  });

  // The guide's clone, as of now, with APP_TAG=stable in its config.env.
  const install = (source) => {
    const directory = fs.mkdtempSync(path.join(scratch, "install-"));
    const folder = path.join(directory, "oneuptime");

    git(directory, [
      "clone",
      "--quiet",
      "--depth",
      "1",
      "--single-branch",
      "--branch",
      "release",
      `file://${source || origin}`,
      folder,
    ]);
    fs.writeFileSync(path.join(folder, "config.env"), "APP_TAG=stable\n");
    fakeDocker(path.join(directory, "bin"));

    expect(git(folder, ["rev-parse", "--is-shallow-repository"])).toBe("true");

    return { directory: directory, folder: folder };
  };

  // npm run update there, with `running` the release that runs.
  const update = (installed, running) => {
    const calls = path.join(installed.directory, "calls.log");

    fs.writeFileSync(calls, "");

    const result = spawnSync("npm", ["run", "update"], {
      cwd: installed.folder,
      env: npmEnvironment(path.join(installed.directory, "bin"), {
        HOME: scratch,
        GIT_CONFIG_NOSYSTEM: "1",
        ONEUPTIME_TEST_CALLS: calls,
        ONEUPTIME_TEST_RUNNING: running,
      }),
      encoding: "utf8",
      timeout: 120 * 1000,
    });

    return {
      status: result.status,
      output: `${result.stdout || ""}${result.stderr || ""}`,
      head: git(installed.folder, ["rev-parse", "HEAD"]),
      branch: spawnSync("git", ["symbolic-ref", "--quiet", "--short", "HEAD"], {
        cwd: installed.folder,
        env: gitEnvironment(),
        encoding: "utf8",
      }).stdout.trim(),
      calls: fs.readFileSync(calls, "utf8").trim().split("\n"),
    };
  };

  test("the release that runs is newer than the stable channel's: nothing moves, and nothing is pulled", () => {
    const installed = install();
    const result = update(installed, "18.4.0");

    expect(result.status).not.toBe(0);
    expect(result.output).toContain(
      "  ✗ APP_TAG in config.env is stable, whose newest release, 18.2.0 on the stable branch, is older than 18.4.0, which runs here.",
    );
    expect(result.branch).toBe("release");
    expect(result.head).toBe(commits["18.4.0"]);
    expect(result.calls).not.toContain("docker compose pull");
  });

  test("before the first promotion there is no stable branch: nothing moves, and git fetch still works", () => {
    const bare = fs.mkdtempSync(path.join(scratch, "no-stable-"));

    git(scratch, [
      "clone",
      "--quiet",
      "--bare",
      "--single-branch",
      "--branch",
      "release",
      origin,
      bare,
    ]);

    const installed = install(bare);
    const result = update(installed, "18.1.0");

    expect(result.status).not.toBe(0);
    expect(result.output).toContain(
      "  ✗ git fetch could not get origin/stable, the branch of the stable channel APP_TAG names, so nothing was updated or restarted.",
    );
    expect(result.output).toContain(
      "When it found no such branch, the stable channel has no release yet: set APP_TAG back to what it was until it has one.",
    );
    expect(result.branch).toBe("release");
    expect(result.calls).not.toContain("docker compose pull");
    // A fetch that names a branch the remote lacks fails, on any channel.
    expect(
      git(installed.folder, ["config", "--get-all", "remote.origin.fetch"]),
    ).toBe("+refs/heads/release:refs/remotes/origin/release");
    git(installed.folder, ["fetch", "--quiet"]);
  });

  test("an older release runs: the checkout moves to the stable branch, then follows it past the commit the clone began at", () => {
    const installed = install();
    let result = update(installed, "18.1.0");

    expect(result.status).toBe(0);
    expect(result.output).toContain(
      "  ✓ Moved this checkout from the release branch to stable, which npm run update follows from now on.",
    );
    expect(result.branch).toBe("stable");
    expect(result.head).toBe(commits["18.2.0"]);
    expect(result.calls.slice(-5)).toEqual(
      ["docker compose pull", "npm start"].concat(OLD_IMAGES_CALLS),
    );
    expect(
      git(installed.folder, ["rev-parse", "--abbrev-ref", "stable@{u}"]),
    ).toBe("origin/stable");

    // To the commit the clone began at, whose history git does not hold.
    promote("18.4.0");
    result = update(installed, "18.2.0");

    expect(result.status).toBe(0);
    expect(result.output).toContain("  ✓ Pulled the latest stable.");
    expect(result.head).toBe(commits["18.4.0"]);

    // And on, as git pull would.
    release("18.5.0");
    promote("18.5.0");
    result = update(installed, "18.4.0");

    expect(result.status).toBe(0);
    expect(result.output).toContain("  ✓ Pulled the latest stable.");
    expect(result.head).toBe(commits["18.5.0"]);
    expect(result.branch).toBe("stable");
  });
});

"use strict";

/**
 * Going back to an older release on Docker Compose (#12887).
 *
 * The upgrade guide's way back was to set APP_TAG to the release before and
 * run npm run update, which read that as an upgrade from the release APP_TAG
 * named to the checkout's ("Major version upgrade detected (17.3.0 ->
 * 18.3.0)"), and ran the older images with the newer release's compose
 * files. Now:
 *
 *   - npm run rollback (Scripts/Install/Rollback.js) goes back to the
 *     release npm start recorded before this one, or the one
 *     ONEUPTIME_ROLLBACK_TO names, through Update.js: that release's tag,
 *     APP_TAG pinned to it, its images and its npm start;
 *   - going back, npm run update reads the schema migrations since that
 *     release (Scripts/Install/RollbackCheck.js), and stops when one breaks
 *     it, naming the backup that release made;
 *   - ONEUPTIME_ROLLBACK_RESTORE puts that backup in the database's place
 *     first, with restore.sh --rollback;
 *   - APP_TAG set back by hand goes back the same way, with the files;
 *   - going back before 18.8.0, to a Node.js release, it names the workflow
 *     runs that wait, which that release cannot go on with (#17074);
 *   - an update whose release did not start is undone first: the release
 *     that ran until it is the one to go back to (#20827).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const { run: runUpdate } = require("../../Scripts/Install/Update");
const { run: runRollback } = require("../../Scripts/Install/Rollback");
const { recordedVersion } = require("../../Scripts/Install/RunningVersion");
const {
  MIGRATIONS_FOLDER,
  ROLLING_BACK_URL,
  checkGoingBack,
  versionOfBackup,
  backupsFolderOf,
  backupsMadeBy,
} = require("../../Scripts/Install/RollbackCheck");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const {
  AIR_GAPPED_COMPOSE_URL,
  SAVE_COMMAND,
} = require("../../Scripts/Install/ReleaseBundle");
const { gitEnvironment } = require("./Utils/DockerfileTemplate");
const { copyModulesOutsideInstall } = require("./Utils/InstallModules");
const { USERS, othersConfig } = require("./Utils/ConfigFileSystems");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);

// A schema migration as npm run generate-postgres-migration writes one.
function migration(name, up, down, marker) {
  return [
    'import { MigrationInterface, QueryRunner } from "typeorm";',
    "",
    `export class ${name} implements MigrationInterface {`,
    `  public name = "${name}";`,
    "",
    "  public async up(queryRunner: QueryRunner): Promise<void> {",
    marker ? `    // contract: unused since ${marker}` : null,
    `    await queryRunner.query(\`${up}\`);`,
    "  }",
    "",
    "  public async down(queryRunner: QueryRunner): Promise<void> {",
    `    await queryRunner.query(\`${down}\`);`,
    "  }",
    "}",
    "",
  ]
    .filter((line) => {
      return line !== null;
    })
    .join("\n");
}

const FIRST = "1717605043663-InitialMigration.ts";
const ADDS = "1809271000000-AddMonitorNote.ts";
const DROPS_UNUSED = "1809271020000-DropProjectLegacy.ts";
const DROPS_UNMARKED = "1809271010000-DropProjectOldFlag.ts";
const DROPS_USED = "1809271030000-DropProjectRecent.ts";

const SOURCES = {
  [FIRST]: migration(
    "InitialMigration1717605043663",
    'CREATE TABLE "Project" ("_id" uuid NOT NULL)',
    'DROP TABLE "Project"',
  ),
  // Adds a column: the release before never names it.
  [ADDS]: migration(
    "AddMonitorNote1809271000000",
    'ALTER TABLE "Monitor" ADD "note" character varying',
    'ALTER TABLE "Monitor" DROP COLUMN "note"',
  ),
  // Drops what nothing has used since 17.0.0: 17.3.0 runs without it.
  [DROPS_UNUSED]: migration(
    "DropProjectLegacy1809271020000",
    'ALTER TABLE "Project" DROP COLUMN "legacy"',
    'ALTER TABLE "Project" ADD "legacy" boolean',
    "17.0.0",
  ),
  // A drop from before the rule, which says nothing of who used it.
  [DROPS_UNMARKED]: migration(
    "DropProjectOldFlag1809271010000",
    'ALTER TABLE "Project" DROP COLUMN "oldFlag"',
    'ALTER TABLE "Project" ADD "oldFlag" boolean',
  ),
  // Drops what 18.0.0 stopped using, which 17.3.0 still uses.
  [DROPS_USED]: migration(
    "DropProjectRecent1809271030000",
    'ALTER TABLE "Project" DROP COLUMN "recent"',
    'ALTER TABLE "Project" ADD "recent" boolean',
    "18.0.0",
  ),
};

// The schema migrations of each release.
const RELEASES = {
  "17.3.0": [FIRST],
  "18.3.0": [FIRST, ADDS, DROPS_UNUSED],
  "18.4.0": [FIRST, ADDS, DROPS_UNMARKED, DROPS_UNUSED, DROPS_USED],
  // The last release on Node.js, and the first that is Rust.
  "18.7.6": [FIRST, ADDS],
  "18.8.0": [FIRST, ADDS, DROPS_UNUSED],
};

const BACKUP_OF_17 = "db-2026-12-01T0215Z-v17.3.0.backup";

const answer = (stdout) => {
  return { status: 0, stdout: stdout };
};

const failure = (status) => {
  return { status: status === undefined ? 1 : status, stdout: "" };
};

const commitOf = (version) => {
  return version.replace(/\./g, "").padEnd(40, "c");
};

/*
 * git, as a checkout of `head` with a tag for each release above sees it:
 * what it was asked, in order. `refuse`: what git answers a command that
 * starts with one of its keys instead, such as a checkout it refuses.
 */
function releaseGit(options) {
  const given = options || {};
  const head = given.head || "18.3.0";
  const refs = { HEAD: head };
  const calls = [];

  for (const version of Object.keys(RELEASES)) {
    refs[version] = version;
    refs[commitOf(version)] = version;
  }

  const runGit = (args) => {
    const command = args.join(" ");

    calls.push(command);

    if (given.notACheckout) {
      return failure(128);
    }

    const refused = Object.keys(given.refuse || {}).find((start) => {
      return command.startsWith(start);
    });

    if (refused !== undefined) {
      return given.refuse[refused];
    }

    if (args[0] === "rev-parse" && args[1] === "--verify") {
      const tag = args[3].replace(/^refs\/tags\//, "").replace("^{commit}", "");

      return RELEASES[tag] ? answer(`${commitOf(tag)}\n`) : failure();
    }

    if (args[0] === "rev-parse" && args[1] === "--abbrev-ref") {
      return answer("origin/release\n");
    }

    if (command === "rev-parse HEAD" || command === "rev-parse @{u}") {
      return answer(`${commitOf(head)}\n`);
    }

    if (args[0] === "symbolic-ref") {
      return answer("release\n");
    }

    if (args[0] === "ls-tree") {
      const version = refs[args[2]];

      return version && !given.cannotList
        ? answer(
            RELEASES[version]
              .map((file) => {
                return `${MIGRATIONS_FOLDER}/${file}\n`;
              })
              .join(""),
          )
        : failure(128);
    }

    if (args[0] === "show") {
      const ref = args[1].split(":")[0];
      const file = args[1].slice(ref.length + 1);
      const version = refs[ref];

      if (!version) {
        return failure(128);
      }

      return file === "package.json"
        ? answer(JSON.stringify({ version: version }))
        : answer(SOURCES[path.posix.basename(file)]);
    }

    if (args[0] === "status") {
      return answer(given.changedByHand ? " M docker-compose.yml\n" : "");
    }

    return answer("");
  };

  return {
    calls: calls,
    runGit: runGit,
    moves: () => {
      return calls.filter((command) => {
        return / checkout /.test(` ${command} `);
      });
    },
  };
}

function logger() {
  const lines = [];

  return {
    lines: lines,
    log: (line) => {
      lines.push(line);
    },
    text: () => {
      return lines.join("\n");
    },
  };
}

/*
 * A Compose install's folder at release `version`: package.json, the
 * template, config.env, what npm start recorded, and backups.
 */
function inInstall(version, options, body) {
  const given = options || {};
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-rollback-"),
  );

  fs.writeFileSync(
    path.join(directory, "package.json"),
    JSON.stringify({ version: version }),
  );
  fs.writeFileSync(path.join(directory, "config.example.env"), TEMPLATE);
  fs.writeFileSync(
    path.join(directory, "config.env"),
    given.config === undefined ? "APP_TAG=release\n" : given.config,
  );

  for (const [file, release] of [
    ["running-version", given.recorded],
    ["previous-version", given.previous],
  ]) {
    if (release) {
      fs.mkdirSync(path.join(directory, ".oneuptime"), { recursive: true });
      fs.writeFileSync(
        path.join(directory, ".oneuptime", file),
        `${release}\n`,
      );
    }
  }

  for (const name of given.backups || []) {
    fs.mkdirSync(path.join(directory, "Backups"), { recursive: true });
    fs.writeFileSync(path.join(directory, "Backups", name), "PGDMP");
  }

  return Promise.resolve()
    .then(() => {
      return body(directory);
    })
    .finally(() => {
      fs.rmSync(directory, { recursive: true, force: true });
    });
}

const appTagIn = (directory) => {
  return readSettings(
    fs.readFileSync(path.join(directory, "config.env"), "utf8"),
  ).get("APP_TAG");
};

/*
 * What a script did, with git, the backup, restore.sh, the pull and what
 * runs stubbed. `checkedOut(directory, tag)`: what a case's checkout of a
 * tag leaves in the folder, such as that release's package.json.
 */
async function stubbed(script, directory, options) {
  const given = options || {};
  const git = releaseGit(given.git);
  const out = logger();
  const backups = [];
  const restores = [];
  const diskChecks = [];
  const pulls = [];
  const code = await script({
    cwd: directory,
    log: out.log,
    runGit: (args, gitOptions) => {
      const result = git.runGit(args, gitOptions);

      if (
        given.checkedOut &&
        args.indexOf("checkout") !== -1 &&
        result.status === 0
      ) {
        given.checkedOut(directory, args[args.length - 1]);
      }

      return result;
    },
    // The pull, on the terminal (PullImages.js, #13109): after what, and refused when a case says so.
    runOnTerminal: (command, args) => {
      pulls.push({
        line: [command].concat(args).join(" "),
        after: git.calls.slice(),
        restores: restores.length,
      });
      return { status: given.pullFails ? 1 : 0 };
    },
    // docker compose, where a case's psql answers.
    runCommand: given.runCommand,
    getRunningVersion: () => {
      return given.running === undefined ? null : given.running;
    },
    // The disk and the images have their own suite (OldImages.test.js).
    checkBeforeUpdate: () => {
      diskChecks.push(git.calls.length);
      return true;
    },
    hasRoomToPull: () => {
      diskChecks.push(git.calls.length);
      return true;
    },
    // Nobody at the terminal, unless a case answers the backup question.
    isInteractive: Boolean(given.prompt),
    prompt: given.prompt,
    runBackup: () => {
      backups.push(git.calls.length);
      return { status: given.backupFails ? 1 : 0 };
    },
    runRestore: (args) => {
      restores.push({ args: args, after: git.calls.slice() });
      return { status: given.restoreFails ? 1 : 0 };
    },
    argv: [],
    env: given.env || {},
    // A config.env as another user sees it (#13038): a file system and a user of the test's own.
    fileSystem: given.fileSystem,
    uid: given.uid,
  });

  return {
    code: code,
    git: git,
    out: out,
    backups: backups,
    restores: restores,
    diskChecks: diskChecks,
    pulls: pulls,
  };
}

describe("the schema migrations since an older release (RollbackCheck.js)", () => {
  test("are the ones the newer commit has and the older one does not, read with git, each held to the rule", () => {
    const git = releaseGit({ head: "18.4.0" });
    const check = checkGoingBack({
      runGit: git.runGit,
      cwd: "/x",
      from: { version: "18.4.0", ref: "HEAD" },
      to: { version: "17.3.0", ref: commitOf("17.3.0") },
    });

    expect(check).toEqual({
      checked: true,
      reason: null,
      since: 4,
      breaking: [
        {
          file: DROPS_UNMARKED,
          why: 'it drops the column "oldFlag" of "Project"',
        },
        {
          file: DROPS_USED,
          why: "it drops what OneUptime has not used since 18.0.0, and 17.3.0 is older",
        },
      ],
      unread: [],
    });
    expect(git.calls).toContain(
      `ls-tree --name-only HEAD -- ${MIGRATIONS_FOLDER}/`,
    );
    expect(git.calls).toContain(
      `ls-tree --name-only ${commitOf("17.3.0")} -- ${MIGRATIONS_FOLDER}/`,
    );
    // Only the migrations since it are read.
    expect(git.calls).not.toContain(`show HEAD:${MIGRATIONS_FOLDER}/${FIRST}`);

    // 18.0.0 stopped using what DROPS_USED drops: 18.0.0 runs without it.
    expect(
      checkGoingBack({
        runGit: releaseGit({ head: "18.4.0" }).runGit,
        cwd: "/x",
        from: { version: "18.4.0", ref: "HEAD" },
        to: { version: "18.3.0", ref: "18.3.0" },
      }).breaking.map((migration) => {
        return migration.file;
      }),
    ).toEqual([DROPS_UNMARKED]);
  });

  test("what git cannot list is not checked, and says why; a migration git cannot show is one nobody could read, not one that breaks it (#18703)", () => {
    expect(
      checkGoingBack({
        runGit: releaseGit({ cannotList: true }).runGit,
        cwd: "/x",
        from: { version: "18.3.0", ref: "HEAD" },
        to: { version: "17.3.0", ref: "17.3.0" },
      }),
    ).toEqual({
      checked: false,
      reason: "git could not list the schema migrations of 18.3.0",
    });
    expect(
      checkGoingBack({
        runGit: releaseGit().runGit,
        cwd: "/x",
        from: { version: "18.3.0", ref: "HEAD" },
        to: { version: "17.3.0", ref: "no-such-tag" },
      }).reason,
    ).toBe("git could not list the schema migrations of 17.3.0");
    expect(
      checkGoingBack({
        runGit: releaseGit().runGit,
        cwd: "/x",
        from: { version: "18.3.0", ref: null },
        to: { version: "17.3.0", ref: null },
        unreadable: "this folder is not a git checkout",
      }),
    ).toEqual({
      checked: false,
      reason: "this folder is not a git checkout",
    });

    const unreadable = releaseGit({ head: "18.3.0" });
    const runGit = (args) => {
      return args[0] === "show" ? failure(128) : unreadable.runGit(args);
    };

    expect(
      checkGoingBack({
        runGit: runGit,
        cwd: "/x",
        from: { version: "18.3.0", ref: "HEAD" },
        to: { version: "17.3.0", ref: "17.3.0" },
      }),
    ).toEqual({
      checked: true,
      reason: null,
      since: 2,
      breaking: [],
      unread: [ADDS, DROPS_UNUSED],
    });
  });

  test("lists a release's migrations from a real git checkout of this repository, as it names them", () => {
    const listed = spawnSync(
      "git",
      ["ls-tree", "--name-only", "HEAD", "--", `${MIGRATIONS_FOLDER}/`],
      { cwd: REPO_ROOT, env: gitEnvironment(), encoding: "utf8" },
    );

    if (listed.status !== 0) {
      // A source archive, not a checkout: the stubs above stand for git.
      return;
    }

    const check = checkGoingBack({
      runGit: (args, options) => {
        return spawnSync("git", args, {
          cwd: options.cwd,
          env: gitEnvironment(),
          encoding: "utf8",
        });
      },
      cwd: REPO_ROOT,
      from: { version: "18.3.0", ref: "HEAD" },
      to: { version: "18.3.0", ref: "HEAD" },
    });

    expect(check).toEqual({
      checked: true,
      reason: null,
      since: 0,
      breaking: [],
      unread: [],
    });
  });
});

describe("the backups a release made (RollbackCheck.js)", () => {
  test("are read from their names, newest first, npm run backup's and restore.sh's own", () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-backups-"));

    try {
      for (const name of [
        "db-2026-11-20T0215Z-v17.3.0.backup",
        BACKUP_OF_17,
        "before-restore-2026-11-25T1010Z-v17.3.0.backup",
        "db-2026-12-02T0215Z-v18.3.0.backup",
        "db-2026-11-30T0215Z-vunknown.backup",
        "db-17.backup",
        "db-2026-12-03T0215Z-v17.3.0.backup.partial",
      ]) {
        fs.writeFileSync(path.join(folder, name), "PGDMP");
      }

      expect(backupsMadeBy(folder, "17.3.0")).toEqual([
        BACKUP_OF_17,
        "before-restore-2026-11-25T1010Z-v17.3.0.backup",
        "db-2026-11-20T0215Z-v17.3.0.backup",
      ]);
      expect(backupsMadeBy(path.join(folder, "none"), "17.3.0")).toEqual([]);
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }

    expect(versionOfBackup(BACKUP_OF_17)).toBe("17.3.0");
    expect(versionOfBackup(`/srv/Backups/${BACKUP_OF_17}`)).toBe("17.3.0");
    expect(versionOfBackup("db-2026-11-30T0215Z-vunknown.backup")).toBe(null);
    expect(versionOfBackup("db-17.backup")).toBe(null);
  });

  test("in the folder backup.sh and restore.sh resolve", () => {
    const backupSource = fs.readFileSync(
      path.join(REPO_ROOT, "backup.sh"),
      "utf8",
    );

    // backup.sh's resolve_backup_directory, which restore.sh repeats.
    expect(backupSource).toContain('local dir="${1:-./Backups}"');
    expect(backupSource).toContain(
      'if [ "$dir" = "/Backups" ] && [ ! -d "/Backups" ]; then',
    );
    expect(backupsFolderOf("/srv/oneuptime", "")).toBe(
      "/srv/oneuptime/Backups",
    );
    expect(backupsFolderOf("/srv/oneuptime", "./Backups")).toBe(
      "/srv/oneuptime/Backups",
    );
    expect(backupsFolderOf("/srv/oneuptime", "dumps/db")).toBe(
      "/srv/oneuptime/dumps/db",
    );
    expect(backupsFolderOf("/srv/oneuptime", "/mnt/dumps")).toBe("/mnt/dumps");
    expect(
      backupsFolderOf("/srv/oneuptime", "/Backups", {
        existsSync: () => {
          return false;
        },
      }),
    ).toBe("/srv/oneuptime/Backups");
    expect(
      backupsFolderOf("/srv/oneuptime", "/Backups", {
        existsSync: () => {
          return true;
        },
      }),
    ).toBe("/Backups");
  });
});

describe("npm run update going back to an older release (#12887)", () => {
  test("ONEUPTIME_UPDATE_TO an older major version: no major-version wording or guard, the migrations since it read, then its tag and APP_TAG", () => {
    return inInstall("18.3.0", {}, async (directory) => {
      const result = await stubbed(runUpdate, directory, {
        running: "18.3.0",
        env: { ONEUPTIME_UPDATE_TO: "17.3.0", ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      expect(result.out.text()).not.toContain("Major version");
      expect(result.out.text()).not.toContain("skipping");
      expect(result.out.lines).toContain(
        "  ✓ 17.3.0 is older than 18.3.0, which runs here. Going back leaves the database as 18.3.0 left it, with what was written since: none of the 2 schema migrations since 17.3.0 removes or changes what 17.3.0 uses.",
      );
      expect(result.git.calls).toContain(
        `ls-tree --name-only ${commitOf("17.3.0")} -- ${MIGRATIONS_FOLDER}/`,
      );
      expect(result.git.moves()).toEqual([
        "-c advice.detachedHead=false checkout --quiet 17.3.0",
      ]);
      expect(appTagIn(directory)).toBe("17.3.0");
    });
  });

  test("a migration since it that breaks it stops the update before the backup or anything else, naming the newest backup it made", () => {
    return inInstall(
      "18.4.0",
      {
        backups: [
          "db-2026-11-20T0215Z-v17.3.0.backup",
          BACKUP_OF_17,
          "db-2026-12-02T0215Z-v18.4.0.backup",
        ],
      },
      async (directory) => {
        const result = await stubbed(runUpdate, directory, {
          running: "18.4.0",
          git: { head: "18.4.0" },
          env: { ONEUPTIME_UPDATE_TO: "17.3.0", ONEUPTIME_RUN_BACKUP: "true" },
        });

        expect(result.code).toBe(1);
        expect(result.out.lines.slice(-7)).toEqual([
          "  ✗ Going back to 17.3.0 would leave it on a database it cannot use, so nothing was updated or restarted, and the checkout is where it was.",
          "    These 2 schema migrations since 17.3.0, which the database has, break it:",
          `      ${DROPS_UNMARKED}: it drops the column "oldFlag" of "Project"`,
          `      ${DROPS_USED}: it drops what OneUptime has not used since 18.0.0, and 17.3.0 is older`,
          `    Go back with ${BACKUP_OF_17}, the newest backup 17.3.0 made, instead. It takes the database's place, so what was written since that backup is lost:`,
          `       ONEUPTIME_ROLLBACK_RESTORE=${BACKUP_OF_17} npm run rollback`,
          `    Or stay on 18.4.0. How to roll back: ${ROLLING_BACK_URL}`,
        ]);
        expect(result.backups).toEqual([]);
        expect(result.git.moves()).toEqual([]);
        expect(appTagIn(directory)).toBe("release");
      },
    );
  });

  test("migrations since it that nobody can read stop the update too, and are said to be unread, not to break it (#18703)", () => {
    return inInstall(
      "18.3.0",
      { backups: [BACKUP_OF_17] },
      async (directory) => {
        const result = await stubbed(runUpdate, directory, {
          running: "18.3.0",
          git: {
            refuse: { [`show HEAD:${MIGRATIONS_FOLDER}/`]: failure(128) },
          },
          env: { ONEUPTIME_UPDATE_TO: "17.3.0", ONEUPTIME_RUN_BACKUP: "true" },
        });

        expect(result.code).toBe(1);
        expect(result.out.lines.slice(-7)).toEqual([
          "  ✗ Whether 17.3.0 can use the database as 18.3.0 left it is not known, so nothing was updated or restarted, and the checkout is where it was.",
          "    These 2 schema migrations since 17.3.0, which the database has, could not be read, so whether 17.3.0 works on what they left is not known:",
          `      ${ADDS}`,
          `      ${DROPS_UNUSED}`,
          `    Go back with ${BACKUP_OF_17}, the newest backup 17.3.0 made, instead. It takes the database's place, so what was written since that backup is lost:`,
          `       ONEUPTIME_ROLLBACK_RESTORE=${BACKUP_OF_17} npm run rollback`,
          `    Or stay on 18.3.0. How to roll back: ${ROLLING_BACK_URL}`,
        ]);
        expect(result.backups).toEqual([]);
        expect(result.git.moves()).toEqual([]);
        expect(appTagIn(directory)).toBe("release");
      },
    );
  });

  test("with no backup that release made, it says where it looked, and how to name one", () => {
    return inInstall(
      "18.4.0",
      { config: "APP_TAG=release\nDATABASE_RESTORE_DIRECTORY=./dumps\n" },
      async (directory) => {
        const result = await stubbed(runUpdate, directory, {
          running: "18.4.0",
          git: { head: "18.4.0" },
          env: { ONEUPTIME_UPDATE_TO: "17.3.0" },
        });

        expect(result.code).toBe(1);
        expect(result.out.lines.slice(-3)).toEqual([
          "    dumps holds no backup 17.3.0 made. Go back with the one you took before upgrading from 17.3.0 instead. It takes the database's place, so what was written since that backup is lost:",
          "       ONEUPTIME_ROLLBACK_TO=17.3.0 ONEUPTIME_ROLLBACK_RESTORE=<that backup> npm run rollback",
          `    Or stay on 18.4.0. How to roll back: ${ROLLING_BACK_URL}`,
        ]);
      },
    );
  });

  test("a check git cannot make is said, and the update goes back as before", () => {
    return inInstall("18.3.0", {}, async (directory) => {
      const result = await stubbed(runUpdate, directory, {
        running: "18.3.0",
        git: { cannotList: true },
        env: { ONEUPTIME_UPDATE_TO: "17.3.0", ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      expect(result.out.lines).toContain(
        `  ! 17.3.0 is older than 18.3.0, which runs here. Going back does not undo 18.3.0's database migrations, and whether 17.3.0 runs on them could not be checked (git could not list the schema migrations of 18.3.0): if OneUptime does not start, restore the backup you took before upgrading to 18.3.0. How to roll back: ${ROLLING_BACK_URL}`,
      );
      expect(result.git.moves()).toEqual([
        "-c advice.detachedHead=false checkout --quiet 17.3.0",
      ]);
    });
  });

  test("after a rollback that restored nothing, the migrations of the newer release that ran last are the ones read", () => {
    return inInstall("18.3.0", { previous: "18.4.0" }, async (directory) => {
      const result = await stubbed(runUpdate, directory, {
        running: "18.3.0",
        env: { ONEUPTIME_UPDATE_TO: "17.3.0" },
      });

      expect(result.code).toBe(1);
      expect(result.git.calls).toContain(
        `ls-tree --name-only 18.4.0 -- ${MIGRATIONS_FOLDER}/`,
      );
      expect(result.out.text()).toContain(
        "These 2 schema migrations since 17.3.0, which the database has, break it:",
      );
    });
  });

  test.each([
    ["17.3.0", "17.3.0"],
    ["enterprise-17.3.0", "enterprise-17.3.0"],
  ])(
    "APP_TAG set back by hand to %s, as the guide once said: back to that release with its files, not an upgrade to the checkout's",
    (appTag, pinned) => {
      return inInstall(
        "18.3.0",
        { config: `APP_TAG=${appTag}\n` },
        async (directory) => {
          const result = await stubbed(runUpdate, directory, {
            running: "18.3.0",
            env: { ONEUPTIME_SKIP_BACKUP: "true" },
          });

          expect(result.code).toBe(0);
          expect(result.out.lines).toContain(
            `  ! APP_TAG in config.env is ${appTag}, older than 18.3.0, which runs here, so this update goes back to 17.3.0, with 17.3.0's files as well as its images.`,
          );
          expect(result.out.text()).not.toContain("Major version");
          expect(result.git.calls).toContain("fetch --tags");
          expect(result.git.moves()).toEqual([
            "-c advice.detachedHead=false checkout --quiet 17.3.0",
          ]);
          expect(appTagIn(directory)).toBe(pinned);
        },
      );
    },
  );

  test("APP_TAG set back in a folder that is no git checkout: stopped, since its files cannot follow", () => {
    return inInstall(
      "18.3.0",
      { config: "APP_TAG=17.3.0\n" },
      async (directory) => {
        const result = await stubbed(runUpdate, directory, {
          running: "18.3.0",
          git: { notACheckout: true },
        });

        expect(result.code).toBe(1);
        expect(result.out.lines[result.out.lines.length - 1]).toBe(
          "  ✗ This folder is not a git checkout, so its files cannot go back to 17.3.0's with the images, and nothing was updated or restarted. Put 17.3.0's files in this folder, keeping config.env, then run npm run update again.",
        );
      },
    );
  });

  test("APP_TAG pinned at the release that runs, or at a newer one, is no rollback", () => {
    return inInstall(
      "18.3.0",
      { config: "APP_TAG=18.3.0\n" },
      async (directory) => {
        const pinned = await stubbed(runUpdate, directory, {
          running: "18.3.0",
          env: { ONEUPTIME_SKIP_BACKUP: "true" },
        });

        expect(pinned.code).toBe(0);
        expect(pinned.out.text()).not.toContain("goes back");
        expect(pinned.git.calls).not.toContain("fetch --tags");

        fs.writeFileSync(
          path.join(directory, "config.env"),
          "APP_TAG=18.4.0\n",
        );

        const newer = await stubbed(runUpdate, directory, {
          running: "18.3.0",
          env: { ONEUPTIME_SKIP_BACKUP: "true" },
        });

        // APP_TAG=18.4.0 differs from the 18.3.0 branch, so update stops for
        // the tag/branch mismatch rather than treating it as a rollback.
        expect(newer.code).toBe(1);
        expect(newer.out.text()).not.toContain("goes back");
        expect(newer.out.text()).toContain("APP_TAG in config.env is 18.4.0");
        expect(appTagIn(directory)).toBe("18.4.0");
      },
    );
  });
});

describe("npm run rollback (Scripts/Install/Rollback.js)", () => {
  test("goes back to the release npm start recorded before this one, through npm run update's checks and moves", () => {
    return inInstall("18.3.0", { previous: "17.3.0" }, async (directory) => {
      const result = await stubbed(runRollback, directory, {
        running: "18.3.0",
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      expect(result.out.lines.slice(0, 3)).toEqual([
        "Rolling OneUptime back:",
        "  ✓ Going back from 18.3.0 to 17.3.0.",
        "  ✓ 17.3.0 is older than 18.3.0, which runs here. Going back leaves the database as 18.3.0 left it, with what was written since: none of the 2 schema migrations since 17.3.0 removes or changes what 17.3.0 uses.",
      ]);
      expect(result.out.text()).not.toContain("Updating OneUptime");
      expect(result.out.text()).not.toContain("Major version");
      expect(result.git.moves()).toEqual([
        "-c advice.detachedHead=false checkout --quiet 17.3.0",
      ]);
      expect(appTagIn(directory)).toBe("17.3.0");
      expect(result.restores).toEqual([]);
      // No stop on an estimate of the disk on the way back (#12845).
      expect(result.diskChecks).toEqual([]);
    });
  });

  // #13038: run by a user who cannot read config.env, whose it is comes first.
  test("another user's config.env: says whose it is and what to run, with nothing read, restored or moved", () => {
    return inInstall(
      "18.3.0",
      { previous: "17.3.0", backups: ["db-17.3.0-2026-12-01.backup"] },
      async (directory) => {
        const result = await stubbed(runRollback, directory, {
          running: "18.3.0",
          fileSystem: othersConfig(directory),
          uid: USERS.bob,
          env: { ONEUPTIME_ROLLBACK_RESTORE: "db-17.3.0-2026-12-01.backup" },
        });

        expect(result.code).toBe(1);
        expect(result.out.lines).toEqual([
          "Rolling OneUptime back:",
          "  ✗ config.env is here, but bob cannot read it: it belongs to alice, with mode 600. It holds OneUptime's passwords and keys, so only its owner reads it. Nothing was changed.",
          "    Run npm run rollback as alice, or make config.env yours: sudo chown bob config.env",
        ]);
        expect(result.git.calls).toEqual([]);
        expect(result.restores).toEqual([]);
        expect(appTagIn(directory)).toBe("release");
      },
    );
  });

  test("ONEUPTIME_ROLLBACK_TO names the release instead, held to the same check", () => {
    return inInstall("18.4.0", { previous: "18.3.0" }, async (directory) => {
      const result = await stubbed(runRollback, directory, {
        running: "18.4.0",
        git: { head: "18.4.0" },
        env: { ONEUPTIME_ROLLBACK_TO: "v17.3.0" },
      });

      expect(result.code).toBe(1);
      expect(result.out.lines[1]).toBe("  ✓ Going back from 18.4.0 to 17.3.0.");
      expect(result.out.text()).toContain(
        "Going back to 17.3.0 would leave it on a database it cannot use",
      );
    });
  });

  test.each([
    [
      "nothing recorded and nothing named",
      { running: "18.3.0" },
      {},
      "  ✗ Nothing here says which release ran before 18.3.0, so nothing was changed: npm start records it when the release that runs changes. Name the release to go back to: ONEUPTIME_ROLLBACK_TO=<version> npm run rollback",
    ],
    [
      "a release before it that is newer: a rollback ran last",
      { running: "18.3.0" },
      { previous: "18.4.0" },
      "  ✗ 18.4.0 is newer than 18.3.0, which runs here, and npm run rollback only goes back, so nothing was changed. To go to 18.4.0, run ONEUPTIME_UPDATE_TO=18.4.0 npm run update. To go back further, name the release: ONEUPTIME_ROLLBACK_TO=<version> npm run rollback",
    ],
    [
      "the release that runs",
      { running: "18.3.0", env: { ONEUPTIME_ROLLBACK_TO: "18.3.0" } },
      {},
      "  ✗ OneUptime 18.3.0 runs here already, so nothing was changed.",
    ],
    [
      "no release at all",
      { running: "18.3.0", env: { ONEUPTIME_ROLLBACK_TO: "previous" } },
      {},
      "  ✗ ONEUPTIME_ROLLBACK_TO is previous, which names no release, so nothing was changed. Write a release's version, such as 17.3.0.",
    ],
    [
      "nothing that says what runs",
      {
        running: {
          version: null,
          source: null,
          answered: false,
          containers: 0,
        },
      },
      { previous: "17.3.0" },
      "  ✗ Could not tell which release of OneUptime runs here (Docker did not answer), so there is nothing to go back from, and nothing was changed. Start OneUptime with npm start and run npm run rollback again, or go to a release by its version: ONEUPTIME_UPDATE_TO=<version> npm run update",
    ],
    [
      "a folder that is no git checkout",
      { running: "18.3.0", git: { notACheckout: true } },
      { previous: "17.3.0" },
      `  ✗ This folder is not a git checkout, so npm run rollback cannot put 17.3.0's files here, and nothing was changed. Put 17.3.0's files in this folder, keeping config.env and the backups, set APP_TAG in config.env to 17.3.0, and run npm start. How to roll back: ${ROLLING_BACK_URL}`,
    ],
  ])("stops, changing nothing: %s", (_case, options, install, said) => {
    return inInstall("18.3.0", install, async (directory) => {
      const result = await stubbed(runRollback, directory, options);

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([said]);
      expect(result.git.moves()).toEqual([]);
      expect(result.restores).toEqual([]);
      expect(appTagIn(directory)).toBe("release");
    });
  });

  test("ONEUPTIME_ROLLBACK_RESTORE: the release that made the backup, put in the database's place with restore.sh --rollback once every check has passed, before the checkout moves", () => {
    return inInstall(
      "18.4.0",
      { backups: [BACKUP_OF_17] },
      async (directory) => {
        const result = await stubbed(runRollback, directory, {
          running: "18.4.0",
          git: { head: "18.4.0" },
          env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 },
        });

        expect(result.code).toBe(0);
        expect(result.out.lines.slice(0, 3)).toEqual([
          "Rolling OneUptime back:",
          `  ✓ Going back from 18.4.0 to 17.3.0, on the backup ${BACKUP_OF_17}.`,
          `  ✓ 17.3.0 is older than 18.4.0, which runs here. The backup ${BACKUP_OF_17}, which 17.3.0 made, takes the database's place before 17.3.0 starts, so 18.4.0's schema migrations go, with what was written since that backup.`,
        ]);
        // No check of the migrations, which the backup does not have.
        expect(
          result.git.calls.filter((command) => {
            return command.startsWith("ls-tree");
          }),
        ).toEqual([]);
        // restore.sh saves the database it replaces: no second backup.
        expect(result.backups).toEqual([]);
        expect(result.restores).toHaveLength(1);
        expect(result.restores[0].args).toEqual(["--rollback", BACKUP_OF_17]);
        // After the tag was found and git said the checkout can move, before it moved.
        expect(result.restores[0].after).toContain(
          `rev-parse --verify --quiet refs/tags/17.3.0^{commit}`,
        );
        expect(result.restores[0].after.slice(-1)).toEqual([
          "status --porcelain --untracked-files=no",
        ]);
        expect(result.git.moves()).toEqual([
          "-c advice.detachedHead=false checkout --quiet 17.3.0",
        ]);
        expect(appTagIn(directory)).toBe("17.3.0");
      },
    );
  });

  test("a backup is named in Backups or by its path; one whose name says no release needs ONEUPTIME_ROLLBACK_TO, and one of another release is refused", () => {
    return inInstall(
      "18.3.0",
      { backups: ["db-17.backup", BACKUP_OF_17] },
      async (directory) => {
        const unnamed = await stubbed(runRollback, directory, {
          running: "18.3.0",
          env: { ONEUPTIME_ROLLBACK_RESTORE: "db-17.backup" },
        });

        expect(unnamed.code).toBe(1);
        expect(unnamed.out.lines.slice(-1)).toEqual([
          "  ✗ db-17.backup does not say which release of OneUptime made it, so nothing was changed. Name that release as well: ONEUPTIME_ROLLBACK_TO=<version> ONEUPTIME_ROLLBACK_RESTORE=db-17.backup npm run rollback",
        ]);

        const named = await stubbed(runRollback, directory, {
          running: "18.3.0",
          env: {
            ONEUPTIME_ROLLBACK_TO: "17.3.0",
            ONEUPTIME_ROLLBACK_RESTORE: "./Backups/db-17.backup",
          },
        });

        expect(named.code).toBe(0);
        expect(named.restores[0].args).toEqual([
          "--rollback",
          "./Backups/db-17.backup",
        ]);

        const other = await stubbed(runRollback, directory, {
          running: "18.3.0",
          env: {
            ONEUPTIME_ROLLBACK_TO: "18.2.1",
            ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17,
          },
        });

        expect(other.code).toBe(1);
        expect(other.out.lines.slice(-1)).toEqual([
          `  ✗ OneUptime 17.3.0 made ${BACKUP_OF_17}, not 18.2.1, so nothing was changed. A backup restores onto the release that made it: name a backup 18.2.1 made, or leave ONEUPTIME_ROLLBACK_TO out to go back to 17.3.0.`,
        ]);

        const missing = await stubbed(runRollback, directory, {
          running: "18.3.0",
          env: {
            ONEUPTIME_ROLLBACK_RESTORE: "db-2026-12-02T0215Z-v17.3.0.backup",
          },
        });

        expect(missing.code).toBe(1);
        expect(missing.out.lines.slice(-1)).toEqual([
          `  ✗ ONEUPTIME_ROLLBACK_RESTORE names db-2026-12-02T0215Z-v17.3.0.backup, and ${path.join(directory, "Backups", "db-2026-12-02T0215Z-v17.3.0.backup")} is no backup (it is not there, or it is empty), so nothing was changed. npm run restore lists the backups there are.`,
        ]);
        expect(
          [other, missing, unnamed].map((result) => {
            return result.restores.length + result.git.moves().length;
          }),
        ).toEqual([0, 0, 0]);
      },
    );
  });

  test("files changed by hand, or a restore that does not go through, stop it with the database and the checkout as they were", () => {
    return inInstall(
      "18.3.0",
      { backups: [BACKUP_OF_17] },
      async (directory) => {
        const changed = await stubbed(runRollback, directory, {
          running: "18.3.0",
          git: { changedByHand: true },
          env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 },
        });

        expect(changed.code).toBe(1);
        expect(changed.restores).toEqual([]);
        expect(changed.out.lines.slice(-1)).toEqual([
          "  ✗ Files changed in this folder by hand (git status shows them) could keep git from checking out 17.3.0 once the backup is in place, so nothing was restored or changed. Put your changes in docker-compose.override.yml or config.env instead, then run npm run rollback again.",
        ]);

        const refused = await stubbed(runRollback, directory, {
          running: "18.3.0",
          restoreFails: true,
          env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 },
        });

        expect(refused.code).toBe(1);
        expect(refused.restores).toHaveLength(1);
        expect(refused.out.lines.slice(-1)).toEqual([
          `  ✗ restore.sh did not restore ${BACKUP_OF_17}, so nothing was rolled back: the database is as it was, and the checkout where it was. restore.sh says why above.`,
        ]);
        expect(
          [changed, refused].map((result) => {
            return result.git.moves().length;
          }),
        ).toEqual([0, 0]);
        expect(appTagIn(directory)).toBe("release");
      },
    );
  });

  test("is npm run update's chain with Rollback.js first: the images and npm start of the release it went back to", () => {
    /*
     * Rollback.js pulls the images, through Update.js, and says where things
     * stand when it cannot (#13109); nothing with a release bundle, whose
     * images it loads (#12978).
     */
    expect(ROOT_PACKAGE.scripts.rollback).toBe(
      "node ./Scripts/Install/Rollback.js && npm run start && node ./Scripts/Install/OldImages.js --after-update",
    );
    expect(ROOT_PACKAGE.scripts.rollback.split(" && ").slice(1)).toEqual(
      ROOT_PACKAGE.scripts.update.split(" && ").slice(1),
    );
  });
});

/*
 * The pull of the release npm run rollback goes back to (#13109): Update.js
 * runs it once the checkout and config.env have gone back, and one that
 * fails says where things stand - with ONEUPTIME_ROLLBACK_RESTORE, that
 * restore.sh has stopped OneUptime on the backup - and what to run once
 * Docker can pull.
 */
/*
 * The Rust server keeps what wakes a waiting workflow run in PostgreSQL, and
 * the Node.js releases before 18.8.0 kept it in Valkey.
 */
describe("npm run rollback after an update whose release did not start (#20827)", () => {
  // The update to 18.8.0 moved the files, and its npm start failed: 18.7.6 was the last that ran.
  const inUpdated = (body) => {
    return inInstall(
      "18.8.0",
      { recorded: "18.7.6", previous: "18.3.0" },
      body,
    );
  };
  const rolledBack = (directory, options) => {
    return stubbed(
      runRollback,
      directory,
      Object.assign(
        {
          git: { head: "18.8.0" },
          runCommand: () => {
            throw new Error("asked for the workflow runs that wait");
          },
        },
        options,
      ),
    );
  };

  test("goes back to the release that serves still, and records whose migrations the database may have", () => {
    return inUpdated(async (directory) => {
      const result = await rolledBack(directory, { running: "18.7.6" });

      expect(result.code).toBe(0);
      expect(result.out.lines.slice(0, 3)).toEqual([
        "Rolling OneUptime back:",
        "  ✓ Going back from 18.8.0 to 18.7.6.",
        "  ✓ 18.7.6 is older than 18.8.0, whose files are here. Going back leaves the database as 18.8.0 left it, with what was written since: none of the 1 schema migrations since 18.7.6 removes or changes what 18.7.6 uses.",
      ]);
      expect(result.git.moves()).toEqual([
        "-c advice.detachedHead=false checkout --quiet 18.7.6",
      ]);
      expect(appTagIn(directory)).toBe("18.7.6");
      // npm start, which records 18.7.6 next, puts this one in previous-version.
      expect(recordedVersion(directory)).toBe("18.8.0");
    });
  });

  test("goes back to it too when it was stopped for the one that did not start", () => {
    return inUpdated(async (directory) => {
      const result = await rolledBack(directory, {
        running: "18.8.0",
        runCommand: () => {
          return { status: 0, stdout: "" };
        },
      });

      expect(result.code).toBe(0);
      expect(result.out.lines[1]).toBe("  ✓ Going back from 18.8.0 to 18.7.6.");
      expect(appTagIn(directory)).toBe("18.7.6");
    });
  });

  test("a pull that fails says which release still runs", () => {
    return inUpdated(async (directory) => {
      const result = await rolledBack(directory, {
        running: "18.7.6",
        pullFails: true,
      });

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([
        "  ✗ 18.7.6's images could not be pulled, so OneUptime 18.7.6 still runs as it was. Once Docker can pull them (it says why above), run npm run rollback again.",
      ]);
    });
  });

  test.each([
    [
      "18.8.0",
      "  ✗ 18.8.0's files are here already, and OneUptime 18.7.6 runs: npm start starts 18.8.0. Nothing was changed.",
    ],
    [
      "18.9.0",
      "  ✗ 18.9.0 is newer than 18.8.0, whose files are here, and npm run rollback only goes back, so nothing was changed. To go to 18.9.0, run ONEUPTIME_UPDATE_TO=18.9.0 npm run update.",
    ],
  ])("ONEUPTIME_ROLLBACK_TO=%s goes nowhere", (named, said) => {
    return inUpdated(async (directory) => {
      const result = await rolledBack(directory, {
        running: "18.7.6",
        env: { ONEUPTIME_ROLLBACK_TO: named },
      });

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([said]);
      expect(result.git.moves()).toEqual([]);
    });
  });
});

describe("the workflow runs that wait as npm run rollback goes back to a Node.js release (#17074)", () => {
  const waitingRun = (run) => {
    return `oneuptime-waiting-run:${JSON.stringify(run)}\n`;
  };

  // The rollback from `running` to `previous`, with what psql answers, and what psql was asked.
  const goBack = async (running, previous, psql, options) => {
    const asked = [];
    const result = await inInstall(
      running,
      Object.assign({ previous: previous }, options),
      (directory) => {
        return stubbed(
          runRollback,
          directory,
          Object.assign(
            {
              running: running,
              git: { head: running },
              runCommand: (command, args, given) => {
                asked.push({
                  line: [command].concat(args.slice(0, 4)).join(" "),
                  sql: given.input,
                });
                return psql;
              },
            },
            (options || {}).script,
          ),
        );
      },
    );

    return Object.assign(result, { asked: asked });
  };

  test("are named before anything changes, with what to do about them", async () => {
    const { code, out, asked, git } = await goBack("18.8.0", "18.7.6", {
      status: 0,
      stdout: waitingRun({
        workflow: "Nightly clean-up",
        project: "Acme",
        dueAt: "2026-12-24 15:02",
        all: 1,
      }),
    });

    expect(code).toBe(0);
    expect(git.moves()).toHaveLength(1);
    expect(asked).toHaveLength(1);
    expect(asked[0].line).toBe("docker compose exec -T postgres");
    expect(asked[0].sql).toContain(`"workflowStatus" = 'Waiting'`);
    expect(out.text()).toContain(
      'A workflow run waits in a Sleep step or for an approval, and OneUptime 18.7.6 cannot go on with it: ten minutes after it is due it ends with "Error", without its remaining steps. Run the workflow again by hand once 18.7.6 runs:\n    Nightly clean-up (project Acme), due 2026-12-24 15:02 UTC\n',
    );
  });

  test("ten are named and the others counted, each name on a line of its own", async () => {
    const { out } = await goBack("18.8.0", "18.7.6", {
      status: 0,
      stdout: Array.from({ length: 10 }, (_, index) => {
        return waitingRun({
          workflow: index === 0 ? "Clean\n\u001b[2Jup" : `Workflow ${index}`,
          project: "Acme",
          dueAt: "2026-12-24 15:02",
          all: 12,
        });
      }).join(""),
    });

    expect(out.text()).toContain("12 workflow runs wait in a Sleep step");
    expect(out.lines).toContain(
      "    Clean [2Jup (project Acme), due 2026-12-24 15:02 UTC",
    );
    expect(out.lines).toContain(
      "    and 2 more: each project's Workflows > Runs lists its own with the status Waiting.",
    );
  });

  test("with none, nothing is said; where they cannot be read, why, and the rollback goes on", async () => {
    const none = await goBack("18.8.0", "18.7.6", { status: 0, stdout: "" });

    expect(none.code).toBe(0);
    expect(none.out.text()).not.toContain("Sleep step");

    const unread = await goBack("18.8.0", "18.7.6", {
      status: 1,
      stdout: "",
      stderr: 'service "postgres" is not running\n',
    });

    expect(unread.code).toBe(0);
    expect(unread.out.text()).toContain(
      'Which workflow runs wait in a Sleep step or for an approval could not be read (service "postgres" is not running).',
    );
    expect(unread.out.text()).toContain(ROLLING_BACK_URL);
  });

  test("are not looked for between two releases that keep them in the same place, nor where a backup takes the database's place", async () => {
    const node = await goBack("18.7.6", "18.3.0", { status: 0, stdout: "" });
    const restored = await goBack(
      "18.8.0",
      "17.3.0",
      { status: 0, stdout: "" },
      {
        backups: [BACKUP_OF_17],
        script: { env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 } },
      },
    );

    expect([node.code, node.asked]).toEqual([0, []]);
    expect([restored.code, restored.asked]).toEqual([0, []]);
  });
});

describe("the pull of the release npm run rollback goes back to (#13109)", () => {
  const PULL = "sh ./Scripts/Install/WithConfig.sh docker compose pull";
  const CHECKOUT = "-c advice.detachedHead=false checkout --quiet 17.3.0";

  test("comes once the checkout has gone back, through WithConfig.sh, and adds nothing to what the rollback says when it works", () => {
    return inInstall("18.3.0", { previous: "17.3.0" }, async (directory) => {
      const result = await stubbed(runRollback, directory, {
        running: "18.3.0",
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
      });

      expect(result.code).toBe(0);
      expect(result.pulls.map((pull) => pull.line)).toEqual([PULL]);
      expect(result.pulls[0].after.slice(-1)).toEqual([CHECKOUT]);
      expect(result.out.text()).not.toContain("pulled");
    });
  });

  test("one that fails, with no backup restored: the release that ran still runs, this checkout and config.env are the older one's, and npm run rollback runs again", () => {
    return inInstall("18.3.0", { previous: "17.3.0" }, async (directory) => {
      const result = await stubbed(runRollback, directory, {
        running: "18.3.0",
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
        pullFails: true,
      });

      expect(result.code).toBe(1);
      expect(result.pulls).toHaveLength(1);
      expect(result.out.lines.slice(-1)).toEqual([
        "  ✗ 17.3.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; this checkout and config.env are 17.3.0's now. Once Docker can pull them (it says why above), run npm run rollback again.",
      ]);
      expect(result.out.text()).not.toContain("npm run update");
      // As it says: the checkout and APP_TAG went back.
      expect(result.git.moves()).toEqual([CHECKOUT]);
      expect(appTagIn(directory)).toBe("17.3.0");
    });
  });

  test("one that fails where the release gone back to is older than npm run rollback: npm start starts it, once Docker can pull", () => {
    return inInstall("18.3.0", { previous: "17.3.0" }, async (directory) => {
      const result = await stubbed(runRollback, directory, {
        running: "18.3.0",
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
        pullFails: true,
        // The release's package.json, with no rollback script yet.
        checkedOut: (folder, tag) => {
          fs.writeFileSync(
            path.join(folder, "package.json"),
            JSON.stringify({
              version: tag,
              scripts: {
                start: "node ./Scripts/Install/Preflight.js",
                update: "node ./Scripts/Install/Update.js",
              },
            }),
          );
        },
      });

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([
        "  ✗ 17.3.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; this checkout and config.env are 17.3.0's now. Once Docker can pull them (it says why above), start 17.3.0 with npm start.",
      ]);
      expect(result.out.text()).not.toContain("npm run rollback again");
    });
  });

  test("one that fails once restore.sh --rollback has put the backup in place: OneUptime is stopped on it, and npm start starts the older release", () => {
    return inInstall(
      "18.4.0",
      { backups: [BACKUP_OF_17] },
      async (directory) => {
        const result = await stubbed(runRollback, directory, {
          running: "18.4.0",
          git: { head: "18.4.0" },
          env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 },
          pullFails: true,
        });

        expect(result.code).toBe(1);
        // After the backup took the database's place and the checkout went back.
        expect(result.restores).toHaveLength(1);
        expect(result.pulls).toHaveLength(1);
        expect(result.pulls[0].restores).toBe(1);
        expect(result.pulls[0].after.slice(-1)).toEqual([CHECKOUT]);
        expect(result.out.lines.slice(-2)).toEqual([
          "  ✗ 17.3.0's images could not be pulled, so 17.3.0 was not started; this checkout and config.env are 17.3.0's now.",
          `    The database is the backup ${BACKUP_OF_17} now, and OneUptime is stopped. Once Docker can pull them (it says why above), start 17.3.0 on it: npm start`,
        ]);
        expect(result.out.text()).not.toContain("still runs");
        expect(result.out.text()).not.toContain("npm run rollback again");
        expect(appTagIn(directory)).toBe("17.3.0");
      },
    );
  });

  test("what the pull needs is checked before restore.sh or the checkout change anything: an IMAGE_REGISTRY Docker Compose refuses stops it", () => {
    return inInstall(
      "18.4.0",
      {
        backups: [BACKUP_OF_17],
        config: "APP_TAG=release\nIMAGE_REGISTRY=registry.example.com/\n",
      },
      async (directory) => {
        const result = await stubbed(runRollback, directory, {
          running: "18.4.0",
          git: { head: "18.4.0" },
          env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 },
        });

        expect(result.code).toBe(1);
        expect(result.out.lines.slice(-2)).toEqual([
          "  ✗ IMAGE_REGISTRY in config.env ends with a /, which would put two in front of every image's name. Write it without: IMAGE_REGISTRY=registry.example.com.",
          "    Nothing was updated or restarted, and the checkout is where it was. Fix what is marked ✗, then run npm run rollback again. To run it without these checks: ONEUPTIME_SKIP_PREFLIGHT=true npm run rollback",
        ]);
        expect(result.restores).toEqual([]);
        expect(result.git.moves()).toEqual([]);
        expect(result.pulls).toEqual([]);
        expect(appTagIn(directory)).toBe("release");
      },
    );
  });

  test("ONEUPTIME_SKIP_PREFLIGHT=true npm run rollback skips those checks, as the line above says and the setting's description does", () => {
    return inInstall(
      "18.3.0",
      {
        previous: "17.3.0",
        config: "APP_TAG=release\nIMAGE_REGISTRY=registry.example.com/\n",
      },
      async (directory) => {
        const result = await stubbed(runRollback, directory, {
          running: "18.3.0",
          env: {
            ONEUPTIME_SKIP_BACKUP: "true",
            ONEUPTIME_SKIP_PREFLIGHT: "true",
          },
        });

        expect(result.code).toBe(0);
        expect(result.out.text()).not.toContain("IMAGE_REGISTRY");
        expect(result.git.moves()).toEqual([CHECKOUT]);
        expect(result.pulls.map((pull) => pull.line)).toEqual([PULL]);
        expect(appTagIn(directory)).toBe("17.3.0");
      },
    );
  });
});

/*
 * npm run rollback goes back through npm run update's steps (Rollback.js),
 * and hands them its command, as npm run upgrade does: what a stop there
 * says to run is npm run rollback (#13098). npm run update, run on its own,
 * has no ONEUPTIME_UPDATE_TO, so it would stay on the newest release, or
 * move to it, with no rollback check and no backup restored.
 */
describe("what a stopped npm run rollback says to run (#13098)", () => {
  const OFFLINE = {
    status: 128,
    stdout: "",
    stderr:
      "fatal: unable to access 'https://github.com/OneUptime/oneuptime.git/': Could not resolve host: github.com",
  };

  test.each([
    [
      "a backup that fails",
      { env: { ONEUPTIME_RUN_BACKUP: "true" }, backupFails: true },
      "  ✗ Pre-update backup failed, so nothing new was pulled or started. Fix the backup error first, or re-run with ONEUPTIME_SKIP_BACKUP=true npm run rollback.",
    ],
    [
      "q at the backup question",
      {
        prompt: () => {
          return "q";
        },
      },
      "  ✗ Update aborted before pulling new images. Run npm run backup first, then run npm run rollback again.",
    ],
    [
      "a checkout git refuses",
      {
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
        git: {
          refuse: { "-c advice.detachedHead=false checkout": failure() },
        },
      },
      "  ✗ git checkout 17.3.0 could not move this checkout, so nothing was updated or restarted. Files changed in this folder by hand are the usual reason (git status shows them): put them in docker-compose.override.yml or config.env instead, then run npm run rollback again.",
    ],
    [
      "a release older than the ones it goes back to: the guide's way back",
      {
        env: { ONEUPTIME_SKIP_BACKUP: "true" },
        git: { refuse: { "cat-file -e": failure(128) } },
      },
      `  ✗ 17.3.0 is older than the releases npm run rollback can move to, so nothing was updated or restarted. Follow the upgrade guide for it instead: ${ROLLING_BACK_URL}`,
    ],
    [
      "a release this checkout does not have, with no way to GitHub: a bundle",
      {
        env: { ONEUPTIME_ROLLBACK_TO: "17.2.0" },
        git: { refuse: { "fetch --tags": OFFLINE } },
      },
      `    To update a server without internet access, bring 17.2.0 across in a bundle: on a machine that reaches GitHub and Docker Hub, run ${SAVE_COMMAND.replace("<version>", "17.2.0")}, carry the folder it writes here, then run ONEUPTIME_UPDATE_BUNDLE=<folder> npm run rollback. ${AIR_GAPPED_COMPOSE_URL}`,
    ],
  ])("%s", (_case, options, said) => {
    return inInstall("18.3.0", { previous: "17.3.0" }, async (directory) => {
      const result = await stubbed(
        runRollback,
        directory,
        Object.assign({ running: "18.3.0" }, options),
      );

      expect(result.code).toBe(1);
      expect(result.out.lines.slice(-1)).toEqual([said]);
      expect(result.out.text()).not.toContain("npm run update");
      expect(result.restores).toEqual([]);
      expect(appTagIn(directory)).toBe("release");
    });
  });

  /*
   * Once restore.sh --rollback has put the backup in the database's place,
   * npm run rollback again is no way on, and npm start alone would bring
   * the backup up to the newer release: the stop says so, and how to start
   * the older release on it once git can check it out.
   */
  test("a checkout git refuses once the backup is in place says how to start the release on it, not to run anything again", () => {
    return inInstall(
      "18.3.0",
      { backups: [BACKUP_OF_17] },
      async (directory) => {
        const result = await stubbed(runRollback, directory, {
          running: "18.3.0",
          git: {
            refuse: { "-c advice.detachedHead=false checkout": failure() },
          },
          env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 },
        });

        expect(result.code).toBe(1);
        expect(result.restores).toHaveLength(1);
        expect(result.out.lines.slice(-2)).toEqual([
          "  ✗ git checkout 17.3.0 could not move this checkout once the backup was in place, so 17.3.0 was not started: git says why above.",
          `    The database is the backup ${BACKUP_OF_17} now, and OneUptime is stopped. Once git can check out 17.3.0 (git status shows what is in the way), start 17.3.0 on it: git checkout 17.3.0 && node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG 17.3.0 && npm start`,
        ]);
        expect(result.out.text()).not.toContain("nothing was updated");
        expect(result.out.text()).not.toContain("npm run rollback again");
        expect(result.out.text()).not.toContain("npm run update");
        expect(appTagIn(directory)).toBe("release");
      },
    );
  });
});

/*
 * npm itself runs npm run rollback (and npm run update) in a clone of a
 * repository with a tag for each release above, each with its own compose
 * file and migrations, and `docker` on PATH recording what it was asked:
 * which APP_TAG it pulled, with which release's compose file.
 */
describe("npm run rollback, with git and npm (#12887)", () => {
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
    scratch = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-rollback-git-"));
    origin = path.join(scratch, "origin");
    fs.mkdirSync(origin);
    git(origin, ["init", "--quiet"]);
    git(origin, ["checkout", "--quiet", "-b", "release"]);
    fs.writeFileSync(
      path.join(origin, ".gitignore"),
      "config.env\n/.oneuptime/\n/Backups/\n",
    );
    fs.writeFileSync(path.join(origin, "config.example.env"), TEMPLATE);
    fs.writeFileSync(
      path.join(origin, "backup.sh"),
      'echo "backup.sh: PostgreSQL did not answer" >&2\nexit 1\n',
    );
    fs.writeFileSync(
      path.join(origin, "restore.sh"),
      'echo "restore.sh $*" >> "$ONEUPTIME_TEST_CALLS"\n',
    );
    fs.cpSync(
      path.join(REPO_ROOT, "Scripts", "Install"),
      path.join(origin, "Scripts", "Install"),
      { recursive: true },
    );
    // And what they require from outside it, as a release's files hold it.
    copyModulesOutsideInstall(origin);
    fs.mkdirSync(path.join(origin, "Scripts", "Postgres"));
    fs.copyFileSync(
      path.join(REPO_ROOT, "Scripts", "Postgres", "MigrationContract.js"),
      path.join(origin, "Scripts", "Postgres", "MigrationContract.js"),
    );

    const migrations = path.join(origin, MIGRATIONS_FOLDER);

    fs.mkdirSync(migrations, { recursive: true });

    for (const version of Object.keys(RELEASES)) {
      for (const file of fs.readdirSync(migrations)) {
        fs.rmSync(path.join(migrations, file));
      }

      for (const file of RELEASES[version]) {
        fs.writeFileSync(path.join(migrations, file), SOURCES[file]);
      }

      fs.writeFileSync(
        path.join(origin, "docker-compose.yml"),
        `# OneUptime ${version}'s services\nservices: {}\n`,
      );
      fs.writeFileSync(
        path.join(origin, "package.json"),
        JSON.stringify({
          name: "oneuptime",
          version: version,
          private: true,
          scripts: {
            update: ROOT_PACKAGE.scripts.update,
            rollback: ROOT_PACKAGE.scripts.rollback,
            start:
              'echo "npm start" >> "$ONEUPTIME_TEST_CALLS" && [ -z "$ONEUPTIME_TEST_START_FAILS" ] && node ./Scripts/Install/RunningVersion.js --record',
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
   * A clone of origin at release `at`, which runs, with `previous` recorded
   * as the release before it - or, given `directory`, the install an earlier
   * run left there: what `npm run <script>` ran, and where it left the
   * checkout and APP_TAG.
   */
  const npmRun = (script, at, options) => {
    const given = options || {};
    const directory =
      given.directory || fs.mkdtempSync(path.join(scratch, "install-"));
    const install = path.join(directory, "oneuptime");
    const bin = path.join(directory, "bin");
    const calls = path.join(directory, "calls.log");

    if (!given.directory) {
      clone(directory, install, bin, at, given);
    }

    fs.writeFileSync(calls, "");

    const env = {};

    for (const [key, value] of Object.entries(gitEnvironment())) {
      if (!key.toLowerCase().startsWith("npm_")) {
        env[key] = value;
      }
    }

    const result = spawnSync("npm", ["run", script], {
      cwd: install,
      env: Object.assign(env, {
        PATH: `${bin}${path.delimiter}${process.env.PATH}`,
        npm_config_update_notifier: "false",
        HOME: scratch,
        GIT_CONFIG_NOSYSTEM: "1",
        ONEUPTIME_TEST_CALLS: calls,
        ONEUPTIME_SKIP_BACKUP: "true",
        ...(given.env || {}),
      }),
      encoding: "utf8",
      timeout: 120 * 1000,
    });

    return {
      directory: directory,
      status: result.status,
      output: `${result.stdout || ""}${result.stderr || ""}`,
      head: git(install, ["rev-parse", "HEAD"]),
      calls: fs
        .readFileSync(calls, "utf8")
        .trim()
        .split("\n")
        .filter((line) => {
          // Only what changes something, not what reads what runs or what is on the disk.
          return (
            line !== "" &&
            !/^docker (compose ps|compose config|inspect|ps|image ls|image inspect|info) /.test(
              line,
            )
          );
        }),
      appTag: readSettings(
        fs.readFileSync(path.join(install, "config.env"), "utf8"),
      ).get("APP_TAG"),
    };
  };

  /*
   * The install npmRun runs in: a clone of origin at `at`, its config.env,
   * what npm start recorded and its backups, and a docker whose app
   * container runs the release the checkout is at - the one npm start
   * started last - or ONEUPTIME_TEST_RUNNING.
   */
  const clone = (directory, install, bin, at, given) => {
    git(directory, [
      "clone",
      "--quiet",
      "--branch",
      "release",
      origin,
      install,
    ]);
    git(install, ["reset", "--quiet", "--hard", commits[at]]);
    fs.writeFileSync(
      path.join(install, "config.env"),
      given.config || "APP_TAG=release\n",
    );

    if (given.previous) {
      fs.mkdirSync(path.join(install, ".oneuptime"));
      fs.writeFileSync(
        path.join(install, ".oneuptime", "running-version"),
        `${at}\n`,
      );
      fs.writeFileSync(
        path.join(install, ".oneuptime", "previous-version"),
        `${given.previous}\n`,
      );
    }

    for (const name of given.backups || []) {
      fs.mkdirSync(path.join(install, "Backups"), { recursive: true });
      fs.writeFileSync(path.join(install, "Backups", name), "PGDMP");
    }

    /*
     * docker: the app container of the checkout's release, and a pull that
     * says which APP_TAG and which release's compose file it had - and,
     * given pullFails, then fails as Docker Hub's pull limit fails it.
     */
    fs.mkdirSync(bin, { recursive: true });
    fs.writeFileSync(
      path.join(bin, "docker"),
      [
        "#!/bin/sh",
        'case "$*" in',
        '  "compose pull") echo "docker compose pull: APP_TAG=$APP_TAG, $(head -n 1 docker-compose.yml)" >> "$ONEUPTIME_TEST_CALLS" ;;',
        '  *) echo "docker $*" >> "$ONEUPTIME_TEST_CALLS" ;;',
        "esac",
        given.pullFails
          ? `[ "$*" = "compose pull" ] && { echo "${PULL_LIMIT}" >&2; exit 18; }`
          : "",
        'case "$*" in',
        '  "compose ps --all --quiet app") echo 0123456789ab ;;',
        `  "inspect 0123456789ab") echo '[{"State":{"Running":true},"Config":{"Env":["APP_VERSION='"\${ONEUPTIME_TEST_RUNNING:-$(node -p "require('./package.json').version")}"'"],"Labels":{}}}]' ;;`,
        "esac",
        "exit 0",
        "",
      ].join("\n"),
      { mode: 0o755 },
    );
  };

  // What Docker says when Docker Hub's pull limit refuses a pull.
  const PULL_LIMIT =
    "Error response from daemon: toomanyrequests: You have reached your unauthenticated pull rate limit.";

  test("Following the guide's Docker Compose rollback from 18.x to 17.x, npm run rollback runs 17.x's images with 17.x's compose files, and says nothing of a major-version upgrade", () => {
    const result = npmRun("rollback", "18.3.0", { previous: "17.3.0" });

    expect(result.output).toContain("  ✓ Going back from 18.3.0 to 17.3.0.");
    expect(result.status).toBe(0);
    expect(result.output).not.toMatch(/Major version upgrade/i);
    expect(result.head).toBe(commits["17.3.0"]);
    expect(result.appTag).toBe("17.3.0");
    expect(result.calls).toEqual([
      "docker compose pull: APP_TAG=17.3.0, # OneUptime 17.3.0's services",
      "npm start",
    ]);
  });

  test("After an update from a release whose npm start recorded nothing, npm run rollback goes back to that release", () => {
    const update = npmRun("update", "17.3.0", {
      env: { ONEUPTIME_UPDATE_TO: "18.3.0" },
    });

    expect(update.status).toBe(0);
    expect(update.head).toBe(commits["18.3.0"]);
    expect(
      fs.readFileSync(
        path.join(
          update.directory,
          "oneuptime",
          ".oneuptime",
          "previous-version",
        ),
        "utf8",
      ),
    ).toBe("17.3.0\n");

    const rollback = npmRun("rollback", null, { directory: update.directory });

    expect(rollback.output).toContain("  ✓ Going back from 18.3.0 to 17.3.0.");
    expect(rollback.status).toBe(0);
    expect(rollback.output).not.toMatch(/Major version upgrade/i);
    expect(rollback.head).toBe(commits["17.3.0"]);
    expect(rollback.appTag).toBe("17.3.0");
    expect(rollback.calls).toEqual([
      "docker compose pull: APP_TAG=17.3.0, # OneUptime 17.3.0's services",
      "npm start",
    ]);
  });

  test.each([
    ["still serves", "18.7.6"],
    ["was stopped for it", ""],
  ])(
    "After an update whose release did not start, npm run rollback goes back to the one that ran until then, which %s (#20827)",
    (_case, serving) => {
      const update = npmRun("update", "18.7.6", {
        previous: "18.3.0",
        env: {
          ONEUPTIME_UPDATE_TO: "18.8.0",
          ONEUPTIME_TEST_START_FAILS: "true",
        },
      });

      expect(update.status).toBe(1);
      expect(update.head).toBe(commits["18.8.0"]);

      const rollback = npmRun("rollback", null, {
        directory: update.directory,
        env: { ONEUPTIME_TEST_RUNNING: serving },
      });

      expect(rollback.output).toContain(
        "  ✓ Going back from 18.8.0 to 18.7.6.",
      );
      expect(rollback.status).toBe(0);
      expect(rollback.head).toBe(commits["18.7.6"]);
      expect(rollback.appTag).toBe("18.7.6");
      expect(rollback.calls.slice(-2)).toEqual([
        "docker compose pull: APP_TAG=18.7.6, # OneUptime 18.7.6's services",
        "npm start",
      ]);
    },
  );

  test("The guide's old way back, APP_TAG set back by hand and npm run update, now does the same", () => {
    const result = npmRun("update", "18.3.0", { config: "APP_TAG=17.3.0\n" });

    expect(result.status).toBe(0);
    expect(result.output).not.toMatch(/Major version upgrade/i);
    expect(result.head).toBe(commits["17.3.0"]);
    expect(result.calls).toEqual([
      "docker compose pull: APP_TAG=17.3.0, # OneUptime 17.3.0's services",
      "npm start",
    ]);
  });

  test("A migration since 17.x that drops what 17.x uses: nothing moves or restarts, and the backup 17.x made is named", () => {
    const result = npmRun("rollback", "18.4.0", {
      previous: "17.3.0",
      backups: [BACKUP_OF_17],
    });

    expect(result.status).not.toBe(0);
    expect(result.output).toContain(
      `       ONEUPTIME_ROLLBACK_RESTORE=${BACKUP_OF_17} npm run rollback`,
    );
    expect(result.head).toBe(commits["18.4.0"]);
    expect(result.appTag).toBe("release");
    expect(result.calls).toEqual([]);
  });

  test("With that backup: restore.sh --rollback first, then 17.x's files, images and npm start", () => {
    const result = npmRun("rollback", "18.4.0", {
      previous: "17.3.0",
      backups: [BACKUP_OF_17],
      env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 },
    });

    expect(result.status).toBe(0);
    expect(result.head).toBe(commits["17.3.0"]);
    expect(result.appTag).toBe("17.3.0");
    expect(result.calls).toEqual([
      `restore.sh --rollback ${BACKUP_OF_17}`,
      "docker compose pull: APP_TAG=17.3.0, # OneUptime 17.3.0's services",
      "npm start",
    ]);
  });

  /*
   * A pull that fails (#13109): Docker's words, then where things stand and
   * what to run, and nothing started - as each command's chain stops there.
   */
  test("A pull that fails ends npm run update with Docker's words, then where things stand: 17.x still runs, the checkout and config.env are 18.x's, and npm run update runs again", () => {
    const result = npmRun("update", "17.3.0", {
      env: { ONEUPTIME_UPDATE_TO: "18.3.0" },
      pullFails: true,
    });

    expect(result.status).not.toBe(0);
    expect(result.head).toBe(commits["18.3.0"]);
    expect(result.appTag).toBe("18.3.0");
    expect(result.calls).toEqual([
      "docker compose pull: APP_TAG=18.3.0, # OneUptime 18.3.0's services",
    ]);
    // Docker's words on the terminal (its standard error), then the update's.
    expect(result.output).toContain(PULL_LIMIT);
    expect(result.output).toContain(
      "  ✗ 18.3.0's images could not be pulled, so OneUptime 17.3.0 still runs as it was; this checkout and config.env are 18.3.0's now. Once Docker can pull them (it says why above), run npm run update again.",
    );
  });

  test("A pull that fails ends npm run rollback the same way: 18.x still runs, the checkout and config.env are 17.x's, and npm run rollback runs again", () => {
    const result = npmRun("rollback", "18.3.0", {
      previous: "17.3.0",
      pullFails: true,
    });

    expect(result.status).not.toBe(0);
    expect(result.head).toBe(commits["17.3.0"]);
    expect(result.appTag).toBe("17.3.0");
    expect(result.calls).toEqual([
      "docker compose pull: APP_TAG=17.3.0, # OneUptime 17.3.0's services",
    ]);
    expect(result.output).toContain(PULL_LIMIT);
    expect(result.output).toContain(
      "  ✗ 17.3.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; this checkout and config.env are 17.3.0's now. Once Docker can pull them (it says why above), run npm run rollback again.",
    );
  });

  test("With that backup, a pull that fails leaves OneUptime stopped on it, and says npm start starts 17.x on it once Docker can pull", () => {
    const result = npmRun("rollback", "18.4.0", {
      previous: "17.3.0",
      backups: [BACKUP_OF_17],
      env: { ONEUPTIME_ROLLBACK_RESTORE: BACKUP_OF_17 },
      pullFails: true,
    });

    expect(result.status).not.toBe(0);
    expect(result.head).toBe(commits["17.3.0"]);
    expect(result.appTag).toBe("17.3.0");
    expect(result.calls).toEqual([
      `restore.sh --rollback ${BACKUP_OF_17}`,
      "docker compose pull: APP_TAG=17.3.0, # OneUptime 17.3.0's services",
    ]);
    expect(result.output).toContain(PULL_LIMIT);
    expect(result.output).toContain(
      [
        "  ✗ 17.3.0's images could not be pulled, so 17.3.0 was not started; this checkout and config.env are 17.3.0's now.",
        `    The database is the backup ${BACKUP_OF_17} now, and OneUptime is stopped. Once Docker can pull them (it says why above), start 17.3.0 on it: npm start`,
      ].join("\n"),
    );
  });
});

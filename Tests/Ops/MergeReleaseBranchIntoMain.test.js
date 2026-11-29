/*
 * Scripts/Release/MergeReleaseBranchIntoMain.sh: a release branch is merged
 * into main after every push to it, and once more right after its pull
 * request merges into `release` (RELEASING.md, steps 5 and 7).
 *
 * GitHub deletes a pull request's branch when it merges, so by that last run
 * the branch was gone and the script stopped at its first fetch: "fatal:
 * couldn't find remote ref release-17.2.0" (#10981). It now merges the
 * branch's last head from where `release` holds it, the second parent of
 * GitHub's "Merge pull request #<n> from <owner>/<branch>", and refuses a
 * branch nothing says anything of.
 *
 * Each test builds a world of real repositories in a scratch directory: a
 * bare `origin`, a maintainer's clone that cuts the branch, fixes it, merges
 * its pull request into `release` as GitHub does and deletes the branch, and
 * another clone that runs the script, as a person does in step 7.
 */

"use strict";

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.join(
  REPO_ROOT,
  "Scripts",
  "Release",
  "MergeReleaseBranchIntoMain.sh",
);
const BRANCH = "release-1.2.3";

const scratchDirs = [];
afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

/*
 * A world of its own: no global or system git config, a fixed identity, and
 * commits a second apart, so the order of what the test does is the order
 * of the history.
 */
function makeWorld() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "merge-release-branch-"));
  scratchDirs.push(root);
  const home = path.join(root, "home");
  fs.mkdirSync(home);
  const globalConfig = path.join(root, "gitconfig");
  fs.writeFileSync(globalConfig, "");
  let clock = 1764000000;

  const env = () => {
    clock += 1;
    return {
      PATH: process.env.PATH,
      HOME: home,
      GIT_CONFIG_GLOBAL: globalConfig,
      GIT_CONFIG_NOSYSTEM: "1",
      GIT_AUTHOR_NAME: "Release Maintainer",
      GIT_AUTHOR_EMAIL: "release@example.com",
      GIT_COMMITTER_NAME: "Release Maintainer",
      GIT_COMMITTER_EMAIL: "release@example.com",
      GIT_AUTHOR_DATE: `@${clock} +0000`,
      GIT_COMMITTER_DATE: `@${clock} +0000`,
    };
  };

  const run = (command, args, cwd, extraEnv = {}) => {
    return spawnSync(command, args, {
      cwd,
      encoding: "utf8",
      env: { ...env(), ...extraEnv },
    });
  };

  const git = (cwd, ...args) => {
    const result = run("git", args, cwd);
    if (result.status !== 0) {
      throw new Error(
        `git ${args.join(" ")} failed in ${cwd}:\n${result.stdout}\n${result.stderr}`,
      );
    }
    return result.stdout.trim();
  };

  const origin = path.join(root, "origin.git");
  git(root, "init", "-q", "--bare", "-b", "main", origin);

  const maintainer = path.join(root, "maintainer");
  git(root, "clone", "-q", origin, maintainer);

  const write = (file, text) => {
    fs.mkdirSync(path.dirname(path.join(maintainer, file)), {
      recursive: true,
    });
    fs.writeFileSync(path.join(maintainer, file), text);
  };
  const commit = (message, files) => {
    for (const [file, text] of Object.entries(files)) {
      write(file, text);
    }
    git(maintainer, "add", "-A");
    git(maintainer, "commit", "-q", "-m", message);
    return git(maintainer, "rev-parse", "HEAD");
  };

  // main, and `release` as the last release left it.
  commit("feat: the product", {
    VERSION: "1.2.2\n",
    "app.txt": "the app\n",
    "shared.txt": "one\ntwo\nthree\n",
  });
  git(maintainer, "push", "-q", "origin", "main");
  git(maintainer, "push", "-q", "origin", "main:refs/heads/release");

  const world = {
    root,
    origin,
    maintainer,
    git,
    run,
    commit,

    // Step 1 and 2: the branch, cut from main, with the version bump.
    cut(branch = BRANCH) {
      git(maintainer, "checkout", "-q", "-B", branch, "origin/main");
      commit(`chore: bump version to ${branch.replace(/^release-/, "")}`, {
        VERSION: `${branch.replace(/^release-/, "")}\n`,
      });
      git(maintainer, "push", "-q", "origin", branch);
    },

    // Step 5: a fix in the branch, pushed.
    fix(files, branch = BRANCH) {
      git(maintainer, "checkout", "-q", branch);
      const head = commit("fix(ci): a fix made in the release branch", files);
      git(maintainer, "push", "-q", "origin", branch);
      return head;
    },

    // Another pull request merged into main meanwhile.
    mainMoves(files) {
      git(maintainer, "fetch", "-q", "origin");
      git(maintainer, "checkout", "-q", "-B", "main", "origin/main");
      const head = commit("feat: another pull request", files);
      git(maintainer, "push", "-q", "origin", "main");
      return head;
    },

    // Step 6, as GitHub does it: a merge commit into `release` with
    // GitHub's subject, then the branch deleted (delete_branch_on_merge).
    mergePullRequest(number, branch = BRANCH, { deleteBranch = true } = {}) {
      git(maintainer, "fetch", "-q", "origin");
      git(maintainer, "checkout", "-q", "-B", "release", "origin/release");
      git(
        maintainer,
        "merge",
        "-q",
        "--no-ff",
        "-m",
        `Merge pull request #${number} from OneUptime/${branch}`,
        `origin/${branch}`,
      );
      git(maintainer, "push", "-q", "origin", "release");
      const merge = git(maintainer, "rev-parse", "HEAD");
      if (deleteBranch) {
        git(maintainer, "push", "-q", "origin", "--delete", branch);
      }
      return merge;
    },

    // What origin's main is now.
    main() {
      return git(origin, "rev-parse", "refs/heads/main");
    },

    // A clone of origin as the person running the script has one.
    clone(name = "runner") {
      const dir = path.join(root, name);
      git(root, "clone", "-q", origin, dir);
      return dir;
    },

    script(cwd, args = [BRANCH], extraEnv = {}) {
      return run("bash", [SCRIPT, ...args], cwd, extraEnv);
    },

    short(commitId) {
      return git(origin, "rev-parse", "--short", commitId);
    },

    parents(commitId) {
      return git(origin, "rev-list", "--parents", "-n", "1", commitId)
        .split(" ")
        .slice(1);
    },

    subject(commitId) {
      return git(origin, "log", "-1", "--format=%s", commitId);
    },

    fileOnMain(file) {
      const result = run("git", ["show", `main:${file}`], origin);
      return result.status === 0 ? result.stdout : null;
    },

    hasBranch(branch = BRANCH) {
      return (
        run(
          "git",
          ["show-ref", "--verify", "--quiet", `refs/heads/${branch}`],
          origin,
        ).status === 0
      );
    },
  };
  return world;
}

describe("once GitHub has deleted the merged branch (step 7)", () => {
  test("merges the branch's last head, which release holds, into main, and says so", () => {
    const world = makeWorld();
    world.cut();
    const head = world.fix({ "fix.txt": "the last fix\n" });
    const otherWork = world.mainMoves({ "other.txt": "merged meanwhile\n" });
    const merge = world.mergePullRequest(42);
    expect(world.hasBranch()).toBe(false);
    const runner = world.clone();

    const result = world.script(runner);

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      `${BRANCH} is no longer on origin: GitHub deleted it when pull request #42 merged into release (${world.short(merge)}). Merging its last head, ${world.short(head)}, which that merge holds.`,
    );
    const mainNow = world.main();
    expect(result.stdout).toContain(
      `Merged ${BRANCH} (${world.short(head)}) into main as ${world.short(mainNow)}.`,
    );
    // As it would have merged the branch: main first, the branch's head
    // second, never release's merge commit.
    expect(world.parents(mainNow)).toEqual([otherWork, head]);
    expect(world.subject(mainNow)).toBe(`Merge ${BRANCH} into main`);
    expect(world.fileOnMain("fix.txt")).toBe("the last fix\n");
    expect(world.fileOnMain("other.txt")).toBe("merged meanwhile\n");
    expect(world.fileOnMain("VERSION")).toBe("1.2.3\n");
  });

  test("takes the head release holds, not a remote-tracking ref older than it", () => {
    const world = makeWorld();
    world.cut();
    world.fix({ "fix.txt": "a first fix\n" });
    // The person's clone saw the branch before its last fix.
    const runner = world.clone();
    const stale = world.git(
      runner,
      "rev-parse",
      `refs/remotes/origin/${BRANCH}`,
    );
    const head = world.fix({ "fix.txt": "the last fix\n" });
    world.mergePullRequest(42);
    expect(stale).not.toBe(head);

    const result = world.script(runner);

    expect(result.status).toBe(0);
    expect(world.parents(world.main())[1]).toBe(head);
    expect(world.fileOnMain("fix.txt")).toBe("the last fix\n");
  });

  test("takes the latest merge when the branch's name was merged into release before", () => {
    const world = makeWorld();
    world.cut();
    const first = world.fix({ "fix.txt": "the first pull request's fix\n" });
    world.mergePullRequest(42);
    // release-18.0.0 merged twice so (#11271, #11582): the branch made again
    // for another fix, and a pull request of its own.
    world.git(world.maintainer, "checkout", "-q", "-B", BRANCH, first);
    world.git(world.maintainer, "push", "-q", "origin", BRANCH);
    const second = world.fix({ "fix.txt": "the second pull request's fix\n" });
    const merge = world.mergePullRequest(43);
    const runner = world.clone();

    const result = world.script(runner);

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      `when pull request #43 merged into release (${world.short(merge)})`,
    );
    expect(world.parents(world.main())[1]).toBe(second);
    expect(world.fileOnMain("fix.txt")).toBe("the second pull request's fix\n");
  });

  test("pushes nothing when main has the head already, as the merges of step 5 leave it", () => {
    const world = makeWorld();
    world.cut();
    const head = world.fix({ "fix.txt": "the last fix\n" });
    // Step 5's merge, after the push.
    const before = world.clone("before");
    expect(world.script(before).status).toBe(0);
    world.mergePullRequest(42);
    const main = world.main();
    const runner = world.clone();

    const result = world.script(runner);

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      `main already has ${BRANCH} (${world.short(head)}).`,
    );
    expect(result.stdout).not.toContain("Merged");
    expect(world.main()).toBe(main);
  });

  test("refuses, pushing nothing, a branch that is neither on origin nor merged into release", () => {
    const world = makeWorld();
    world.cut();
    world.fix({ "fix.txt": "a fix\n" });
    // Its pull request was closed, and the branch deleted, unmerged.
    world.git(world.maintainer, "push", "-q", "origin", "--delete", BRANCH);
    const main = world.main();
    const runner = world.clone();

    const result = world.script(runner);

    expect(result.status).toBe(1);
    expect(result.stderr).toContain(
      `${BRANCH} is not on origin, and origin/release has no merge of a pull request from it ("Merge pull request #<n> from <owner>/${BRANCH}", which GitHub writes when one merges): nothing says what to merge, and nothing was pushed.`,
    );
    expect(result.stderr).toContain("git ls-remote --heads origin 'release-*'");
    expect(world.main()).toBe(main);
  });

  test("a branch whose name another one starts with is not that one", () => {
    const world = makeWorld();
    world.cut("release-1.2.30");
    world.fix({ "fix.txt": "1.2.30's fix\n" }, "release-1.2.30");
    world.mergePullRequest(44, "release-1.2.30");
    const main = world.main();
    const runner = world.clone();

    // release-1.2.3 itself was never pushed, nor merged.
    const result = world.script(runner, ["release-1.2.3"]);

    expect(result.status).toBe(1);
    expect(result.stderr).toContain("nothing says what to merge");
    expect(world.main()).toBe(main);
  });

  test("a commit that only reads like the merge, without being one, is not taken", () => {
    const world = makeWorld();
    world.cut();
    world.fix({ "fix.txt": "a fix\n" });
    // Squashed onto release under GitHub's merge subject: one parent, so no
    // head of the branch is in it.
    world.git(world.maintainer, "fetch", "-q", "origin");
    world.git(
      world.maintainer,
      "checkout",
      "-q",
      "-B",
      "release",
      "origin/release",
    );
    world.git(world.maintainer, "merge", "-q", "--squash", `origin/${BRANCH}`);
    world.git(
      world.maintainer,
      "commit",
      "-q",
      "-m",
      `Merge pull request #45 from OneUptime/${BRANCH}`,
    );
    world.git(world.maintainer, "push", "-q", "origin", "release");
    world.git(world.maintainer, "push", "-q", "origin", "--delete", BRANCH);
    const main = world.main();
    const runner = world.clone();

    const result = world.script(runner);

    expect(result.status).toBe(1);
    expect(result.stderr).toContain("nothing says what to merge");
    expect(world.main()).toBe(main);
  });

  test("on a conflict, pushes nothing, and names the head to merge by hand, as no ref names it any more", () => {
    const world = makeWorld();
    world.cut();
    const head = world.fix({ "shared.txt": "one\nthe release's two\nthree\n" });
    world.mainMoves({ "shared.txt": "one\nmain's two\nthree\n" });
    world.mergePullRequest(42);
    const main = world.main();
    const runner = world.clone();

    const result = world.script(runner);

    expect(result.status).toBe(1);
    expect(result.stderr).toContain(
      `${BRANCH} conflicts with main; nothing was pushed. The conflicts:`,
    );
    expect(result.stderr).toContain("shared.txt");
    expect(result.stderr).toContain(
      `git checkout -B merge-${BRANCH} origin/main && git merge --no-ff -m "Merge ${BRANCH} into main" ${head}`,
    );
    expect(world.main()).toBe(main);
  });
});

describe("while the branch is on origin (step 5)", () => {
  test("merges it into main, as it always has", () => {
    const world = makeWorld();
    world.cut();
    const head = world.fix({ "fix.txt": "a fix\n" });
    const otherWork = world.mainMoves({ "other.txt": "merged meanwhile\n" });
    const runner = world.clone();

    const result = world.script(runner);

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    expect(result.stdout).not.toContain("no longer on origin");
    expect(world.parents(world.main())).toEqual([otherWork, head]);
    expect(world.subject(world.main())).toBe(`Merge ${BRANCH} into main`);
    expect(world.hasBranch()).toBe(true);
  });

  test("merges the branch, not an older pull request of the same name that release merged", () => {
    const world = makeWorld();
    world.cut();
    const first = world.fix({ "fix.txt": "the first fix\n" });
    world.mergePullRequest(42);
    world.git(world.maintainer, "checkout", "-q", "-B", BRANCH, first);
    world.git(world.maintainer, "push", "-q", "origin", BRANCH);
    const second = world.fix({
      "fix.txt": "a fix not merged into release yet\n",
    });
    const runner = world.clone();

    const result = world.script(runner);

    expect(result.status).toBe(0);
    expect(world.parents(world.main())[1]).toBe(second);
  });

  test("pushes nothing when main has it already", () => {
    const world = makeWorld();
    world.cut();
    const head = world.fix({ "fix.txt": "a fix\n" });
    const runner = world.clone();
    expect(world.script(runner).status).toBe(0);
    const main = world.main();

    const again = world.script(runner);

    expect(again.status).toBe(0);
    expect(again.stdout).toContain(
      `main already has ${BRANCH} (${world.short(head)}).`,
    );
    expect(world.main()).toBe(main);
  });

  test("fetches and merges again when main moved while it merged", () => {
    const world = makeWorld();
    world.cut();
    const head = world.fix({ "fix.txt": "a fix\n" });
    const runner = world.clone();
    // origin turns the first push away, as GitHub does a push that is no
    // longer a fast-forward of main.
    const marker = path.join(world.root, "turned-away");
    const hook = path.join(world.origin, "hooks", "pre-receive");
    fs.writeFileSync(
      hook,
      `#!/bin/sh\nif [ ! -e '${marker}' ]; then touch '${marker}'; echo 'main moved' >&2; exit 1; fi\n`,
      { mode: 0o755 },
    );

    const result = world.script(runner);

    expect(result.status).toBe(0);
    expect(result.stderr).toContain(
      "main moved while merging (attempt 1); fetching and merging again.",
    );
    expect(result.stdout).toContain(`Merged ${BRANCH} (${world.short(head)})`);
    expect(world.parents(world.main())[1]).toBe(head);
  });
});

describe("what it is given", () => {
  test("needs the branch's name", () => {
    const world = makeWorld();
    const runner = world.clone();

    for (const args of [[], [""]]) {
      const result = world.script(runner, args);
      expect(result.status).toBe(2);
      expect(result.stderr).toContain("usage: ");
      expect(result.stderr).toContain(
        "<release branch, e.g. release-14.0.106>",
      );
    }
  });

  test("stops, pushing nothing, when the remote cannot be asked whether it has the branch", () => {
    const world = makeWorld();
    world.cut();
    world.fix({ "fix.txt": "a fix\n" });
    const runner = world.clone();
    world.git(
      runner,
      "remote",
      "add",
      "gone",
      path.join(world.root, "no-such-repository.git"),
    );
    const main = world.main();

    const result = world.script(runner, [BRANCH], { REMOTE: "gone" });

    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(
      new RegExp(
        `Could not ask gone whether it has ${BRANCH.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} \\(git ls-remote exited \\d+\\); nothing was pushed\\.`,
      ),
    );
    expect(result.stderr).not.toContain("is not on gone");
    expect(world.main()).toBe(main);
  });
});

describe("RELEASING.md", () => {
  const releasing = fs.readFileSync(
    path.join(REPO_ROOT, "RELEASING.md"),
    "utf8",
  );
  // Its words, as one line: Markdown wraps them anywhere.
  const step7 = releasing
    .slice(
      releasing.indexOf(
        "### 7. Merge the release branch into `main` right away",
      ),
      releasing.indexOf("### 8. "),
    )
    .replace(/\s+/g, " ");

  test("step 7 runs the script, and says it works from release once the branch is deleted", () => {
    expect(step7).toContain(
      "bash Scripts/Release/MergeReleaseBranchIntoMain.sh release-14.0.106",
    );
    expect(step7).toContain(
      "GitHub deletes the branch when its pull request merges",
    );
    expect(step7).toContain(
      'the second parent of `release`\'s merge commit, "Merge pull request #<n> from OneUptime/release-14.0.106"',
    );
  });
});

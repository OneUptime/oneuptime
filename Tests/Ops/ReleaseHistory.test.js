"use strict";

/**
 * Releases as RELEASING.md makes them, one after another, with git itself
 * (#20761): a release's pull request is squashed into `release`, so that a
 * server installed with `git clone --depth 1` fetches the release and not
 * OneUptime's whole history, and everything that reads what a release holds
 * still finds all of it:
 *
 *   - the release notes and the list of breaking changes
 *     (Scripts/Release/ReleaseHistory.js), each change once;
 *   - whether a release has a commit (Scripts/Security/ImageVulnerabilities.js);
 *   - main, which records the release, so that the next release's pull
 *     request has no conflicts (Scripts/Release/MergeReleaseBranchIntoMain.sh);
 *   - the release run's first job, which refuses a release that main's line
 *     is behind (Scripts/Release/CheckReleaseHistory.sh).
 *
 * Two releases are made in a repository of their own, with a hotfix between
 * them, and the scripts run on it as a maintainer and the release run them.
 * GitHub's answers are read from that repository and its pull requests.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { run } = require("../../Scripts/Release/GenerateReleaseNotes");
const {
  commitsShipped,
  findReleaseHeads,
} = require("../../Scripts/Release/ReleaseHistory");
const {
  closingCommitShipped,
} = require("../../Scripts/Security/ImageVulnerabilities");
const { gitEnvironment } = require("./Utils/DockerfileTemplate");
const { ancestorsOf } = require("./Utils/ReleaseWorkflow");
const { stepCommand } = require("./Utils/WorkflowStep");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPTS = path.join(REPO_ROOT, "Scripts", "Release");
const REPOSITORY = "OneUptime/oneuptime";

let scratch;

beforeAll(() => {
  scratch = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-releases-"));
});

afterAll(() => {
  fs.rmSync(scratch, { recursive: true, force: true });
});

/*
 * A repository on GitHub with main and release, a maintainer's clone of it,
 * and its pull requests.
 */
function makeWorld() {
  const root = fs.mkdtempSync(path.join(scratch, "world-"));
  const origin = path.join(root, "origin.git");
  const clone = path.join(root, "clone");
  const pullRequests = [];
  let clock = 1764000000;

  const command = (name, args, input) => {
    clock += 60;

    return spawnSync(name, args, {
      cwd: fs.existsSync(clone) ? clone : root,
      encoding: "utf8",
      input,
      env: Object.assign(gitEnvironment(), {
        HOME: root,
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_AUTHOR_NAME: "Release Maintainer",
        GIT_AUTHOR_EMAIL: "release@example.com",
        GIT_COMMITTER_NAME: "Release Maintainer",
        GIT_COMMITTER_EMAIL: "release@example.com",
        GIT_AUTHOR_DATE: `@${clock} +0000`,
        GIT_COMMITTER_DATE: `@${clock} +0000`,
      }),
    });
  };

  const git = (...args) => {
    const result = command("git", args);

    if (result.status !== 0) {
      throw new Error(
        `git ${args.join(" ")} failed:\n${result.stdout}\n${result.stderr}`,
      );
    }

    return result.stdout.trim();
  };

  // A commit of `files` on top of what `ref` is on GitHub now.
  const commitOn = (ref, subject, files) => {
    git("fetch", "--quiet", "origin");
    git("checkout", "--quiet", "--detach", ref);

    for (const [file, text] of Object.entries(files)) {
      fs.writeFileSync(path.join(clone, file), text);
    }

    git("add", "--all");
    git("commit", "--quiet", "--allow-empty", "-m", subject);

    return git("rev-parse", "HEAD");
  };

  // A pull request, merged as `sha` or open: its last head is kept, as GitHub keeps it.
  const opened = (pullRequest) => {
    pullRequests.push(pullRequest);
    git(
      "push",
      "--quiet",
      "origin",
      `${pullRequest.head}:refs/pull/${pullRequest.number}/head`,
    );

    return pullRequest.sha;
  };

  git("init", "--quiet", "--bare", "-b", "main", origin);
  git("clone", "--quiet", origin, clone);

  return {
    origin,
    git,
    command,
    pullRequests,

    // main with `count` commits, and `release` at 1.0.0: a merge of all of them, as releases were made before.
    begin(count) {
      const stream = [];

      for (let index = 0; index < count; index += 1) {
        stream.push(
          "commit refs/heads/main",
          `committer Release Maintainer <release@example.com> ${1763000000 + index} +0000`,
          "data 8",
          `Before ${String(index % 10)}`,
          `M 100644 inline ${index === 0 ? "app.txt" : "before.txt"}`,
          `data ${String(index).length}`,
          String(index),
        );
      }

      expect(
        command("git", ["fast-import", "--quiet"], `${stream.join("\n")}\n`)
          .status,
      ).toBe(0);
      git("push", "--quiet", "origin", "refs/heads/main:refs/heads/main");

      const root0 = git("rev-list", "--max-parents=0", "refs/heads/main");
      const release = git(
        "commit-tree",
        "refs/heads/main^{tree}",
        "-p",
        root0,
        "-p",
        "refs/heads/main",
        "-m",
        "Merge pull request #10 from OneUptime/release-1.0.0",
      );

      git("push", "--quiet", "origin", `${release}:refs/heads/release`);
      git("push", "--quiet", "origin", `${release}:refs/tags/1.0.0`);
    },

    // A pull request into main, squashed as this repository's are: main's new commit.
    change(number, title, files) {
      const head = commitOn("origin/main", title, files);
      const sha = git(
        "commit-tree",
        `${head}^{tree}`,
        "-p",
        "origin/main",
        "-m",
        `${title} (#${number})`,
      );

      git("push", "--quiet", "origin", `${sha}:refs/heads/main`);

      return opened({ number, title, base: "main", head, sha });
    },

    // RELEASING.md, steps 1 and 2: the branch, cut from main or, a hotfix, from release.
    cut(version, from) {
      const bump = commitOn(
        `origin/${from}`,
        `chore: bump version to ${version}`,
        { VERSION: `${version}\n` },
      );

      git("push", "--quiet", "origin", `${bump}:refs/heads/release-${version}`);
    },

    // Step 5: a fix made in the branch.
    fix(version, subject, files) {
      const sha = commitOn(`origin/release-${version}`, subject, files);

      git("push", "--quiet", "origin", `${sha}:refs/heads/release-${version}`);

      return sha;
    },

    // Step 3: its pull request, which is open.
    open(number, version) {
      opened({
        number,
        title: `Release ${version}`,
        base: "release",
        head: git("rev-parse", `origin/release-${version}`),
        sha: null,
      });
    },

    /*
     * Step 6, as GitHub does it: the pull request merged into `release`, by
     * a squash or a merge commit, and its branch deleted. Then the release
     * run's tag, unless the run failed. Fails where GitHub would find
     * conflicts.
     */
    release(number, version, how, runFailed = false) {
      git("fetch", "--quiet", "origin");

      const branch = `release-${version}`;
      const head = git("rev-parse", `origin/${branch}`);
      const sha = git(
        "commit-tree",
        git("merge-tree", "--write-tree", "origin/release", head),
        "-p",
        "origin/release",
        ...(how === "squash"
          ? ["-m", `Release ${version} (#${number})`]
          : [
              "-p",
              head,
              "-m",
              `Merge pull request #${number} from OneUptime/${branch}`,
            ]),
      );

      git("push", "--quiet", "origin", `${sha}:refs/heads/release`);
      if (!runFailed) {
        git("push", "--quiet", "origin", `${sha}:refs/tags/${version}`);
      }

      git("push", "--quiet", "origin", "--delete", branch);

      return opened({
        number,
        title: `Release ${version}`,
        base: "release",
        head,
        sha,
      });
    },

    // Steps 5 and 7: the branch, or what is left of it, merged into main.
    mergeIntoMain(version) {
      const result = command("bash", [
        path.join(SCRIPTS, "MergeReleaseBranchIntoMain.sh"),
        `release-${version}`,
      ]);

      expect({ status: result.status, stderr: result.stderr }).toEqual({
        status: 0,
        stderr: "",
      });
    },

    // What the release run's first job says of a release.
    check(version, previous, commit) {
      const result = command("bash", [
        path.join(SCRIPTS, "CheckReleaseHistory.sh"),
        version,
        previous,
        commit,
        `file://${origin}`,
      ]);

      return { status: result.status, output: result.stdout + result.stderr };
    },
  };
}

/*
 * GitHub's answers about a world, read from its repository and its pull
 * requests: `ask` a path of the REST API, `fetcher` as fetch, `gh` as the
 * command. `listed` is how many commits its lists had.
 */
function gitHubOf(world) {
  const { git, command, pullRequests } = world;
  const asked = [];
  let listed = 0;

  git("fetch", "--quiet", "--tags", "origin");

  const isIn = (commit, ref) => {
    return (
      command("git", ["merge-base", "--is-ancestor", commit, ref]).status === 0
    );
  };
  // A ref as GitHub reads it: a tag, a commit, or a branch.
  const commitAt = (ref) => {
    const found = command("git", [
      "rev-parse",
      "--verify",
      "--quiet",
      `origin/${ref}^{commit}`,
    ]);

    return found.status === 0
      ? found.stdout.trim()
      : git("rev-parse", `${ref}^{commit}`);
  };
  const described = (sha) => {
    return {
      sha,
      parents: git("log", "-1", "--format=%P", sha)
        .split(" ")
        .filter(Boolean)
        .map((parent) => {
          return { sha: parent };
        }),
      commit: { message: git("log", "-1", "--format=%B", sha) },
      author: { login: "a-maintainer", type: "User" },
    };
  };
  // The pull request a commit came with: the one it is the merge of, or the one that brought it.
  const pullRequestsOf = (sha) => {
    const own = pullRequests.filter((pullRequest) => {
      return pullRequest.sha === sha;
    });

    return own.length > 0
      ? own
      : pullRequests
          .filter((pullRequest) => {
            return (
              isIn(sha, pullRequest.head) &&
              !isIn(
                sha,
                pullRequest.sha ? `${pullRequest.sha}^1` : "origin/release",
              )
            );
          })
          .slice(0, 1);
  };

  const ask = (apiPath) => {
    const { pathname, searchParams } = new URL(
      apiPath,
      "https://api.github.com",
    );
    const [, resource, rest = ""] =
      /^\/repos\/OneUptime\/oneuptime\/(\w+)(?:\/(.+))?$/.exec(pathname);

    asked.push(apiPath);

    if (resource === "releases") {
      return git("tag", "--list")
        .split("\n")
        .map((tag) => {
          return { tag_name: tag, draft: false, prerelease: false };
        });
    }

    if (resource === "commits" && rest === "") {
      const shas = git(
        "rev-list",
        `--max-count=${searchParams.get("per_page")}`,
        commitAt(searchParams.get("sha")),
      ).split("\n");

      return shas.map(described);
    }

    if (resource === "commits") {
      return pullRequestsOf(rest.replace("/pulls", "")).map((pullRequest) => {
        return {
          number: pullRequest.number,
          merged_at: pullRequest.sha ? "2026-01-01T00:00:00Z" : null,
          merge_commit_sha: pullRequest.sha,
          base: { ref: pullRequest.base },
          head: { sha: pullRequest.head },
        };
      });
    }

    if (resource === "compare") {
      const [from, to] = rest
        .split("...")
        .map(decodeURIComponent)
        .map(commitAt);
      const commits = git("rev-list", "--reverse", to, `^${from}`)
        .split("\n")
        .filter(Boolean);
      const page = Number(searchParams.get("page") || 1);
      const status = isIn(from, to)
        ? from === to
          ? "identical"
          : "ahead"
        : isIn(to, from)
          ? "behind"
          : "diverged";

      if (searchParams.has("page")) {
        listed += commits.length;
      }

      return {
        status,
        total_commits: commits.length,
        commits: commits.slice((page - 1) * 100, page * 100).map(described),
      };
    }

    return null;
  };

  return {
    ask,
    asked,
    listed: () => {
      return listed;
    },

    async fetcher(url, init = {}) {
      const answered = (status, body) => {
        return {
          ok: status === 200,
          status,
          json: async () => {
            return body;
          },
          text: async () => {
            return JSON.stringify(body);
          },
        };
      };

      if (url.endsWith("/graphql")) {
        const repository = {};

        JSON.parse(init.body)
          .query.match(/oid: "[0-9a-f]+"/g)
          .forEach((oid, index) => {
            repository[`commit${index}`] = {
              associatedPullRequests: {
                nodes: pullRequestsOf(oid.slice(6, -1)).map((pullRequest) => {
                  return {
                    number: pullRequest.number,
                    title: pullRequest.title,
                    merged: Boolean(pullRequest.sha),
                    mergeCommit: pullRequest.sha
                      ? { oid: pullRequest.sha }
                      : null,
                    baseRefName: pullRequest.base,
                    author: { __typename: "User", login: "a-maintainer" },
                    labels: { nodes: [] },
                  };
                }),
              },
            };
          });

        return answered(200, { data: { repository } });
      }

      const body = ask(url.replace("https://api.github.com", ""));

      return body ? answered(200, body) : answered(404, {});
    },

    // An issue that `commit` closed, and whatever else gh is asked.
    gh(commit) {
      return (args) => {
        if (args[1] === "graphql") {
          return JSON.stringify({
            data: {
              repository: {
                issue: {
                  timelineItems: {
                    nodes: [
                      {
                        __typename: "ClosedEvent",
                        createdAt: "2026-01-01T00:00:00Z",
                        closer: { __typename: "Commit", oid: commit },
                      },
                    ],
                  },
                },
              },
            },
          });
        }

        const body = ask(`/${args[1]}`);

        return args.includes("--jq") ? body.status : JSON.stringify(body);
      };
    },
  };
}

// The changes a release's notes list: "Sign in with a passkey (#11)", or with a commit's short name.
const changesIn = (notes) => {
  return notes
    .split("\n")
    .filter((line) => {
      return /^ *- .*\)$/.test(line);
    })
    .map((line) => {
      return line
        .replace(/^ *- (\*\*[^*]+\*\* )?/, "")
        .replace(/\[([0-9a-f]{7})\]\([^)]*\)/, "$1");
    })
    .sort();
};

// The changes in the notes the release run writes of `version`, built from `commit`.
const notesOf = async (gitHub, version, commit) => {
  let written = "";

  await run(
    {
      version,
      to: commit,
      from: null,
      repository: REPOSITORY,
      fallbackOnError: false,
    },
    {
      token: "a-token",
      fetcher: gitHub.fetcher,
      write: (notes) => {
        written = notes;
      },
    },
  );

  return changesIn(written);
};

// More commits than two releases have, so that a list of main's old ones is seen.
const COMMITS_BEFORE = 150;

/*
 * 1.1.0 cut from main, 1.1.1 a hotfix cut from release, 1.2.0 cut from main.
 * A hotfix starts at release, so it may be merged either way.
 */
describe.each([["merge commit"], ["squash"]])(
  "two releases, and between them a hotfix merged with a %s",
  (hotfixMerge) => {
    let world;
    let gitHub;
    const commits = {};

    beforeAll(() => {
      world = makeWorld();
      world.begin(COMMITS_BEFORE);

      commits.passkey = world.change(11, "feat(sso): sign in with a passkey", {
        "app.txt": "the app, with passkeys\n",
      });
      world.change(12, "fix(probe): wait for DNS", { "probe.txt": "dns\n" });
      world.cut("1.1.0", "main");
      commits.runs = world.fix("1.1.0", "fix(workflows): keep the last run", {
        "workflows.txt": "runs\n",
      });
      world.mergeIntoMain("1.1.0");
      // main goes on, in the lines the release changes too.
      commits.export = world.change(13, "feat(logs): export as CSV", {
        "app.txt": "the app, with passkeys and exports\n",
      });
      commits["1.1.0"] = world.release(14, "1.1.0", "squash");
      world.mergeIntoMain("1.1.0");

      world.cut("1.1.1", "release");
      commits.pages = world.fix("1.1.1", "fix(alerts): page once", {
        "alerts.txt": "once\n",
      });
      commits["1.1.1"] = world.release(15, "1.1.1", hotfixMerge);
      world.mergeIntoMain("1.1.1");

      world.change(16, "perf(logs): read a page at a time", {
        "app.txt": "the app, with passkeys and paged exports\n",
        "alerts.txt": "once, and quietly\n",
      });
      world.cut("1.2.0", "main");
      commits["1.2.0"] = world.release(17, "1.2.0", "squash");
      world.mergeIntoMain("1.2.0");

      gitHub = gitHubOf(world);
    });

    test("each release's notes list what it ships, once: every pull request and every fix made in its branch, and not the pull request it came by", async () => {
      expect(await notesOf(gitHub, "1.1.0", commits["1.1.0"])).toEqual(
        [
          "Sign in with a passkey (#11)",
          "Wait for DNS (#12)",
          `Keep the last run (${commits.runs.slice(0, 7)})`,
        ].sort(),
      );
      expect(await notesOf(gitHub, "1.1.1", commits["1.1.1"])).toEqual([
        `Page once (${commits.pages.slice(0, 7)})`,
      ]);
      expect(await notesOf(gitHub, "1.2.0", commits["1.2.0"])).toEqual(
        ["Export as CSV (#13)", "Read a page at a time (#16)"].sort(),
      );
    });

    test("no list GitHub is asked for has the commits main had before", async () => {
      for (const [from, to] of [
        ["1.1.0", "1.1.1"],
        ["1.1.1", "1.2.0"],
        ["1.1.0", "1.2.0"],
      ]) {
        const counted = gitHubOf(world);
        const found = await commitsShipped(REPOSITORY, from, to, counted.ask);

        expect(found.length).toBeGreaterThan(0);
        expect(counted.listed()).toBeLessThan(COMMITS_BEFORE / 3);
        expect(counted.asked.length).toBeLessThan(25);
      }
    });

    test("a release has the fix of an issue when its pull request brought it, squashed or not", () => {
      const has = (release, commit) => {
        return closingCommitShipped(gitHub.gh(commit), {
          repository: REPOSITORY,
          release,
          issue: { number: 1 },
        });
      };

      expect(has("1.0.0", commits.passkey)).toBe(false);
      expect(has("1.1.0", commits.passkey)).toBe(true);
      expect(has("1.1.1", commits.passkey)).toBe(true);
      expect(has("1.1.0", commits.export)).toBe(false);
      expect(has("1.1.1", commits.export)).toBe(false);
      expect(has("1.2.0", commits.export)).toBe(true);
      expect(has("1.1.0", commits.pages)).toBe(false);
      expect(has("1.1.1", commits.pages)).toBe(true);
    });

    test("main has every release and every fix, and nothing of its own is lost", () => {
      const { git } = world;

      for (const version of ["1.1.0", "1.1.1", "1.2.0"]) {
        // A hotfix merged with a merge commit is in main by its branch.
        const recorded =
          version === "1.1.1" && hotfixMerge !== "squash"
            ? `${commits[version]}^2`
            : commits[version];

        git("merge-base", "--is-ancestor", recorded, "origin/main");
      }

      const onMain = (file) => {
        return git("show", `origin/main:${file}`);
      };

      expect(onMain("VERSION")).toBe("1.2.0");
      expect(onMain("app.txt")).toBe(
        "the app, with passkeys and paged exports",
      );
      expect(onMain("workflows.txt")).toBe("runs");
      expect(onMain("alerts.txt")).toBe("once, and quietly");
      expect(git("rev-parse", "origin/main^{tree}")).toBe(
        git("rev-parse", "origin/release^{tree}"),
      );
    });

    test("the release run's first job lets each one pass: a server on the release before it fetches what is new", () => {
      for (const [previous, version] of [
        ["1.0.0", "1.1.0"],
        ["1.1.0", "1.1.1"],
        ["1.1.1", "1.2.0"],
        // A server that skips a release.
        ["1.1.0", "1.2.0"],
      ]) {
        const checked = world.check(version, previous, commits[version]);

        expect(checked).toEqual({
          status: 0,
          output: expect.stringMatching(
            new RegExp(
              `^A server on ${previous} fetches [1-6] commits? with this release`,
            ),
          ),
        });
      }
    });

    test("of a new minor release it also lists the hotfixes since the one before, which main has to have (step 1)", () => {
      const said = (version, previous) => {
        return world.check(version, previous, commits[version]).output;
      };
      const listed = said("1.2.0", "1.1.1");

      expect(listed).toContain(
        "main has to have what the hotfixes from 1.1.0 to 1.1.1 fixed, or 1.2.0 takes it from the servers again (RELEASING.md, step 1).",
      );
      // A squashed hotfix is one commit of the pull request; a version's bump is no fix.
      expect(
        Array.from(listed.matchAll(/^ {2}[0-9a-f]{7,} (.+)$/gm), (match) => {
          return match[1];
        }),
      ).toEqual([
        hotfixMerge === "squash"
          ? "Release 1.1.1 (#15)"
          : "fix(alerts): page once",
      ]);
      // None came before the hotfix itself, nor before the release it followed.
      expect(said("1.1.1", "1.1.0")).not.toContain("hotfixes");
      expect(said("1.1.0", "1.0.0")).not.toContain("hotfixes");
    });
  },
);

describe.each([["merge commit"], ["squash"]])(
  "a release whose run failed, mended in a branch cut from release and merged with a %s",
  (mendedWith) => {
    let world;
    let gitHub;
    const commits = {};

    beforeAll(() => {
      world = makeWorld();
      world.begin(COMMITS_BEFORE);
      world.change(11, "feat(sso)!: sign in with a passkey", {
        "app.txt": "the app, with passkeys\n",
      });
      world.cut("1.1.0", "main");
      commits.failed = world.release(12, "1.1.0", "squash", true);
      world.mergeIntoMain("1.1.0");

      world.cut("1.1.0", "release");
      commits.mend = world.fix("1.1.0", "fix(app): start on a new disk", {
        "app.txt": "the app, with passkeys, on any disk\n",
      });
      world.open(13, "1.1.0");
      commits.heads = findReleaseHeads(
        REPOSITORY,
        "release-1.1.0",
        gitHubOf(world).ask,
      );
      world.pullRequests.pop();
      commits["1.1.0"] = world.release(13, "1.1.0", mendedWith);
      world.mergeIntoMain("1.1.0");

      world.change(14, "feat(logs): export as CSV", {
        "app.txt": "the app, with passkeys and exports, on any disk\n",
      });
      world.cut("1.2.0", "main");
      commits["1.2.0"] = world.release(15, "1.2.0", "squash");
      gitHub = gitHubOf(world);
    });

    test("its notes list what both pull requests brought, and the next release's none of it again", async () => {
      expect(await notesOf(gitHub, "1.1.0", commits["1.1.0"])).toEqual(
        [
          "Sign in with a passkey (#11)",
          `Start on a new disk (${commits.mend.slice(0, 7)})`,
        ].sort(),
      );
      expect(await notesOf(gitHub, "1.2.0", commits["1.2.0"])).toEqual([
        "Export as CSV (#14)",
      ]);
    });

    test("before it merges, its branch has what the first pull request brought: the list of breaking changes is written from it", () => {
      expect(commits.heads).toEqual([
        "release-1.1.0",
        world.pullRequests.find(({ number }) => {
          return number === 12;
        }).head,
      ]);
    });

    test("a server on the release before it fetches both, and nothing older", () => {
      expect(world.check("1.1.0", "1.0.0", commits["1.1.0"])).toEqual({
        status: 0,
        output: expect.stringMatching(
          /^A server on 1\.0\.0 fetches [2-6] commits/,
        ),
      });
    });
  },
);

/*
 * 1.1.1's hotfix reached main as a change of its own, in other words, and
 * step 7 did not record it: what 18.7.1 to 18.7.6 were to 18.8.0.
 */
test("a release cut from main after such a hotfix: step 1's commands list it and record it, and main's files stay", async () => {
  const releasing = fs.readFileSync(
    path.join(REPO_ROOT, "RELEASING.md"),
    "utf8",
  );
  const [, list, record] = Array.from(
    releasing
      .slice(releasing.indexOf("### 1. "), releasing.indexOf("### 2. "))
      .matchAll(/```bash\n([\s\S]*?)```/g),
    (block) => {
      return block[1].replaceAll("14.0.100", "1.1.0");
    },
  );
  const world = makeWorld();
  const { git } = world;
  const onBranch = (commands) => {
    const result = world.command("bash", ["-e", "-c", commands]);

    expect({ status: result.status, stderr: result.stderr }).toMatchObject({
      status: 0,
    });

    return result.stdout;
  };

  world.begin(3);
  world.change(11, "feat(alerts): page by phone", {
    "alerts.txt": "by phone\n",
  });
  world.cut("1.1.0", "main");
  world.release(12, "1.1.0", "squash");
  world.mergeIntoMain("1.1.0");
  world.cut("1.1.1", "release");
  world.fix("1.1.1", "fix(alerts): page once", {
    "alerts.txt": "by phone, once\n",
  });
  world.release(13, "1.1.1", "merge commit");
  world.change(14, "fix(alerts): page a person one time", {
    "alerts.txt": "by phone, one time\n",
  });
  world.cut("1.2.0", "main");
  git("fetch", "--quiet", "--tags", "origin");

  // The pull request into release has conflicts as it is.
  expect(() => {
    return world.release(15, "1.2.0", "squash");
  }).toThrow("CONFLICT (content): Merge conflict in alerts.txt");

  git("checkout", "--quiet", "-B", "release-1.2.0", "origin/release-1.2.0");
  expect(onBranch(list)).toContain("fix(alerts): page once");
  onBranch(record);
  git("push", "--quiet", "origin", "release-1.2.0");

  const commit = world.release(15, "1.2.0", "squash");

  expect(git("show", `${commit}:alerts.txt`)).toBe("by phone, one time");
  expect(world.check("1.2.0", "1.1.1", commit).status).toBe(0);
  expect(await notesOf(gitHubOf(world), "1.2.0", commit)).toEqual([
    "Page a person one time (#14)",
  ]);
  world.mergeIntoMain("1.2.0");
  git("fetch", "--quiet", "origin");
  git("merge-base", "--is-ancestor", commit, "origin/main");
  expect(git("show", "origin/main:alerts.txt")).toBe("by phone, one time");
  // Asked again, there is nothing to record.
  git("checkout", "--quiet", "--detach", "origin/main");
  expect(onBranch(record)).toContain("Already up to date");
});

describe("a release merged with a merge commit", () => {
  test("is refused by the release run's first job when its branch was cut from main, which says what to do", () => {
    const world = makeWorld();

    world.begin(COMMITS_BEFORE);
    world.change(11, "feat(sso): sign in with a passkey", {
      "app.txt": "the app, with passkeys\n",
    });
    world.cut("1.1.0", "main");

    const commit = world.release(12, "1.1.0", "merge commit");
    const checked = world.check("1.1.0", "1.0.0", commit);

    expect(checked.status).toBe(1);
    expect(checked.output).toContain(
      `::error::${commit} has main's history behind it`,
    );
    expect(checked.output).toContain("Nothing was published.");
    expect(checked.output).toContain("squash the pull request instead");

    const came = /would fetch (\d+) commits/.exec(checked.output);

    expect(Number(came[1])).toBeGreaterThan(COMMITS_BEFORE);
  });

  test("still has all its notes, as the releases before 18.7.0 had", async () => {
    const world = makeWorld();

    world.begin(COMMITS_BEFORE);

    const passkey = world.change(11, "feat(sso): sign in with a passkey", {
      "app.txt": "the app, with passkeys\n",
    });

    world.cut("1.1.0", "main");
    world.release(12, "1.1.0", "merge commit");

    const gitHub = gitHubOf(world);
    const found = await commitsShipped(
      REPOSITORY,
      "1.0.0",
      "1.1.0",
      gitHub.ask,
    );

    expect(
      found.map((commit) => {
        return commit.sha;
      }),
    ).toContain(passkey);
    // The change, the version's bump and the merge.
    expect(found).toHaveLength(3);
    expect(findReleaseHeads(REPOSITORY, "1.1.0", gitHub.ask)).toEqual([
      "1.1.0",
    ]);
  });
});

test("main is no release: what is behind it is asked of nothing else", () => {
  const world = makeWorld();

  world.begin(COMMITS_BEFORE);
  world.change(11, "feat(sso): sign in with a passkey", {
    "app.txt": "the app, with passkeys\n",
  });

  const gitHub = gitHubOf(world);

  expect(findReleaseHeads(REPOSITORY, "main", gitHub.ask)).toEqual(["main"]);
  expect(gitHub.asked).toHaveLength(2);
});

describe("the release run's first job", () => {
  const { jobs } = yaml.load(
    fs.readFileSync(
      path.join(REPO_ROOT, ".github", "workflows", "release.yml"),
      "utf8",
    ),
  );
  const job = jobs["read-version"];
  const at = job.steps.findIndex((step) => {
    return stepCommand(step).includes("CheckReleaseHistory.sh");
  });
  const step = job.steps[at];

  test("checks out the scripts it runs, and reads the version before", () => {
    const files = job.steps[0].with["sparse-checkout"].split("\n");
    const scripts = Array.from(
      step.run.matchAll(/ \.(\/Scripts\/\S+)/g),
      (match) => {
        return match[1];
      },
    );

    expect(scripts).toEqual([
      "/Scripts/Release/PreviousRelease.js",
      "/Scripts/Release/CheckReleaseHistory.sh",
    ]);
    expect(files).toEqual(expect.arrayContaining(scripts));
    expect(step.env).toEqual({
      VERSION: "${{ steps.determine.outputs.semver_base }}",
    });
    expect(
      job.steps.findIndex(({ id }) => {
        return id === "determine";
      }),
    ).toBeLessThan(at);
  });

  test("comes before every job that publishes", () => {
    for (const name of [
      "push-release-tags",
      "helm-chart-deploy",
      "publish-npm-packages",
      "publish-terraform-provider",
      "draft-github-release",
      "finalize-github-release",
    ]) {
      expect({
        name,
        waits: ancestorsOf(jobs, name).has("read-version"),
      }).toEqual({ name, waits: true });
    }
  });

  test.each([
    ["squash", 0],
    ["merge commit", 1],
  ])("of a release merged with a %s ends with %i", (how, status) => {
    const world = makeWorld();

    world.begin(COMMITS_BEFORE);
    world.git("remote", "set-url", "origin", `file://${world.origin}`);
    world.cut("1.1.0", "main");

    const commit = world.release(11, "1.1.0", how);
    const result = world.command("bash", [
      "-e",
      "-c",
      `ln -s "${path.join(REPO_ROOT, "Scripts")}" Scripts\nVERSION=1.1.0 GITHUB_SHA=${commit}\n${step.run}`,
    ]);

    expect({
      status: result.status,
      output: result.stdout + result.stderr,
    }).toEqual({
      status,
      output: expect.stringContaining(
        status === 0
          ? "A server on 1.0.0 fetches 1 commit with this release"
          : `::error::${commit} has main's history behind it`,
      ),
    });
  });
});

describe("CheckReleaseHistory.sh", () => {
  test("needs the version, the release before it and the commit", () => {
    const world = makeWorld();

    for (const args of [[], ["1.1.0"], ["1.1.0", "1.0.0"]]) {
      const result = world.command("bash", [
        path.join(SCRIPTS, "CheckReleaseHistory.sh"),
        ...args,
      ]);

      expect(result.status).toBe(2);
      expect(result.stderr).toContain("usage: ");
    }
  });

  test("fails, and lets nothing pass, when the repository does not answer", () => {
    const world = makeWorld();

    world.begin(3);
    world.git("remote", "set-url", "origin", path.join(world.origin, "gone"));

    const result = world.command("bash", [
      path.join(SCRIPTS, "CheckReleaseHistory.sh"),
      "1.1.0",
      "1.0.0",
      "HEAD",
    ]);

    expect(result.status).not.toBe(0);
    expect(result.stdout).not.toContain("fetches");
  });
});

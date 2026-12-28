// What an update fetches with git: the release it moves to, and no more
// (#20761).

const { spawnSync } = require("child_process");
const { compareVersions } = require("./RunningVersion");

/*
 * WHY
 *
 * The Docker Compose guide and the installer clone one commit of the release
 * branch (git clone --depth 1): 437 MB. git gives such a clone all that is
 * behind a commit it fetches and that the clone does not have, and behind a
 * release that was merged from main is OneUptime's whole history, 25 GB. So
 * is behind the tags `git fetch --tags` brings. The guide's smallest server
 * has a disk of 20 GB, with OneUptime's databases on it.
 *
 * HOW
 *
 * - A clone of one commit takes one commit at a time (--depth=1): the tip of
 *   the branch it follows, or the tag of a release that was asked for. git
 *   then sends the files that differ from those the clone has.
 * - Which releases there are, it reads from the remote's list of tags, which
 *   brings no commit (git ls-remote).
 * - A clone with its history fetches as it always did: git knows what it has.
 * - Between two commits fetched like that there is no history, so whether a
 *   checkout has commits of its own is asked before the fetch
 *   (hasOwnCommits).
 *
 * The installer does the same for a checkout it made (update_checkout in
 * packages/Home/Scripts/Install.sh).
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. git runs through `runGit`: runGitCommand, or a
 * test's own.
 */

/*
 * Runs git in options.cwd. `inherit`: git's output on the terminal.
 * `keepErrors`: what git writes to stderr is read, to tell a network that
 * failed from anything else (#12978), and written to the terminal once git
 * is done.
 */
const runGitCommand = (args, options) => {
  if (options.keepErrors) {
    const result = spawnSync("git", args, {
      cwd: options.cwd,
      encoding: "utf8",
      stdio: ["inherit", options.inherit ? "inherit" : "pipe", "pipe"],
    });

    if (result.stderr) {
      process.stderr.write(result.stderr);
    }

    return result;
  }

  return spawnSync("git", args, {
    cwd: options.cwd,
    encoding: "utf8",
    stdio: options.inherit ? "inherit" : ["ignore", "pipe", "pipe"],
  });
};

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

// What a git command printed, trimmed, or null when it failed.
const gitText = (runGit, cwd, args) => {
  const result = runGit(args, { cwd: cwd });

  return succeeded(result) ? String(result.stdout || "").trim() : null;
};

// Whether a clone holds less than all of its history, as one of one commit does.
const isShallowClone = (runGit, cwd) => {
  return (
    gitText(runGit, cwd, ["rev-parse", "--is-shallow-repository"]) === "true"
  );
};

const isVersion = (tag) => {
  return /^\d+\.\d+\.\d+$/.test(tag);
};

/*
 * Whether a commit was made in a shallow checkout. None was when a fetch
 * brought the commit it is at: its branch's upstream has it, as last
 * fetched, or the history held here begins at it, or it is a release's.
 */
const hasOwnCommits = (runGit, cwd) => {
  if (
    succeeded(
      runGit(["merge-base", "--is-ancestor", "HEAD", "@{u}"], { cwd: cwd }),
    ) ||
    gitText(runGit, cwd, ["rev-parse", "--verify", "--quiet", "HEAD^"]) === null
  ) {
    return false;
  }

  return !String(gitText(runGit, cwd, ["tag", "--points-at", "HEAD"]) || "")
    .split("\n")
    .some(isVersion);
};

// What git fetch is given to bring `branch` of `remote`: its tip alone, in a shallow clone.
const branchFetch = (options) => {
  return ["fetch"].concat(options.isShallow ? ["--depth=1"] : [], [
    options.remote,
    `+refs/heads/${options.branch}:refs/remotes/${options.remote}/${options.branch}`,
  ]);
};

// The remote the branch that is checked out follows, or origin.
const remoteOf = (runGit, cwd) => {
  const branch = gitText(runGit, cwd, [
    "symbolic-ref",
    "--quiet",
    "--short",
    "HEAD",
  ]);

  return (
    (branch &&
      gitText(runGit, cwd, ["config", "--get", `branch.${branch}.remote`])) ||
    "origin"
  );
};

const isMajorVersion = (wanted) => {
  return /^\d+$/.test(wanted);
};

const hasRelease = (runGit, cwd, version) => {
  return Boolean(
    gitText(runGit, cwd, [
      "rev-parse",
      "--verify",
      "--quiet",
      `refs/tags/${version}^{commit}`,
    ]),
  );
};

/*
 * The tag of each release `wanted` names among those `git ls-remote --refs`
 * lists: a version's own, a major version's newest. One the remote does not
 * have is left out.
 */
const releasesListed = (listed, wanted) => {
  const releases = String(listed || "")
    .split("\n")
    .map((line) => {
      return (line.trim().split(/\s+/)[1] || "").replace(/^refs\/tags\//, "");
    })
    .filter(isVersion)
    .sort(compareVersions);

  return wanted
    .map((version) => {
      return releases
        .filter((tag) => {
          return isMajorVersion(version)
            ? tag.split(".")[0] === version
            : tag === version;
        })
        .pop();
    })
    .filter(Boolean);
};

/*
 * Brings the releases `wanted` names - each a version (18.3.0), or a major
 * version (18) for its newest release - so that git has their tags and files:
 * { command, result, isShallow }, git's last command and what came of it. A
 * release the remote does not have is no failure: the caller finds no tag.
 */
const fetchReleases = (runGit, cwd, wanted) => {
  const onTheTerminal = { cwd: cwd, inherit: true, keepErrors: true };

  if (!isShallowClone(runGit, cwd)) {
    return {
      command: "git fetch --tags",
      result: runGit(["fetch", "--tags"], onTheTerminal),
      isShallow: false,
    };
  }

  const unknown = wanted.filter((version) => {
    return isMajorVersion(version) || !hasRelease(runGit, cwd, version);
  });

  if (unknown.length === 0) {
    return { command: "git", result: { status: 0 }, isShallow: true };
  }

  const remote = remoteOf(runGit, cwd);
  const listed = runGit(
    ["ls-remote", "--refs", remote].concat(
      unknown.map((version) => {
        return `refs/tags/${version}${isMajorVersion(version) ? ".*" : ""}`;
      }),
    ),
    { cwd: cwd, keepErrors: true },
  );

  if (!succeeded(listed)) {
    return { command: "git ls-remote", result: listed, isShallow: true };
  }

  const missing = releasesListed(listed.stdout, unknown).filter((tag) => {
    return !hasRelease(runGit, cwd, tag);
  });

  return {
    command: "git fetch",
    result:
      missing.length === 0
        ? listed
        : runGit(
            ["fetch", "--depth=1", "--no-tags", remote].concat(
              missing.map((tag) => {
                return `+refs/tags/${tag}:refs/tags/${tag}`;
              }),
            ),
            onTheTerminal,
          ),
    isShallow: true,
  };
};

module.exports = {
  runGitCommand,
  succeeded,
  gitText,
  isShallowClone,
  hasOwnCommits,
  branchFetch,
  remoteOf,
  fetchReleases,
};

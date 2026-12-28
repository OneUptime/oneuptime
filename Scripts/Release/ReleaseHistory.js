// What is behind a release: which commits it has that an earlier one does not
// (the release notes, the list of breaking changes), and whether it has one
// (the vulnerability issues).

/*
 * WHY
 *
 * The pull request of a release is squashed into `release` (RELEASING.md,
 * step 6): with a merge commit, main's line would be behind the release, and
 * every server installed with `git clone --depth 1` would fetch OneUptime's
 * whole history with its next update (#20761). Asked what 18.7.0 has that
 * 18.6.0 did not, GitHub's compare API then knows one commit, "Release
 * 18.7.0 (#13700)", and the notes of 18.7.0 had one line.
 *
 * HOW
 *
 * What the squash brought is behind the last commit of the pull request, its
 * head, which GitHub keeps when it deletes the branch. So a release has what
 * is behind its own commit and what is behind the head of each pull request
 * squashed into `release` up to it: releaseHeads finds those heads, from the
 * release back along the first parents.
 *
 * It asks GitHub through whoever calls it, as a generator that yields each
 * path of the REST API and is given the answer: the release notes read
 * GitHub with fetch, and ImageVulnerabilities.js with gh.
 */

// Of the release branch's own line, this many commits at most.
const COMMITS_PER_PAGE = 100;
const PAGES = 3;

const comparePath = (repository, from, to) => {
  return `/repos/${repository}/compare/${encodeURIComponent(from)}...${encodeURIComponent(to)}`;
};

// Whether the compare API's status says that the second commit has the first one behind it.
const isBehind = (status) => {
  return status === "ahead" || status === "identical";
};

/*
 * The commits a release's changes are behind: `ref` itself, as it was given,
 * then the head of each pull request squashed into `release` up to it, the
 * newest first. A head that is behind the one found before it is left out,
 * and ends the search: each release branch starts from a main that has the
 * releases before it (MergeReleaseBranchIntoMain.sh). So does a commit that
 * a pull request into another branch brought: from there on it is main's
 * line, and a ref on main has no other head.
 */
function* releaseHeads(repository, ref) {
  const heads = [ref];
  let next = ref;

  for (let page = 0; page < PAGES && next; page += 1) {
    const commits =
      yield `/repos/${repository}/commits?sha=${encodeURIComponent(next)}&per_page=${COMMITS_PER_PAGE}`;
    let commit = commits[0];

    next = null;

    while (commit) {
      // A merge commit has what it brought behind it already.
      if (commit.parents.length === 1) {
        const pullRequests =
          yield `/repos/${repository}/commits/${commit.sha}/pulls`;
        const squashed = pullRequests.find((pullRequest) => {
          return (
            pullRequest.merged_at &&
            pullRequest.base.ref === "release" &&
            pullRequest.merge_commit_sha === commit.sha
          );
        });

        if (squashed) {
          const head = squashed.head.sha;

          if (heads.length > 1) {
            const comparison = yield comparePath(
              repository,
              head,
              heads[heads.length - 1],
            );

            if (isBehind(comparison.status)) {
              return heads;
            }
          }

          heads.push(head);
        } else if (
          pullRequests.some((pullRequest) => {
            return pullRequest.merged_at && pullRequest.base.ref !== "release";
          })
        ) {
          return heads;
        }
      }

      next = commit.parents.length > 0 ? commit.parents[0].sha : null;
      commit = commits.find((candidate) => {
        return candidate.sha === next;
      });
    }
  }

  return heads;
}

// releaseHeads, with `ask(path)` for GitHub's answer to a path.
const findReleaseHeads = (repository, ref, ask) => {
  const search = releaseHeads(repository, ref);
  let step = search.next();

  while (!step.done) {
    step = search.next(ask(step.value));
  }

  return step.value;
};

// The same with an `ask` that answers later.
const fetchReleaseHeads = async (repository, ref, ask) => {
  const search = releaseHeads(repository, ref);
  let step = search.next();

  while (!step.done) {
    step = search.next(await ask(step.value));
  }

  return step.value;
};

// The commits behind `to` that are not behind `from`, page by page.
const commitsBetween = async (repository, from, to, ask) => {
  const commits = [];

  for (let page = 1; ; page += 1) {
    const comparison = await ask(
      `${comparePath(repository, from, to)}?per_page=100&page=${page}`,
    );

    commits.push(...comparison.commits);

    if (
      comparison.commits.length === 0 ||
      commits.length >= comparison.total_commits
    ) {
      return commits;
    }
  }
};

/*
 * The commits the release `to` has and the release `from` did not, each once:
 * what is behind any of to's heads and behind none of from's. Counted from
 * the last of from's heads, which has most of main's line behind it, so that
 * no list is longer than what is new.
 */
const commitsShipped = async (repository, from, to, ask) => {
  const before = await fetchReleaseHeads(repository, from, ask);
  const now = await fetchReleaseHeads(repository, to, ask);
  const start = before.pop();
  const shippedBefore = new Set();
  const shipped = new Map();

  for (const head of before) {
    for (const commit of await commitsBetween(repository, start, head, ask)) {
      shippedBefore.add(commit.sha);
    }
  }

  for (const head of now) {
    for (const commit of await commitsBetween(repository, start, head, ask)) {
      if (!shippedBefore.has(commit.sha)) {
        shipped.set(commit.sha, commit);
      }
    }
  }

  return [...shipped.values()];
};

module.exports = {
  comparePath,
  isBehind,
  findReleaseHeads,
  commitsShipped,
};

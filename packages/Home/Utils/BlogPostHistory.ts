/*
 * What the blog's git history says about each post: who has changed it, and
 * when its README last changed (Utils/BlogPostUpdatedDate.ts).
 *
 * Reading the whole history takes minutes: in December 2026 the blog had
 * 63,000 commits and 64,000 posts, and one `git log` over them took 9 to 10
 * minutes. So the history is read once, and after that a pull adds only the
 * commits it brought, which takes a moment.
 *
 * Read in one go or a pull at a time, the history gives each post the same
 * contributors, in the same order, and the same updated date. What it keeps
 * of each commit does not depend on when the commit was read: how many
 * commits each person made to each post and when the newest was made, and
 * how many changed the post's README and the day of the newest. A branch
 * merged in a pull can bring commits made before the last read, and they
 * count as made when they were made.
 */

import {
  BlogCommit,
  ReadmeChanges,
  countReadmeChange,
  getPostOfReadme,
  getUpdatedDateOfReadme,
  getUtcDay,
} from "./BlogPostUpdatedDate";

// A commit of the blog, as CodeRepositoryUtil.getCommitAuthorsWithFiles lists it.
export interface BlogHistoryCommit extends BlogCommit {
  authorName: string;
  authorEmail: string;
}

/*
 * The person who made a commit: the key that is the same for each of their
 * commits, and how the blog shows them. Null for a bot.
 */
export type BlogAuthorResolver<Contributor> = (
  authorName: string,
  authorEmail: string,
) => { key: string; contributor: Contributor } | null;

// One person's commits to one post.
interface ContributorCommits<Contributor> {
  key: string;
  // As the newest of the commits shows them.
  contributor: Contributor;
  commits: number;
  /*
   * When the newest was made, in seconds (-Infinity when git gave no time),
   * and where it was read: of two commits made at the same time, git lists
   * the newer first, and a pull's commits are newer than those read before
   * it.
   */
  newestMadeAt: number;
  newestPlace: number;
}

// What the history says about one post.
interface PostHistory<Contributor> extends ReadmeChanges {
  // A post has a few: a list is smaller than a map.
  people: Array<ContributorCommits<Contributor>>;
}

export interface BlogPostHistory<Contributor> {
  // The commit the history has been read to; null before it is read.
  commit: string | null;
  // How many commits have been read, which places the next one read.
  commitsRead: number;
  // By post folder.
  posts: Map<string, PostHistory<Contributor>>;
}

export function createBlogPostHistory<
  Contributor,
>(): BlogPostHistory<Contributor> {
  return { commit: null, commitsRead: 0, posts: new Map() };
}

/*
 * A copy of a string that holds on to nothing else. The strings git's output
 * is cut into can each keep the whole of it in memory - 33 MB for the blog's
 * history in December 2026 - for as long as any of them is kept.
 */
export function copyOfString(text: string): string {
  return Buffer.from(text, "utf8").toString("utf8");
}

// Whether a is newer than b: positive when it is.
function compareNewest<Contributor>(
  a: ContributorCommits<Contributor>,
  b: ContributorCommits<Contributor>,
): number {
  if (a.newestMadeAt !== b.newestMadeAt) {
    return a.newestMadeAt > b.newestMadeAt ? 1 : -1;
  }

  return a.newestPlace - b.newestPlace;
}

/*
 * Adds to the history the commits that lead from the commit it was read to
 * (from the start, before it is read) to `commit`, listed newest first as git
 * log lists them.
 */
export function addCommitsToBlogPostHistory<Contributor>(data: {
  history: BlogPostHistory<Contributor>;
  commits: ReadonlyArray<BlogHistoryCommit>;
  commit: string;
  resolveAuthor: BlogAuthorResolver<Contributor>;
}): void {
  const history: BlogPostHistory<Contributor> = data.history;
  // The oldest of these commits comes right after those read before.
  let place: number = history.commitsRead + data.commits.length + 1;

  for (const commit of data.commits) {
    place--;

    const day: string | null = getUtcDay(commit.committedAt);
    const time: number = Date.parse(commit.committedAt);
    // git gives whole seconds, which fit in a small integer.
    const madeAt: number = isNaN(time) ? -Infinity : Math.floor(time / 1000);
    const author: { key: string; contributor: Contributor } | null =
      data.resolveAuthor(commit.authorName, commit.authorEmail);
    // A commit may change several files of a post: it counts once for it.
    const counted: Set<string> = new Set();

    for (const file of commit.files) {
      const parts: Array<string> = file.split("/");
      const name: string | undefined = parts[1];

      if (parts[0] !== "posts" || !name) {
        continue;
      }

      let post: PostHistory<Contributor> | undefined = history.posts.get(name);

      if (!post) {
        post = { people: [], readmeCommits: 0, newestReadmeDay: null };
        history.posts.set(copyOfString(name), post);
      }

      // Every commit, bots' too: a change to a post is a change whoever made it.
      if (getPostOfReadme(file)) {
        countReadmeChange(post, day);
      }

      if (!author || counted.has(name)) {
        continue;
      }

      counted.add(name);

      const made: ContributorCommits<Contributor> = {
        key: author.key,
        contributor: author.contributor,
        commits: 1,
        newestMadeAt: madeAt,
        newestPlace: place,
      };
      const person: ContributorCommits<Contributor> | undefined =
        post.people.find((someone: ContributorCommits<Contributor>) => {
          return someone.key === made.key;
        });

      if (!person) {
        post.people.push(made);
        continue;
      }

      person.commits++;

      if (compareNewest(made, person) > 0) {
        person.contributor = made.contributor;
        person.newestMadeAt = made.newestMadeAt;
        person.newestPlace = made.newestPlace;
      }
    }
  }

  history.commitsRead += data.commits.length;
  history.commit = data.commit;
}

/*
 * The people who changed a post: the most commits first, and of those with as
 * many, the one with the newest commit first.
 */
export function getContributorsOfPost<Contributor>(
  history: BlogPostHistory<Contributor>,
  post: string,
): Array<Contributor> {
  return [...(history.posts.get(post)?.people || [])]
    .sort(
      (
        a: ContributorCommits<Contributor>,
        b: ContributorCommits<Contributor>,
      ) => {
        return b.commits - a.commits || compareNewest(b, a);
      },
    )
    .map((person: ContributorCommits<Contributor>) => {
      return person.contributor;
    });
}

// A post's updated date (YYYY-MM-DD, UTC), or null (Utils/BlogPostUpdatedDate.ts).
export function getUpdatedDateOfPost<Contributor>(
  history: BlogPostHistory<Contributor>,
  post: string,
): string | null {
  return getUpdatedDateOfReadme(history.posts.get(post));
}

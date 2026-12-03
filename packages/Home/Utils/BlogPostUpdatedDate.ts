/*
 * When each blog post's text last changed, read from the blog's git history.
 *
 * A post's date is in its folder name, and its page said the post was last
 * modified then too, whatever changed after. The blog's validator edits a
 * post's README.md only to fix what it found wrong, and commits each post on
 * its own (src/scripts/validate-posts.ts in OneUptime/blog), so a later
 * commit to a README is a real change to the post. The commit that added a
 * README is not: a post committed a few days after its date would read as
 * updated.
 *
 * A post whose README only one commit has touched - or that the history does
 * not reach, as in a shallow clone - has no updated date, and its publish
 * date stands.
 */

// A commit of the blog, as CodeRepositoryUtil.getCommitAuthorsWithFiles lists it.
export interface BlogCommit {
  committedAt: string;
  files: Array<string>;
}

// A post's README.md: posts/<post>/README.md, and nothing deeper.
const POST_README: RegExp = /^posts\/([^/]+)\/README\.md$/;

// The UTC day (YYYY-MM-DD) of an ISO 8601 time, or null when it is not one.
export function getUtcDay(isoTime: string): string | null {
  if (!isoTime) {
    return null;
  }

  const time: number = Date.parse(isoTime);

  if (isNaN(time)) {
    return null;
  }

  return new Date(time).toISOString().slice(0, 10);
}

// The commits that changed one post's README.md, counted.
export interface ReadmeChanges {
  readmeCommits: number;
  // The day (YYYY-MM-DD, UTC) of the newest of them that has a time, or null.
  newestReadmeDay: string | null;
}

// The post whose README.md a file is, or null.
export function getPostOfReadme(file: string): string | null {
  return POST_README.exec(file)?.[1] || null;
}

/*
 * Counts a commit made on `day` (null when git gave no time) that changed a
 * post's README. Commits can be counted in any order, so those a pull brings
 * can be added to the ones counted before it (Utils/BlogPostHistory.ts).
 */
export function countReadmeChange(
  changes: ReadmeChanges,
  day: string | null,
): void {
  changes.readmeCommits++;

  if (day && (!changes.newestReadmeDay || day > changes.newestReadmeDay)) {
    changes.newestReadmeDay = day;
  }
}

/*
 * A post's updated date (YYYY-MM-DD, UTC) from its README's commits: the day
 * of the newest, when more than one commit changed it; otherwise null.
 */
export function getUpdatedDateOfReadme(
  changes: ReadmeChanges | undefined,
): string | null {
  return changes && changes.readmeCommits > 1 ? changes.newestReadmeDay : null;
}

/*
 * Each post's updated date (YYYY-MM-DD, UTC), by post folder: the day of the
 * newest commit that changed the post's README.md, for a post whose README
 * more than one commit changed.
 */
export function getUpdatedDatesOfPosts(
  commits: ReadonlyArray<BlogCommit>,
): Map<string, string> {
  const readmes: Map<string, ReadmeChanges> = new Map();

  for (const commit of commits) {
    const day: string | null = getUtcDay(commit.committedAt);

    for (const file of commit.files) {
      const post: string | null = getPostOfReadme(file);

      if (!post) {
        continue;
      }

      let changes: ReadmeChanges | undefined = readmes.get(post);

      if (!changes) {
        changes = { readmeCommits: 0, newestReadmeDay: null };
        readmes.set(post, changes);
      }

      countReadmeChange(changes, day);
    }
  }

  const updatedDates: Map<string, string> = new Map();

  for (const [post, changes] of readmes) {
    const updatedDate: string | null = getUpdatedDateOfReadme(changes);

    if (updatedDate) {
      updatedDates.set(post, updatedDate);
    }
  }

  return updatedDates;
}

/*
 * The date a post's pages give as its last update: its updated date, when that
 * is after the day it was published; otherwise none.
 */
export function getUpdatedDateAfterPublishing(
  updatedDate: string | null | undefined,
  postDate: string,
): string | null {
  return updatedDate && updatedDate > postDate ? updatedDate : null;
}

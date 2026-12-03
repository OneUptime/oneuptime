import { describe, expect, test } from "@jest/globals";
import {
  BlogAuthorResolver,
  BlogHistoryCommit,
  BlogPostHistory,
  addCommitsToBlogPostHistory,
  createBlogPostHistory,
  getContributorsOfPost,
  getUpdatedDateOfPost,
} from "../Utils/BlogPostHistory";
import { getUtcDay } from "../Utils/BlogPostUpdatedDate";
import { FastestRun, fastestRun } from "Common/Tests/Helpers/FastestRun";
import { SeededRandom, seededRandom } from "Common/Tests/Helpers/SeededRandom";

/*
 * WHAT THE BLOG'S GIT HISTORY SAYS ABOUT EACH POST, READ A PULL AT A TIME.
 *
 * A walk of the blog's whole history took 9 to 10 minutes in December 2026
 * (63,000 commits, 61,000 posts), while Home stopped it after 4: no post
 * ever showed a contributor from git or an updated date, and each pull,
 * every three hours, started the whole walk again (#12142). Now the history
 * is read whole once, and a pull adds only the commits it brought
 * (Utils/BlogPostHistory.ts).
 *
 * Here the history read in one go gives each post what the walk Home ran
 * before gave it, and read a pull at a time gives the same again. Commits
 * are listed newest first, as git log lists them.
 */

interface Contributor {
  name: string;
}

const BOT: RegExp = /\[bot\]/i;

// A post's README.md: posts/<post>/README.md, and nothing deeper.
const POST_README: RegExp = /^posts\/([^/]+)\/README\.md$/;

// As BlogPostUtil.resolveContributor: one person per email, and no bots.
const resolveAuthor: BlogAuthorResolver<Contributor> = (
  authorName: string,
  authorEmail: string,
): { key: string; contributor: Contributor } | null => {
  if (BOT.test(authorName) || !authorEmail) {
    return null;
  }

  return {
    key: authorEmail.toLowerCase(),
    contributor: { name: authorName },
  };
};

const commitBy: (
  author: string,
  committedAt: string,
  ...files: Array<string>
) => BlogHistoryCommit = (
  author: string,
  committedAt: string,
  ...files: Array<string>
): BlogHistoryCommit => {
  return {
    authorName: author,
    authorEmail: `${author.split(" ")[0]!.toLowerCase()}@example.com`,
    committedAt: committedAt,
    files: files,
  };
};

const README: (post: string) => string = (post: string): string => {
  return `posts/${post}/README.md`;
};

const IMAGE: (post: string) => string = (post: string): string => {
  return `posts/${post}/diagram.png`;
};

// The history read from the given pulls, oldest pull first.
const readPulls: (
  ...pulls: Array<ReadonlyArray<BlogHistoryCommit>>
) => BlogPostHistory<Contributor> = (
  ...pulls: Array<ReadonlyArray<BlogHistoryCommit>>
): BlogPostHistory<Contributor> => {
  const history: BlogPostHistory<Contributor> =
    createBlogPostHistory<Contributor>();

  pulls.forEach((commits: ReadonlyArray<BlogHistoryCommit>, index: number) => {
    addCommitsToBlogPostHistory({
      history: history,
      commits: commits,
      commit: `c0ffee${index}`,
      resolveAuthor: resolveAuthor,
    });
  });

  return history;
};

const namesOf: (
  history: BlogPostHistory<Contributor>,
  post: string,
) => Array<string> = (
  history: BlogPostHistory<Contributor>,
  post: string,
): Array<string> => {
  return getContributorsOfPost(history, post).map(
    (contributor: Contributor) => {
      return contributor.name;
    },
  );
};

/*
 * The walk BlogPostUtil ran before #12142, as it was: each post's
 * contributors, the most commits first and of those with as many the first
 * met (the newest), each as their first-met commit names them; and each
 * post's updated date, the day of the first-met commit to its README that has
 * one, for a README more than one commit changed.
 */
const readAsBefore: (commits: ReadonlyArray<BlogHistoryCommit>) => {
  contributorsByPost: Map<string, Array<Contributor>>;
  updatedDates: Map<string, string>;
} = (
  commits: ReadonlyArray<BlogHistoryCommit>,
): {
  contributorsByPost: Map<string, Array<Contributor>>;
  updatedDates: Map<string, string>;
} => {
  const countsByPost: Map<
    string,
    Map<string, { contributor: Contributor; count: number }>
  > = new Map();
  const readmes: Map<string, { commits: number; newestDay: string | null }> =
    new Map();

  for (const commit of commits) {
    const day: string | null = getUtcDay(commit.committedAt);

    for (const file of commit.files) {
      const post: string | undefined = POST_README.exec(file)?.[1];

      if (!post) {
        continue;
      }

      const readme: { commits: number; newestDay: string | null } | undefined =
        readmes.get(post);

      if (!readme) {
        readmes.set(post, { commits: 1, newestDay: day });
        continue;
      }

      readme.commits++;
      readme.newestDay = readme.newestDay || day;
    }

    const resolved: { key: string; contributor: Contributor } | null =
      resolveAuthor(commit.authorName, commit.authorEmail);

    if (!resolved) {
      continue;
    }

    const slugs: Set<string> = new Set();

    for (const file of commit.files) {
      const parts: Array<string> = file.split("/");

      if (parts[0] === "posts" && parts[1]) {
        slugs.add(parts[1]);
      }
    }

    for (const slug of slugs) {
      let bySlug:
        | Map<string, { contributor: Contributor; count: number }>
        | undefined = countsByPost.get(slug);

      if (!bySlug) {
        bySlug = new Map();
        countsByPost.set(slug, bySlug);
      }

      const existing: { contributor: Contributor; count: number } | undefined =
        bySlug.get(resolved.key);

      if (existing) {
        existing.count++;
      } else {
        bySlug.set(resolved.key, {
          contributor: resolved.contributor,
          count: 1,
        });
      }
    }
  }

  const contributorsByPost: Map<string, Array<Contributor>> = new Map();

  for (const [slug, bySlug] of countsByPost) {
    contributorsByPost.set(
      slug,
      [...bySlug.values()]
        .sort(
          (
            a: { contributor: Contributor; count: number },
            b: { contributor: Contributor; count: number },
          ) => {
            return b.count - a.count;
          },
        )
        .map((entry: { contributor: Contributor; count: number }) => {
          return entry.contributor;
        }),
    );
  }

  const updatedDates: Map<string, string> = new Map();

  for (const [post, readme] of readmes) {
    if (readme.commits > 1 && readme.newestDay) {
      updatedDates.set(post, readme.newestDay);
    }
  }

  return { contributorsByPost, updatedDates };
};

const POSTS: Array<string> = [
  "2026-01-02-typha",
  "2026-01-05-calico",
  "2026-02-10-grants",
  "2026-03-01-rook",
  "2026-03-15-ceph",
  "2026-04-20-otel",
];

const PEOPLE: Array<string> = [
  "Ada Lovelace",
  "Ada",
  "Grace Hopper",
  "Grace",
  "Alan Turing",
  "Edsger Dijkstra",
  "validator[bot]",
];

/*
 * A blog's history as git lists it, newest first, each commit made no later
 * than the one listed before it, and often at the same time: some posts'
 * READMEs, images, validation records and files outside posts/, from people
 * under more than one name and a bot.
 */
const randomHistory: (
  seed: number,
  count: number,
) => Array<BlogHistoryCommit> = (
  seed: number,
  count: number,
): Array<BlogHistoryCommit> => {
  const random: SeededRandom = seededRandom(seed);
  const pick: <T>(items: ReadonlyArray<T>) => T = <T>(
    items: ReadonlyArray<T>,
  ): T => {
    return items[random(items.length)]!;
  };
  const commits: Array<BlogHistoryCommit> = [];
  let time: number = Date.parse("2026-12-01T12:00:00Z");

  for (let index: number = 0; index < count; index++) {
    // Older as the list goes on, by up to a day and a half, or not at all.
    time -= random(4) * 12 * 60 * 60 * 1000;

    const files: Array<string> = [];
    const fileCount: number = 1 + random(3);

    for (let file: number = 0; file < fileCount; file++) {
      const post: string = pick(POSTS);
      files.push(
        pick([
          README(post),
          README(post),
          IMAGE(post),
          `posts/${post}/validation.json`,
          `posts/${post}/notes/README.md`,
          "Blogs.json",
        ]),
      );
    }

    commits.push(
      commitBy(pick(PEOPLE), new Date(time).toISOString(), ...new Set(files)),
    );
  }

  return commits;
};

// The newest-first list cut into pulls, oldest pull first.
const cutIntoPulls: (
  commits: ReadonlyArray<BlogHistoryCommit>,
  cuts: ReadonlyArray<number>,
) => Array<Array<BlogHistoryCommit>> = (
  commits: ReadonlyArray<BlogHistoryCommit>,
  cuts: ReadonlyArray<number>,
): Array<Array<BlogHistoryCommit>> => {
  const pulls: Array<Array<BlogHistoryCommit>> = [];
  let end: number = commits.length;

  for (const cut of [...cuts].sort((a: number, b: number) => {
    return b - a;
  })) {
    pulls.push(commits.slice(cut, end));
    end = cut;
  }

  pulls.push(commits.slice(0, end));

  return pulls;
};

describe("a post's contributors and updated date, from the blog's git history", () => {
  test("read in one go, each post has what the walk before gave it", () => {
    for (let seed: number = 1; seed <= 40; seed++) {
      const commits: Array<BlogHistoryCommit> = randomHistory(seed, 150);
      const before: {
        contributorsByPost: Map<string, Array<Contributor>>;
        updatedDates: Map<string, string>;
      } = readAsBefore(commits);
      const history: BlogPostHistory<Contributor> = readPulls(commits);

      for (const post of POSTS) {
        expect({
          seed,
          post,
          contributors: getContributorsOfPost(history, post),
          updatedDate: getUpdatedDateOfPost(history, post),
        }).toEqual({
          seed,
          post,
          contributors: before.contributorsByPost.get(post) || [],
          updatedDate: before.updatedDates.get(post) || null,
        });
      }
    }
  });

  test("read a pull at a time, each post has what reading it in one go gives it", () => {
    for (let seed: number = 1; seed <= 40; seed++) {
      const commits: Array<BlogHistoryCommit> = randomHistory(seed, 150);
      const random: SeededRandom = seededRandom(seed * 7919);
      const cuts: Array<number> = [];

      for (let cut: number = 0; cut < 1 + (seed % 6); cut++) {
        cuts.push(random(commits.length));
      }

      const whole: BlogPostHistory<Contributor> = readPulls(commits);
      const pulled: BlogPostHistory<Contributor> = readPulls(
        ...cutIntoPulls(commits, cuts),
      );

      for (const post of POSTS) {
        expect({
          seed,
          post,
          contributors: getContributorsOfPost(pulled, post),
          updatedDate: getUpdatedDateOfPost(pulled, post),
        }).toEqual({
          seed,
          post,
          contributors: getContributorsOfPost(whole, post),
          updatedDate: getUpdatedDateOfPost(whole, post),
        });
      }

      expect(pulled.commitsRead).toBe(commits.length);
    }
  });

  test("a pull that brought no commits changes nothing but the commit it was read to", () => {
    const commits: Array<BlogHistoryCommit> = [
      commitBy("Ada Lovelace", "2026-02-10T10:00:00Z", README(POSTS[0]!)),
      commitBy("Grace Hopper", "2026-01-02T10:00:00Z", README(POSTS[0]!)),
    ];
    const history: BlogPostHistory<Contributor> = readPulls(commits, []);

    expect(history.commit).toBe("c0ffee1");
    expect(history.commitsRead).toBe(2);
    expect(namesOf(history, POSTS[0]!)).toEqual([
      "Ada Lovelace",
      "Grace Hopper",
    ]);
    expect(getUpdatedDateOfPost(history, POSTS[0]!)).toBe("2026-02-10");
  });

  test("the most commits first; of as many, the newest; also when a pull brings them", () => {
    const post: string = POSTS[1]!;
    const history: BlogPostHistory<Contributor> = readPulls(
      [
        commitBy("Alan Turing", "2026-01-07T10:00:00Z", IMAGE(post)),
        commitBy("Grace Hopper", "2026-01-06T10:00:00Z", IMAGE(post)),
        commitBy("Ada Lovelace", "2026-01-05T10:00:00Z", README(post)),
      ],
      [commitBy("Grace Hopper", "2026-01-08T10:00:00Z", IMAGE(post))],
    );

    expect(namesOf(history, post)).toEqual([
      "Grace Hopper",
      "Alan Turing",
      "Ada Lovelace",
    ]);

    // Ada's commit in a later pull makes her the newest of those with two.
    addCommitsToBlogPostHistory({
      history,
      commits: [commitBy("Ada", "2026-01-09T10:00:00Z", IMAGE(post))],
      commit: "c0ffee9",
      resolveAuthor,
    });

    expect(namesOf(history, post)).toEqual([
      "Ada",
      "Grace Hopper",
      "Alan Turing",
    ]);
  });

  test("a person shows as their newest commit names them", () => {
    const post: string = POSTS[2]!;
    const history: BlogPostHistory<Contributor> = readPulls([
      commitBy("Grace", "2026-02-12T10:00:00Z", IMAGE(post)),
      commitBy("Grace Hopper", "2026-02-11T10:00:00Z", README(post)),
    ]);

    expect(namesOf(history, post)).toEqual(["Grace"]);

    addCommitsToBlogPostHistory({
      history,
      commits: [commitBy("Grace Hopper", "2026-02-13T10:00:00Z", IMAGE(post))],
      commit: "c0ffee9",
      resolveAuthor,
    });

    expect(namesOf(history, post)).toEqual(["Grace Hopper"]);
  });

  test("a bot is no contributor, but its change to a README is a change to the post", () => {
    const post: string = POSTS[3]!;
    const history: BlogPostHistory<Contributor> = readPulls(
      [commitBy("Ada Lovelace", "2026-03-01T10:00:00Z", README(post))],
      [commitBy("validator[bot]", "2026-03-04T10:00:00Z", README(post))],
    );

    expect(namesOf(history, post)).toEqual(["Ada Lovelace"]);
    expect(getUpdatedDateOfPost(history, post)).toBe("2026-03-04");
  });

  test("a post one commit wrote has no updated date, until a pull brings a second change to its README", () => {
    const post: string = POSTS[4]!;
    const history: BlogPostHistory<Contributor> = readPulls([
      commitBy("Ada Lovelace", "2026-03-17T10:00:00Z", IMAGE(post)),
      commitBy("Ada Lovelace", "2026-03-15T10:00:00Z", README(post)),
    ]);

    // Its image changed, its text did not.
    expect(getUpdatedDateOfPost(history, post)).toBeNull();

    addCommitsToBlogPostHistory({
      history,
      commits: [commitBy("Grace Hopper", "2026-03-20T10:00:00Z", README(post))],
      commit: "c0ffee9",
      resolveAuthor,
    });

    expect(getUpdatedDateOfPost(history, post)).toBe("2026-03-20");
  });

  /*
   * A branch merged after the last read can bring commits made before it.
   * Read whole, git lists them by when they were made; read a pull at a
   * time, they come after everything read before. Either way they count as
   * made when they were made.
   */
  test("a pull that merges commits made before the last read gives what reading it whole gives", () => {
    const post: string = POSTS[5]!;
    // Edsger's branch, made before Grace's commit and merged after it.
    const merged: Array<BlogHistoryCommit> = [
      commitBy("Edsger Dijkstra", "2026-04-22T10:00:00Z", README(post)),
      commitBy("Edsger Dijkstra", "2026-04-21T10:00:00Z", IMAGE(post)),
    ];
    const read: Array<BlogHistoryCommit> = [
      commitBy("Grace Hopper", "2026-04-25T10:00:00Z", README(post)),
      commitBy("Grace", "2026-04-24T10:00:00Z", IMAGE(post)),
      commitBy("Ada Lovelace", "2026-04-23T10:00:00Z", IMAGE(post)),
      commitBy("Ada Lovelace", "2026-04-20T10:00:00Z", README(post)),
    ];

    const pulled: BlogPostHistory<Contributor> = readPulls(read, merged);
    const whole: BlogPostHistory<Contributor> = readPulls([
      read[0]!,
      read[1]!,
      read[2]!,
      merged[0]!,
      merged[1]!,
      read[3]!,
    ]);

    // Two commits each: Grace's newest is the newest, then Ada's, then Edsger's.
    expect(namesOf(whole, post)).toEqual([
      "Grace Hopper",
      "Ada Lovelace",
      "Edsger Dijkstra",
    ]);
    expect(namesOf(pulled, post)).toEqual(namesOf(whole, post));
    expect(getUpdatedDateOfPost(whole, post)).toBe("2026-04-25");
    expect(getUpdatedDateOfPost(pulled, post)).toBe("2026-04-25");
  });

  test("a commit counts once for each post it changed anything in, and only under posts/", () => {
    const history: BlogPostHistory<Contributor> = readPulls([
      commitBy(
        "Alan Turing",
        "2026-05-01T10:00:00Z",
        README(POSTS[0]!),
        IMAGE(POSTS[0]!),
        README(POSTS[1]!),
        "Blogs.json",
        "posts",
      ),
      commitBy("Ada Lovelace", "2026-04-30T10:00:00Z", README(POSTS[0]!)),
      commitBy("Ada Lovelace", "2026-04-29T10:00:00Z", README(POSTS[0]!)),
    ]);

    // Ada's two commits outnumber Alan's one, which touched two of the post's files.
    expect(namesOf(history, POSTS[0]!)).toEqual([
      "Ada Lovelace",
      "Alan Turing",
    ]);
    expect(namesOf(history, POSTS[1]!)).toEqual(["Alan Turing"]);
    expect(history.posts.size).toBe(2);
  });

  test("a post the history never reached has no contributors and no updated date", () => {
    const history: BlogPostHistory<Contributor> = readPulls([]);

    expect(getContributorsOfPost(history, POSTS[0]!)).toEqual([]);
    expect(getUpdatedDateOfPost(history, POSTS[0]!)).toBeNull();
    expect(history.commit).toBe("c0ffee0");
  });

  test("reads 63,000 commits over 61,000 posts in one go quickly, and a pull's 40 in a moment", () => {
    const commits: Array<BlogHistoryCommit> = [];

    // Every tenth post changed once more, later - listed first, as git lists it.
    for (let index: number = 0; index < 61000; index += 10) {
      commits.push(
        commitBy(
          "Grace Hopper",
          "2026-09-01T10:00:00Z",
          README(`post-${index}`),
        ),
      );
    }

    for (let index: number = 0; index < 61000; index++) {
      commits.push(
        commitBy(
          "Ada Lovelace",
          "2026-03-31T10:00:00Z",
          README(`post-${index}`),
          IMAGE(`post-${index}`),
        ),
      );
    }

    // The fastest of a few runs, as a busy runner can stall any one of them.
    const whole: FastestRun<BlogPostHistory<Contributor>> = fastestRun({
      run: (): BlogPostHistory<Contributor> => {
        return readPulls(commits);
      },
      limitInMs: 3000,
    });

    expect(whole.inMs).toBeLessThan(3000);
    expect(whole.result.commitsRead).toBe(67100);
    expect(getUpdatedDateOfPost(whole.result, "post-0")).toBe("2026-09-01");
    expect(getUpdatedDateOfPost(whole.result, "post-1")).toBeNull();
    expect(namesOf(whole.result, "post-0")).toEqual([
      "Grace Hopper",
      "Ada Lovelace",
    ]);

    const pull: Array<BlogHistoryCommit> = [];

    for (let index: number = 0; index < 40; index++) {
      pull.push(
        commitBy(
          "Alan Turing",
          "2026-12-01T10:00:00Z",
          README(`post-${index}`),
        ),
      );
    }

    const history: BlogPostHistory<Contributor> = whole.result;
    // Each attempt adds the pull again, which is the same work.
    const pulled: FastestRun<void> = fastestRun({
      run: (): void => {
        addCommitsToBlogPostHistory({
          history,
          commits: pull,
          commit: "c0ffee9",
          resolveAuthor,
        });
      },
      limitInMs: 50,
    });

    expect(pulled.inMs).toBeLessThan(50);
    expect(getUpdatedDateOfPost(history, "post-1")).toBe("2026-12-01");
    expect(history.commit).toBe("c0ffee9");
  });
});

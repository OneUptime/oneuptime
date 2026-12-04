import BlogPostUtil, { BlogPost, BlogPostContributor } from "../Utils/BlogPost";
import { BlogRootPath } from "../Utils/Config";
import CodeRepositoryUtil from "Common/Server/Utils/CodeRepository/CodeRepository";
import logger from "Common/Server/Utils/Logger";
import { execFileSync } from "child_process";
import fs from "fs";
import path from "path";

/*
 * THE BLOG'S GIT HISTORY, READ WITH GIT: WHOLE ONCE, THEN A PULL AT A TIME.
 *
 * A walk of the blog's whole history took 9 to 10 minutes in December 2026,
 * while Home stopped it after 4: no post ever showed a contributor from git
 * or an updated date, and each pull, every three hours, started the whole
 * walk again (#12142). Now BlogPostUtil reads the history whole once, and
 * after a pull only the commits the pull brought.
 *
 * These run the real BlogPostUtil and CodeRepositoryUtil against a real git
 * repository in a temporary folder: commits by people git and GitHub name in
 * different ways, a pull, a pull that merges a branch made before the last
 * read, a history rewritten under the checkout, and a checkout git cannot
 * read. Only what reaches outside is stood in for: the home URL (the
 * database) and Markdown.
 */

jest.setTimeout(120000);

jest.mock("../Utils/Config", () => {
  const nodeFs: typeof fs = jest.requireActual("fs");
  const nodeOs: typeof import("os") = jest.requireActual("os");
  const nodePath: typeof path = jest.requireActual("path");

  return {
    ...jest.requireActual("../Utils/Config"),
    BlogRootPath: nodeFs.mkdtempSync(
      nodePath.join(nodeOs.tmpdir(), "home-blog-git-history-"),
    ),
    /*
     * No history from the image's build, as on a development server: every
     * read here is git's (BlogPostShippedHistory.test.ts reads one).
     */
    BlogHistoryPath: nodePath.join(
      nodeOs.tmpdir(),
      "home-blog-git-history-no-image-history",
    ),
  };
});

jest.mock("Common/Server/DatabaseConfig", () => {
  return {
    __esModule: true,
    default: {
      getHomeUrl: async (): Promise<{ toString: () => string }> => {
        return {
          toString: (): string => {
            return "https://oneuptime.com/";
          },
        };
      },
    },
  };
});

jest.mock("Common/Server/Types/Markdown", () => {
  return {
    __esModule: true,
    MarkdownContentType: { Blog: "Blog", BlogValidation: "BlogValidation" },
    default: {
      convertToHTML: async (markdown: string): Promise<string> => {
        return `<p>${markdown.replace(/</g, "&lt;")}</p>`;
      },
    },
  };
});

interface Person {
  name: string;
  email: string;
}

// GitHub knows her: her commits show her GitHub account.
const ADA: Person = {
  name: "Ada Lovelace",
  email: "ada@users.noreply.github.com",
};
const GRACE: Person = { name: "Grace Hopper", email: "grace@example.com" };
const ALAN: Person = { name: "Alan Turing", email: "alan@example.com" };
const BOT: Person = {
  name: "github-actions[bot]",
  email: "41898282+github-actions[bot]@users.noreply.github.com",
};

const TYPHA: string = "2026-01-05-automate-typha-tls";
const CALICO: string = "2026-01-06-calico-bgp-peering";
const ROOK: string = "2026-02-01-rook-on-raspberry-pi";

/*
 * A git that reads no configuration of this machine's, and never looks for a
 * repository above the blog's folder.
 */
const GIT_ENV: NodeJS.ProcessEnv = {
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_TERMINAL_PROMPT: "0",
  GIT_CEILING_DIRECTORIES: path.dirname(BlogRootPath),
};

const git: (args: Array<string>, env?: NodeJS.ProcessEnv) => string = (
  args: Array<string>,
  env?: NodeJS.ProcessEnv,
): string => {
  return execFileSync("git", args, {
    cwd: BlogRootPath,
    env: { ...process.env, ...GIT_ENV, ...env },
    stdio: ["ignore", "pipe", "pipe"],
  })
    .toString()
    .trim();
};

// Who made a commit, and when: the time is the commit's, as git log reads it.
const madeBy: (person: Person, at: string) => NodeJS.ProcessEnv = (
  person: Person,
  at: string,
): NodeJS.ProcessEnv => {
  return {
    GIT_AUTHOR_NAME: person.name,
    GIT_AUTHOR_EMAIL: person.email,
    GIT_AUTHOR_DATE: at,
    GIT_COMMITTER_NAME: person.name,
    GIT_COMMITTER_EMAIL: person.email,
    GIT_COMMITTER_DATE: at,
  };
};

const posts: Array<{ post: string; title: string }> = [];

const readmeOf: (title: string, body: string, tags?: string) => string = (
  title: string,
  body: string,
  tags?: string,
): string => {
  return [
    `# ${title}`,
    "",
    "Author: [someone](https://github.com/someone)",
    "",
    `Tags: ${tags || "Kubernetes"}`,
    "",
    `Description: What ${title} is about.`,
    "",
    body,
  ].join("\n");
};

// Commits files (a post's README, by default) as the person, and is the commit.
const commit: (
  person: Person,
  at: string,
  files: Record<string, string>,
) => string = (
  person: Person,
  at: string,
  files: Record<string, string>,
): string => {
  for (const [file, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(BlogRootPath, file)), {
      recursive: true,
    });
    fs.writeFileSync(path.join(BlogRootPath, file), content);
  }

  git(["add", "-A"]);
  git(
    ["commit", "-q", "--no-verify", "-m", `${person.name} at ${at}`],
    madeBy(person, at),
  );

  return git(["rev-parse", "HEAD"]);
};

const addPost: (
  person: Person,
  at: string,
  post: string,
  title: string,
) => string = (
  person: Person,
  at: string,
  post: string,
  title: string,
): string => {
  posts.push({ post, title });

  return commit(person, at, {
    "Blogs.json": JSON.stringify(
      posts.map((entry: { post: string; title: string }) => {
        return {
          post: entry.post,
          title: entry.title,
          description: `What ${entry.title} is about.`,
          authorGitHubUsername: "someone",
          tags: ["Kubernetes"],
        };
      }),
    ),
    [`posts/${post}/README.md`]: readmeOf(title, "The first draft."),
  });
};

const editPost: (
  person: Person,
  at: string,
  post: string,
  body: string,
  tags?: string,
) => string = (
  person: Person,
  at: string,
  post: string,
  body: string,
  tags?: string,
): string => {
  const title: string = posts.find((entry: { post: string }) => {
    return entry.post === post;
  })!.title;

  return commit(person, at, {
    [`posts/${post}/README.md`]: readmeOf(title, body, tags),
  });
};

// What a post's page shows from the history: who, in order, and its updated date.
const shown: (post: string) => Promise<{
  contributors: Array<string>;
  updatedDate: string | null;
}> = async (
  post: string,
): Promise<{ contributors: Array<string>; updatedDate: string | null }> => {
  const blogPost: BlogPost | null = await BlogPostUtil.getBlogPost(post);

  return {
    contributors: (blogPost?.contributors || []).map(
      (contributor: BlogPostContributor) => {
        return contributor.name;
      },
    ),
    updatedDate: blogPost?.updatedDate ?? null,
  };
};

// Each walk of the history git was asked for: from which commit, to which.
const walks: Array<{ from: string | undefined; to: string | undefined }> = [];
let walked: Array<Promise<Array<unknown>>> = [];

const commits: Record<string, string> = {};

beforeAll(() => {
  const original: typeof CodeRepositoryUtil.getCommitAuthorsWithFiles =
    CodeRepositoryUtil.getCommitAuthorsWithFiles.bind(CodeRepositoryUtil);

  jest
    .spyOn(CodeRepositoryUtil, "getCommitAuthorsWithFiles")
    .mockImplementation(
      (
        data: Parameters<
          typeof CodeRepositoryUtil.getCommitAuthorsWithFiles
        >[0],
      ) => {
        walks.push({ from: data.fromCommitHash, to: data.toCommitHash });
        const result: ReturnType<
          typeof CodeRepositoryUtil.getCommitAuthorsWithFiles
        > = original(data);
        walked.push(result);
        return result;
      },
    );

  // The code under test runs git as this process does.
  Object.assign(process.env, GIT_ENV);

  git(["init", "-q", "-b", "master", "."]);
  git(["config", "commit.gpgsign", "false"]);
  fs.writeFileSync(
    path.join(BlogRootPath, "Authors.json"),
    JSON.stringify({ someone: { authorName: "Some One" } }),
  );

  commits["c1"] = addPost(
    ADA,
    "2026-01-05T10:00:00Z",
    TYPHA,
    "Automate Typha TLS",
  );
  commits["c2"] = addPost(
    ADA,
    "2026-01-06T10:00:00Z",
    CALICO,
    "Calico BGP Peering",
  );
  commits["c3"] = editPost(
    GRACE,
    "2026-01-20T10:00:00Z",
    TYPHA,
    "Grace's fix.",
  );
  // The validator's record: a bot's commit, to no post's text.
  commits["c4"] = commit(BOT, "2026-01-21T10:00:00Z", {
    [`posts/${CALICO}/validation.json`]: '{"status":"validated"}',
  });
});

beforeEach(() => {
  walks.length = 0;
  walked = [];
});

afterAll(() => {
  for (const name of Object.keys(GIT_ENV)) {
    delete process.env[name];
  }

  fs.rmSync(BlogRootPath, { recursive: true, force: true });
});

describe("the blog's git history, read with git", () => {
  test("the first read is of the whole history, and posts show who changed them and when", async () => {
    BlogPostUtil.clearAllCaches();
    await BlogPostUtil.warmContributors();

    expect(walks).toEqual([{ from: undefined, to: commits["c4"] }]);
    expect(await shown(TYPHA)).toEqual({
      contributors: ["Some One", "Grace Hopper", "Ada Lovelace"],
      updatedDate: "2026-01-20",
    });
    // The bot is nobody's contributor, and a validation record is no update.
    expect(await shown(CALICO)).toEqual({
      contributors: ["Some One", "Ada Lovelace"],
      updatedDate: null,
    });
  });

  test("after a pull, only the commits the pull brought are read, and posts keep what they showed meanwhile", async () => {
    commits["c5"] = addPost(
      ALAN,
      "2026-02-01T10:00:00Z",
      ROOK,
      "Rook on a Raspberry Pi",
    );
    commits["c6"] = editPost(
      GRACE,
      "2026-02-03T10:00:00Z",
      CALICO,
      "Grace's update.",
    );

    BlogPostUtil.clearCachesAfterPull();

    // Asked before the history is read again, a post has what it had.
    expect(BlogPostUtil.getUpdatedDate(TYPHA, "2026-01-05")).toBe("2026-01-20");

    await BlogPostUtil.warmContributors();

    expect(walks).toEqual([{ from: commits["c4"], to: commits["c6"] }]);
    expect(await walked[0]).toHaveLength(2);
    expect(await shown(CALICO)).toEqual({
      contributors: ["Some One", "Grace Hopper", "Ada Lovelace"],
      updatedDate: "2026-02-03",
    });
    expect(await shown(ROOK)).toEqual({
      contributors: ["Some One", "Alan Turing"],
      updatedDate: null,
    });
    expect(await shown(TYPHA)).toEqual({
      contributors: ["Some One", "Grace Hopper", "Ada Lovelace"],
      updatedDate: "2026-01-20",
    });
  });

  test("a pull that merges a branch made before the last read shows what reading it all shows", async () => {
    // Alan's branch from before Grace's update, merged after it: his tags, her text.
    git(["checkout", "-q", "-b", "alans-fix", commits["c4"]!]);
    editPost(
      ALAN,
      "2026-01-25T10:00:00Z",
      CALICO,
      "The first draft.",
      "Kubernetes, Calico",
    );
    git(["checkout", "-q", "master"]);
    git(
      ["merge", "-q", "--no-ff", "--no-edit", "alans-fix"],
      madeBy(GRACE, "2026-02-05T10:00:00Z"),
    );
    commits["merge"] = git(["rev-parse", "HEAD"]);

    BlogPostUtil.clearCachesAfterPull();
    await BlogPostUtil.warmContributors();

    expect(walks).toEqual([{ from: commits["c6"], to: commits["merge"] }]);

    const afterPulls: Array<{
      contributors: Array<string>;
      updatedDate: string | null;
    }> = [await shown(TYPHA), await shown(CALICO), await shown(ROOK)];

    // One commit each: Grace's is the newest, then Alan's, then Ada's.
    expect(afterPulls[1]).toEqual({
      contributors: ["Some One", "Grace Hopper", "Alan Turing", "Ada Lovelace"],
      updatedDate: "2026-02-03",
    });

    BlogPostUtil.clearAllCaches();
    await BlogPostUtil.warmContributors();

    expect(walks[1]).toEqual({ from: undefined, to: commits["merge"] });
    expect([
      await shown(TYPHA),
      await shown(CALICO),
      await shown(ROOK),
    ]).toEqual(afterPulls);
  });

  test("a history rewritten under the checkout is read whole again", async () => {
    // The branch moved back to before Grace's update and on another way.
    git(["reset", "-q", "--hard", commits["c5"]!]);
    commits["c7"] = editPost(
      GRACE,
      "2026-02-10T10:00:00Z",
      TYPHA,
      "Grace's rewrite.",
    );

    BlogPostUtil.clearCachesAfterPull();
    await BlogPostUtil.warmContributors();

    expect(walks).toEqual([{ from: undefined, to: commits["c7"] }]);
    expect(await shown(TYPHA)).toEqual({
      contributors: ["Some One", "Grace Hopper", "Ada Lovelace"],
      updatedDate: "2026-02-10",
    });
    expect(await shown(CALICO)).toEqual({
      contributors: ["Some One", "Ada Lovelace"],
      updatedDate: null,
    });
  });

  test("a pull that changed no post reads nothing more, and changes nothing posts show", async () => {
    commits["c8"] = commit(ADA, "2026-02-11T10:00:00Z", {
      "Tags.md": "- Kubernetes\n",
    });

    BlogPostUtil.clearCachesAfterPull();
    await BlogPostUtil.warmContributors();

    expect(walks).toEqual([{ from: commits["c7"], to: commits["c8"] }]);
    expect(await walked[0]).toEqual([]);
    expect(await shown(TYPHA)).toEqual({
      contributors: ["Some One", "Grace Hopper", "Ada Lovelace"],
      updatedDate: "2026-02-10",
    });

    // Nothing moved since: nothing to read.
    await BlogPostUtil.warmContributors();

    expect(walks).toHaveLength(1);
  });

  test("when git cannot read the checkout, posts keep what they showed", async () => {
    fs.renameSync(
      path.join(BlogRootPath, ".git"),
      path.join(BlogRootPath, ".git-away"),
    );
    // git's failure is logged as an error, which is expected here.
    const errors: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {});

    try {
      BlogPostUtil.clearCachesAfterPull();
      await BlogPostUtil.warmContributors();

      expect(walks).toEqual([]);
      expect(await shown(TYPHA)).toEqual({
        contributors: ["Some One", "Grace Hopper", "Ada Lovelace"],
        updatedDate: "2026-02-10",
      });
      expect(errors).toHaveBeenCalled();
    } finally {
      errors.mockRestore();
      fs.renameSync(
        path.join(BlogRootPath, ".git-away"),
        path.join(BlogRootPath, ".git"),
      );
    }

    // Once it can, the next warm finds nothing new.
    BlogPostUtil.clearCachesAfterPull();
    await BlogPostUtil.warmContributors();

    expect(walks).toEqual([]);
  });
});

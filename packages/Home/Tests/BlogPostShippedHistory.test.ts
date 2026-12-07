import BlogPostUtil, { BlogPost, BlogPostContributor } from "../Utils/BlogPost";
import { BlogHistoryPath, BlogRootPath } from "../Utils/Config";
import {
  ShippedBlogHistory,
  getBlogHistoryFormat,
  readShippedBlogHistory,
} from "../Utils/ShippedBlogHistory";
import CodeRepositoryUtil from "Common/Server/Utils/CodeRepository/CodeRepository";
import { execFileSync } from "child_process";
import fs from "fs";
import path from "path";

/*
 * THE BLOG'S HISTORY AS THE IMAGE'S BUILD READ IT (#12142).
 *
 * A read of the blog's whole git history took 9 to 10 minutes of a core in
 * December 2026, and every Home server made it when it started. The image's
 * build now reads it once (Scripts/ReadBlogHistory.sh), and a server starts
 * from what that read (Utils/ShippedBlogHistory.ts): it reads no git log
 * while the blog is where the build left it, and after a pull only the
 * commits the pull brought.
 *
 * These run the real script, git, BlogPostUtil and CodeRepositoryUtil
 * against a real repository in a temporary folder, and hold what posts show
 * to what a server that reads the whole history with git shows.
 * Tests/Ops/HomeBlogHistory.test.js covers the script itself.
 */

jest.setTimeout(120000);

jest.mock("../Utils/Config", () => {
  const nodeFs: typeof fs = jest.requireActual("fs");
  const nodeOs: typeof import("os") = jest.requireActual("os");
  const nodePath: typeof path = jest.requireActual("path");

  return {
    ...jest.requireActual("../Utils/Config"),
    BlogRootPath: nodeFs.mkdtempSync(
      nodePath.join(nodeOs.tmpdir(), "home-blog-shipped-history-"),
    ),
    // Where the image puts it: a folder the build writes, there or not.
    BlogHistoryPath: nodePath.join(
      nodeFs.mkdtempSync(
        nodePath.join(nodeOs.tmpdir(), "home-blog-shipped-history-image-"),
      ),
      "blog-history",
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

const SCRIPT: string = path.join(
  __dirname,
  "..",
  "Scripts",
  "ReadBlogHistory.sh",
);

interface Person {
  name: string;
  email: string;
}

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
const CEPH: string = "2026-03-01-ceph-on-kubernetes";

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

const readmeOf: (title: string, body: string) => string = (
  title: string,
  body: string,
): string => {
  return [
    `# ${title}`,
    "",
    "Author: [someone](https://github.com/someone)",
    "",
    "Tags: Kubernetes",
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
) => string = (
  person: Person,
  at: string,
  post: string,
  body: string,
): string => {
  const title: string = posts.find((entry: { post: string }) => {
    return entry.post === post;
  })!.title;

  return commit(person, at, {
    [`posts/${post}/README.md`]: readmeOf(title, body),
  });
};

interface Shown {
  contributors: Array<string>;
  updatedDate: string | null;
}

// What every post's page shows from the history: who, in order, and its updated date.
const shown: () => Promise<Record<string, Shown>> = async (): Promise<
  Record<string, Shown>
> => {
  const pages: Record<string, Shown> = {};

  for (const { post } of posts) {
    const blogPost: BlogPost | null = await BlogPostUtil.getBlogPost(post);

    pages[post] = {
      contributors: (blogPost?.contributors || []).map(
        (contributor: BlogPostContributor) => {
          return contributor.name;
        },
      ),
      updatedDate: blogPost?.updatedDate ?? null,
    };
  }

  return pages;
};

// The image's build: the script, over the blog as it is now.
const buildImage: () => void = (): void => {
  fs.rmSync(BlogHistoryPath, { recursive: true, force: true });
  execFileSync("bash", [SCRIPT, BlogRootPath, BlogHistoryPath], {
    env: { ...process.env, ...GIT_ENV, BLOG_HISTORY_JOBS: "2" },
    stdio: ["ignore", "pipe", "pipe"],
  });
};

// Each walk of the history git was asked for: from which commit, to which.
const walks: Array<{ from: string | undefined; to: string | undefined }> = [];

/*
 * What a server that reads the whole history with git shows, with no history
 * from the image's build.
 */
const shownByWholeRead: () => Promise<
  Record<string, Shown>
> = async (): Promise<Record<string, Shown>> => {
  const aside: string = `${BlogHistoryPath}.aside`;
  const shipped: boolean = fs.existsSync(BlogHistoryPath);

  if (shipped) {
    fs.renameSync(BlogHistoryPath, aside);
  }

  try {
    BlogPostUtil.clearAllCaches();
    await BlogPostUtil.warmContributors();
    expect(walks[walks.length - 1]).toEqual({
      from: undefined,
      to: git(["rev-parse", "HEAD"]),
    });

    return await shown();
  } finally {
    if (shipped) {
      fs.renameSync(aside, BlogHistoryPath);
    }
    BlogPostUtil.clearAllCaches();
    walks.length = 0;
  }
};

// A server that starts now: it has read nothing yet.
const startServer: () => Promise<void> = async (): Promise<void> => {
  BlogPostUtil.clearAllCaches();
  walks.length = 0;
  await BlogPostUtil.warmContributors();
};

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
        return original(data);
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

  addPost(ADA, "2026-01-05T10:00:00Z", TYPHA, "Automate Typha TLS");
  addPost(ADA, "2026-01-06T10:00:00Z", CALICO, "Calico BGP Peering");
  editPost(GRACE, "2026-01-20T10:00:00Z", TYPHA, "Grace's fix.");
  // A bot's commit, to no post's text.
  commits["image"] = commit(BOT, "2026-01-21T10:00:00Z", {
    [`posts/${CALICO}/validation.json`]: '{"status":"validated"}',
  });
});

afterAll(() => {
  for (const name of Object.keys(GIT_ENV)) {
    delete process.env[name];
  }

  fs.rmSync(BlogRootPath, { recursive: true, force: true });
  fs.rmSync(path.dirname(BlogHistoryPath), { recursive: true, force: true });
});

describe("the blog's history as the image's build read it", () => {
  test("is what git log prints with Home's own arguments, read to the blog's HEAD", async () => {
    buildImage();

    const history: ShippedBlogHistory | null =
      await readShippedBlogHistory(BlogHistoryPath);

    expect(fs.readFileSync(path.join(BlogHistoryPath, "format"), "utf8")).toBe(
      `${getBlogHistoryFormat()}\n`,
    );
    expect(history).toEqual({
      commit: commits["image"],
      commits: await CodeRepositoryUtil.getCommitAuthorsWithFiles({
        repoPath: BlogRootPath,
        path: "posts",
      }),
    });
    expect(history!.commits).toHaveLength(4);
  });

  test("a server starts from it, and reads no git log while the blog is where the build left it", async () => {
    buildImage();
    const whole: Record<string, Shown> = await shownByWholeRead();

    await startServer();

    expect(walks).toEqual([]);
    expect(await shown()).toEqual(whole);
    // Not vacuous: the history is in what posts show.
    expect(whole[TYPHA]).toEqual({
      contributors: ["Some One", "Grace Hopper", "Ada Lovelace"],
      updatedDate: "2026-01-20",
    });
  });

  test("after a pull, a server reads only the commits after the build's, and shows what a whole read does", async () => {
    buildImage();
    // What the pull brings: a post, and an edit by someone new to it.
    addPost(ALAN, "2026-02-01T10:00:00Z", ROOK, "Rook on a Raspberry Pi");
    const pulled: string = editPost(
      GRACE,
      "2026-02-03T10:00:00Z",
      CALICO,
      "Grace's update.",
    );
    const whole: Record<string, Shown> = await shownByWholeRead();

    await startServer();

    expect(walks).toEqual([{ from: commits["image"], to: pulled }]);
    expect(await shown()).toEqual(whole);
    expect(whole[CALICO]).toEqual({
      contributors: ["Some One", "Grace Hopper", "Ada Lovelace"],
      updatedDate: "2026-02-03",
    });

    commits["image"] = pulled;
  });

  test("posts show it even when git cannot be read", async () => {
    buildImage();
    const whole: Record<string, Shown> = await shownByWholeRead();
    const gitFolder: string = path.join(BlogRootPath, ".git");

    fs.renameSync(gitFolder, `${gitFolder}.aside`);
    try {
      await startServer();

      expect(walks).toEqual([]);
      expect(await shown()).toEqual(whole);
    } finally {
      fs.renameSync(`${gitFolder}.aside`, gitFolder);
    }
  });

  test.each([
    [
      "there is none (a development server)",
      (): void => {
        fs.rmSync(BlogHistoryPath, { recursive: true });
      },
    ],
    [
      "it was read with other arguments",
      (): void => {
        fs.writeFileSync(
          path.join(BlogHistoryPath, "format"),
          `${getBlogHistoryFormat().replace("--name-only", "--name-status")}\n`,
        );
      },
    ],
    [
      "it is read to something that is not a commit",
      (): void => {
        fs.writeFileSync(path.join(BlogHistoryPath, "commit"), "HEAD\n");
      },
    ],
    [
      "its log is not whole",
      (): void => {
        const log: Buffer = fs.readFileSync(
          path.join(BlogHistoryPath, "log.gz"),
        );

        fs.writeFileSync(
          path.join(BlogHistoryPath, "log.gz"),
          log.subarray(0, log.length - 9),
        );
      },
    ],
  ])(
    "a server reads the whole history with git when %s",
    async (_name: string, spoil: () => void) => {
      buildImage();
      const whole: Record<string, Shown> = await shownByWholeRead();
      spoil();

      await startServer();

      expect(walks).toEqual([
        { from: undefined, to: git(["rev-parse", "HEAD"]) },
      ]);
      expect(await shown()).toEqual(whole);
    },
  );

  test("a server whose blog was rewritten past the build's commit reads the whole history, and shows what it says", async () => {
    buildImage();
    // The branch moved back past the build's commit, and on another way.
    git(["reset", "-q", "--hard", "HEAD~2"]);
    posts.splice(
      posts.findIndex((entry: { post: string }) => {
        return entry.post === ROOK;
      }),
      1,
    );
    addPost(ALAN, "2026-03-01T10:00:00Z", CEPH, "Ceph on Kubernetes");
    const whole: Record<string, Shown> = await shownByWholeRead();

    await startServer();

    expect(walks).toEqual([
      { from: undefined, to: git(["rev-parse", "HEAD"]) },
    ]);
    expect(await shown()).toEqual(whole);
    // Grace's update to Calico went with the rewrite.
    expect(whole[CALICO]).toEqual({
      contributors: ["Some One", "Ada Lovelace"],
      updatedDate: null,
    });
  });
});

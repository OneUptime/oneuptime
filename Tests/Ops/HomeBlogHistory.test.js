"use strict";

/**
 * packages/Home/Scripts/ReadBlogHistory.sh - the blog's git history, read
 * once as the Home image is built (#12142).
 *
 * Home shows each post's contributors and the day its README last changed,
 * from the blog's history. One `git log` over it took 9 to 10 minutes of a core
 * in December 2026, and every Home server ran it when it started. The image
 * now carries what git log printed (Home's Utils/ShippedBlogHistory.ts reads
 * it), read by the script: from the previous release's history where the
 * release build mounts it, or whole, in parts at once.
 *
 * These run the real script and the real git over small blogs, and compare
 * what it wrote with what one git log over the whole history prints. And the
 * Home image's template is read for where it runs the script, and where it
 * puts what the script wrote.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const { execFileSync, spawnSync } = require("child_process");

const {
  render,
  parseStages,
  instructions,
} = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.join(
  REPO_ROOT,
  "packages",
  "Home",
  "Scripts",
  "ReadBlogHistory.sh",
);
const TEMPLATE = "packages/Home/Dockerfile.tpl";

/*
 * What Home gives git log (Common's
 * CodeRepositoryUtil.COMMIT_AUTHORS_WITH_FILES_LOG_ARGUMENTS) over the posts.
 * packages/Home/Tests/BlogPostShippedHistory.test.ts holds the script to
 * Home's own, which these are.
 */
const ARGUMENTS = [
  "log",
  "--no-merges",
  "--pretty=format:%x1e%an%x1f%ae%x1f%cI",
  "--name-only",
];
const PATHSPEC = ["--", "posts"];
const FORMAT = `${[...ARGUMENTS, ...PATHSPEC].join("\n")}\n`;

const temporaryDirectories = [];

function temporaryDirectory() {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-blog-history-"),
  );
  temporaryDirectories.push(directory);
  return directory;
}

afterAll(() => {
  for (const directory of temporaryDirectories) {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

// git with nothing of the machine's own configuration, as a CI box runs it.
function gitEnv(home, extra) {
  return {
    PATH: process.env["PATH"] || "/usr/bin:/bin",
    HOME: home,
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_TERMINAL_PROMPT: "0",
    GIT_CEILING_DIRECTORIES: path.dirname(home),
    LANG: "C",
    ...extra,
  };
}

function git(cwd, args, extra) {
  return execFileSync("git", args, {
    cwd,
    encoding: "utf8",
    env: gitEnv(cwd, extra),
  });
}

/*
 * A commit by `who`, at `at` (seconds after 2026-01-01), writing `files`
 * ({ path: content }): the commit's hash.
 */
function commit(blog, who, at, files) {
  for (const [file, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(blog, file)), { recursive: true });
    fs.writeFileSync(path.join(blog, file), content);
  }
  const when = new Date(Date.UTC(2026, 0, 1) + at * 1000).toISOString();
  git(blog, ["add", "-A"]);
  git(
    blog,
    ["commit", "-q", "--no-verify", "--allow-empty", "-m", `At ${at}`],
    {
      GIT_AUTHOR_NAME: who,
      GIT_AUTHOR_EMAIL: `${who.toLowerCase()}@example.com`,
      GIT_AUTHOR_DATE: when,
      GIT_COMMITTER_NAME: who,
      GIT_COMMITTER_EMAIL: `${who.toLowerCase()}@example.com`,
      GIT_COMMITTER_DATE: when,
    },
  );
  return git(blog, ["rev-parse", "HEAD"]).trim();
}

// A blog of `commits` commits in a line: posts, edits, and a few to other files.
function makeLinearBlog(commits) {
  const blog = path.join(temporaryDirectory(), "blog");
  fs.mkdirSync(blog);
  git(blog, ["init", "-q", "--initial-branch=master", "."]);
  for (let at = 1; at <= commits; at++) {
    const post = `posts/2026-01-${String((at % 9) + 1).padStart(2, "0")}-post-${at % 9}`;
    const files =
      at % 5 === 0
        ? { "Blogs.json": `[${at}]` }
        : { [`${post}/README.md`]: `# Post\n\nEdit ${at}.\n` };
    if (at % 7 === 0) {
      files[`${post}/cover.png`] = `image ${at}`;
    }
    commit(blog, ["Ada", "Grace", "Alan"][at % 3], at * 60, files);
  }
  return blog;
}

// What one git log over the history printed, as the script's log holds it.
function wholeLog(blog) {
  return git(blog, [...ARGUMENTS, ...PATHSPEC]);
}

// A log as the records it holds, in order.
function records(log) {
  return log
    .split("\x1e")
    .map((record) => {
      return record.replace(/\n+/g, "\n").replace(/^\n|\n$/g, "");
    })
    .filter((record) => {
      return record !== "";
    });
}

function run(args, extra) {
  const result = spawnSync("bash", [SCRIPT, ...args], {
    encoding: "utf8",
    env: gitEnv(os.tmpdir(), {
      // No repository above the temporary folders is ever found.
      GIT_CEILING_DIRECTORIES: os.tmpdir(),
      ...extra,
    }),
  });
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
  };
}

function readHistory(folder) {
  return {
    commit: fs.readFileSync(path.join(folder, "commit"), "utf8"),
    format: fs.readFileSync(path.join(folder, "format"), "utf8"),
    log: zlib
      .gunzipSync(fs.readFileSync(path.join(folder, "log.gz")))
      .toString("utf8"),
  };
}

// A history read to `commit` of the blog: the seed a release build mounts.
function seedAt(blog, commitHash) {
  const old = path.join(temporaryDirectory(), "old");
  git(path.dirname(blog), ["clone", "-q", "--no-checkout", blog, old]);
  git(old, ["checkout", "-q", "--detach", commitHash]);
  const seed = path.join(temporaryDirectory(), "blog-history");
  const result = run([old, seed], { BLOG_HISTORY_JOBS: "2" });
  expect(result.status).toBe(0);
  return seed;
}

// Rewrites a seed's log, so what came from it can be told from what git read.
function markSeed(seed) {
  const log = zlib
    .gunzipSync(fs.readFileSync(path.join(seed, "log.gz")))
    .toString("utf8")
    .split("Ada")
    .join("Seeded");
  fs.writeFileSync(path.join(seed, "log.gz"), zlib.gzipSync(log));
}

describe("ReadBlogHistory.sh", () => {
  test("reads the whole history in any number of parts, joined into what one git log over it prints", () => {
    const blog = makeLinearBlog(23);
    const whole = wholeLog(blog);

    // Not vacuous: commits to posts are listed, and the others are not, so
    // some of the shorter parts list nothing.
    expect(records(whole)).toHaveLength(23 - 4);

    for (const jobs of ["1", "2", "3", "5", "22", "23", "40"]) {
      const destination = path.join(temporaryDirectory(), "blog-history");
      const result = run([blog, destination], { BLOG_HISTORY_JOBS: jobs });

      expect({ jobs, status: result.status, stderr: result.stderr }).toEqual({
        jobs,
        status: 0,
        stderr: "",
      });
      const parts = Math.ceil(23 / Math.ceil(23 / Number(jobs)));
      expect(result.stdout).toContain(
        "reading the whole history (no history to start from: none given), 23 commits along its first parents, " +
          `in ${parts} parts at once`,
      );
      expect({ jobs, log: readHistory(destination).log }).toEqual({
        jobs,
        log: whole,
      });
    }
  });

  test("writes the commit it read to, and git log's arguments one to a line, which are Home's", () => {
    const blog = makeLinearBlog(4);
    const destination = path.join(temporaryDirectory(), "blog-history");

    expect(run([blog, destination]).status).toBe(0);
    const history = readHistory(destination);

    expect(history.commit).toBe(git(blog, ["rev-parse", "HEAD"]));
    expect(history.format).toBe(FORMAT);
    expect(fs.readdirSync(destination).sort()).toEqual([
      "commit",
      "format",
      "log.gz",
    ]);
    // Anyone may read it: the image runs Home as node.
    expect(fs.statSync(destination).mode & 0o777).toBe(0o755);
  });

  test("lists each commit of a history with merged branches once, as one git log does", () => {
    const blog = makeLinearBlog(12);
    const fork = git(blog, ["rev-parse", "HEAD~6"]).trim();
    // A branch made before six commits of master, merged after them...
    git(blog, ["checkout", "-q", "-b", "side", fork]);
    commit(blog, "Linus", 30, {
      "posts/2026-02-01-side/README.md": "# Side\n",
    });
    commit(blog, "Linus", 31, {
      "posts/2026-01-02-post-1/README.md": "# On a side branch\n",
    });
    git(blog, ["checkout", "-q", "master"]);
    git(blog, ["merge", "-q", "--no-ff", "--no-edit", "side"], {
      GIT_AUTHOR_NAME: "Merger",
      GIT_AUTHOR_EMAIL: "merger@example.com",
      GIT_COMMITTER_NAME: "Merger",
      GIT_COMMITTER_EMAIL: "merger@example.com",
    });
    // ...and commits after the merge.
    for (let at = 50; at < 56; at++) {
      commit(blog, "Grace", at * 60, {
        [`posts/2026-03-0${at - 49}-late/README.md`]: `# Late ${at}\n`,
      });
    }
    const whole = records(wholeLog(blog));

    expect(whole.filter((record) => record.startsWith("Linus"))).toHaveLength(
      2,
    );
    for (const jobs of ["1", "2", "4", "7"]) {
      const destination = path.join(temporaryDirectory(), "blog-history");

      expect(run([blog, destination], { BLOG_HISTORY_JOBS: jobs }).status).toBe(
        0,
      );
      expect({
        jobs,
        records: records(readHistory(destination).log).sort(),
      }).toEqual({ jobs, records: [...whole].sort() });
    }
  });

  test("starts from a history read to a commit the blog's HEAD descends from, and reads only the commits after it", () => {
    const blog = makeLinearBlog(15);
    const seedCommit = git(blog, ["rev-parse", "HEAD~4"]).trim();
    const seed = seedAt(blog, seedCommit);
    markSeed(seed);
    const seedLog = readHistory(seed).log;
    const destination = path.join(temporaryDirectory(), "blog-history");

    const result = run([blog, destination, seed]);

    expect({ status: result.status, stderr: result.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(result.stdout).toContain(
      `reading the commits after ${seedCommit}, from the history read to it`,
    );
    const read = records(readHistory(destination).log);
    const whole = records(wholeLog(blog));
    // The commits after the seed's, as git lists them, then the seed's own.
    const after = records(
      git(blog, [...ARGUMENTS, `${seedCommit}..HEAD`, ...PATHSPEC]),
    );
    expect(after.length).toBeGreaterThan(0);
    expect(read.slice(0, after.length)).toEqual(after);
    expect(read.slice(after.length)).toEqual(
      whole.slice(after.length).map((record) => {
        return record.split("Ada").join("Seeded");
      }),
    );
    // Joined as one git log prints two commits: an empty line between them.
    expect(readHistory(destination).log).toBe(
      `${git(blog, [...ARGUMENTS, `${seedCommit}..HEAD`, ...PATHSPEC])}\n${seedLog}`,
    );
    expect(readHistory(destination).commit).toBe(
      git(blog, ["rev-parse", "HEAD"]),
    );
  });

  test("starts from a history read to the blog's HEAD itself, and reads nothing", () => {
    const blog = makeLinearBlog(6);
    const seed = seedAt(blog, git(blog, ["rev-parse", "HEAD"]).trim());
    const destination = path.join(temporaryDirectory(), "blog-history");

    expect(run([blog, destination, seed]).status).toBe(0);
    expect(readHistory(destination).log).toBe(wholeLog(blog));
  });

  test("starts from a history whose later commits change no post, and adds nothing to its log", () => {
    const blog = makeLinearBlog(6);
    const seedCommit = git(blog, ["rev-parse", "HEAD"]).trim();
    const seed = seedAt(blog, seedCommit);
    markSeed(seed);
    const seedLog = readHistory(seed).log;
    commit(blog, "Grace", 600, { "Blogs.json": "[600]" });
    commit(blog, "Alan", 660, { "README.md": "# Blog\n" });
    const destination = path.join(temporaryDirectory(), "blog-history");

    const result = run([blog, destination, seed]);

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(`reading the commits after ${seedCommit}`);
    expect(readHistory(destination)).toEqual({
      commit: git(blog, ["rev-parse", "HEAD"]),
      format: FORMAT,
      log: seedLog,
    });
  });

  test.each([
    [
      "there is none where it is said to be",
      (seed) => {
        fs.rmSync(seed, { recursive: true });
      },
      (seed) => {
        return `none at ${seed}`;
      },
    ],
    [
      "it was read with other arguments",
      (seed) => {
        fs.writeFileSync(
          path.join(seed, "format"),
          FORMAT.replace("--name-only", "--name-status"),
        );
      },
      () => {
        return "it was read with other arguments";
      },
    ],
    [
      "what it was read to is not a commit hash",
      (seed) => {
        fs.writeFileSync(path.join(seed, "commit"), "HEAD\n");
      },
      (seed) => {
        return `${seed}/commit is not a commit hash`;
      },
    ],
    [
      "its log is not whole",
      (seed) => {
        const log = fs.readFileSync(path.join(seed, "log.gz"));
        fs.writeFileSync(
          path.join(seed, "log.gz"),
          log.subarray(0, log.length - 9),
        );
      },
      () => {
        return "its log.gz is not whole";
      },
    ],
  ])(
    "reads the whole history when the one to start from does not fit: %s",
    (_name, spoil, reason) => {
      const blog = makeLinearBlog(10);
      const seed = seedAt(blog, git(blog, ["rev-parse", "HEAD~3"]).trim());
      markSeed(seed);
      spoil(seed);
      const destination = path.join(temporaryDirectory(), "blog-history");

      const result = run([blog, destination, seed], {
        BLOG_HISTORY_JOBS: "2",
      });

      expect(result.status).toBe(0);
      expect(result.stdout).toContain(
        `reading the whole history (no history to start from: ${reason(seed)}), 10 commits along its first parents, in 2 parts at once`,
      );
      expect(readHistory(destination).log).toBe(wholeLog(blog));
    },
  );

  test("reads the whole history when the blog's HEAD does not descend from the commit the one to start from was read to", () => {
    const blog = makeLinearBlog(10);
    const seed = seedAt(blog, git(blog, ["rev-parse", "HEAD~3"]).trim());
    markSeed(seed);
    const rewritten = git(blog, ["rev-parse", "HEAD~3"]).trim();
    // The history rewritten from the seed's commit on.
    git(blog, ["reset", "-q", "--hard", "HEAD~4"]);
    for (let at = 100; at < 104; at++) {
      commit(blog, "Grace", at * 60, {
        [`posts/2026-04-0${at - 99}-rewritten/README.md`]: `# ${at}\n`,
      });
    }
    const destination = path.join(temporaryDirectory(), "blog-history");

    const result = run([blog, destination, seed], {
      BLOG_HISTORY_JOBS: "1",
    });

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(
      `(no history to start from: the blog's HEAD does not descend from its commit, ${rewritten})`,
    );
    expect(readHistory(destination).log).toBe(wholeLog(blog));
  });

  test("fails, and leaves nothing behind, when git log fails", () => {
    const blog = makeLinearBlog(8);
    const bin = temporaryDirectory();
    const realGit = execFileSync("sh", ["-c", "command -v git"], {
      encoding: "utf8",
    }).trim();
    // git, but for `log`, which fails as git does.
    fs.writeFileSync(
      path.join(bin, "git"),
      `#!/bin/sh\nfor argument in "$@"; do\n  if [ "$argument" = log ]; then echo "fatal: bad object" >&2; exit 128; fi\ndone\nexec "${realGit}" "$@"\n`,
      { mode: 0o755 },
    );
    const parent = temporaryDirectory();

    for (const jobs of ["1", "3"]) {
      const result = run([blog, path.join(parent, "blog-history")], {
        BLOG_HISTORY_JOBS: jobs,
        PATH: `${bin}:${process.env["PATH"]}`,
      });

      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("fatal: bad object");
      expect(fs.readdirSync(parent)).toEqual([]);
    }
  });

  test("never writes into a destination that is already there, and leaves it as it was", () => {
    const blog = makeLinearBlog(3);
    const destination = temporaryDirectory();
    fs.writeFileSync(path.join(destination, "keep"), "mine");

    const result = run([blog, destination]);

    expect(result).toEqual({
      status: 1,
      stdout: "",
      stderr: `ReadBlogHistory: ${destination} already exists; not writing into it.\n`,
    });
    expect(fs.readdirSync(destination)).toEqual(["keep"]);
  });

  test("says a folder that is not a git checkout is not one", () => {
    const notABlog = temporaryDirectory();
    const parent = temporaryDirectory();

    const result = run([notABlog, path.join(parent, "blog-history")]);

    expect(result).toEqual({
      status: 1,
      stdout: "",
      stderr: `ReadBlogHistory: ${notABlog} is not a git checkout with a commit.\n`,
    });
    expect(fs.readdirSync(parent)).toEqual([]);
  });

  test("takes a blog, a destination and, at most, a history to start from", () => {
    const usage =
      "Usage: ReadBlogHistory.sh <blog> <destination> [<history to start from>]\n";

    for (const args of [
      [],
      ["blog"],
      ["", "destination"],
      ["a", "b", "c", "d"],
    ]) {
      expect(run(args)).toEqual({ status: 2, stdout: "", stderr: usage });
    }
  });

  test("reads in as many parts as BLOG_HISTORY_JOBS says, a whole number of at least 1, or one a processor up to 8", () => {
    const blog = makeLinearBlog(20);

    for (const jobs of ["0", "x", "-1", "2.5"]) {
      expect(
        run([blog, path.join(temporaryDirectory(), "h")], {
          BLOG_HISTORY_JOBS: jobs,
        }),
      ).toEqual({
        status: 2,
        stdout: "",
        stderr: `ReadBlogHistory: BLOG_HISTORY_JOBS must be a whole number of at least 1, not '${jobs}'.\n`,
      });
    }

    const processors = Number(
      execFileSync("nproc", { encoding: "utf8" }).trim(),
    );
    const jobs = Math.min(processors, 8);
    const parts = Math.ceil(20 / Math.ceil(20 / jobs));
    for (const extra of [{}, { BLOG_HISTORY_JOBS: "" }]) {
      const result = run([blog, path.join(temporaryDirectory(), "h")], extra);

      expect(result.status).toBe(0);
      expect(result.stdout).toContain(`in ${parts} parts at once`);
    }
  });
});

describe("the Home image reads the history with the script", () => {
  const stages = parseStages(
    render(
      fs.readFileSync(path.join(REPO_ROOT, TEMPLATE), "utf8"),
      "production",
    ),
  ).map((stage) => {
    return { ...stage, instructions: instructions(stage.body) };
  });
  const history = stages.find((stage) => {
    return stage.name === "blog-history";
  });
  const image = stages[stages.length - 1];

  test("in a stage of its own, from the blog the blog stage cloned, starting from the previous release's history", () => {
    expect(history).toBeDefined();
    expect(history.from).toBe("blog");
    expect(history.instructions).toEqual([
      "COPY --chown=1000:1000 ./packages/Home/Scripts/ReadBlogHistory.sh /tmp/ReadBlogHistory.sh",
      // The release build mounts the previous release's image as blog-seed.
      "RUN --mount=from=blog-seed,source=/,target=/tmp/blog-seed bash /tmp/ReadBlogHistory.sh /usr/src/blog /usr/src/blog-history /tmp/blog-seed/usr/src/blog-history",
    ]);
  });

  test("and puts it where Home reads it, after the blog and before Home", () => {
    const copies = image.instructions.filter((line) => {
      return line.startsWith("COPY ");
    });

    expect(copies).toEqual([
      "COPY --from=blog --chown=1000:1000 /usr/src/blog /usr/src/blog",
      "COPY --from=blog-history /usr/src/blog-history /usr/src/blog-history",
      "COPY --from=build --chown=1000:1000 /usr/src/app/Static /usr/src/app/Static",
      "COPY --from=build --chown=1000:1000 /usr/src/app/build/tailwind /usr/src/app/build/tailwind",
      "COPY --from=build --chown=1000:1000 /usr/src/app/Scripts/Install.sh /usr/src/app/Scripts/Install.sh",
      "COPY --from=build --chown=1000:1000 /usr/src/Common/Server/Static/Vendor /usr/src/Common/Server/Static/Vendor",
      "COPY --from=build --chown=1000:1000 /usr/src/Common/Server/Static/Brand /usr/src/Common/Server/Static/Brand",
      "COPY --from=build --chown=1000:1000 /usr/src/Common/build/mermaid-browser /usr/src/Common/build/mermaid-browser",
      "COPY --from=build --chown=1000:1000 /usr/src/compose.quickstart.yml /usr/src/compose.quickstart.yml",
      "COPY --from=build --chown=1000:1000 /usr/src/compose.quickstart.seccomp.json /usr/src/compose.quickstart.seccomp.json",
      "COPY --from=rust-build /src/rust/target/release/oneuptime-home /usr/local/bin/oneuptime-home",
    ]);
    expect(
      fs.readFileSync(
        path.join(REPO_ROOT, "packages", "Home", "Utils", "Config.ts"),
        "utf8",
      ),
    ).toContain(
      'export const BlogHistoryPath: string = "/usr/src/blog-history";',
    );
    expect(
      fs.readFileSync(
        path.join(
          REPO_ROOT,
          "rust",
          "bins",
          "oneuptime-home",
          "src",
          "main.rs",
        ),
        "utf8",
      ),
    ).toContain('"/usr/src/blog-history"');
  });

  test("and the development image, which reads the history when it starts, does not", () => {
    // What the development image runs and copies: its comments say nothing.
    const development = parseStages(
      render(
        fs.readFileSync(path.join(REPO_ROOT, TEMPLATE), "utf8"),
        "development",
      ),
    ).flatMap((stage) => {
      return instructions(stage.body);
    });

    expect(development.length).toBeGreaterThan(10);
    expect(
      development.filter((line) => {
        return /ReadBlogHistory|blog-history/.test(line);
      }),
    ).toEqual([]);
  });
});

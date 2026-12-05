/*
 * The blog's git history as the Home image's build read it
 * (Scripts/ReadBlogHistory.sh, #12142): what `git log` printed for every
 * commit that led to the blog the image was built with. A Home server starts
 * from it, rather than reading the whole history itself - 9 to 10 minutes of
 * a core in December 2026, for each server that started - and then reads
 * only the commits after it (Utils/BlogPost.ts).
 *
 * The build writes three files into one folder:
 *
 *   commit   the commit the history was read to
 *   format   the arguments git log was given, one to a line
 *   log.gz   what git log printed, gzipped
 *
 * The history is used only when git log was given the arguments Home gives
 * it (CodeRepositoryUtil.getCommitAuthorsWithFiles over the posts), so that it
 * says what Home would have read.
 */

import { BlogHistoryCommit } from "./BlogPostHistory";
import CodeRepositoryUtil from "Common/Server/Utils/CodeRepository/CodeRepository";
import fs from "fs";
import path from "path";
import { promisify } from "util";
import zlib from "zlib";

const gunzip: (buffer: Buffer) => Promise<Buffer> = promisify(zlib.gunzip);

// What Home reads of the blog's history: the posts.
export const BLOG_HISTORY_PATHSPEC: string = "posts";

// The format file Home takes a history with: its git log arguments, one to a line.
export const getBlogHistoryFormat: () => string = (): string => {
  return [
    ...CodeRepositoryUtil.COMMIT_AUTHORS_WITH_FILES_LOG_ARGUMENTS,
    "--",
    BLOG_HISTORY_PATHSPEC,
  ].join("\n");
};

// A whole commit hash: SHA-1, or SHA-256.
const WHOLE_COMMIT_HASH: RegExp = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

export interface ShippedBlogHistory {
  // The commit the history was read to.
  commit: string;
  // Newest first, as git log listed them.
  commits: Array<BlogHistoryCommit>;
}

/*
 * The history in `folder`, or null when there is none (a development
 * server, or a test). Throws when there is one that cannot be used: read
 * with other arguments, to something that is not a commit, or not whole.
 */
export const readShippedBlogHistory: (
  folder: string,
) => Promise<ShippedBlogHistory | null> = async (
  folder: string,
): Promise<ShippedBlogHistory | null> => {
  let commit: string;
  let format: string;
  let log: Buffer;

  try {
    [commit, format, log] = await Promise.all([
      fs.promises.readFile(path.join(folder, "commit"), "utf8"),
      fs.promises.readFile(path.join(folder, "format"), "utf8"),
      fs.promises.readFile(path.join(folder, "log.gz")),
    ]);
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === "ENOENT") {
      return null;
    }

    throw err;
  }

  commit = commit.trim();

  if (!WHOLE_COMMIT_HASH.test(commit)) {
    throw new Error(
      `The blog's history in ${folder} is read to "${commit}", which is not a commit hash.`,
    );
  }

  if (format.trim() !== getBlogHistoryFormat()) {
    throw new Error(
      `The blog's history in ${folder} was read with other git log arguments than Home's.`,
    );
  }

  return {
    commit,
    commits: CodeRepositoryUtil.parseCommitAuthorsWithFiles(
      (await gunzip(log)).toString("utf8"),
    ),
  };
};

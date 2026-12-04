import path from "path";
import fs from "fs";
import Execute from "../Execute";
import LocalFile from "../LocalFile";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import CodeRepositoryFile from "./CodeRepositoryFile";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import { withoutTrailingSlashes } from "../../../Utils/TrailingRuns";

// A commit hash, whole or abbreviated: hex digits only, so never an option.
const COMMIT_HASH: RegExp = /^[0-9a-f]{4,64}$/i;

// A commit, as getCommitAuthorsWithFiles lists it.
export interface CommitAuthorWithFiles {
  authorName: string;
  authorEmail: string;
  // When the commit was made, as strict ISO 8601 (%cI); "" when git gave none.
  committedAt: string;
  files: Array<string>;
}

/*
 * ASCII record (0x1e) / unit (0x1f) separators never occur in author names,
 * emails or file paths, so they delimit commits and fields unambiguously.
 * git writes them for its %x1e and %x1f.
 */
const RECORD_SEPARATOR: string = "\x1e";
const UNIT_SEPARATOR: string = "\x1f";

export default class CodeRepositoryUtil {
  /*
   * What getCommitAuthorsWithFiles has `git log` print, before the commits
   * to list and the pathspec: each non-merge commit's author's name and
   * email and when it was made, then the files it changed. The Home image's
   * build reads the blog's history with them once
   * (packages/Home/Scripts/ReadBlogHistory.sh), and Home reads what it
   * printed with parseCommitAuthorsWithFiles.
   */
  public static readonly COMMIT_AUTHORS_WITH_FILES_LOG_ARGUMENTS: ReadonlyArray<string> =
    [
      "log",
      "--no-merges",
      "--pretty=format:%x1e%an%x1f%ae%x1f%cI",
      "--name-only",
    ];

  @CaptureSpan()
  public static getCurrentCommitHash(data: {
    repoPath: string;
  }): Promise<string> {
    return this.runGitCommand(data.repoPath, ["rev-parse", "HEAD"]);
  }

  @CaptureSpan()
  public static async addAllChangedFilesToGit(data: {
    repoPath: string;
  }): Promise<void> {
    await this.runGitCommand(data.repoPath, ["add", "-A"]);
  }

  @CaptureSpan()
  public static async setAuthorIdentity(data: {
    repoPath: string;
    authorName: string;
    authorEmail: string;
  }): Promise<void> {
    await this.runGitCommand(data.repoPath, [
      "config",
      "--global",
      "user.name",
      data.authorName,
    ]);

    await this.runGitCommand(data.repoPath, [
      "config",
      "--global",
      "user.email",
      data.authorEmail,
    ]);
  }

  @CaptureSpan()
  public static async discardAllChangesOnCurrentBranch(data: {
    repoPath: string;
  }): Promise<void> {
    await this.runGitCommand(data.repoPath, ["checkout", "."]);
  }

  // returns the folder name of the cloned repository
  @CaptureSpan()
  public static async cloneRepository(data: {
    repoPath: string;
    repoUrl: string;
  }): Promise<string> {
    await this.runGitCommand(data.repoPath, ["clone", data.repoUrl]);

    const normalizedUrl: string = withoutTrailingSlashes(data.repoUrl.trim());
    const lastSegment: string =
      normalizedUrl.split("/").pop() || normalizedUrl.split(":").pop() || "";
    const folderName: string = lastSegment.replace(/\.git$/i, "");

    if (!folderName) {
      throw new BadDataException(
        "Unable to determine repository folder name after cloning.",
      );
    }

    return folderName.trim();
  }

  @CaptureSpan()
  public static async pullChanges(data: { repoPath: string }): Promise<void> {
    await this.runGitCommand(data.repoPath, ["pull"]);
  }

  @CaptureSpan()
  public static async createOrCheckoutBranch(data: {
    repoPath: string;
    branchName: string;
  }): Promise<void> {
    try {
      await this.runGitCommand(data.repoPath, [
        "rev-parse",
        "--verify",
        data.branchName,
      ]);
      await this.runGitCommand(data.repoPath, ["checkout", data.branchName]);
    } catch (error) {
      const branchLogAttributes: LogAttributes = {
        repoPath: data.repoPath,
        branchName: data.branchName,
      };

      logger.debug(
        `Branch ${data.branchName} not found. Creating a new branch instead.`,
        branchLogAttributes,
      );

      logger.debug(error, branchLogAttributes);

      await this.runGitCommand(data.repoPath, [
        "checkout",
        "-b",
        data.branchName,
      ]);
    }
  }

  @CaptureSpan()
  public static getFileContent(data: {
    repoPath: string;
    filePath: string;
  }): Promise<string> {
    const absolutePath: string = this.resolvePathWithinRepo(
      data.repoPath,
      data.filePath,
    );

    return LocalFile.read(absolutePath);
  }

  // discard all changes in the working directory
  @CaptureSpan()
  public static async discardChanges(data: {
    repoPath: string;
  }): Promise<void> {
    await this.runGitCommand(data.repoPath, ["checkout", "."]);
  }

  @CaptureSpan()
  public static async writeToFile(data: {
    filePath: string;
    repoPath: string;
    content: string;
  }): Promise<void> {
    const totalPath: string = LocalFile.sanitizeFilePath(
      `${data.repoPath}/${data.filePath}`,
    );

    await LocalFile.write(totalPath, data.content);
  }

  @CaptureSpan()
  public static async createDirectory(data: {
    repoPath: string;
    directoryPath: string;
  }): Promise<void> {
    const totalPath: string = LocalFile.sanitizeFilePath(
      `${data.repoPath}/${data.directoryPath}`,
    );

    await LocalFile.makeDirectory(totalPath);
  }

  @CaptureSpan()
  public static async deleteFile(data: {
    repoPath: string;
    filePath: string;
  }): Promise<void> {
    const totalPath: string = LocalFile.sanitizeFilePath(
      `${data.repoPath}/${data.filePath}`,
    );

    await LocalFile.deleteFile(totalPath);
  }

  @CaptureSpan()
  public static async deleteDirectory(data: {
    repoPath: string;
    directoryPath: string;
  }): Promise<void> {
    const totalPath: string = LocalFile.sanitizeFilePath(
      `${data.repoPath}/${data.directoryPath}`,
    );

    logger.debug("Deleting directory: " + totalPath, {
      repoPath: data.repoPath,
      directoryPath: data.directoryPath,
    });

    await LocalFile.deleteDirectory(totalPath);
  }

  @CaptureSpan()
  public static async createBranch(data: {
    repoPath: string;
    branchName: string;
  }): Promise<void> {
    const createBranchLogAttributes: LogAttributes = {
      repoPath: data.repoPath,
      branchName: data.branchName,
    };

    logger.debug(
      `Creating git branch '${data.branchName}' in ${path.resolve(data.repoPath)}`,
      createBranchLogAttributes,
    );

    const stdout: string = await this.runGitCommand(data.repoPath, [
      "checkout",
      "-b",
      data.branchName,
    ]);

    logger.debug(stdout, createBranchLogAttributes);
  }

  @CaptureSpan()
  public static async checkoutBranch(data: {
    repoPath: string;
    branchName: string;
  }): Promise<void> {
    const checkoutLogAttributes: LogAttributes = {
      repoPath: data.repoPath,
      branchName: data.branchName,
    };

    logger.debug(
      `Checking out git branch '${data.branchName}' in ${path.resolve(data.repoPath)}`,
      checkoutLogAttributes,
    );

    const stdout: string = await this.runGitCommand(data.repoPath, [
      "checkout",
      data.branchName,
    ]);

    logger.debug(stdout, checkoutLogAttributes);
  }

  @CaptureSpan()
  public static async addFilesToGit(data: {
    repoPath: string;
    filePaths: Array<string>;
  }): Promise<void> {
    const repoRoot: string = path.resolve(data.repoPath);

    const sanitizedRelativeFilePaths: Array<string> = [];

    for (const inputFilePath of data.filePaths) {
      const normalizedPath: string = inputFilePath.startsWith("/")
        ? inputFilePath.substring(1)
        : inputFilePath;

      if (normalizedPath.trim() === "") {
        continue;
      }

      const absoluteFilePath: string = this.resolvePathWithinRepo(
        data.repoPath,
        normalizedPath,
      );

      const relativeFilePath: string = path.relative(
        repoRoot,
        absoluteFilePath,
      );

      if (relativeFilePath.trim() === "") {
        continue;
      }

      sanitizedRelativeFilePaths.push(
        LocalFile.sanitizeFilePath(relativeFilePath),
      );
    }

    const addFilesLogAttributes: LogAttributes = {
      repoPath: data.repoPath,
    };

    if (sanitizedRelativeFilePaths.length === 0) {
      logger.debug(
        "git add skipped because no file paths were provided",
        addFilesLogAttributes,
      );
      return;
    }

    logger.debug(
      `Adding ${sanitizedRelativeFilePaths.length} file(s) to git in ${path.resolve(data.repoPath)}`,
      addFilesLogAttributes,
    );

    const stdout: string = await this.runGitCommand(data.repoPath, [
      "add",
      ...sanitizedRelativeFilePaths,
    ]);

    logger.debug(stdout, addFilesLogAttributes);
  }

  @CaptureSpan()
  public static async setUsername(data: {
    repoPath: string;
    username: string;
  }): Promise<void> {
    const setUsernameLogAttributes: LogAttributes = {
      repoPath: data.repoPath,
    };

    logger.debug(
      `Setting git user.name in ${path.resolve(data.repoPath)}`,
      setUsernameLogAttributes,
    );

    const stdout: string = await this.runGitCommand(data.repoPath, [
      "config",
      "user.name",
      data.username,
    ]);

    logger.debug(stdout, setUsernameLogAttributes);
  }

  @CaptureSpan()
  public static async commitChanges(data: {
    repoPath: string;
    message: string;
  }): Promise<void> {
    const commitLogAttributes: LogAttributes = {
      repoPath: data.repoPath,
    };

    logger.debug("Executing git commit", commitLogAttributes);

    const stdout: string = await Execute.executeCommandFile({
      command: "git",
      args: ["commit", "-m", data.message],
      cwd: data.repoPath,
    });

    logger.debug(stdout, commitLogAttributes);
  }

  @CaptureSpan()
  public static async getGitCommitHashForFile(data: {
    repoPath: string;
    filePath: string;
  }): Promise<string> {
    if (!data.filePath.startsWith("/")) {
      data.filePath = "/" + data.filePath;
    }

    if (!data.repoPath.startsWith("/")) {
      data.repoPath = "/" + data.repoPath;
    }

    const { repoPath, filePath } = data;

    const repoRoot: string = path.resolve(repoPath);
    const absoluteTarget: string = this.resolvePathWithinRepo(
      repoPath,
      filePath,
    );
    const relativeTarget: string = path.relative(repoRoot, absoluteTarget);
    const gitArgument: string = LocalFile.sanitizeFilePath(
      `./${relativeTarget}`,
    );

    const commitHashLogAttributes: LogAttributes = {
      repoPath: data.repoPath,
      filePath: data.filePath,
    };

    logger.debug(
      `Getting last commit hash for ${gitArgument} in ${repoRoot}`,
      commitHashLogAttributes,
    );

    const hash: string = await this.runGitCommand(repoRoot, [
      "log",
      "-1",
      "--pretty=format:%H",
      gitArgument,
    ]);

    logger.debug(hash, commitHashLogAttributes);

    return hash.trim();
  }

  /**
   * Returns the author (name + email) and the list of files changed for every
   * non-merge commit in the repository, newest first. Optionally limited to a
   * pathspec (e.g. "posts"). Used to derive per-directory contributors.
   *
   * Note: a shallow clone (`--depth 1`) only has the latest commit, so this
   * returns a single contributor unless the repo was cloned with history.
   */
  @CaptureSpan()
  public static async getCommitAuthorsWithFiles(data: {
    repoPath: string;
    path?: string | undefined;
    /*
     * Only the commits that lead from `fromCommitHash`, which is not listed,
     * to `toCommitHash` (`git log from..to`): the commits a pull brought.
     * `toCommitHash` alone lists the commits that lead to it, and no hash at
     * all those that lead to HEAD. Each has to be a hash, so neither can be
     * read as an option.
     */
    fromCommitHash?: string | undefined;
    toCommitHash?: string | undefined;
    /*
     * Hard upper bound (ms) on the `git log` invocation. Over a full-history repo
     * this walk can take a very long time, so callers on (or near) a request path
     * should bound it; on timeout the child is killed and this rejects, letting
     * the caller fall back gracefully.
     */
    timeoutInMS?: number | undefined;
  }): Promise<Array<CommitAuthorWithFiles>> {
    for (const hash of [data.fromCommitHash, data.toCommitHash]) {
      if (hash !== undefined && !COMMIT_HASH.test(hash)) {
        throw new BadDataException(
          `Not a commit hash: "${hash}". Give the commits to list from and to by their hexadecimal hashes.`,
        );
      }
    }

    const args: Array<string> = [
      ...this.COMMIT_AUTHORS_WITH_FILES_LOG_ARGUMENTS,
    ];

    if (data.fromCommitHash) {
      args.push(`${data.fromCommitHash}..${data.toCommitHash || "HEAD"}`);
    } else if (data.toCommitHash) {
      args.push(data.toCommitHash);
    }

    if (data.path) {
      args.push("--", data.path);
    }

    const stdout: string = await Execute.executeCommandFile({
      command: "git",
      args,
      cwd: path.resolve(data.repoPath),
      // git log over a full repo can easily exceed the 1 MB default.
      maxBuffer: 256 * 1024 * 1024,
      ...(data.timeoutInMS ? { timeoutInMS: data.timeoutInMS } : {}),
    });

    return this.parseCommitAuthorsWithFiles(stdout);
  }

  /*
   * The commits in what `git log` printed with
   * COMMIT_AUTHORS_WITH_FILES_LOG_ARGUMENTS, in the order it printed them.
   * Blank lines between commits, and before the first, are nothing.
   */
  public static parseCommitAuthorsWithFiles(
    output: string,
  ): Array<CommitAuthorWithFiles> {
    const commits: Array<CommitAuthorWithFiles> = [];

    for (const record of output.split(RECORD_SEPARATOR)) {
      if (!record.trim()) {
        continue;
      }

      const lines: Array<string> = record.split("\n");
      const header: string = lines.shift() || "";
      const [authorName, authorEmail, committedAt] =
        header.split(UNIT_SEPARATOR);

      const files: Array<string> = lines
        .map((line: string) => {
          return line.trim();
        })
        .filter((line: string) => {
          return line.length > 0;
        });

      commits.push({
        authorName: (authorName || "").trim(),
        authorEmail: (authorEmail || "").trim(),
        committedAt: (committedAt || "").trim(),
        files,
      });
    }

    return commits;
  }

  /*
   * The files that differ between two commits, optionally under a pathspec
   * (`git diff --name-only`). A renamed file is listed as the path it left and
   * the path it took, and a deleted file is listed too. Each hash has to be a
   * hash, so neither can be read as an option.
   */
  @CaptureSpan()
  public static async getFilesChangedBetweenCommits(data: {
    repoPath: string;
    fromCommitHash: string;
    toCommitHash: string;
    path?: string | undefined;
  }): Promise<Array<string>> {
    for (const hash of [data.fromCommitHash, data.toCommitHash]) {
      if (!COMMIT_HASH.test(hash)) {
        throw new BadDataException(`Not a commit hash: ${hash}`);
      }
    }

    const args: Array<string> = [
      // Paths as they are, not quoted and escaped when they are not ASCII.
      "-c",
      "core.quotePath=false",
      "diff",
      "--name-only",
      "--no-renames",
      data.fromCommitHash,
      data.toCommitHash,
    ];

    if (data.path) {
      args.push("--", data.path);
    }

    const stdout: string = await Execute.executeCommandFile({
      command: "git",
      args,
      cwd: path.resolve(data.repoPath),
      // A pull that brings thousands of files lists more than the 1 MB default.
      maxBuffer: 256 * 1024 * 1024,
    });

    return stdout
      .split("\n")
      .map((line: string) => {
        return line.trim();
      })
      .filter((line: string) => {
        return line.length > 0;
      });
  }

  /*
   * Whether `ancestorCommitHash` is `commitHash` or a commit it descends
   * from: whether a checkout at the first got to the second by moving
   * forward, as a pull that fast-forwards or merges does, rather than by its
   * history being rewritten. `git merge-base` names the newest commit both
   * descend from, which is the first commit exactly when it is an ancestor.
   * Rejects when git cannot say: a commit it does not have, or two commits
   * with no history in common. Each has to be a hash, so neither can be read
   * as an option.
   */
  @CaptureSpan()
  public static async isAncestorCommit(data: {
    repoPath: string;
    ancestorCommitHash: string;
    commitHash: string;
  }): Promise<boolean> {
    for (const hash of [data.ancestorCommitHash, data.commitHash]) {
      if (!COMMIT_HASH.test(hash)) {
        throw new BadDataException(
          `Not a commit hash: "${hash}". Give both commits by their hexadecimal hashes.`,
        );
      }
    }

    const mergeBase: string = (
      await this.runGitCommand(data.repoPath, [
        "merge-base",
        data.ancestorCommitHash,
        data.commitHash,
      ])
    )
      .trim()
      .toLowerCase();

    // git names it in full; the hash asked about can be abbreviated.
    return (
      mergeBase.length > 0 &&
      mergeBase.startsWith(data.ancestorCommitHash.toLowerCase())
    );
  }

  @CaptureSpan()
  public static async listFilesInDirectory(data: {
    directoryPath: string;
    repoPath: string;
  }): Promise<Array<string>> {
    if (!data.directoryPath.startsWith("/")) {
      data.directoryPath = "/" + data.directoryPath;
    }

    if (!data.repoPath.startsWith("/")) {
      data.repoPath = "/" + data.repoPath;
    }

    const { directoryPath, repoPath } = data;

    let totalPath: string = `${repoPath}/${directoryPath}`;

    totalPath = LocalFile.sanitizeFilePath(totalPath); // clean up the path

    const entries: Array<fs.Dirent> = await LocalFile.readDirectory(totalPath);

    return entries.map((entry: fs.Dirent) => {
      return entry.name;
    });
  }

  @CaptureSpan()
  public static async getFilesInDirectory(data: {
    directoryPath: string;
    repoPath: string;
    acceptedFileExtensions?: Array<string>;
    ignoreFilesOrDirectories: Array<string>;
  }): Promise<{
    files: Dictionary<CodeRepositoryFile>;
    subDirectories: Array<string>;
  }> {
    if (!data.directoryPath.startsWith("/")) {
      data.directoryPath = "/" + data.directoryPath;
    }

    if (!data.repoPath.startsWith("/")) {
      data.repoPath = "/" + data.repoPath;
    }

    const { directoryPath, repoPath } = data;

    let totalPath: string = `${repoPath}/${directoryPath}`;

    totalPath = LocalFile.sanitizeFilePath(totalPath); // clean up the path

    const files: Dictionary<CodeRepositoryFile> = {};
    const subDirectories: Array<string> = [];

    const entries: Array<fs.Dirent> = await LocalFile.readDirectory(totalPath);

    for (const entry of entries) {
      const fileName: string = entry.name;

      const filePath: string = LocalFile.sanitizeFilePath(
        `${directoryPath}/${fileName}`,
      );

      if (data.ignoreFilesOrDirectories.includes(fileName)) {
        continue;
      }

      if (entry.isDirectory()) {
        subDirectories.push(
          LocalFile.sanitizeFilePath(`${directoryPath}/${fileName}`),
        );
        continue;
      } else if (
        data.acceptedFileExtensions &&
        data.acceptedFileExtensions.length > 0
      ) {
        let shouldSkip: boolean = true;

        for (const fileExtension of data.acceptedFileExtensions) {
          if (fileName.endsWith(fileExtension)) {
            shouldSkip = false;
            break;
          }
        }

        if (shouldSkip) {
          continue;
        }
      }

      files[filePath] = {
        fileContent: await this.getFileContent({
          filePath: LocalFile.sanitizeFilePath(`${directoryPath}/${fileName}`),
          repoPath,
        }),
        filePath: filePath,
      };
    }

    return {
      files,
      subDirectories: subDirectories,
    };
  }

  @CaptureSpan()
  public static async getFilesInDirectoryRecursive(data: {
    repoPath: string;
    directoryPath: string;
    acceptedFileExtensions: Array<string>;
    ignoreFilesOrDirectories: Array<string>;
  }): Promise<Dictionary<CodeRepositoryFile>> {
    let files: Dictionary<CodeRepositoryFile> = {};

    const { files: filesInDirectory, subDirectories } =
      await this.getFilesInDirectory({
        directoryPath: data.directoryPath,
        repoPath: data.repoPath,
        acceptedFileExtensions: data.acceptedFileExtensions,
        ignoreFilesOrDirectories: data.ignoreFilesOrDirectories,
      });

    files = {
      ...files,
      ...filesInDirectory,
    };

    for (const subDirectory of subDirectories) {
      files = {
        ...files,
        ...(await this.getFilesInDirectoryRecursive({
          repoPath: data.repoPath,
          directoryPath: subDirectory,
          acceptedFileExtensions: data.acceptedFileExtensions,
          ignoreFilesOrDirectories: data.ignoreFilesOrDirectories,
        })),
      };
    }

    return files;
  }

  private static runGitCommand(
    repoPath: string,
    args: Array<string>,
  ): Promise<string> {
    const cwd: string = path.resolve(repoPath);

    logger.debug(
      `Executing git command in ${cwd}: git ${args
        .map((arg: string) => {
          return arg.includes(" ") ? `"${arg}"` : arg;
        })
        .join(" ")}`,
      { repoPath },
    );

    return Execute.executeCommandFile({
      command: "git",
      args,
      cwd,
    });
  }

  private static resolvePathWithinRepo(
    repoPath: string,
    targetPath: string,
  ): string {
    const root: string = path.resolve(repoPath);
    const sanitizedTarget: string = LocalFile.sanitizeFilePath(
      targetPath,
    ).replace(/^\/+/, "");
    const absoluteTarget: string = path.resolve(root, sanitizedTarget);

    if (
      absoluteTarget !== root &&
      !absoluteTarget.startsWith(root + path.sep)
    ) {
      throw new BadDataException("File path is outside the repository");
    }

    return absoluteTarget;
  }
}

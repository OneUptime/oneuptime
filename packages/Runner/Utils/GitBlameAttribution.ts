import CodeHostText from "Common/Server/Utils/CodeRepository/CodeHost/CodeHostText";
import { normalizeCommitSha } from "Common/Server/Utils/CodeRepository/StackTraceRepoResolver";
import {
  AttributionTarget,
  CandidateCommit,
  CommitFileChange,
  MAX_SUSPECT_COMMITS,
  RankedSuspectCommit,
  rankSuspectCommits,
} from "Common/Server/Utils/CodeRepository/SuspectCommitAttribution";
import GitReadCommand, { GitReadResult } from "./GitReadCommand";
import WorkspaceFileAccess, { WorkspaceTarget } from "./WorkspaceFileAccess";

/*
 * DETERMINISTIC LOCAL `git blame` / `git log -L` ATTRIBUTION FOR RUNNERS.
 *
 * When a Runner has a repository checked out locally, this helper runs
 * read-only, offline `git blame --line-porcelain` and `git log -L` (through
 * GitReadCommand and WorkspaceFileAccess) to attribute stack-frame lines to
 * exact touching commits — pinned to a deployed commitSha when present in the
 * local clone, with automatic fallback to HEAD on shallow clones or missing
 * commits — and ranks them through the shared `rankSuspectCommits` scorer.
 */

export const MAX_RUNNER_BLAME_FRAMES: number = 8;
export const DEFAULT_RUNNER_BLAME_TIMEOUT_MS: number = 10_000;
const MAX_RUNNER_BLAME_OUTPUT_BYTES: number = 256 * 1024;
const DEFAULT_LINE_LOG_COUNT: number = 3;

const COMMIT_HEADER_MARKER: string = "ONEUPTIME_COMMIT:";
const FIELD_SEPARATOR: string = "\u001f";
const ZERO_SHA_RE: RegExp = /^0{40,64}$/;

export interface GitBlamePorcelainEntry {
  sha: string;
  originalLine: number;
  finalLine: number;
  authorName: string;
  committedAt?: string | undefined;
  summary: string;
  fileName?: string | undefined;
  isBoundary: boolean;
}

export interface GitLogLineEntry {
  sha: string;
  authorName: string;
  committedAt?: string | undefined;
  summary: string;
  patch: string;
}

export interface WorkspaceBlameAttributionResult {
  suspectCommits: Array<RankedSuspectCommit>;
  resolvedRef: string;
  isCommitPinned: boolean;
  isShallowBoundary: boolean;
  blamedFrameCount: number;
}

/*
 * Parses `git blame --line-porcelain` output into structured per-line records.
 * Uncommitted working-tree lines (all-zero SHA) are skipped.
 */
export function parseGitBlamePorcelain(
  output: string,
): Array<GitBlamePorcelainEntry> {
  if (!output) {
    return [];
  }

  const entries: Array<GitBlamePorcelainEntry> = [];
  let current: GitBlamePorcelainEntry | null = null;

  for (const rawLine of output.split("\n")) {
    const line: string = rawLine.endsWith("\r")
      ? rawLine.slice(0, -1)
      : rawLine;

    if (!current) {
      const parts: Array<string> = line.trim().split(" ");
      const sha: string = parts[0] || "";
      const originalLine: number = Number(parts[1]);
      const finalLine: number = Number(parts[2]);

      if (
        CodeHostText.isCommitSha(sha) &&
        Number.isSafeInteger(originalLine) &&
        Number.isSafeInteger(finalLine) &&
        finalLine > 0
      ) {
        current = {
          sha: sha.toLowerCase(),
          originalLine,
          finalLine,
          authorName: "unknown",
          summary: "",
          isBoundary: false,
        };
      }

      continue;
    }

    // The blamed source line itself starts with a literal tab and ends the record.
    if (line.startsWith("\t")) {
      if (!ZERO_SHA_RE.test(current.sha)) {
        entries.push(current);
      }
      current = null;
      continue;
    }

    if (line.startsWith("author ")) {
      current.authorName = line.slice("author ".length).trim() || "unknown";
    } else if (line.startsWith("author-time ")) {
      const epochSeconds: number = Number(
        line.slice("author-time ".length).trim(),
      );

      if (Number.isFinite(epochSeconds) && epochSeconds > 0) {
        current.committedAt = new Date(epochSeconds * 1000).toISOString();
      }
    } else if (line.startsWith("summary ")) {
      current.summary = line.slice("summary ".length).trim();
    } else if (line.startsWith("filename ")) {
      current.fileName = line.slice("filename ".length).trim();
    } else if (line === "boundary") {
      current.isBoundary = true;
    }
  }

  return entries;
}

/*
 * Parses `git log -L <start>,<end>:<file> --format=ONEUPTIME_COMMIT:%H%x1f%an%x1f%aI%x1f%s`
 * output into structured commits with their line-range unified diff patches.
 */
export function parseGitLogLineHistory(output: string): Array<GitLogLineEntry> {
  if (!output) {
    return [];
  }

  const entries: Array<GitLogLineEntry> = [];
  let current: {
    sha: string;
    authorName: string;
    committedAt?: string | undefined;
    summary: string;
    patchLines: Array<string>;
  } | null = null;

  const flush: () => void = (): void => {
    if (!current) {
      return;
    }

    entries.push({
      sha: current.sha,
      authorName: current.authorName,
      ...(current.committedAt ? { committedAt: current.committedAt } : {}),
      summary: current.summary,
      patch: current.patchLines.join("\n").trim(),
    });
    current = null;
  };

  for (const rawLine of output.split("\n")) {
    const line: string = rawLine.endsWith("\r")
      ? rawLine.slice(0, -1)
      : rawLine;

    if (line.startsWith(COMMIT_HEADER_MARKER)) {
      flush();

      const payload: string = line.slice(COMMIT_HEADER_MARKER.length);
      const fields: Array<string> = payload.split(FIELD_SEPARATOR);
      const sha: string | null = normalizeCommitSha(fields[0]);

      if (sha) {
        const committedAt: string = (fields[2] || "").trim();

        current = {
          sha,
          authorName: (fields[1] || "").trim() || "unknown",
          ...(committedAt ? { committedAt } : {}),
          summary: (fields[3] || "").trim(),
          patchLines: [],
        };
      }

      continue;
    }

    if (current) {
      current.patchLines.push(line);
    }
  }

  flush();

  return entries;
}

/*
 * Converts local git blame and `git log -L` outputs for a file into
 * CandidateCommit objects consumable by `rankSuspectCommits`.
 */
export function buildCandidateCommitsFromGitBlame(data: {
  filePath: string;
  blameEntries: Array<GitBlamePorcelainEntry>;
  logEntries?: Array<GitLogLineEntry> | undefined;
  repositoryLabel?: string | undefined;
}): Array<CandidateCommit> {
  const commits: Array<CandidateCommit> = [];

  for (const blame of data.blameEntries) {
    const fileChange: CommitFileChange = {
      path: data.filePath,
      blamedLines: [blame.finalLine],
    };

    commits.push({
      sha: blame.sha,
      message: blame.summary,
      authorName: blame.authorName,
      ...(blame.committedAt ? { committedAt: blame.committedAt } : {}),
      pullRequestNumbers: CodeHostText.readParenthesizedNumbers(blame.summary),
      files: [fileChange],
      ...(data.repositoryLabel ? { repository: data.repositoryLabel } : {}),
    });
  }

  for (const log of data.logEntries || []) {
    const fileChange: CommitFileChange = {
      path: data.filePath,
      ...(log.patch ? { patch: log.patch } : {}),
    };

    commits.push({
      sha: log.sha,
      message: log.summary,
      authorName: log.authorName,
      ...(log.committedAt ? { committedAt: log.committedAt } : {}),
      pullRequestNumbers: CodeHostText.readParenthesizedNumbers(log.summary),
      files: [fileChange],
      ...(data.repositoryLabel ? { repository: data.repositoryLabel } : {}),
    });
  }

  return commits;
}

export default class GitBlameAttribution {
  /*
   * Runs bounded, read-only `git blame --line-porcelain` (and optional
   * `git log -L`) inside a Runner workspace to attribute stack frames to
   * exact commits. Pins to `commitSha` when valid and present locally,
   * falling back cleanly to `fallbackRevision` (default "HEAD") otherwise.
   */
  public static async attributeFramesInWorkspace(data: {
    workspaceRoot: string;
    frames: Array<AttributionTarget>;
    commitSha?: string | null | undefined;
    fallbackRevision?: string | undefined;
    repositoryLabel?: string | undefined;
    includeLineHistory?: boolean | undefined;
    referenceTime?: Date | undefined;
    maxResults?: number | undefined;
    timeoutMs?: number | undefined;
  }): Promise<WorkspaceBlameAttributionResult> {
    const timeoutMs: number = Math.max(
      500,
      Math.floor(data.timeoutMs ?? DEFAULT_RUNNER_BLAME_TIMEOUT_MS),
    );
    const fallbackRevision: string = (data.fallbackRevision || "HEAD").trim();
    const validatedSha: string | null = normalizeCommitSha(data.commitSha);

    let resolvedRef: string = fallbackRevision;
    let isCommitPinned: boolean = false;

    if (validatedSha) {
      const check: GitReadResult = await GitReadCommand.run({
        cwd: data.workspaceRoot,
        args: ["rev-parse", "--verify", "--quiet", `${validatedSha}^{commit}`],
        timeoutMs,
        maxOutputBytes: 4096,
      });

      if (check.exitCode === 0 && check.stdout.trim()) {
        resolvedRef = validatedSha;
        isCommitPinned = true;
      }
    }

    const candidates: Array<CandidateCommit> = [];
    const normalizedTargets: Array<AttributionTarget> = [];
    let isShallowBoundary: boolean = false;
    let blamedFrameCount: number = 0;

    for (const frame of data.frames.slice(0, MAX_RUNNER_BLAME_FRAMES)) {
      const line: number | undefined = frame.lineNumber;

      if (!line || !Number.isSafeInteger(line) || line <= 0) {
        continue;
      }

      let target: WorkspaceTarget;

      try {
        target = await WorkspaceFileAccess.resolveForRead(
          data.workspaceRoot,
          frame.filePath,
        );
      } catch {
        continue;
      }

      if (!target.relativePath || target.relativePath === ".") {
        continue;
      }

      const blameResult: GitReadResult = await GitReadCommand.run({
        cwd: data.workspaceRoot,
        args: [
          "blame",
          "--line-porcelain",
          "--no-textconv",
          "-L",
          `${line},${line}`,
          resolvedRef,
          "--",
          target.relativePath,
        ],
        timeoutMs,
        maxOutputBytes: MAX_RUNNER_BLAME_OUTPUT_BYTES,
      });

      let blameEntries: Array<GitBlamePorcelainEntry> = [];

      if (blameResult.exitCode === 0) {
        blameEntries = parseGitBlamePorcelain(blameResult.stdout);

        if (
          blameEntries.some((entry: GitBlamePorcelainEntry) => {
            return entry.isBoundary;
          })
        ) {
          isShallowBoundary = true;
        }
      }

      let logEntries: Array<GitLogLineEntry> = [];

      if (data.includeLineHistory !== false) {
        const logResult: GitReadResult = await GitReadCommand.run({
          cwd: data.workspaceRoot,
          args: [
            "log",
            `--max-count=${DEFAULT_LINE_LOG_COUNT}`,
            "--no-textconv",
            "--no-ext-diff",
            `--format=${COMMIT_HEADER_MARKER}%H%x1f%an%x1f%aI%x1f%s`,
            "-L",
            `${line},${line}:${target.relativePath}`,
            resolvedRef,
          ],
          timeoutMs,
          maxOutputBytes: MAX_RUNNER_BLAME_OUTPUT_BYTES,
        });

        if (logResult.exitCode === 0) {
          logEntries = parseGitLogLineHistory(logResult.stdout);
        }
      }

      if (blameEntries.length > 0 || logEntries.length > 0) {
        blamedFrameCount++;
        normalizedTargets.push({
          ...frame,
          filePath: target.relativePath,
          lineNumber: line,
        });
        candidates.push(
          ...buildCandidateCommitsFromGitBlame({
            filePath: target.relativePath,
            blameEntries,
            logEntries,
            repositoryLabel: data.repositoryLabel,
          }),
        );
      }
    }

    const suspectCommits: Array<RankedSuspectCommit> = rankSuspectCommits({
      targets: normalizedTargets,
      commits: candidates,
      referenceTime: data.referenceTime,
      maxResults: data.maxResults ?? MAX_SUSPECT_COMMITS,
    });

    return {
      suspectCommits,
      resolvedRef,
      isCommitPinned,
      isShallowBoundary,
      blamedFrameCount,
    };
  }
}

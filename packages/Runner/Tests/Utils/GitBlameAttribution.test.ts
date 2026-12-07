import { CandidateCommit } from "Common/Server/Utils/CodeRepository/SuspectCommitAttribution";
import GitBlameAttribution, {
  GitBlamePorcelainEntry,
  GitLogLineEntry,
  WorkspaceBlameAttributionResult,
  buildCandidateCommitsFromGitBlame,
  parseGitBlamePorcelain,
  parseGitLogLineHistory,
} from "../../Utils/GitBlameAttribution";
import {
  git,
  makeRepository,
  removeTemporaryDirectories,
  writeFile,
} from "../CodeAgents/Tools/ToolTestRepository";

/*
 * RUNNER LOCAL `git blame` / `git log -L` ATTRIBUTION (#13186).
 *
 * Verifies porcelain parsing, line-log parsing, commit-pinned blaming (even
 * after later commits shift line numbers or remove lines!), fallback to HEAD
 * on missing/invalid SHAs, shallow-boundary detection, multi-frame
 * convergence, and path-traversal rejection.
 */

jest.setTimeout(60000);

afterAll(() => {
  removeTemporaryDirectories();
});

describe("parseGitBlamePorcelain and parseGitLogLineHistory", () => {
  test("parses porcelain entries including boundary flag and skips uncommitted zero-SHA lines", () => {
    const shaA: string = "a".repeat(40);
    const shaZero: string = "0".repeat(40);
    const output: string = [
      `${shaA} 10 10 1`,
      "author Alice Dev",
      "author-mail <alice@example.com>",
      "author-time 1761134400",
      "author-tz +0000",
      "committer Alice Dev",
      "committer-time 1761134400",
      "summary feat: guard card payload (#42)",
      "boundary",
      "filename src/billing/charge.ts",
      "\tconst id = card.id;",
      `${shaZero} 11 11 1`,
      "author Not Committed Yet",
      "author-time 1761134500",
      "summary Version of src/billing/charge.ts from index",
      "filename src/billing/charge.ts",
      "\tconsole.log(id);",
    ].join("\n");

    const parsed: Array<GitBlamePorcelainEntry> =
      parseGitBlamePorcelain(output);

    expect(parsed).toHaveLength(1);
    expect(parsed[0]).toEqual({
      sha: shaA,
      originalLine: 10,
      finalLine: 10,
      authorName: "Alice Dev",
      committedAt: new Date(1761134400 * 1000).toISOString(),
      summary: "feat: guard card payload (#42)",
      fileName: "src/billing/charge.ts",
      isBoundary: true,
    });
  });

  test("parses git log -L output with patches and builds CandidateCommits", () => {
    const shaB: string = "b".repeat(40);
    const output: string = [
      `ONEUPTIME_COMMIT:${shaB}\u001fBob Engineer\u001f2026-10-22T11:00:00Z\u001ffix: check currency (#88)`,
      "diff --git a/src/billing/charge.ts b/src/billing/charge.ts",
      "--- a/src/billing/charge.ts",
      "+++ b/src/billing/charge.ts",
      "@@ -10,1 +10,1 @@",
      "-const c = 'USD';",
      "+const c = card.currency;",
    ].join("\n");

    const entries: Array<GitLogLineEntry> = parseGitLogLineHistory(output);
    expect(entries).toHaveLength(1);
    expect(entries[0]!.sha).toBe(shaB);
    expect(entries[0]!.authorName).toBe("Bob Engineer");
    expect(entries[0]!.summary).toBe("fix: check currency (#88)");
    expect(entries[0]!.patch).toContain("@@ -10,1 +10,1 @@");

    const candidates: Array<CandidateCommit> =
      buildCandidateCommitsFromGitBlame({
        filePath: "src/billing/charge.ts",
        blameEntries: [],
        logEntries: entries,
        repositoryLabel: "acme/checkout",
      });

    expect(candidates).toHaveLength(1);
    expect(candidates[0]!.pullRequestNumbers).toEqual([88]);
    expect(candidates[0]!.repository).toBe("acme/checkout");
  });
});

describe("GitBlameAttribution.attributeFramesInWorkspace (real git repo)", () => {
  test("pins git blame to deployed commitSha so subsequent commits shifting line numbers do not misattribute", async () => {
    const root: string = makeRepository({
      "src/charge.ts": [
        "export function charge(card: any) {",
        "  const amount = card.amount;",
        "  return amount;",
        "}",
        "",
      ].join("\n"),
    });

    // Deployed commit introduces the buggy line at line 3.
    writeFile(
      root,
      "src/charge.ts",
      [
        "export function charge(card: any) {",
        "  const amount = card.amount;",
        "  const id = card.id;",
        "  return `${id}:${amount}`;",
        "}",
        "",
      ].join("\n"),
    );
    git(root, ["commit", "-q", "-am", "feat: read card id directly (#101)"]);
    const deployedSha: string = git(root, ["rev-parse", "HEAD"]).trim();

    // Subsequent commit inserts 3 header comments at the top, shifting line 3 -> line 6!
    writeFile(
      root,
      "src/charge.ts",
      [
        "// header 1",
        "// header 2",
        "// header 3",
        "export function charge(card: any) {",
        "  const amount = card.amount;",
        "  const id = card.id;",
        "  return `${id}:${amount}`;",
        "}",
        "",
      ].join("\n"),
    );
    git(root, ["commit", "-q", "-am", "docs: add file header comments (#102)"]);
    const headSha: string = git(root, ["rev-parse", "HEAD"]).trim();

    // Pinned to deployedSha: line 3 is blamed on deployedSha (#101), NOT headSha (#102)!
    const pinned: WorkspaceBlameAttributionResult =
      await GitBlameAttribution.attributeFramesInWorkspace({
        workspaceRoot: root,
        commitSha: deployedSha,
        frames: [{ filePath: "src/charge.ts", lineNumber: 3, frameIndex: 0 }],
        repositoryLabel: "acme/checkout",
      });

    expect(pinned.isCommitPinned).toBe(true);
    expect(pinned.resolvedRef).toBe(deployedSha);
    expect(pinned.blamedFrameCount).toBe(1);
    expect(pinned.suspectCommits[0]!.sha).toBe(deployedSha);
    expect(pinned.suspectCommits[0]!.bestPrecision).toBe("exact-blame");
    expect(pinned.suspectCommits[0]!.pullRequestNumbers).toEqual([101]);

    // Unpinned (HEAD): line 3 is now "// header 3", blamed on headSha (#102) — proving why pinning matters!
    const unpinned: WorkspaceBlameAttributionResult =
      await GitBlameAttribution.attributeFramesInWorkspace({
        workspaceRoot: root,
        frames: [{ filePath: "src/charge.ts", lineNumber: 3, frameIndex: 0 }],
      });

    expect(unpinned.isCommitPinned).toBe(false);
    expect(unpinned.resolvedRef).toBe("HEAD");
    expect(unpinned.suspectCommits[0]!.sha).toBe(headSha);
  });

  test("falls back cleanly to HEAD when commitSha is unknown or invalid", async () => {
    const root: string = makeRepository({
      "src/app.ts": "export const value = 1;\n",
    });

    writeFile(root, "src/app.ts", "export const value = 2;\n");
    git(root, ["commit", "-q", "-am", "chore: bump value (#202)"]);
    const headSha: string = git(root, ["rev-parse", "HEAD"]).trim();

    const missingShaResult: WorkspaceBlameAttributionResult =
      await GitBlameAttribution.attributeFramesInWorkspace({
        workspaceRoot: root,
        commitSha: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
        frames: [{ filePath: "src/app.ts", lineNumber: 1, frameIndex: 0 }],
      });

    expect(missingShaResult.isCommitPinned).toBe(false);
    expect(missingShaResult.resolvedRef).toBe("HEAD");
    expect(missingShaResult.suspectCommits[0]!.sha).toBe(headSha);

    const invalidShaResult: WorkspaceBlameAttributionResult =
      await GitBlameAttribution.attributeFramesInWorkspace({
        workspaceRoot: root,
        commitSha: "--exec=evil",
        frames: [{ filePath: "src/app.ts", lineNumber: 1, frameIndex: 0 }],
      });

    expect(invalidShaResult.isCommitPinned).toBe(false);
    expect(invalidShaResult.resolvedRef).toBe("HEAD");
    expect(invalidShaResult.suspectCommits[0]!.sha).toBe(headSha);
  });

  test("converges across multiple frames and refuses path traversal outside workspace", async () => {
    const root: string = makeRepository({
      "src/a.ts": "export const a = 1;\n",
      "src/b.ts": "export const b = 1;\n",
    });

    writeFile(root, "src/a.ts", "export const a = 2;\n");
    writeFile(root, "src/b.ts", "export const b = 2;\n");
    git(root, ["commit", "-q", "-am", "feat: update both a and b (#303)"]);
    const sharedSha: string = git(root, ["rev-parse", "HEAD"]).trim();

    const result: WorkspaceBlameAttributionResult =
      await GitBlameAttribution.attributeFramesInWorkspace({
        workspaceRoot: root,
        frames: [
          { filePath: "../../etc/passwd", lineNumber: 1, frameIndex: 0 },
          { filePath: "src/a.ts", lineNumber: 1, frameIndex: 1 },
          { filePath: "src/b.ts", lineNumber: 1, frameIndex: 2 },
        ],
      });

    // Traversal frame silently rejected; both real frames blamed to sharedSha first (ahead of baseline line history).
    expect(result.blamedFrameCount).toBe(2);
    expect(result.suspectCommits.length).toBeGreaterThanOrEqual(1);
    expect(result.suspectCommits[0]!.sha).toBe(sharedSha);
    expect(result.suspectCommits[0]!.bestPrecision).toBe("exact-blame");
    expect(result.suspectCommits[0]!.matchedFrames).toHaveLength(2);
    expect(result.suspectCommits[0]!.reasons).toContain(
      "touched 2 stack frames",
    );
  });
});

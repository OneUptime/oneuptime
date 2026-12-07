import { afterEach, describe, expect, jest, test } from "@jest/globals";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import ObjectID from "../../../../Types/ObjectID";
import CodeOwnersResolver, {
  CodeOwnerKind,
  DEFAULT_MAX_CODE_OWNER_REVIEWERS,
  FORGEJO_CODE_OWNERS_PATHS,
  MAX_CODE_OWNER_REVIEWERS_CAP,
  ResolvedCodeOwners,
  classifyCodeOwner,
  getCodeOwnersSearchPaths,
  isBotCodeOwnerHandle,
  normalizeCodeOwnersFilePath,
  resolveCodeOwnersFromText,
} from "../../../../Server/Utils/CodeRepository/CodeOwnersResolver";
import {
  GITHUB_CODE_OWNERS_PATHS,
  GITLAB_CODE_OWNERS_PATHS,
} from "../../../../Utils/CodeRepository/CodeOwners";

const PROJECT_A: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000001",
);
const PROJECT_B: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000002",
);
const REPO_ID_1: ObjectID = new ObjectID(
  "b2000000-0000-4000-8000-000000000001",
);
const REPO_ID_2: ObjectID = new ObjectID(
  "b2000000-0000-4000-8000-000000000002",
);
const REPO_ID_3: ObjectID = new ObjectID(
  "b2000000-0000-4000-8000-000000000003",
);

function makeRepo(
  overrides: Partial<CodeRepository> = {},
  id: ObjectID = REPO_ID_1,
): CodeRepository {
  const repo: CodeRepository = new CodeRepository();
  repo._id = id.toString();
  repo.projectId = PROJECT_A;
  repo.organizationName = "acme";
  repo.repositoryName = "checkout";
  repo.mainBranchName = "main";
  repo.repositoryHostedAt = CodeRepositoryType.GitHub;
  Object.assign(repo, overrides);
  return repo;
}

afterEach(() => {
  CodeOwnersResolver.clearCache();
  jest.restoreAllMocks();
});

describe("CodeOwnersResolver pure helpers", () => {
  test("returns host-specific search paths in host precedence order", () => {
    expect(getCodeOwnersSearchPaths(CodeRepositoryType.GitHub)).toEqual(
      GITHUB_CODE_OWNERS_PATHS,
    );
    expect(getCodeOwnersSearchPaths(CodeRepositoryType.GitLab)).toEqual(
      GITLAB_CODE_OWNERS_PATHS,
    );
    expect(getCodeOwnersSearchPaths(CodeRepositoryType.Forgejo)).toEqual(
      FORGEJO_CODE_OWNERS_PATHS,
    );
    expect(getCodeOwnersSearchPaths(undefined)).toEqual(
      GITHUB_CODE_OWNERS_PATHS,
    );
  });

  test("normalizes repository-relative file paths consistently", () => {
    expect(normalizeCodeOwnersFilePath("  ./src/billing/charge.ts  ")).toBe(
      "src/billing/charge.ts",
    );
    expect(normalizeCodeOwnersFilePath("/src//billing\\charge.ts")).toBe(
      "src/billing/charge.ts",
    );
    expect(normalizeCodeOwnersFilePath("   ")).toBe("");
  });

  test("classifies individual user handles, team handles, nested groups, and emails", () => {
    expect(classifyCodeOwner("@alice")).toEqual({
      kind: CodeOwnerKind.User,
      raw: "@alice",
      handle: "alice",
    });

    expect(classifyCodeOwner("@acme/payments")).toEqual({
      kind: CodeOwnerKind.Team,
      raw: "@acme/payments",
      handle: "acme/payments",
      org: "acme",
      teamSlug: "payments",
    });

    // GitLab nested subgroup: team handle retained, no two-segment GitHub teamSlug.
    expect(classifyCodeOwner("@acme/backend/payments")).toEqual({
      kind: CodeOwnerKind.Team,
      raw: "@acme/backend/payments",
      handle: "acme/backend/payments",
      org: "acme",
      teamSlug: undefined,
    });

    expect(classifyCodeOwner("OnCall@Acme.com")).toEqual({
      kind: CodeOwnerKind.Email,
      raw: "OnCall@Acme.com",
      handle: "oncall@acme.com",
    });

    expect(classifyCodeOwner("not-an-owner")).toBeNull();
    expect(classifyCodeOwner("")).toBeNull();
  });

  test("detects bot handles without false-positiving on human usernames", () => {
    expect(isBotCodeOwnerHandle("@oneuptime[bot]")).toBe(true);
    expect(isBotCodeOwnerHandle("dependabot[bot]")).toBe(true);
    expect(isBotCodeOwnerHandle("github-actions[bot]")).toBe(true);
    expect(isBotCodeOwnerHandle("oneuptime-bot")).toBe(true);
    expect(isBotCodeOwnerHandle("project_4217_bot_9f8e7d6c5b4a")).toBe(true);
    expect(isBotCodeOwnerHandle("group_12_bot_abcdef01")).toBe(true);

    // Human names containing "bot" must NOT be excluded.
    expect(isBotCodeOwnerHandle("@talbot")).toBe(false);
    expect(isBotCodeOwnerHandle("@abbot")).toBe(false);
    expect(isBotCodeOwnerHandle("@alice")).toBe(false);
  });
});

describe("resolveCodeOwnersFromText", () => {
  test("resolves multi-file diffs, prioritizes owners matching the most files, and separates users, teams, and emails", () => {
    const codeOwnersText: string = [
      "* @default-owner oncall@acme.com",
      "/src/payments/ @acme/payments @bob @alice",
      "/src/payments/refund.ts @bob @carol ops@acme.com",
      "/docs/ @acme/docs @dave",
    ].join("\n");

    const resolved: ResolvedCodeOwners = resolveCodeOwnersFromText(
      codeOwnersText,
      {
        filePaths: [
          "src/payments/charge.ts",
          "src/payments/refund.ts",
          "src/payments/tax.ts",
          "docs/api.md",
        ],
        organizationName: "acme",
        codeOwnersPath: ".github/CODEOWNERS",
      },
    );

    expect(resolved.codeOwnersPath).toBe(".github/CODEOWNERS");
    // @bob matches all 3 payment files; @acme/payments and @alice match 2; others match 1.
    expect(resolved.owners[0]).toBe("@bob");
    expect(resolved.owners.slice(1, 3)).toEqual(["@acme/payments", "@alice"]);
    expect(resolved.userHandles).toEqual(["@bob", "@alice", "@carol", "@dave"]);
    expect(resolved.teamHandles).toEqual(["@acme/payments", "@acme/docs"]);
    expect(resolved.emails).toEqual(["ops@acme.com"]);
    expect(resolved.fileOwners).toEqual([
      {
        filePath: "src/payments/charge.ts",
        owners: ["@acme/payments", "@bob", "@alice"],
      },
      {
        filePath: "src/payments/refund.ts",
        owners: ["@bob", "@carol", "ops@acme.com"],
      },
      {
        filePath: "src/payments/tax.ts",
        owners: ["@acme/payments", "@bob", "@alice"],
      },
      {
        filePath: "docs/api.md",
        owners: ["@acme/docs", "@dave"],
      },
    ]);
    // 6 requestable targets (4 users + 2 teams) capped at DEFAULT_MAX_CODE_OWNER_REVIEWERS (5).
    expect(resolved.reviewers.length + resolved.teamReviewers.length).toBe(
      DEFAULT_MAX_CODE_OWNER_REVIEWERS,
    );
    expect(resolved.wasCapped).toBe(true);
    expect(resolved.reviewers).toContain("bob");
    expect(resolved.teamReviewers).toContain("payments");
  });

  test("deduplicates owners case-insensitively across rules and paths", () => {
    const resolved: ResolvedCodeOwners = resolveCodeOwnersFromText(
      [
        "/src/a.ts @Alice @ACME/Payments ops@acme.com",
        "/src/b.ts @alice @acme/payments OPS@ACME.COM",
      ].join("\n"),
      {
        filePaths: ["src/a.ts", "src/b.ts", "./src/a.ts"],
        organizationName: "acme",
      },
    );

    expect(resolved.owners).toEqual([
      "@Alice",
      "@ACME/Payments",
      "ops@acme.com",
    ]);
    expect(resolved.reviewers).toEqual(["Alice"]);
    expect(resolved.teamReviewers).toEqual(["Payments"]);
    expect(resolved.emails).toEqual(["ops@acme.com"]);
    expect(resolved.fileOwners).toHaveLength(2);
    expect(resolved.wasCapped).toBe(false);
  });

  test("filters out cross-org teams from GitHub teamReviewers while keeping them in teamHandles", () => {
    const resolved: ResolvedCodeOwners = resolveCodeOwnersFromText(
      "/src/ @acme/core @partner-org/external @alice",
      {
        filePaths: ["src/index.ts"],
        organizationName: "acme",
        provider: CodeRepositoryType.GitHub,
      },
    );

    expect(resolved.teamHandles).toEqual([
      "@acme/core",
      "@partner-org/external",
    ]);
    expect(resolved.teamReviewers).toEqual(["core"]);
    expect(resolved.reviewers).toEqual(["alice"]);
  });

  test("does not waste GitLab reviewer slots on unrequestable group handles", () => {
    const resolved: ResolvedCodeOwners = resolveCodeOwnersFromText(
      [
        "[Backend]",
        "/src/ @acme/backend @acme/platform @alice @bob @carol",
      ].join("\n"),
      {
        filePaths: ["src/app.ts"],
        organizationName: "acme",
        provider: CodeRepositoryType.GitLab,
        maxReviewers: 3,
      },
    );

    expect(resolved.teamHandles).toEqual(["@acme/backend", "@acme/platform"]);
    expect(resolved.teamReviewers).toEqual([]);
    expect(resolved.reviewers).toEqual(["alice", "bob", "carol"]);
    expect(resolved.wasCapped).toBe(false);
  });

  test("excludes bots and explicitly excluded PR author handles", () => {
    const resolved: ResolvedCodeOwners = resolveCodeOwnersFromText(
      "/src/ @oneuptime[bot] @dependabot[bot] @project_99_bot_abcd1234 @PR-Author @alice",
      {
        filePaths: ["src/service.ts"],
        excludeHandles: ["pr-author", "@other-excluded"],
      },
    );

    expect(resolved.owners).toEqual(["@alice"]);
    expect(resolved.reviewers).toEqual(["alice"]);
    expect(resolved.fileOwners).toEqual([
      { filePath: "src/service.ts", owners: ["@alice"] },
    ]);
  });

  test("respects excludeBots: false when a caller explicitly wants bot owners visible", () => {
    const resolved: ResolvedCodeOwners = resolveCodeOwnersFromText(
      "/src/ @oneuptime-bot @project_99_bot_abcd1234 @alice",
      {
        filePaths: ["src/service.ts"],
        excludeBots: false,
      },
    );

    expect(resolved.owners).toEqual([
      "@oneuptime-bot",
      "@project_99_bot_abcd1234",
      "@alice",
    ]);
    expect(resolved.reviewers).toEqual([
      "oneuptime-bot",
      "project_99_bot_abcd1234",
      "alice",
    ]);
  });

  test("enforces custom maxReviewers and hard upper cap", () => {
    const manyOwners: string = Array.from(
      { length: 20 },
      (_: unknown, i: number): string => {
        return `@dev${i + 1}`;
      },
    ).join(" ");

    const cappedAtTwo: ResolvedCodeOwners = resolveCodeOwnersFromText(
      `* ${manyOwners}`,
      {
        filePaths: ["a.ts"],
        maxReviewers: 2,
      },
    );

    expect(cappedAtTwo.reviewers).toEqual(["dev1", "dev2"]);
    expect(cappedAtTwo.wasCapped).toBe(true);

    const cappedAtHardLimit: ResolvedCodeOwners = resolveCodeOwnersFromText(
      `* ${manyOwners}`,
      {
        filePaths: ["a.ts"],
        maxReviewers: 100,
      },
    );

    expect(cappedAtHardLimit.reviewers).toHaveLength(
      MAX_CODE_OWNER_REVIEWERS_CAP,
    );
    expect(cappedAtHardLimit.wasCapped).toBe(true);
  });

  test("handles GitLab sections (including frequency ordering) and unowned override patterns cleanly", () => {
    const gitLabResolved: ResolvedCodeOwners = resolveCodeOwnersFromText(
      [
        "[Security] @sec-lead",
        "/src/auth/ @alice",
        "[Backend] @backend-lead",
        "/src/auth/",
        "/src/generated/",
      ].join("\n"),
      {
        filePaths: ["src/auth/login.ts", "src/generated/types.ts"],
        provider: CodeRepositoryType.GitLab,
      },
    );

    // @backend-lead owns both files via [Backend] section defaults; @alice owns 1 file.
    expect(gitLabResolved.owners).toEqual(["@backend-lead", "@alice"]);
    expect(gitLabResolved.reviewers).toEqual(["backend-lead", "alice"]);

    const unownedOverride: ResolvedCodeOwners = resolveCodeOwnersFromText(
      ["* @default-owner", "/src/generated/"].join("\n"),
      {
        filePaths: ["src/generated/types.ts", "src/app.ts"],
        provider: CodeRepositoryType.GitHub,
      },
    );

    expect(unownedOverride.owners).toEqual(["@default-owner"]);
    expect(unownedOverride.fileOwners).toEqual([
      { filePath: "src/app.ts", owners: ["@default-owner"] },
    ]);
  });

  test("gracefully handles empty, comment-only, and malformed CODEOWNERS text", () => {
    const malformed: string = [
      "# just a comment",
      "   ",
      "/src/ not-a-handle-without-at",
      "[] broken section",
    ].join("\n");

    const resolved: ResolvedCodeOwners = resolveCodeOwnersFromText(malformed, {
      filePaths: ["src/index.ts"],
    });

    expect(resolved.owners).toEqual([]);
    expect(resolved.reviewers).toEqual([]);
    expect(resolved.teamReviewers).toEqual([]);
    expect(resolved.wasCapped).toBe(false);
  });
});

describe("CodeOwnersResolver caching, eviction, TTL, and graceful degradation", () => {
  test("searches host-specific paths in order and caches hits within TTL", async () => {
    let clock: number = 1_000_000;
    const resolver: CodeOwnersResolver = new CodeOwnersResolver({
      ttlMs: 60_000,
      maxEntries: 10,
      now: (): number => {
        return clock;
      },
    });

    const readCalls: Array<string> = [];
    const readFile: (filePath: string) => Promise<string | null> = async (
      filePath: string,
    ): Promise<string | null> => {
      readCalls.push(filePath);

      if (filePath === "docs/CODEOWNERS") {
        return "/src/ @acme/payments @alice";
      }

      return null;
    };

    const repo: CodeRepository = makeRepo();

    const first: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      branchName: "main",
      filePaths: ["src/pay.ts"],
      readFile,
    });

    expect(first.codeOwnersPath).toBe("docs/CODEOWNERS");
    expect(first.reviewers).toEqual(["alice"]);
    expect(first.teamReviewers).toEqual(["payments"]);
    expect(readCalls).toEqual([
      ".github/CODEOWNERS",
      "CODEOWNERS",
      "docs/CODEOWNERS",
    ]);

    // Second call within TTL hits cache — zero extra reads.
    clock += 30_000;
    const second: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      branchName: "main",
      filePaths: ["src/other.ts"],
      readFile,
    });

    expect(second.reviewers).toEqual(["alice"]);
    expect(readCalls).toHaveLength(3);

    // After TTL expires, re-reads CODEOWNERS.
    clock += 31_000;
    await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      branchName: "main",
      filePaths: ["src/other.ts"],
      readFile,
    });

    expect(readCalls).toHaveLength(6);
  });

  test("isolates cache entries by projectId and branchName", async () => {
    const resolver: CodeOwnersResolver = new CodeOwnersResolver({
      ttlMs: 60_000,
      maxEntries: 10,
    });
    const repo: CodeRepository = makeRepo();

    const resA: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      branchName: "main",
      filePaths: ["src/a.ts"],
      readFile: async (filePath: string): Promise<string | null> => {
        return filePath === ".github/CODEOWNERS" ? "* @tenant-a" : null;
      },
    });

    const resB: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_B,
      repository: repo,
      branchName: "main",
      filePaths: ["src/a.ts"],
      readFile: async (filePath: string): Promise<string | null> => {
        return filePath === ".github/CODEOWNERS" ? "* @tenant-b" : null;
      },
    });

    const resBranch: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      branchName: "release/v2",
      filePaths: ["src/a.ts"],
      readFile: async (filePath: string): Promise<string | null> => {
        return filePath === ".github/CODEOWNERS" ? "* @release-owner" : null;
      },
    });

    expect(resA.reviewers).toEqual(["tenant-a"]);
    expect(resB.reviewers).toEqual(["tenant-b"]);
    expect(resBranch.reviewers).toEqual(["release-owner"]);
    expect(resolver.getCacheSize()).toBe(3);
  });

  test("evicts least-recently-used repository when cache exceeds maxEntries", async () => {
    const resolver: CodeOwnersResolver = new CodeOwnersResolver({
      ttlMs: 60_000,
      maxEntries: 2,
    });

    const readsByRepo: Record<string, number> = {
      r1: 0,
      r2: 0,
      r3: 0,
    };

    const load: (
      repo: CodeRepository,
      label: string,
    ) => Promise<ResolvedCodeOwners> = async (
      repo: CodeRepository,
      label: string,
    ): Promise<ResolvedCodeOwners> => {
      return await resolver.resolveForPaths({
        projectId: PROJECT_A,
        repository: repo,
        branchName: "main",
        filePaths: ["src/a.ts"],
        readFile: async (filePath: string): Promise<string | null> => {
          if (filePath === ".github/CODEOWNERS") {
            readsByRepo[label] = (readsByRepo[label] || 0) + 1;
            return `* @owner-${label}`;
          }

          return null;
        },
      });
    };

    const repo1: CodeRepository = makeRepo({}, REPO_ID_1);
    const repo2: CodeRepository = makeRepo({}, REPO_ID_2);
    const repo3: CodeRepository = makeRepo({}, REPO_ID_3);

    await load(repo1, "r1");
    await load(repo2, "r2");
    expect(resolver.getCacheSize()).toBe(2);

    // Touch repo1 so repo2 becomes the least-recently-used entry.
    await load(repo1, "r1");
    expect(readsByRepo["r1"]).toBe(1);

    // Loading repo3 evicts repo2 (LRU), keeping repo1 warm.
    await load(repo3, "r3");
    expect(resolver.getCacheSize()).toBe(2);

    await load(repo1, "r1");
    expect(readsByRepo["r1"]).toBe(1); // Still cached!

    await load(repo2, "r2");
    expect(readsByRepo["r2"]).toBe(2); // Re-fetched after eviction!
  });

  test("negatively caches repositories with no CODEOWNERS file across all search paths", async () => {
    const resolver: CodeOwnersResolver = new CodeOwnersResolver({
      ttlMs: 60_000,
      maxEntries: 10,
    });
    const repo: CodeRepository = makeRepo({
      repositoryHostedAt: CodeRepositoryType.GitLab,
    });

    const searched: Array<string> = [];
    const readFile: (filePath: string) => Promise<string | null> = async (
      filePath: string,
    ): Promise<string | null> => {
      searched.push(filePath);
      return null;
    };

    const first: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      filePaths: ["src/app.ts"],
      readFile,
    });

    expect(first.codeOwnersPath).toBeNull();
    expect(first.owners).toEqual([]);
    expect(searched).toEqual(GITLAB_CODE_OWNERS_PATHS);

    // Second call uses negative cache — zero additional lookups.
    await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      filePaths: ["src/app.ts"],
      readFile,
    });

    expect(searched).toHaveLength(GITLAB_CODE_OWNERS_PATHS.length);
  });

  test("does NOT cache transient read errors and recovers cleanly on the next call", async () => {
    const resolver: CodeOwnersResolver = new CodeOwnersResolver({
      ttlMs: 60_000,
      maxEntries: 10,
    });
    const repo: CodeRepository = makeRepo();

    let shouldFail: boolean = true;
    const readFile: (filePath: string) => Promise<string | null> = async (
      filePath: string,
    ): Promise<string | null> => {
      if (shouldFail) {
        throw new Error("GitHub 503 Service Unavailable");
      }

      return filePath === ".github/CODEOWNERS" ? "* @alice" : null;
    };

    const failed: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      filePaths: ["src/a.ts"],
      readFile,
    });

    expect(failed.codeOwnersPath).toBeNull();
    expect(failed.owners).toEqual([]);
    expect(resolver.getCacheSize()).toBe(0);

    shouldFail = false;
    const recovered: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: repo,
      filePaths: ["src/a.ts"],
      readFile,
    });

    expect(recovered.codeOwnersPath).toBe(".github/CODEOWNERS");
    expect(recovered.reviewers).toEqual(["alice"]);
  });

  test("short-circuits with zero IO when filePaths is empty", async () => {
    const resolver: CodeOwnersResolver = new CodeOwnersResolver();
    const readFile: ReturnType<typeof jest.fn> = jest.fn();

    const result: ResolvedCodeOwners = await resolver.resolveForPaths({
      projectId: PROJECT_A,
      repository: makeRepo(),
      filePaths: [],
      readFile: readFile as never,
    });

    expect(result.owners).toEqual([]);
    expect(readFile).not.toHaveBeenCalled();
  });
});

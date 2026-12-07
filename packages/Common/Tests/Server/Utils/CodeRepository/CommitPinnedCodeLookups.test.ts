import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import CodeHostAccess, {
  CodeHostReader,
} from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import {
  CodeHostHttpError,
  CodeHostHttpErrorKind,
} from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostHttp";
import {
  CodeHostFileBlob,
  CodeHostFileContent,
  CodeHostTreePathsResult,
} from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostTypes";
import CodeHostWriters, {
  CodeHostWriterResult,
} from "../../../../Server/Utils/CodeRepository/CodeHost/CodeHostWriter";
import GitHubUtil from "../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubInstallationBinding from "../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import SourceLocator, {
  LocatableRepository,
  LocatableRepositoryWithTree,
  SourceFileContentResult,
  SourceLink,
} from "../../../../Server/Utils/CodeRepository/SourceLocator";
import {
  RepoResolution,
  RepositoryResolver,
  ResolvableRepository,
  createRepositoryResolver,
  normalizeCommitSha,
  resolveRepositoryForExceptionFix,
} from "../../../../Server/Utils/CodeRepository/StackTraceRepoResolver";
import { CodeHost } from "../../../../Types/CodeRepository/CodeHost";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import {
  CONNECTED_PROJECT_ID,
  ConnectedRepository,
  connectRepository,
  disconnectRepository,
} from "./CodeHost/ConnectedRepository";
import { FakeAnswer, FakeRoute } from "./CodeHost/FakeCodeHost";

/*
 * COMMIT-PINNED TELEMETRY-TO-CODE LOOKUPS (#13186).
 *
 * Ensures StackTraceRepoResolver, SourceLocator, CodeHostReader, CodeHostWriter,
 * GitHubUtil, GitLabApi, ForgejoApi, and AzureDevOpsApi read repository trees
 * and files at a deployed commitSha when supplied, record the actual ref read,
 * and fall back cleanly to mainBranchName on 404 / invalid SHA / shallow
 * failure — without ever masking 401/403 credential refusals.
 */

const DEPLOYED_SHA: string = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
const OTHER_SHA: string = "fedcba9876543210fedcba9876543210fedcba98";

function resolvableRepo(
  id: string,
  repositoryName: string,
  mainBranchName: string = "main",
): ResolvableRepository {
  return {
    id,
    name: repositoryName,
    repositoryName,
    organizationName: "acme",
    mainBranchName,
    gitHubAppInstallationId: null,
  };
}

function locatableRepo(
  name: string,
  overrides: Partial<LocatableRepository> = {},
): LocatableRepository {
  return {
    id: `id-${name}`,
    name: `acme/${name}`,
    organizationName: "acme",
    repositoryName: name,
    mainBranchName: "main",
    ...overrides,
  };
}

describe("CodeHost commitSha helpers and file web URLs", () => {
  test("normalizes valid 7..64 hex SHAs and rejects branches/invalid strings", () => {
    expect(
      CodeHost.normalizeCommitSha(`  ${DEPLOYED_SHA.toUpperCase()}  `),
    ).toBe(DEPLOYED_SHA);
    expect(CodeHost.normalizeCommitSha("AbCdEf1")).toBe("abcdef1");
    expect(CodeHost.normalizeCommitSha("a".repeat(64))).toBe("a".repeat(64));

    expect(CodeHost.normalizeCommitSha("abc123")).toBeNull();
    expect(CodeHost.normalizeCommitSha("a".repeat(65))).toBeNull();
    expect(CodeHost.normalizeCommitSha("main")).toBeNull();
    expect(CodeHost.normalizeCommitSha("../etc/passwd")).toBeNull();
    expect(CodeHost.normalizeCommitSha("deadbeef1234g")).toBeNull();
    expect(CodeHost.normalizeCommitSha("dead beef")).toBeNull();
    expect(CodeHost.normalizeCommitSha("")).toBeNull();
    expect(CodeHost.normalizeCommitSha(null)).toBeNull();
    expect(CodeHost.normalizeCommitSha(undefined)).toBeNull();

    expect(CodeHost.isCommitSha(DEPLOYED_SHA)).toBe(true);
    expect(CodeHost.isCommitSha("main")).toBe(false);
    expect(normalizeCommitSha(DEPLOYED_SHA.toUpperCase())).toBe(DEPLOYED_SHA);
    expect(normalizeCommitSha("refs/heads/main")).toBeNull();
  });

  test("builds commit-pinned file web URLs across GitHub, GitLab, Forgejo, Bitbucket, and Azure DevOps", () => {
    expect(
      CodeHost.getFileWebUrl({
        type: CodeRepositoryType.GitHub,
        webUrl: "https://github.com/acme/checkout",
        branchName: "main",
        commitSha: DEPLOYED_SHA,
        path: "src/billing/charge.ts",
        lineNumber: 42,
      }),
    ).toBe(
      `https://github.com/acme/checkout/blob/${DEPLOYED_SHA}/src/billing/charge.ts#L42`,
    );

    expect(
      CodeHost.getFileWebUrl({
        type: CodeRepositoryType.GitLab,
        webUrl: "https://gitlab.example.com/acme/checkout",
        branchName: "main",
        commitSha: DEPLOYED_SHA,
        path: "src/billing/charge.ts",
        lineNumber: 42,
      }),
    ).toBe(
      `https://gitlab.example.com/acme/checkout/-/blob/${DEPLOYED_SHA}/src/billing/charge.ts#L42`,
    );

    expect(
      CodeHost.getFileWebUrl({
        type: CodeRepositoryType.Forgejo,
        webUrl: "https://git.example.com/acme/checkout",
        branchName: "main",
        commitSha: DEPLOYED_SHA,
        path: "src/billing/charge.ts",
        lineNumber: 42,
      }),
    ).toBe(
      `https://git.example.com/acme/checkout/src/commit/${DEPLOYED_SHA}/src/billing/charge.ts#L42`,
    );

    expect(
      CodeHost.getFileWebUrl({
        type: CodeRepositoryType.Git,
        webUrl: "https://bitbucket.org/acme/checkout",
        branchName: "main",
        commitSha: DEPLOYED_SHA,
        path: "src/billing/charge.ts",
        lineNumber: 42,
      }),
    ).toBe(
      `https://bitbucket.org/acme/checkout/src/${DEPLOYED_SHA}/src/billing/charge.ts#lines-42`,
    );

    expect(
      CodeHost.getFileWebUrl({
        type: CodeRepositoryType.Git,
        webUrl: "https://dev.azure.com/acme/Shop/_git/checkout",
        branchName: "main",
        commitSha: DEPLOYED_SHA,
        path: "src/billing/charge.ts",
        lineNumber: 42,
      }),
    ).toBe(
      `https://dev.azure.com/acme/Shop/_git/checkout?path=%2Fsrc%2Fbilling%2Fcharge.ts&version=GC${DEPLOYED_SHA}&line=42`,
    );
  });

  test("falls back to branch web URL when commitSha is invalid", () => {
    expect(
      CodeHost.getFileWebUrl({
        type: CodeRepositoryType.Forgejo,
        webUrl: "https://git.example.com/acme/checkout",
        branchName: "main",
        commitSha: "not-a-sha/../../oops",
        path: "src/billing/charge.ts",
        lineNumber: 42,
      }),
    ).toBe(
      "https://git.example.com/acme/checkout/src/branch/main/src/billing/charge.ts#L42",
    );
  });
});

describe("StackTraceRepoResolver commit-pinned tree lookups", () => {
  const stackTrace: string = [
    "TypeError: Cannot read properties of undefined",
    "    at charge (/app/src/billing/legacy-charge.ts:42:5)",
  ].join("\n");

  test("resolves against deployed commitSha even after the file moved on main", async () => {
    const requestedRefs: Array<{ repoId: string; ref?: string | undefined }> =
      [];

    const resolution: RepoResolution | null =
      await resolveRepositoryForExceptionFix({
        stackTrace,
        serviceName: null,
        commitSha: DEPLOYED_SHA.toUpperCase(),
        repositories: [resolvableRepo("r1", "checkout")],
        getTreePaths: async (
          repo: ResolvableRepository,
          ref?: string,
        ): Promise<Array<string>> => {
          requestedRefs.push({ repoId: repo.id, ref });
          if (ref === DEPLOYED_SHA) {
            return ["src/billing/legacy-charge.ts", "src/server.ts"];
          }
          // File was renamed on main branch after deployment.
          return ["src/billing/charge-v2.ts", "src/server.ts"];
        },
      });

    expect(requestedRefs).toEqual([{ repoId: "r1", ref: DEPLOYED_SHA }]);
    expect(resolution).not.toBeNull();
    expect(resolution!.codeRepositoryId).toBe("r1");
    expect(resolution!.method).toBe("stack-trace");
    expect(resolution!.resolvedRef).toBe(DEPLOYED_SHA);
    expect(resolution!.isCommitPinned).toBe(true);
  });

  test("falls back automatically to mainBranchName when commitSha tree lookup fails (404/shallow)", async () => {
    const requestedRefs: Array<string | undefined> = [];

    const resolution: RepoResolution | null =
      await resolveRepositoryForExceptionFix({
        stackTrace,
        serviceName: null,
        commitSha: DEPLOYED_SHA,
        repositories: [resolvableRepo("r1", "checkout", "release")],
        getTreePaths: async (
          _repo: ResolvableRepository,
          ref?: string,
        ): Promise<Array<string>> => {
          requestedRefs.push(ref);
          if (ref === DEPLOYED_SHA) {
            throw new Error("404 Not Found: commit missing in shallow history");
          }
          return ["src/billing/legacy-charge.ts"];
        },
      });

    expect(requestedRefs).toEqual([DEPLOYED_SHA, "release"]);
    expect(resolution).not.toBeNull();
    expect(resolution!.codeRepositoryId).toBe("r1");
    expect(resolution!.resolvedRef).toBe("release");
    expect(resolution!.isCommitPinned).toBe(false);
  });

  test("ignores invalid commitSha without probing API with bad ref", async () => {
    const requestedRefs: Array<string | undefined> = [];

    const resolution: RepoResolution | null =
      await resolveRepositoryForExceptionFix({
        stackTrace,
        serviceName: null,
        commitSha: "not-a-valid-sha;rm -rf /",
        repositories: [resolvableRepo("r1", "checkout", "main")],
        getTreePaths: async (
          _repo: ResolvableRepository,
          ref?: string,
        ): Promise<Array<string>> => {
          requestedRefs.push(ref);
          return ["src/billing/legacy-charge.ts"];
        },
      });

    expect(requestedRefs).toEqual([undefined]);
    expect(resolution).not.toBeNull();
    expect(resolution!.resolvedRef).toBe("main");
    expect(resolution!.isCommitPinned).toBe(false);
  });

  test("handles partial pinning across multiple repositories accurately", async () => {
    const calls: Array<string> = [];

    const resolution: RepoResolution | null =
      await resolveRepositoryForExceptionFix({
        stackTrace,
        serviceName: null,
        commitSha: DEPLOYED_SHA,
        repositories: [
          resolvableRepo("r-other", "infra", "main"),
          resolvableRepo("r-checkout", "checkout", "main"),
        ],
        getTreePaths: async (
          repo: ResolvableRepository,
          ref?: string,
        ): Promise<Array<string>> => {
          calls.push(`${repo.id}@${ref}`);
          if (repo.id === "r-other") {
            if (ref === DEPLOYED_SHA) {
              throw new Error("404 commit not in infra repo");
            }
            return ["terraform/main.tf"];
          }
          return ["src/billing/legacy-charge.ts"];
        },
      });

    expect(calls.sort()).toEqual(
      [
        `r-other@${DEPLOYED_SHA}`,
        "r-other@main",
        `r-checkout@${DEPLOYED_SHA}`,
      ].sort(),
    );
    expect(resolution?.codeRepositoryId).toBe("r-checkout");
    expect(resolution?.resolvedRef).toBe(DEPLOYED_SHA);
    expect(resolution?.isCommitPinned).toBe(true);
  });

  test("createRepositoryResolver caches trees separately per ref without cross-contamination", async () => {
    const fetches: Array<string> = [];

    const resolver: RepositoryResolver = createRepositoryResolver({
      repositories: [resolvableRepo("r1", "checkout", "main")],
      getTreePaths: async (
        repo: ResolvableRepository,
        ref?: string,
      ): Promise<Array<string>> => {
        fetches.push(`${repo.id}@${ref}`);
        if (ref === DEPLOYED_SHA) {
          return ["src/billing/legacy-charge.ts"];
        }
        return ["src/billing/charge-v2.ts"];
      },
    });

    const atDeployed: RepoResolution | null = await resolver.resolve({
      stackTrace,
      serviceName: null,
      commitSha: DEPLOYED_SHA,
    });
    const atDeployedAgain: RepoResolution | null = await resolver.resolve({
      stackTrace,
      serviceName: null,
      commitSha: DEPLOYED_SHA,
    });
    const atMain: RepoResolution | null = await resolver.resolve({
      stackTrace:
        "Error: boom\n    at charge (/app/src/billing/charge-v2.ts:10:1)",
      serviceName: null,
    });

    expect(atDeployed?.isCommitPinned).toBe(true);
    expect(atDeployed?.resolvedRef).toBe(DEPLOYED_SHA);
    expect(atDeployedAgain?.isCommitPinned).toBe(true);
    expect(atMain?.isCommitPinned).toBeUndefined();
    expect(atMain?.resolvedRef).toBeUndefined();

    // Each (repo, ref) fetched once despite two calls at DEPLOYED_SHA.
    expect(fetches).toEqual([`r1@${DEPLOYED_SHA}`, "r1@undefined"]);
  });
});

describe("SourceLocator commit-pinned frame matching and file reads", () => {
  afterEach(() => {
    disconnectRepository();
  });

  test("matchFrames pins URL and records ref/isCommitPinned when commitSha succeeds", async () => {
    const checkout: LocatableRepository = locatableRepo("checkout");

    const links: Array<SourceLink> = await SourceLocator.matchFrames({
      frames: [{ fileName: "/app/src/orders/parse.ts", lineNumber: 88 }],
      repositories: [checkout],
      commitSha: DEPLOYED_SHA,
      getTreePaths: async (
        _repo: LocatableRepository,
        ref?: string,
      ): Promise<Array<string>> => {
        expect(ref).toBe(DEPLOYED_SHA);
        return ["src/orders/parse.ts"];
      },
    });

    expect(links).toEqual([
      {
        fileName: "/app/src/orders/parse.ts",
        lineNumber: 88,
        repositoryId: checkout.id,
        repositoryName: "acme/checkout",
        path: "src/orders/parse.ts",
        url: `https://github.com/acme/checkout/blob/${DEPLOYED_SHA}/src/orders/parse.ts#L88`,
        ref: DEPLOYED_SHA,
        isCommitPinned: true,
      },
    ]);
  });

  test("matchFrames falls back to mainBranchName on commitSha failure and records branch ref", async () => {
    const checkout: LocatableRepository = locatableRepo("checkout", {
      mainBranchName: "develop",
    });
    const refsTried: Array<string | undefined> = [];

    const links: Array<SourceLink> = await SourceLocator.matchFrames({
      frames: [{ fileName: "/app/src/orders/parse.ts", lineNumber: 12 }],
      repositories: [checkout],
      commitSha: DEPLOYED_SHA,
      getTreePaths: async (
        _repo: LocatableRepository,
        ref?: string,
      ): Promise<Array<string>> => {
        refsTried.push(ref);
        if (ref === DEPLOYED_SHA) {
          throw new Error("404 Not Found");
        }
        return ["src/orders/parse.ts"];
      },
    });

    expect(refsTried).toEqual([DEPLOYED_SHA, "develop"]);
    expect(links).toEqual([
      {
        fileName: "/app/src/orders/parse.ts",
        lineNumber: 12,
        repositoryId: checkout.id,
        repositoryName: "acme/checkout",
        path: "src/orders/parse.ts",
        url: "https://github.com/acme/checkout/blob/develop/src/orders/parse.ts#L12",
        ref: "develop",
        isCommitPinned: false,
      },
    ]);
  });

  test("matchFrames ignores invalid commitSha and uses mainBranchName", async () => {
    const checkout: LocatableRepository = locatableRepo("checkout");
    const refsTried: Array<string | undefined> = [];

    const links: Array<SourceLink> = await SourceLocator.matchFrames({
      frames: [{ fileName: "/app/src/orders/parse.ts", lineNumber: 5 }],
      repositories: [checkout],
      commitSha: "invalid-sha!",
      getTreePaths: async (
        _repo: LocatableRepository,
        ref?: string,
      ): Promise<Array<string>> => {
        refsTried.push(ref);
        return ["src/orders/parse.ts"];
      },
    });

    expect(refsTried).toEqual([undefined]);
    expect(links[0]?.ref).toBe("main");
    expect(links[0]?.isCommitPinned).toBe(false);
    expect(links[0]?.url).toBe(
      "https://github.com/acme/checkout/blob/main/src/orders/parse.ts#L5",
    );
  });

  test("SourceLocator.getFileContent reads at commitSha and falls back to mainBranchName on 404", async () => {
    const getFileContent: Mock<CodeHostReader["getFileContent"]> = jest
      .fn<CodeHostReader["getFileContent"]>()
      .mockResolvedValueOnce({
        content: "const deployedVersion = 1;",
        filePath: "src/orders/parse.ts",
        sizeInBytes: 26,
        totalLines: 1,
        htmlUrl: `https://gitlab.example.com/acme/checkout/-/blob/${DEPLOYED_SHA}/src/orders/parse.ts`,
        blobSha: "blob-1",
        ref: DEPLOYED_SHA,
        isCommitPinned: true,
      })
      .mockResolvedValueOnce({
        content: "const mainVersion = 2;",
        filePath: "src/orders/parse.ts",
        sizeInBytes: 22,
        totalLines: 1,
        htmlUrl:
          "https://gitlab.example.com/acme/checkout/-/blob/main/src/orders/parse.ts",
        blobSha: "blob-2",
        ref: "main",
        isCommitPinned: false,
      });

    jest.spyOn(CodeHostAccess, "getReader").mockResolvedValue({
      repositoryId: "c0de0000-0000-4000-8000-000000000009",
      type: CodeRepositoryType.GitLab,
      canReadCode: true,
      getTreePaths: jest.fn<CodeHostReader["getTreePaths"]>(),
      getFileContent,
      getFileWebUrl: jest.fn<CodeHostReader["getFileWebUrl"]>(),
    } as unknown as CodeHostReader);

    const repo: LocatableRepositoryWithTree = {
      ...locatableRepo("checkout", {
        id: "c0de0000-0000-4000-8000-000000000009",
        repositoryHostedAt: CodeRepositoryType.GitLab,
      }),
      projectId: CONNECTED_PROJECT_ID.toString(),
    };

    const pinned: SourceFileContentResult | null =
      await SourceLocator.getFileContent({
        repository: repo,
        filePath: "src/orders/parse.ts",
        commitSha: DEPLOYED_SHA,
      });

    expect(pinned).toMatchObject({
      content: "const deployedVersion = 1;",
      blobSha: "blob-1",
      ref: DEPLOYED_SHA,
      isCommitPinned: true,
    });

    const fallback: SourceFileContentResult | null =
      await SourceLocator.getFileContent({
        repository: repo,
        filePath: "src/orders/parse.ts",
        commitSha: OTHER_SHA,
      });

    expect(fallback).toMatchObject({
      content: "const mainVersion = 2;",
      blobSha: "blob-2",
      ref: "main",
      isCommitPinned: false,
    });
  });
});

describe("CodeHostReader commit-pinned reads across GitLab, Forgejo, Azure DevOps, and GitHub", () => {
  afterEach(() => {
    disconnectRepository();
  });

  test("GitLab reader pins tree & file reads to commitSha and falls back to main on 404", async () => {
    const routes: Array<FakeRoute> = [
      {
        method: "GET",
        path: "/projects/4217/repository/tree",
        answer: (_req: unknown, url: URL): FakeAnswer => {
          const ref: string | null = url.searchParams.get("ref");
          if (ref === DEPLOYED_SHA) {
            return {
              json: [{ path: "src/pinned.ts", type: "blob" }],
            };
          }
          if (ref === OTHER_SHA) {
            return { status: 404, json: { message: "404 Tree Not Found" } };
          }
          return {
            json: [{ path: "src/main-branch.ts", type: "blob" }],
          };
        },
      },
      {
        method: "GET",
        path: /^\/projects\/4217\/repository\/files\//,
        answer: (_req: unknown, url: URL): FakeAnswer => {
          const ref: string | null = url.searchParams.get("ref");
          if (ref === DEPLOYED_SHA) {
            return {
              json: {
                content: Buffer.from("pinned-content").toString("base64"),
                blob_id: "b1",
              },
            };
          }
          if (ref === OTHER_SHA) {
            return { status: 404, json: { message: "404 Commit Not Found" } };
          }
          return {
            json: {
              content: Buffer.from("main-content").toString("base64"),
              blob_id: "b2",
            },
          };
        },
      },
    ];

    const connected: ConnectedRepository = connectRepository({
      provider: CodeRepositoryType.GitLab,
      routes,
    });

    const reader: CodeHostReader | null =
      await CodeHostAccess.getReaderForRepository(connected.repository);

    expect(reader).not.toBeNull();

    const pinnedTree: CodeHostTreePathsResult = await reader!
      .getTreePathsWithRef!({ commitSha: DEPLOYED_SHA });
    expect(pinnedTree).toEqual({
      paths: ["src/pinned.ts"],
      ref: DEPLOYED_SHA,
      isCommitPinned: true,
    });

    const fallbackTree: CodeHostTreePathsResult = await reader!
      .getTreePathsWithRef!({ commitSha: OTHER_SHA });
    expect(fallbackTree).toEqual({
      paths: ["src/main-branch.ts"],
      ref: "main",
      isCommitPinned: false,
    });

    const pinnedFile: CodeHostFileContent | null = await reader!.getFileContent(
      {
        filePath: "src/pinned.ts",
        commitSha: DEPLOYED_SHA,
      },
    );
    expect(pinnedFile).toMatchObject({
      content: "pinned-content",
      blobSha: "b1",
      ref: DEPLOYED_SHA,
      isCommitPinned: true,
    });

    const fallbackFile: CodeHostFileContent | null =
      await reader!.getFileContent({
        filePath: "src/main-branch.ts",
        commitSha: OTHER_SHA,
      });
    expect(fallbackFile).toMatchObject({
      content: "main-content",
      blobSha: "b2",
      ref: "main",
      isCommitPinned: false,
    });
  });

  test("Forgejo reader pins tree & file reads to commitSha and falls back to main on 404", async () => {
    const routes: Array<FakeRoute> = [
      {
        method: "GET",
        path: new RegExp(`/repos/acme/checkout/git/trees/${DEPLOYED_SHA}$`),
        answer: (): FakeAnswer => {
          return {
            json: {
              tree: [{ path: "src/forgejo-pinned.ts", type: "blob" }],
            },
          };
        },
      },
      {
        method: "GET",
        path: new RegExp(`/repos/acme/checkout/git/trees/${OTHER_SHA}$`),
        answer: (): FakeAnswer => {
          return { status: 404, json: { message: "Not Found" } };
        },
      },
      {
        method: "GET",
        path: "/repos/acme/checkout/git/trees/main",
        answer: (): FakeAnswer => {
          return {
            json: {
              tree: [{ path: "src/forgejo-main.ts", type: "blob" }],
            },
          };
        },
      },
      {
        method: "GET",
        path: "/repos/acme/checkout/contents/src/app.ts",
        answer: (_req: unknown, url: URL): FakeAnswer => {
          const ref: string | null = url.searchParams.get("ref");
          if (ref === OTHER_SHA) {
            return { status: 404, json: { message: "Not Found" } };
          }
          return {
            json: {
              type: "file",
              content: Buffer.from(`ref=${ref}`).toString("base64"),
              sha: `sha-${ref}`,
            },
          };
        },
      },
    ];

    const connected: ConnectedRepository = connectRepository({
      provider: CodeRepositoryType.Forgejo,
      routes,
    });

    const reader: CodeHostReader | null =
      await CodeHostAccess.getReaderForRepository(connected.repository);

    expect(reader).not.toBeNull();

    const pinnedTree: CodeHostTreePathsResult = await reader!
      .getTreePathsWithRef!({ commitSha: DEPLOYED_SHA });
    expect(pinnedTree).toEqual({
      paths: ["src/forgejo-pinned.ts"],
      ref: DEPLOYED_SHA,
      isCommitPinned: true,
    });

    const fallbackTree: CodeHostTreePathsResult = await reader!
      .getTreePathsWithRef!({ commitSha: OTHER_SHA });
    expect(fallbackTree).toEqual({
      paths: ["src/forgejo-main.ts"],
      ref: "main",
      isCommitPinned: false,
    });

    const fallbackFile: CodeHostFileContent | null =
      await reader!.getFileContent({
        filePath: "src/app.ts",
        commitSha: OTHER_SHA,
      });
    expect(fallbackFile).toMatchObject({
      content: "ref=main",
      blobSha: "sha-main",
      ref: "main",
      isCommitPinned: false,
    });
  });

  test("Azure DevOps reader sends versionType=commit for commitSha and falls back to branch on 404 without masking 401", async () => {
    const routes: Array<FakeRoute> = [
      {
        method: "GET",
        path: "/items",
        answer: (_req: unknown, url: URL): FakeAnswer => {
          const versionType: string | null = url.searchParams.get(
            "versionDescriptor.versionType",
          );
          const version: string | null = url.searchParams.get(
            "versionDescriptor.version",
          );
          const itemPath: string | null = url.searchParams.get("path");

          if (version === OTHER_SHA) {
            return { status: 404, json: { message: "Commit does not exist" } };
          }

          if (itemPath && itemPath !== "/") {
            return {
              json: {
                path: itemPath,
                gitObjectType: "blob",
                content: `ado:${versionType}:${version}`,
                contentMetadata: { isBinary: false },
              },
            };
          }

          return {
            json: {
              value: [
                {
                  path: `/src/${versionType}-${version}.ts`,
                  gitObjectType: "blob",
                },
              ],
            },
          };
        },
      },
    ];

    const connected: ConnectedRepository = connectRepository({
      provider: CodeRepositoryType.Git,
      routes,
    });

    const reader: CodeHostReader | null =
      await CodeHostAccess.getReaderForRepository(connected.repository);

    expect(reader).not.toBeNull();

    const pinnedTree: CodeHostTreePathsResult = await reader!
      .getTreePathsWithRef!({ commitSha: DEPLOYED_SHA });
    expect(pinnedTree).toEqual({
      paths: [`src/commit-${DEPLOYED_SHA}.ts`],
      ref: DEPLOYED_SHA,
      isCommitPinned: true,
    });

    const fallbackTree: CodeHostTreePathsResult = await reader!
      .getTreePathsWithRef!({ commitSha: OTHER_SHA });
    expect(fallbackTree).toEqual({
      paths: ["src/branch-main.ts"],
      ref: "main",
      isCommitPinned: false,
    });

    const pinnedFile: CodeHostFileContent | null = await reader!.getFileContent(
      {
        filePath: "src/app.ts",
        commitSha: DEPLOYED_SHA,
      },
    );
    expect(pinnedFile).toMatchObject({
      content: `ado:commit:${DEPLOYED_SHA}`,
      htmlUrl: `https://dev.azure.com/acme/Shop/_git/checkout?path=%2Fsrc%2Fapp.ts&version=GC${DEPLOYED_SHA}`,
      ref: DEPLOYED_SHA,
      isCommitPinned: true,
    });
  });

  test("does NOT mask 401/403 credential refusals as commit fallback", async () => {
    const routes: Array<FakeRoute> = [
      {
        method: "GET",
        path: "/projects/4217/repository/tree",
        answer: (): FakeAnswer => {
          return { status: 401, json: { message: "401 Unauthorized" } };
        },
      },
    ];

    const connected: ConnectedRepository = connectRepository({
      provider: CodeRepositoryType.GitLab,
      routes,
    });

    const reader: CodeHostReader | null =
      await CodeHostAccess.getReaderForRepository(connected.repository);

    await expect(
      reader!.getTreePathsWithRef!({ commitSha: DEPLOYED_SHA }),
    ).rejects.toBeInstanceOf(CodeHostHttpError);

    expect(
      CodeHostAccess.isCommitRefFallbackError(
        new CodeHostHttpError({
          kind: CodeHostHttpErrorKind.Unauthorized,
          statusCode: 401,
          message: "Unauthorized",
        }),
      ),
    ).toBe(false);
    expect(
      CodeHostAccess.isCommitRefFallbackError(
        new CodeHostHttpError({
          kind: CodeHostHttpErrorKind.Forbidden,
          statusCode: 403,
          message: "Forbidden",
        }),
      ),
    ).toBe(false);
    expect(
      CodeHostAccess.isCommitRefFallbackError(
        new CodeHostHttpError({
          kind: CodeHostHttpErrorKind.NotFound,
          statusCode: 404,
          message: "Not Found",
        }),
      ),
    ).toBe(true);
  });

  test("GitHubUtil.isCommitRefFallbackError allows 404/422 fallback and preserves 401/403 refusal", () => {
    expect(
      GitHubUtil.isCommitRefFallbackError(
        new HTTPErrorResponse(404, { message: "Not Found" }, {}),
      ),
    ).toBe(true);
    expect(
      GitHubUtil.isCommitRefFallbackError(
        new HTTPErrorResponse(422, { message: "Unprocessable" }, {}),
      ),
    ).toBe(true);
    expect(
      GitHubUtil.isCommitRefFallbackError(
        new HTTPErrorResponse(401, { message: "Unauthorized" }, {}),
      ),
    ).toBe(false);
    expect(
      GitHubUtil.isCommitRefFallbackError(
        new HTTPErrorResponse(403, { message: "Forbidden" }, {}),
      ),
    ).toBe(false);
  });

  test("CodeHostWriters.open forwards optional commitSha to GitHubUtil.getFileBlobShas", async () => {
    jest
      .spyOn(GitHubInstallationBinding, "getBoundInstallationId")
      .mockResolvedValue("1234");
    const spy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(GitHubUtil, "getFileBlobShas")
      .mockResolvedValue([{ filePath: "src/charge.ts", blobSha: "blob-abc" }]);

    const repository: CodeRepository = new CodeRepository();
    repository._id = "c0de0000-0000-4000-8000-000000000010";
    repository.projectId = CONNECTED_PROJECT_ID;
    repository.repositoryHostedAt = CodeRepositoryType.GitHub;
    repository.gitHubAppInstallationId = "1234";
    repository.organizationName = "acme";
    repository.repositoryName = "checkout";
    repository.mainBranchName = "main";

    const opened: CodeHostWriterResult = await CodeHostWriters.open(repository);
    expect(opened.writer).not.toBeNull();

    const blobs: Array<CodeHostFileBlob> = await opened.writer!.getFileBlobShas(
      {
        branchName: "main",
        filePaths: ["src/charge.ts"],
        commitSha: DEPLOYED_SHA,
      },
    );

    expect(blobs).toEqual([{ filePath: "src/charge.ts", blobSha: "blob-abc" }]);
    expect(spy).toHaveBeenCalledWith({
      installationId: "1234",
      organizationName: "acme",
      repositoryName: "checkout",
      branchName: "main",
      commitSha: DEPLOYED_SHA,
      filePaths: ["src/charge.ts"],
    });
  });
});

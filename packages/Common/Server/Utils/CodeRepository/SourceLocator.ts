import CodeRepositoryService from "../../Services/CodeRepositoryService";
import CodeTaskAccess from "../AI/CodeTask/CodeTaskAccess";
import CaptureSpan from "../Telemetry/CaptureSpan";
import logger from "../Logger";
import GitHubUtil from "./GitHub/GitHub";
import CodeHostAccess, {
  CODE_HOST_REPOSITORY_SELECT,
  CodeHostConnectionState,
  CodeHostConnectionSummary,
  CodeHostReader,
} from "./CodeHost/CodeHostAccess";
import { CodeHostHttpError } from "./CodeHost/CodeHostHttp";
import CodeHostText from "./CodeHost/CodeHostText";
import { CodeHostFileContent } from "./CodeHost/CodeHostTypes";
import {
  matchPathInTree,
  normalizeCandidatePath,
} from "./StackTraceRepoResolver";
import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import { CodeHost } from "../../../Types/CodeRepository/CodeHost";
import { isCodeReadableRepository } from "../../../Types/CodeRepository/CodeReadableRepository";
import QueryHelper from "../../Types/Database/QueryHelper";
import ObjectID from "../../../Types/ObjectID";

/*
 * WHERE A RUNNING FUNCTION'S FILE LIVES IN THE PROJECT'S CODE.
 *
 * A profile frame names a file as the running process saw it - an absolute
 * path in a container ("/app/src/orders/parser.ts"), a path under a build
 * directory, a Windows path. The project's repositories name it relative to
 * their root ("src/orders/parser.ts"). This finds, for each frame, the
 * repository and path that hold it, and a link to the line on its host
 * (GitHub, GitLab, Forgejo, Gitea or Azure DevOps):
 *
 *   - only repositories the person may read, that OneUptime reaches and
 *     whose files it reads (CodeHostAccess): through the GitHub App, its
 *     installation still bound to this project - a tree is read with the
 *     App's token, so an unbound row would read another tenant's code - or
 *     through the repository's connection, whose token was not refused. A
 *     Git repository's files are read on Azure DevOps only, so a Git
 *     repository anywhere else gets no link;
 *   - the frame's path is normalized the way stack-trace resolution does it
 *     (container prefixes off; a library's file, under node_modules or
 *     site-packages, is nobody's own code and gets no link), then matched by
 *     its longest suffix in each tree;
 *   - a match is used when it is strong (two or more path segments), or
 *     when it is the file name alone but that name is found once, in one
 *     repository only. Two repositories that match a frame equally well
 *     leave it without a link: a link that might be the wrong file is worse
 *     than none.
 *
 * The trees are cached (GitHubUtil.getRepositoryTreePaths, CodeHostAccess),
 * so a page that asks for the same repositories again calls no host.
 */

export interface SourceFrame {
  fileName: string;
  lineNumber?: number | undefined;
}

export interface SourceLink {
  // The frame as it was asked for.
  fileName: string;
  lineNumber: number;
  repositoryId: string;
  repositoryName: string;
  // The file's path in the repository.
  path: string;
  // The file (and line) on its host, on the resolved ref (commitSha or main branch).
  url: string;
  // Set when a commitSha-pinned lookup was requested: the ref actually read.
  ref?: string | undefined;
  // True when the tree was read at the requested commitSha rather than mainBranchName.
  isCommitPinned?: boolean | undefined;
}

export interface SourceFileContentResult extends CodeHostFileContent {
  // The git ref actually read (validated commitSha or fallback mainBranchName).
  ref: string;
  // True when read from the requested commitSha rather than fallback mainBranchName.
  isCommitPinned: boolean;
}

export interface LocatableRepository {
  id: string;
  name: string;
  organizationName: string;
  repositoryName: string;
  mainBranchName: string;
  repositoryUrl?: string | undefined;
  // Where it is hosted (CodeRepositoryType); absent is GitHub.
  repositoryHostedAt?: string | undefined;
}

// A repository whose tree OneUptime reads for the person, and how.
export type LocatableRepositoryWithTree = LocatableRepository & {
  // GitHub: the installation bound to the project, the tree is read with.
  gitHubAppInstallationId?: string | undefined;
  // Any other host: the project, its reader is found in.
  projectId?: string | undefined;
};

// The most repositories whose trees one request reads.
export const MAX_REPOSITORIES_PROBED: number = 10;

/*
 * How many of the person's repositories are read at a time while looking
 * for those whose trees can be probed.
 */
export const LOCATABLE_READ_PAGE_SIZE: number = 500;

// The most frames one request locates.
export const MAX_FRAMES_LOCATED: number = 50;

export default class SourceLocator {
  /*
   * Each frame's file in the repositories, given their trees: pure apart
   * from the injected tree read, so it is tested on fixtures. When a
   * deployed `commitSha` is supplied, each repository's tree is fetched at
   * that commit first and automatically falls back to `mainBranchName` if
   * the commit is invalid or unavailable, recording which ref was actually
   * read on every returned SourceLink.
   */
  public static async matchFrames(data: {
    frames: Array<SourceFrame>;
    repositories: Array<LocatableRepository>;
    getTreePaths: (
      repository: LocatableRepository,
      ref?: string,
    ) => Promise<Array<string>>;
    commitSha?: string | null | undefined;
  }): Promise<Array<SourceLink>> {
    const frames: Array<SourceFrame> = data.frames.slice(0, MAX_FRAMES_LOCATED);

    const candidates: Array<{ frame: SourceFrame; path: string }> = [];

    for (const frame of frames) {
      const path: string | null = normalizeCandidatePath(frame.fileName || "");

      if (path) {
        candidates.push({ frame, path });
      }
    }

    if (candidates.length === 0 || data.repositories.length === 0) {
      return [];
    }

    const hasCommitRequest: boolean = data.commitSha !== undefined;
    const validatedSha: string | null = CodeHostText.normalizeCommitSha(
      data.commitSha,
    );

    const trees: Array<{
      repository: LocatableRepository;
      treePaths: Array<string>;
      ref: string;
      isCommitPinned: boolean;
    }> = [];

    for (const repository of data.repositories.slice(
      0,
      MAX_REPOSITORIES_PROBED,
    )) {
      const fallbackBranch: string = repository.mainBranchName || "main";

      if (validatedSha) {
        try {
          trees.push({
            repository,
            treePaths: await data.getTreePaths(repository, validatedSha),
            ref: validatedSha,
            isCommitPinned: true,
          });
          continue;
        } catch (error) {
          logger.debug(error);

          if (
            error instanceof CodeHostHttpError &&
            error.isCredentialRefusal()
          ) {
            continue;
          }

          try {
            trees.push({
              repository,
              treePaths: await data.getTreePaths(repository, fallbackBranch),
              ref: fallbackBranch,
              isCommitPinned: false,
            });
          } catch (fallbackError) {
            logger.debug(fallbackError);
          }

          continue;
        }
      }

      try {
        trees.push({
          repository,
          treePaths: await data.getTreePaths(repository),
          ref: fallbackBranch,
          isCommitPinned: false,
        });
      } catch (error) {
        // A repository whose tree cannot be read is skipped; the rest still count.
        logger.debug(error);
      }
    }

    const links: Array<SourceLink> = [];

    for (const candidate of candidates) {
      const matches: Array<{
        repository: LocatableRepository;
        treePath: string;
        segments: number;
        isStrong: boolean;
        isUniqueBasename: boolean;
        ref: string;
        isCommitPinned: boolean;
      }> = [];

      for (const tree of trees) {
        const match: ReturnType<typeof matchPathInTree> = matchPathInTree(
          candidate.path,
          tree.treePaths,
        );

        if (!match || match.matchedTreePaths.length !== 1) {
          continue;
        }

        matches.push({
          repository: tree.repository,
          treePath: match.matchedTreePaths[0]!,
          segments: match.matchedSegmentCount,
          isStrong: match.isStrongMatch,
          isUniqueBasename: match.isUniqueBasename,
          ref: tree.ref,
          isCommitPinned: tree.isCommitPinned,
        });
      }

      const best: number = Math.max(
        0,
        ...matches.map((match: { segments: number }): number => {
          return match.segments;
        }),
      );
      const bestMatches: Array<(typeof matches)[number]> = matches.filter(
        (match: { segments: number }): boolean => {
          return match.segments === best;
        },
      );

      // Two repositories as likely as each other: no link.
      if (bestMatches.length !== 1) {
        continue;
      }

      const winner: (typeof matches)[number] = bestMatches[0]!;

      if (
        !winner.isStrong &&
        !(winner.isUniqueBasename && matches.length === 1)
      ) {
        continue;
      }

      const lineNumber: number = Math.max(
        0,
        Math.floor(Number(candidate.frame.lineNumber) || 0),
      );

      links.push({
        fileName: candidate.frame.fileName,
        lineNumber,
        repositoryId: winner.repository.id,
        repositoryName: winner.repository.name,
        path: winner.treePath,
        url: SourceLocator.getFileUrl(
          winner.repository,
          winner.treePath,
          lineNumber,
          winner.isCommitPinned ? winner.ref : undefined,
        ),
        ...(hasCommitRequest
          ? {
              ref: winner.ref,
              isCommitPinned: winner.isCommitPinned,
            }
          : {}),
      });
    }

    return links;
  }

  /*
   * The file on its host, on the pinned commitSha (when valid) or the
   * repository's main branch, at its line: GitHub's, GitLab's, Forgejo's,
   * Gitea's or Azure DevOps' page for it.
   */
  public static getFileUrl(
    repository: LocatableRepository,
    path: string,
    lineNumber: number,
    commitSha?: string | null | undefined,
  ): string {
    const validatedSha: string | null =
      CodeHostText.normalizeCommitSha(commitSha);
    const type: CodeRepositoryType = CodeHost.readType(
      repository.repositoryHostedAt,
    );

    if (type !== CodeRepositoryType.GitHub) {
      return (
        CodeHost.getFileWebUrl({
          type,
          webUrl: repository.repositoryUrl,
          branchName: repository.mainBranchName || "main",
          ...(validatedSha ? { commitSha: validatedSha } : {}),
          path,
          lineNumber,
        }) || ""
      );
    }

    let base: string =
      repository.repositoryUrl ||
      `https://github.com/${encodeURIComponent(repository.organizationName)}/${encodeURIComponent(repository.repositoryName)}`;

    while (base.endsWith("/")) {
      base = base.substring(0, base.length - 1);
    }

    const encodedPath: string = path
      .split("/")
      .map((segment: string): string => {
        return encodeURIComponent(segment);
      })
      .join("/");

    const ref: string = encodeURIComponent(
      validatedSha || repository.mainBranchName || "main",
    );

    return `${base}/blob/${ref}/${encodedPath}${lineNumber > 0 ? `#L${lineNumber}` : ""}`;
  }

  /*
   * The repositories a person may read whose files OneUptime reads in this
   * project (CodeHostAccess): the only ones whose trees are read for them,
   * and the ones Fix with AI offers on a finding - by name, every one of
   * them, however many the project has (#10764). This read the first 500
   * repositories by name and looked among those only, so a repository past
   * them was never offered, a fix asked in it was refused as not available,
   * and a project whose reachable repositories were all past them got no
   * link at all. Read a page of the person's repositories at a time; with
   * `limit`, only until that many are found - a request probes at most
   * MAX_REPOSITORIES_PROBED trees, and a readiness check needs one.
   */
  @CaptureSpan()
  public static async getLocatableRepositories(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    limit?: number | undefined;
  }): Promise<Array<LocatableRepositoryWithTree>> {
    const locatable: Array<LocatableRepositoryWithTree> = [];

    for (let skip: number = 0; ; skip += LOCATABLE_READ_PAGE_SIZE) {
      const readable: Array<CodeRepository> =
        await CodeTaskAccess.readReadableRepositoriesPage({
          props: data.props,
          projectId: data.projectId,
          skip,
          limit: LOCATABLE_READ_PAGE_SIZE,
        });

      locatable.push(
        ...(await SourceLocator.getLocatableAmong({
          projectId: data.projectId,
          readable,
        })),
      );

      if (
        (data.limit !== undefined && locatable.length >= data.limit) ||
        readable.length < LOCATABLE_READ_PAGE_SIZE
      ) {
        break;
      }
    }

    return data.limit !== undefined
      ? locatable.slice(0, Math.max(0, data.limit))
      : locatable;
  }

  // Of some repositories the person may read, those whose files OneUptime reads, by name.
  private static async getLocatableAmong(data: {
    projectId: ObjectID;
    readable: Array<CodeRepository>;
  }): Promise<Array<LocatableRepositoryWithTree>> {
    const readable: Array<CodeRepository> = data.readable;

    if (readable.length === 0) {
      return [];
    }

    const readableIds: Array<ObjectID> = readable.map(
      (repository: CodeRepository): ObjectID => {
        return repository.id!;
      },
    );

    const summaries: Map<string, CodeHostConnectionSummary> =
      await CodeHostAccess.getConnectionSummaries({
        projectId: data.projectId,
        repositoryIds: readableIds,
      });

    // The installation id is not every reader's to see: it is read as root.
    const rows: Array<CodeRepository> = await CodeRepositoryService.findBy({
      query: {
        _id: QueryHelper.any(readableIds),
        projectId: data.projectId,
      },
      select: { ...CODE_HOST_REPOSITORY_SELECT, name: true },
      limit: readable.length,
      skip: 0,
      props: { isRoot: true },
    });

    // In the person's order, by name.
    const place: Map<string, number> = new Map<string, number>(
      readableIds.map((id: ObjectID, index: number): [string, number] => {
        return [id.toString().toLowerCase(), index];
      }),
    );
    const placeOf: (repository: CodeRepository) => number = (
      repository: CodeRepository,
    ): number => {
      return place.get(repository.id?.toString().toLowerCase() || "") ?? 0;
    };

    return [...rows]
      .sort((left: CodeRepository, right: CodeRepository): number => {
        return placeOf(left) - placeOf(right);
      })
      .filter((repository: CodeRepository): boolean => {
        const summary: CodeHostConnectionSummary | undefined = repository.id
          ? summaries.get(repository.id.toString())
          : undefined;

        /*
         * The one rule of whose code OneUptime reads
         * (CodeReadableRepository): the one Fix with AI's pickers search by,
         * so they offer exactly what is found here (#11076). It had a copy
         * of its own.
         */
        return Boolean(
          repository.id &&
            summary &&
            isCodeReadableRepository({
              organizationName: repository.organizationName,
              repositoryName: repository.repositoryName,
              repositoryUrl: repository.repositoryUrl,
              provider: summary.provider,
              isConnected: summary.state === CodeHostConnectionState.Connected,
              isReachableFromServer: summary.isReachableFromServer,
            }),
        );
      })
      .map((repository: CodeRepository): LocatableRepositoryWithTree => {
        const type: CodeRepositoryType = CodeHost.readType(
          repository.repositoryHostedAt,
        );

        const locatable: LocatableRepositoryWithTree = {
          id: repository.id!.toString(),
          name: repository.name || repository.repositoryName || "",
          organizationName: repository.organizationName || "",
          repositoryName: repository.repositoryName || "",
          mainBranchName: repository.mainBranchName || "main",
          repositoryHostedAt: type,
        };

        if (type === CodeRepositoryType.GitHub) {
          locatable.gitHubAppInstallationId =
            repository.gitHubAppInstallationId || "";
        } else {
          locatable.projectId = data.projectId.toString();
        }

        if (repository.repositoryUrl) {
          locatable.repositoryUrl = repository.repositoryUrl.toString();
        }

        return locatable;
      });
  }

  /*
   * A locatable repository's tree: GitHub's through the installation, any
   * other host's through its reader (both cached). When `ref` is a commit SHA
   * distinct from `mainBranchName`, reads that commit without silent fallback
   * so `matchFrames` can track whether the lookup was pinned or fell back.
   */
  public static async getTreePaths(
    repository: LocatableRepositoryWithTree,
    ref?: string | undefined,
  ): Promise<Array<string>> {
    const fallbackBranch: string = repository.mainBranchName || "main";
    const commitSha: string | null =
      ref && ref !== fallbackBranch
        ? CodeHostText.normalizeCommitSha(ref)
        : null;

    if (
      CodeHost.readType(repository.repositoryHostedAt) ===
      CodeRepositoryType.GitHub
    ) {
      return await GitHubUtil.getRepositoryTreePaths({
        installationId: repository.gitHubAppInstallationId || "",
        organizationName: repository.organizationName,
        repositoryName: repository.repositoryName,
        branchName: ref && !commitSha ? ref : fallbackBranch,
        ...(commitSha ? { commitSha, fallbackToBranch: false } : {}),
      });
    }

    const reader: CodeHostReader | null = repository.projectId
      ? await CodeHostAccess.getReader({
          projectId: new ObjectID(repository.projectId),
          repositoryId: new ObjectID(repository.id),
        })
      : null;

    if (!reader || !reader.canReadCode) {
      return [];
    }

    if (commitSha) {
      return await reader.getTreePaths(fallbackBranch, {
        commitSha,
        fallbackToBranch: false,
      });
    }

    return await reader.getTreePaths(ref || fallbackBranch);
  }

  /*
   * Reads one file of a locatable repository at a deployed `commitSha` when
   * provided and valid, falling back cleanly to `mainBranchName` if the
   * commit/file is unavailable, and recording which ref was actually read.
   */
  public static async getFileContent(data: {
    repository: LocatableRepositoryWithTree;
    filePath: string;
    commitSha?: string | null | undefined;
  }): Promise<SourceFileContentResult | null> {
    const fallbackBranch: string = data.repository.mainBranchName || "main";
    const validatedSha: string | null = CodeHostText.normalizeCommitSha(
      data.commitSha,
    );

    if (
      CodeHost.readType(data.repository.repositoryHostedAt) ===
      CodeRepositoryType.GitHub
    ) {
      const file: CodeHostFileContent | null = await GitHubUtil.getFileContent({
        installationId: data.repository.gitHubAppInstallationId || "",
        organizationName: data.repository.organizationName,
        repositoryName: data.repository.repositoryName,
        branchName: fallbackBranch,
        filePath: data.filePath,
        ...(data.commitSha !== undefined
          ? { commitSha: validatedSha || "", fallbackToBranch: true }
          : {}),
      });

      if (!file) {
        return null;
      }

      return {
        ...file,
        ref: file.ref || fallbackBranch,
        isCommitPinned: Boolean(file.isCommitPinned),
      };
    }

    const reader: CodeHostReader | null = data.repository.projectId
      ? await CodeHostAccess.getReader({
          projectId: new ObjectID(data.repository.projectId),
          repositoryId: new ObjectID(data.repository.id),
        })
      : null;

    if (!reader || !reader.canReadCode) {
      return null;
    }

    const file: CodeHostFileContent | null = await reader.getFileContent({
      filePath: data.filePath,
      branchName: fallbackBranch,
      ...(data.commitSha !== undefined
        ? { commitSha: validatedSha || "", fallbackToBranch: true }
        : {}),
    });

    if (!file) {
      return null;
    }

    return {
      ...file,
      ref: file.ref || fallbackBranch,
      isCommitPinned: Boolean(file.isCommitPinned),
    };
  }

  /*
   * Each frame's file in the repositories the person may read, with a link
   * to its line. Nothing when no repository is connected.
   */
  @CaptureSpan()
  public static async locate(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    frames: Array<SourceFrame>;
    commitSha?: string | null | undefined;
  }): Promise<Array<SourceLink>> {
    // As many as matchFrames probes.
    const repositories: Array<LocatableRepositoryWithTree> =
      await SourceLocator.getLocatableRepositories({
        projectId: data.projectId,
        props: data.props,
        limit: MAX_REPOSITORIES_PROBED,
      });

    return await SourceLocator.matchFrames({
      frames: data.frames,
      repositories,
      ...(data.commitSha !== undefined ? { commitSha: data.commitSha } : {}),
      getTreePaths: (
        repository: LocatableRepository,
        ref?: string,
      ): Promise<Array<string>> => {
        return SourceLocator.getTreePaths(
          repository as LocatableRepositoryWithTree,
          ref,
        );
      },
    });
  }
}

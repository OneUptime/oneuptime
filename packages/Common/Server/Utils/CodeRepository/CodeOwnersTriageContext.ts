import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import AIInsightEvidence, {
  CodeOwnersInsightEvidence,
} from "../../../Types/AI/AIInsightEvidence";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  CodeRepositoryAllowance,
  allowsAnyCodeRepository,
  keepAllowedCodeRepositories,
} from "../../../Types/CodeRepository/CodeRepositoryAllowance";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import { ExceptionExplanationCodeOwners } from "../../../Types/Telemetry/ExceptionAIExplanation";
import CodeRepositoryService, {
  Service as CodeRepositoryServiceClass,
} from "../../Services/CodeRepositoryService";
import TelemetryExceptionService from "../../Services/TelemetryExceptionService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import CodeOwnersResolver, {
  MatchedFileCodeOwners,
  ResolvedCodeOwners,
  normalizeCodeOwnersFilePath,
} from "./CodeOwnersResolver";
import {
  RepoResolution,
  ResolvableRepository,
  extractCandidatePathsFromStackTrace,
  normalizeCandidatePath,
  resolveRepositoryForExceptionFix,
} from "./StackTraceRepoResolver";

/*
 * CODEOWNERS ROUTING CONTEXT FOR EXCEPTIONS & AI INSIGHTS (#13184).
 *
 * Bridges TelemetryException stack traces and AIInsight code evidence to
 * connected repositories' CODEOWNERS files so AI triage, exception
 * explanations, and downstream notifications know the exact owning teams and
 * handles for the broken or slow code files.
 *
 * Security & privacy invariants:
 *   - Repositories are ALWAYS queried under the caller's or read-audience's
 *     DatabaseCommonInteractionProps (never `isRoot: true`) and filtered by
 *     `codeRepositoryAllowance`, so a restricted user or audience never sees
 *     owners from a repository they may not read.
 *   - Reachability and GitHub installation binding are verified through
 *     `CodeRepositoryService.getResolvableRepositories`.
 *   - Every read is best-effort and never throws — missing repositories,
 *     missing CODEOWNERS files, or transient host failures cleanly degrade to
 *     `null`.
 */

export const MAX_TRIAGE_CANDIDATE_PATHS: number = 10;
export const MAX_TRIAGE_CONTEXT_FILES: number = 10;
export const MAX_TRIAGE_CONTEXT_HANDLES: number = 15;

export interface CodeOwnersTriageRouting {
  codeRepositoryId: string;
  repositoryFullName: string;
  codeOwnersPath: string;
  owners: Array<string>;
  userHandles: Array<string>;
  teamHandles: Array<string>;
  emails: Array<string>;
  reviewers: Array<string>;
  teamReviewers: Array<string>;
  matchedFiles: Array<MatchedFileCodeOwners>;
}

export interface ResolveTriageCodeOwnersData {
  projectId: ObjectID;
  filePaths: ReadonlyArray<string>;
  serviceName?: string | null | undefined;
  stackTrace?: string | null | undefined;
  // Caller or read-audience DB props: only readable repositories are ever inspected.
  props: DatabaseCommonInteractionProps;
  // Optional repository allowance from investigation/telemetry AI rules.
  codeRepositoryAllowance?: CodeRepositoryAllowance | undefined;
  // Test / DI seams.
  resolver?: CodeOwnersResolver | undefined;
  getTreePaths?:
    | ((repository: ResolvableRepository) => Promise<Array<string>>)
    | undefined;
  readFile?:
    | ((
        repository: ResolvableRepository,
        filePath: string,
      ) => Promise<string | null>)
    | undefined;
}

// Extract normalized, deduplicated candidate file paths from an insight's evidence.
export function extractCandidatePathsFromInsight(data: {
  evidence?: AIInsightEvidence | undefined;
  stackTrace?: string | null | undefined;
}): Array<string> {
  const candidates: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  const pushPath: (rawPath?: string | null | undefined) => void = (
    rawPath?: string | null | undefined,
  ): void => {
    if (!rawPath || candidates.length >= MAX_TRIAGE_CANDIDATE_PATHS) {
      return;
    }

    const normalized: string | null = normalizeCandidatePath(rawPath);

    if (!normalized || seen.has(normalized)) {
      return;
    }

    seen.add(normalized);
    candidates.push(normalized);
  };

  const pushFromStackTrace: (stackTrace?: string | null | undefined) => void = (
    stackTrace?: string | null | undefined,
  ): void => {
    if (!stackTrace || candidates.length >= MAX_TRIAGE_CANDIDATE_PATHS) {
      return;
    }

    for (const candidate of extractCandidatePathsFromStackTrace(stackTrace)) {
      pushPath(candidate);
    }
  };

  const evidence: AIInsightEvidence | undefined = data.evidence;

  if (evidence?.exception?.ownCodeFrames) {
    for (const frame of evidence.exception.ownCodeFrames) {
      pushPath(frame.fileName);
    }
  }

  if (evidence?.profile?.fileName) {
    pushPath(evidence.profile.fileName);
  }

  if (evidence?.trace?.codeLocations) {
    for (const location of evidence.trace.codeLocations) {
      pushPath(location.filePath);
    }
  }

  if (evidence?.trace?.error?.stackTrace) {
    pushFromStackTrace(evidence.trace.error.stackTrace);
  }

  if (evidence?.latency?.codeLocations) {
    for (const location of evidence.latency.codeLocations) {
      pushPath(location.filePath);
    }
  }

  if (evidence?.log?.codeLocations) {
    for (const location of evidence.log.codeLocations) {
      pushPath(location.filePath);
    }
  }

  if (evidence?.log?.error?.stackTrace) {
    pushFromStackTrace(evidence.log.error.stackTrace);
  }

  if (data.stackTrace) {
    pushFromStackTrace(data.stackTrace);
  }

  return candidates;
}

/*
 * Map runtime/stack-trace candidate paths (e.g. `src/cart.ts`) onto actual
 * repository tree paths (e.g. `services/checkout/src/cart.ts`) by exact match
 * or unique longest suffix match. Falls back to the normalized candidate paths
 * when no tree paths are available or matched.
 */
export function mapCandidatePathsToTreePaths(
  candidatePaths: ReadonlyArray<string>,
  treePaths: ReadonlyArray<string>,
): Array<string> {
  const normalizedCandidates: Array<string> = [];
  const seenCandidates: Set<string> = new Set<string>();

  for (const raw of candidatePaths) {
    const normalized: string = normalizeCodeOwnersFilePath(raw);

    if (normalized && !seenCandidates.has(normalized)) {
      seenCandidates.add(normalized);
      normalizedCandidates.push(normalized);
    }
  }

  if (normalizedCandidates.length === 0) {
    return [];
  }

  if (treePaths.length === 0) {
    return normalizedCandidates;
  }

  const normalizedTree: Array<string> = [];
  const exactSet: Set<string> = new Set<string>();
  const byBasename: Map<string, Array<string>> = new Map<
    string,
    Array<string>
  >();

  for (const rawTreePath of treePaths) {
    const normalized: string = normalizeCodeOwnersFilePath(rawTreePath);

    if (!normalized || exactSet.has(normalized)) {
      continue;
    }

    exactSet.add(normalized);
    normalizedTree.push(normalized);

    const slashIndex: number = normalized.lastIndexOf("/");
    const basename: string =
      slashIndex === -1 ? normalized : normalized.slice(slashIndex + 1);
    const list: Array<string> | undefined = byBasename.get(basename);

    if (list) {
      list.push(normalized);
    } else {
      byBasename.set(basename, [normalized]);
    }
  }

  const matched: Array<string> = [];
  const seenMatched: Set<string> = new Set<string>();

  const addMatched: (filePath: string) => void = (filePath: string): void => {
    if (filePath && !seenMatched.has(filePath)) {
      seenMatched.add(filePath);
      matched.push(filePath);
    }
  };

  for (const candidate of normalizedCandidates) {
    if (exactSet.has(candidate)) {
      addMatched(candidate);
      continue;
    }

    const slashIndex: number = candidate.lastIndexOf("/");
    const basename: string =
      slashIndex === -1 ? candidate : candidate.slice(slashIndex + 1);
    const sameBasename: Array<string> = byBasename.get(basename) || [];

    if (sameBasename.length === 0) {
      continue;
    }

    // Try longest suffix from full candidate down to 2-segment suffix.
    const segments: Array<string> = candidate.split("/").filter(Boolean);
    let foundBySuffix: boolean = false;

    for (let start: number = 0; start < segments.length - 1; start++) {
      const suffix: string = segments.slice(start).join("/");
      const hits: Array<string> = sameBasename.filter(
        (treePath: string): boolean => {
          return treePath === suffix || treePath.endsWith(`/${suffix}`);
        },
      );

      if (hits.length > 0) {
        for (const hit of hits.slice(0, 3)) {
          addMatched(hit);
        }
        foundBySuffix = true;
        break;
      }
    }

    // Single unique file with this basename in the repository.
    if (!foundBySuffix && sameBasename.length === 1 && sameBasename[0]) {
      addMatched(sameBasename[0]);
    }
  }

  return matched.length > 0 ? matched : normalizedCandidates;
}

// Render matched CODEOWNERS metadata as a compact Markdown section for AI prompts.
export function formatCodeOwnersForTriageContext(
  routing: CodeOwnersTriageRouting,
): string {
  if (!routing || routing.owners.length === 0) {
    return "";
  }

  const lines: Array<string> = [
    "## Code owners (from CODEOWNERS)",
    `Repository: ${routing.repositoryFullName} (${routing.codeOwnersPath})`,
  ];

  if (routing.teamHandles.length > 0) {
    lines.push(
      `Owning teams: ${routing.teamHandles.slice(0, MAX_TRIAGE_CONTEXT_HANDLES).join(", ")}`,
    );
  }

  if (routing.userHandles.length > 0) {
    lines.push(
      `Owning individuals: ${routing.userHandles.slice(0, MAX_TRIAGE_CONTEXT_HANDLES).join(", ")}`,
    );
  }

  if (routing.emails.length > 0) {
    lines.push(
      `Owning emails: ${routing.emails.slice(0, MAX_TRIAGE_CONTEXT_HANDLES).join(", ")}`,
    );
  }

  if (routing.matchedFiles.length > 0) {
    lines.push("Matched files:");

    for (const file of routing.matchedFiles.slice(
      0,
      MAX_TRIAGE_CONTEXT_FILES,
    )) {
      lines.push(
        `- ${file.filePath}: ${file.owners.slice(0, MAX_TRIAGE_CONTEXT_HANDLES).join(", ")}`,
      );
    }
  }

  return lines.join("\n");
}

// Compact single-line routing summary for notifications, digests, and alerts.
export function formatCodeOwnersNotificationSummary(
  routing: CodeOwnersTriageRouting,
): string {
  if (!routing || routing.owners.length === 0) {
    return "";
  }

  const handles: Array<string> = routing.owners.slice(
    0,
    MAX_TRIAGE_CONTEXT_HANDLES,
  );

  return `Code owners (${routing.repositoryFullName}): ${handles.join(", ")}`;
}

export function toInsightCodeOwnersEvidence(
  routing: CodeOwnersTriageRouting,
): CodeOwnersInsightEvidence {
  return {
    codeRepositoryId: routing.codeRepositoryId,
    repositoryFullName: routing.repositoryFullName,
    codeOwnersPath: routing.codeOwnersPath,
    owners: routing.owners.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
    userHandles: routing.userHandles.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
    teamHandles: routing.teamHandles.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
    emails: routing.emails.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
    matchedFiles: routing.matchedFiles
      .slice(0, MAX_TRIAGE_CONTEXT_FILES)
      .map((entry: MatchedFileCodeOwners) => {
        return {
          filePath: entry.filePath,
          owners: entry.owners.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
        };
      }),
  };
}

export function toExceptionExplanationCodeOwners(
  routing: CodeOwnersTriageRouting,
): ExceptionExplanationCodeOwners {
  return {
    repositoryFullName: routing.repositoryFullName,
    codeOwnersPath: routing.codeOwnersPath,
    owners: routing.owners.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
    userHandles: routing.userHandles.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
    teamHandles: routing.teamHandles.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
    emails: routing.emails.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
    matchedFiles: routing.matchedFiles
      .slice(0, MAX_TRIAGE_CONTEXT_FILES)
      .map((entry: MatchedFileCodeOwners) => {
        return {
          filePath: entry.filePath,
          owners: entry.owners.slice(0, MAX_TRIAGE_CONTEXT_HANDLES),
        };
      }),
  };
}

function buildSyntheticStackTrace(filePaths: ReadonlyArray<string>): string {
  return filePaths
    .map((filePath: string): string => {
      return `    at frame (${filePath}:1:1)`;
    })
    .join("\n");
}

export default class CodeOwnersTriageContext {
  /*
   * Resolve CODEOWNERS routing for a set of code file paths belonging to an
   * exception or insight. Honors `props` (caller/audience RBAC) and
   * `codeRepositoryAllowance`, and always degrades gracefully to `null`.
   */
  @CaptureSpan()
  public static async resolveForPaths(
    data: ResolveTriageCodeOwnersData,
  ): Promise<CodeOwnersTriageRouting | null> {
    if (
      !data.filePaths ||
      data.filePaths.length === 0 ||
      !allowsAnyCodeRepository(data.codeRepositoryAllowance)
    ) {
      return null;
    }

    try {
      /*
       * Read repositories strictly under the caller/audience's props,
       * selecting only columns every repository reader may see (mirroring
       * CodeTools.findCodeToolRepositories).
       */
      const readableRepositories: Array<CodeRepository> =
        await CodeRepositoryService.findBy({
          query: {
            projectId: data.projectId,
          },
          select: {
            _id: true,
            projectId: true,
            name: true,
            organizationName: true,
            repositoryName: true,
            mainBranchName: true,
            repositoryHostedAt: true,
          },
          limit: LIMIT_MAX,
          skip: 0,
          props: data.props,
        });

      const allowedRepositories: Array<CodeRepository> =
        keepAllowedCodeRepositories({
          allowance: data.codeRepositoryAllowance,
          repositories: readableRepositories,
          getId: (repository: CodeRepository): string => {
            return (
              repository.id?.toString() || repository._id?.toString() || ""
            );
          },
        });

      const allowedIds: Array<string> = allowedRepositories
        .map((repository: CodeRepository): string => {
          return repository.id?.toString() || repository._id?.toString() || "";
        })
        .filter((id: string): boolean => {
          return Boolean(id);
        });

      if (allowedIds.length === 0) {
        return null;
      }

      const resolvableRepositories: Array<ResolvableRepository> =
        await CodeRepositoryService.getResolvableRepositories(data.projectId, {
          repositoryIds: allowedIds,
        });

      if (resolvableRepositories.length === 0) {
        return null;
      }

      const treeCache: Map<string, Array<string>> = new Map<
        string,
        Array<string>
      >();
      const fetchTreePaths: (
        repository: ResolvableRepository,
      ) => Promise<Array<string>> = async (
        repository: ResolvableRepository,
      ): Promise<Array<string>> => {
        const existing: Array<string> | undefined = treeCache.get(
          repository.id,
        );

        if (existing) {
          return existing;
        }

        const fetched: Array<string> = data.getTreePaths
          ? await data.getTreePaths(repository)
          : await CodeRepositoryServiceClass.getRepositoryTreePaths(repository);

        treeCache.set(repository.id, fetched);

        return fetched;
      };

      let targetRepository: ResolvableRepository | undefined;

      if (resolvableRepositories.length === 1) {
        targetRepository = resolvableRepositories[0];
      } else {
        const stackTraceForResolution: string =
          data.stackTrace && data.stackTrace.trim()
            ? data.stackTrace
            : buildSyntheticStackTrace(data.filePaths);
        const resolution: RepoResolution | null =
          await resolveRepositoryForExceptionFix({
            stackTrace: stackTraceForResolution,
            serviceName: data.serviceName || null,
            repositories: resolvableRepositories,
            getTreePaths: fetchTreePaths,
          });

        if (resolution) {
          targetRepository = resolvableRepositories.find(
            (candidate: ResolvableRepository): boolean => {
              return candidate.id === resolution.codeRepositoryId;
            },
          );
        }
      }

      if (!targetRepository) {
        return null;
      }

      let treePaths: Array<string> = treeCache.get(targetRepository.id) || [];

      if (!treeCache.has(targetRepository.id)) {
        try {
          treePaths = await fetchTreePaths(targetRepository);
        } catch {
          treePaths = [];
        }
      }

      const repoRelativePaths: Array<string> = mapCandidatePathsToTreePaths(
        data.filePaths,
        treePaths,
      );

      if (repoRelativePaths.length === 0) {
        return null;
      }

      const resolver: CodeOwnersResolver =
        data.resolver || CodeOwnersResolver.getDefaultInstance();
      const resolved: ResolvedCodeOwners = await resolver.resolveForPaths({
        projectId: data.projectId,
        repository: targetRepository,
        branchName: targetRepository.mainBranchName,
        filePaths: repoRelativePaths,
        ...(data.readFile
          ? {
              readFile: (filePath: string): Promise<string | null> => {
                return data.readFile!(targetRepository!, filePath);
              },
            }
          : {}),
      });

      if (!resolved.codeOwnersPath || resolved.owners.length === 0) {
        return null;
      }

      const repositoryFullName: string = [
        targetRepository.organizationName,
        targetRepository.repositoryName,
      ]
        .filter(Boolean)
        .join("/");

      return {
        codeRepositoryId: targetRepository.id,
        repositoryFullName: repositoryFullName || targetRepository.name,
        codeOwnersPath: resolved.codeOwnersPath,
        owners: resolved.owners,
        userHandles: resolved.userHandles,
        teamHandles: resolved.teamHandles,
        emails: resolved.emails,
        reviewers: resolved.reviewers,
        teamReviewers: resolved.teamReviewers,
        matchedFiles: resolved.fileOwners,
      };
    } catch (error) {
      logger.debug(
        `CodeOwnersTriageContext: could not resolve code owners for project ${data.projectId.toString()}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );

      return null;
    }
  }

  // Resolve CODEOWNERS routing for a TelemetryException from its stack trace.
  @CaptureSpan()
  public static async resolveForException(data: {
    projectId: ObjectID;
    stackTrace?: string | null | undefined;
    serviceName?: string | null | undefined;
    props: DatabaseCommonInteractionProps;
    codeRepositoryAllowance?: CodeRepositoryAllowance | undefined;
    resolver?: CodeOwnersResolver | undefined;
    getTreePaths?:
      | ((repository: ResolvableRepository) => Promise<Array<string>>)
      | undefined;
    readFile?:
      | ((
          repository: ResolvableRepository,
          filePath: string,
        ) => Promise<string | null>)
      | undefined;
  }): Promise<CodeOwnersTriageRouting | null> {
    if (!data.stackTrace || !data.stackTrace.trim()) {
      return null;
    }

    const filePaths: Array<string> = extractCandidatePathsFromStackTrace(
      data.stackTrace,
    );

    if (filePaths.length === 0) {
      return null;
    }

    return await CodeOwnersTriageContext.resolveForPaths({
      projectId: data.projectId,
      filePaths,
      serviceName: data.serviceName,
      stackTrace: data.stackTrace,
      props: data.props,
      codeRepositoryAllowance: data.codeRepositoryAllowance,
      resolver: data.resolver,
      getTreePaths: data.getTreePaths,
      readFile: data.readFile,
    });
  }

  // Resolve CODEOWNERS routing for an AIInsight from its evidence (or linked exception stack trace).
  @CaptureSpan()
  public static async resolveForInsight(data: {
    projectId: ObjectID;
    insight: Pick<
      AIInsight,
      "evidence" | "serviceName" | "telemetryExceptionId"
    >;
    props: DatabaseCommonInteractionProps;
    codeRepositoryAllowance?: CodeRepositoryAllowance | undefined;
    resolver?: CodeOwnersResolver | undefined;
    getTreePaths?:
      | ((repository: ResolvableRepository) => Promise<Array<string>>)
      | undefined;
    readFile?:
      | ((
          repository: ResolvableRepository,
          filePath: string,
        ) => Promise<string | null>)
      | undefined;
  }): Promise<CodeOwnersTriageRouting | null> {
    if (!allowsAnyCodeRepository(data.codeRepositoryAllowance)) {
      return null;
    }

    let stackTrace: string | undefined;
    let filePaths: Array<string> = extractCandidatePathsFromInsight({
      evidence: data.insight.evidence,
    });

    /*
     * Legacy exception insights filed before `ownCodeFrames` was populated on
     * evidence can still carry a linked `telemetryExceptionId`: read its stack
     * trace under the same caller/audience props (best-effort).
     */
    if (
      filePaths.length === 0 &&
      data.insight.telemetryExceptionId &&
      data.insight.evidence?.exception?.ownCodeFrames === undefined
    ) {
      try {
        const exception: TelemetryException | null =
          await TelemetryExceptionService.findOneById({
            id: data.insight.telemetryExceptionId,
            select: {
              stackTrace: true,
            },
            props: data.props,
          });

        if (exception?.stackTrace) {
          stackTrace = exception.stackTrace;
          filePaths = extractCandidatePathsFromStackTrace(stackTrace);
        }
      } catch (error) {
        logger.debug(
          `CodeOwnersTriageContext: could not read linked exception ${data.insight.telemetryExceptionId.toString()}: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    if (filePaths.length === 0) {
      return null;
    }

    return await CodeOwnersTriageContext.resolveForPaths({
      projectId: data.projectId,
      filePaths,
      serviceName: data.insight.serviceName,
      stackTrace,
      props: data.props,
      codeRepositoryAllowance: data.codeRepositoryAllowance,
      resolver: data.resolver,
      getTreePaths: data.getTreePaths,
      readFile: data.readFile,
    });
  }
}

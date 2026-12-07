import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import { CodeHost } from "../../../Types/CodeRepository/CodeHost";
import ObjectID from "../../../Types/ObjectID";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import {
  CodeOwnersFile,
  GITHUB_CODE_OWNERS_PATHS,
  GITLAB_CODE_OWNERS_PATHS,
  getCodeOwnersOfPath,
  isCodeOwner,
  isCodeOwnerTeam,
  parseCodeOwners,
} from "../../../Utils/CodeRepository/CodeOwners";
import CodeRepositoryService, {
  Service as CodeRepositoryServiceClass,
} from "../../Services/CodeRepositoryService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import CodeHostAccess, { CodeHostReader } from "./CodeHost/CodeHostAccess";
import { ResolvableRepository } from "./StackTraceRepoResolver";

/*
 * SHARED CODEOWNERS RESOLUTION FOR PR REVIEWERS & OBSERVABILITY ROUTING (#13184).
 *
 * Wraps the pure, ReDoS-safe parser in `Common/Utils/CodeRepository/CodeOwners.ts`
 * with:
 *   - host-aware search paths (GitHub, GitLab, Forgejo/Gitea);
 *   - bounded, tenant-scoped per-repository LRU/TTL caching (including negative
 *     caching when no CODEOWNERS file exists, while never caching transient
 *     read failures);
 *   - owner classification into individual handles (`@user`), team handles
 *     (`@org/team` + org-matched GitHub/Forgejo team slugs), and email addresses;
 *   - case-insensitive deduplication, frequency-first ordering across multi-file
 *     diffs, PR author & bot handle filtering, and reviewer capping;
 *   - graceful degradation whenever a repository is unreachable, has no
 *     CODEOWNERS file, or contains malformed rules.
 */

// Where Forgejo and Gitea look for CODEOWNERS, plus common fallback paths.
export const FORGEJO_CODE_OWNERS_PATHS: ReadonlyArray<string> = [
  "CODEOWNERS",
  ".forgejo/CODEOWNERS",
  ".gitea/CODEOWNERS",
  ".github/CODEOWNERS",
  "docs/CODEOWNERS",
];

// Default cap on auto-requested PR reviewers so a broad diff never spams dozens of people.
export const DEFAULT_MAX_CODE_OWNER_REVIEWERS: number = 5;

// Hard upper bound matching GitHub's requested_reviewers limit (15).
export const MAX_CODE_OWNER_REVIEWERS_CAP: number = 15;

// Maximum total unique owners retained for triage / display metadata.
export const MAX_CODE_OWNERS_RETURNED: number = 50;

// Default in-memory CODEOWNERS cache bounds.
export const DEFAULT_CODE_OWNERS_CACHE_TTL_MS: number = 5 * 60 * 1000;
export const DEFAULT_CODE_OWNERS_CACHE_MAX_ENTRIES: number = 256;

// GitLab project / group access token bot usernames (`project_123_bot_abcdef...`).
const GITLAB_TOKEN_BOT_RE: RegExp = /^(?:project|group)_\d+_bot_[a-f0-9]+$/i;

// Known automated bot handles that should never be requested as human reviewers.
const KNOWN_BOT_HANDLES: ReadonlySet<string> = new Set<string>([
  "oneuptime[bot]",
  "oneuptime-bot",
  "oneuptime-ai-bot",
  "dependabot[bot]",
  "renovate[bot]",
  "github-actions[bot]",
]);

export enum CodeOwnerKind {
  User = "user",
  Team = "team",
  Email = "email",
}

export interface ClassifiedCodeOwner {
  kind: CodeOwnerKind;
  // Owner token exactly as written in CODEOWNERS (`@alice`, `@acme/payments`, `ops@acme.com`).
  raw: string;
  // Normalized identifier without leading `@` (`alice`, `acme/payments`, `ops@acme.com`).
  handle: string;
  // Leading organization/group segment for team handles (`acme`).
  org?: string | undefined;
  // GitHub/Forgejo team slug (`payments`) for two-segment `@org/team` handles.
  teamSlug?: string | undefined;
}

export interface MatchedFileCodeOwners {
  filePath: string;
  owners: Array<string>;
}

export interface ResolvedCodeOwners {
  // Repository path of the CODEOWNERS file that matched, or null when none exists.
  codeOwnersPath: string | null;
  // All deduplicated non-excluded raw owners (`@alice`, `@acme/payments`, `ops@acme.com`), prioritized by match count.
  owners: Array<string>;
  // Individual user handles (without leading `@`), filtered and capped for reviewer requests.
  reviewers: Array<string>;
  // Individual user handles as written (`@alice`), deduplicated and filtered (for triage/display).
  userHandles: Array<string>;
  // Team handles as written (`@acme/payments`), deduplicated and filtered (for triage/display).
  teamHandles: Array<string>;
  // GitHub/Forgejo team slugs (`payments`) matching the repo org (when given), capped with `reviewers`.
  teamReviewers: Array<string>;
  // Email owners (`ops@acme.com`), deduplicated and filtered.
  emails: Array<string>;
  // Per-file matched owners (for files that matched at least one non-excluded owner).
  fileOwners: Array<MatchedFileCodeOwners>;
  // True when more requestable reviewers/teams matched than `maxReviewers` allowed.
  wasCapped: boolean;
}

export interface ResolveCodeOwnersOptions {
  filePaths: ReadonlyArray<string>;
  // Repository organization/owner name (used to ensure GitHub/Forgejo team_reviewers belong to this org).
  organizationName?: string | undefined;
  // Handles/usernames/emails to omit (e.g. PR author, bot account).
  excludeHandles?: ReadonlyArray<string> | undefined;
  // Omit obvious bot handles (`*[bot]`, GitLab token bots). Default: true.
  excludeBots?: boolean | undefined;
  // Max combined requestable reviewers (`reviewers` + `teamReviewers`). Default: 5.
  maxReviewers?: number | undefined;
  // Host provider (determines whether team handles can be requested as PR reviewers).
  provider?: CodeRepositoryType | undefined;
  // Path of the CODEOWNERS file that produced the parsed rules.
  codeOwnersPath?: string | null | undefined;
}

export interface LoadedCodeOwners {
  codeOwnersPath: string | null;
  file: CodeOwnersFile | null;
}

export interface CodeOwnersResolverConfig {
  ttlMs?: number | undefined;
  maxEntries?: number | undefined;
  // Test seam: current timestamp in milliseconds.
  now?: (() => number) | undefined;
}

interface CacheEntry {
  fetchedAt: number;
  codeOwnersPath: string | null;
  file: CodeOwnersFile | null;
}

// Empty result returned whenever no CODEOWNERS file exists or nothing matches.
export function emptyResolvedCodeOwners(
  codeOwnersPath: string | null = null,
): ResolvedCodeOwners {
  return {
    codeOwnersPath,
    owners: [],
    reviewers: [],
    userHandles: [],
    teamHandles: [],
    teamReviewers: [],
    emails: [],
    fileOwners: [],
    wasCapped: false,
  };
}

// Where a given code host looks for its CODEOWNERS file, in precedence order.
export function getCodeOwnersSearchPaths(
  provider?: CodeRepositoryType | undefined,
): ReadonlyArray<string> {
  if (provider === CodeRepositoryType.GitLab) {
    return GITLAB_CODE_OWNERS_PATHS;
  }

  if (provider === CodeRepositoryType.Forgejo) {
    return FORGEJO_CODE_OWNERS_PATHS;
  }

  return GITHUB_CODE_OWNERS_PATHS;
}

// Normalize a repo-relative path for CODEOWNERS matching.
export function normalizeCodeOwnersFilePath(filePath: string): string {
  return (filePath || "")
    .trim()
    .replace(/\\/g, "/")
    .replace(/\/{2,}/g, "/")
    .replace(/^(\.\/)+/, "")
    .replace(/^\/+/, "");
}

// Whether an owner handle belongs to an automated bot account.
export function isBotCodeOwnerHandle(handle: string): boolean {
  const normalized: string = (handle || "")
    .trim()
    .replace(/^@+/, "")
    .toLowerCase();

  if (!normalized) {
    return false;
  }

  if (normalized.endsWith("[bot]") || KNOWN_BOT_HANDLES.has(normalized)) {
    return true;
  }

  if (GITLAB_TOKEN_BOT_RE.test(normalized)) {
    return true;
  }

  return false;
}

// Classify one valid CODEOWNERS token into user handle, team handle, or email.
export function classifyCodeOwner(
  rawOwner: string,
): ClassifiedCodeOwner | null {
  const token: string = (rawOwner || "").trim();

  if (!token || !isCodeOwner(token)) {
    return null;
  }

  if (token.startsWith("@")) {
    const withoutAt: string = token.slice(1);

    if (isCodeOwnerTeam(token)) {
      const parts: Array<string> = withoutAt.split("/");
      const org: string = parts[0] || "";
      /*
       * GitHub and Forgejo team_reviewers take the team slug within the
       * repository's organization (`@acme/payments` -> `payments`). Nested
       * GitLab subgroups (`@acme/backend/payments`) have no single slug.
       */
      const teamSlug: string | undefined =
        parts.length === 2 && parts[1] ? parts[1] : undefined;

      return {
        kind: CodeOwnerKind.Team,
        raw: token,
        handle: withoutAt,
        org: org || undefined,
        teamSlug,
      };
    }

    return {
      kind: CodeOwnerKind.User,
      raw: token,
      handle: withoutAt,
    };
  }

  return {
    kind: CodeOwnerKind.Email,
    raw: token,
    handle: token.toLowerCase(),
  };
}

function buildExcludedSet(
  excludeHandles?: ReadonlyArray<string> | undefined,
): Set<string> {
  const excluded: Set<string> = new Set<string>();

  if (!excludeHandles) {
    return excluded;
  }

  for (const raw of excludeHandles) {
    const trimmed: string = (raw || "").trim().toLowerCase();

    if (!trimmed) {
      continue;
    }

    excluded.add(trimmed);
    excluded.add(trimmed.replace(/^@+/, ""));
  }

  return excluded;
}

function isExcludedOwner(
  classified: ClassifiedCodeOwner,
  excluded: ReadonlySet<string>,
  excludeBots: boolean,
): boolean {
  const rawLower: string = classified.raw.toLowerCase();
  const handleLower: string = classified.handle.toLowerCase();

  if (excluded.has(rawLower) || excluded.has(handleLower)) {
    return true;
  }

  if (
    classified.kind === CodeOwnerKind.Team &&
    classified.teamSlug &&
    excluded.has(classified.teamSlug.toLowerCase())
  ) {
    return true;
  }

  if (
    excludeBots &&
    classified.kind === CodeOwnerKind.User &&
    isBotCodeOwnerHandle(classified.handle)
  ) {
    return true;
  }

  return false;
}

/*
 * Resolve code owners for a set of repository-relative file paths from an
 * already-parsed CODEOWNERS file. Pure and deterministic.
 */
export function resolveCodeOwnersFromFile(
  file: CodeOwnersFile,
  options: ResolveCodeOwnersOptions,
): ResolvedCodeOwners {
  const codeOwnersPath: string | null = options.codeOwnersPath ?? null;
  const excludeBots: boolean = options.excludeBots !== false;
  const excluded: Set<string> = buildExcludedSet(options.excludeHandles);
  const rawMax: number =
    options.maxReviewers ?? DEFAULT_MAX_CODE_OWNER_REVIEWERS;
  const maxReviewers: number = Math.max(
    0,
    Math.min(MAX_CODE_OWNER_REVIEWERS_CAP, Math.floor(rawMax)),
  );
  const repoOrgLower: string = (options.organizationName || "")
    .trim()
    .toLowerCase();
  const supportsTeamReviewers: boolean =
    options.provider !== CodeRepositoryType.GitLab;

  // Normalize and deduplicate input paths while preserving order.
  const normalizedPaths: Array<string> = [];
  const seenPaths: Set<string> = new Set<string>();

  for (const rawPath of options.filePaths) {
    const normalized: string = normalizeCodeOwnersFilePath(rawPath);

    if (normalized && !seenPaths.has(normalized)) {
      seenPaths.add(normalized);
      normalizedPaths.push(normalized);
    }
  }

  if (normalizedPaths.length === 0 || file.rules.length === 0) {
    return emptyResolvedCodeOwners(codeOwnersPath);
  }

  interface AggregatedOwner {
    classified: ClassifiedCodeOwner;
    matchCount: number;
    firstSeenIndex: number;
  }

  const aggregated: Map<string, AggregatedOwner> = new Map<
    string,
    AggregatedOwner
  >();
  const fileOwners: Array<MatchedFileCodeOwners> = [];
  let seenCounter: number = 0;

  for (const filePath of normalizedPaths) {
    const rawMatched: Array<string> = getCodeOwnersOfPath(file, filePath);
    const keptForFile: Array<string> = [];
    const seenForFile: Set<string> = new Set<string>();

    for (const rawOwner of rawMatched) {
      const classified: ClassifiedCodeOwner | null =
        classifyCodeOwner(rawOwner);

      if (!classified || isExcludedOwner(classified, excluded, excludeBots)) {
        continue;
      }

      const key: string = `${classified.kind}:${classified.handle.toLowerCase()}`;

      if (seenForFile.has(key)) {
        continue;
      }

      seenForFile.add(key);

      const existing: AggregatedOwner | undefined = aggregated.get(key);

      if (existing) {
        existing.matchCount++;
        keptForFile.push(existing.classified.raw);
      } else {
        aggregated.set(key, {
          classified,
          matchCount: 1,
          firstSeenIndex: seenCounter++,
        });
        keptForFile.push(classified.raw);
      }
    }

    if (keptForFile.length > 0) {
      fileOwners.push({
        filePath,
        owners: keptForFile,
      });
    }
  }

  if (aggregated.size === 0) {
    return emptyResolvedCodeOwners(codeOwnersPath);
  }

  // Prioritize owners matching the most changed files; tie-break by first-seen order.
  const ordered: Array<AggregatedOwner> = Array.from(aggregated.values()).sort(
    (a: AggregatedOwner, b: AggregatedOwner): number => {
      if (b.matchCount !== a.matchCount) {
        return b.matchCount - a.matchCount;
      }

      return a.firstSeenIndex - b.firstSeenIndex;
    },
  );

  const owners: Array<string> = [];
  const userHandles: Array<string> = [];
  const teamHandles: Array<string> = [];
  const emails: Array<string> = [];
  const reviewers: Array<string> = [];
  const teamReviewers: Array<string> = [];
  const seenTeamSlugs: Set<string> = new Set<string>();
  let wasCapped: boolean = false;

  for (const entry of ordered) {
    const { classified } = entry;

    if (owners.length < MAX_CODE_OWNERS_RETURNED) {
      owners.push(classified.raw);

      if (classified.kind === CodeOwnerKind.User) {
        userHandles.push(classified.raw);
      } else if (classified.kind === CodeOwnerKind.Team) {
        teamHandles.push(classified.raw);
      } else {
        emails.push(classified.raw);
      }
    }

    const totalRequested: number = reviewers.length + teamReviewers.length;

    if (classified.kind === CodeOwnerKind.User) {
      if (totalRequested < maxReviewers) {
        reviewers.push(classified.handle);
      } else {
        wasCapped = true;
      }
    } else if (
      classified.kind === CodeOwnerKind.Team &&
      supportsTeamReviewers &&
      classified.teamSlug
    ) {
      const orgMatches: boolean =
        !repoOrgLower || (classified.org || "").toLowerCase() === repoOrgLower;
      const slugLower: string = classified.teamSlug.toLowerCase();

      if (orgMatches && !seenTeamSlugs.has(slugLower)) {
        if (totalRequested < maxReviewers) {
          seenTeamSlugs.add(slugLower);
          teamReviewers.push(classified.teamSlug);
        } else {
          wasCapped = true;
        }
      }
    }
  }

  return {
    codeOwnersPath,
    owners,
    reviewers,
    userHandles,
    teamHandles,
    teamReviewers,
    emails,
    fileOwners,
    wasCapped,
  };
}

// Parse raw CODEOWNERS text and resolve owners for the given file paths.
export function resolveCodeOwnersFromText(
  text: string,
  options: ResolveCodeOwnersOptions,
): ResolvedCodeOwners {
  const file: CodeOwnersFile = parseCodeOwners(text || "");

  return resolveCodeOwnersFromFile(file, options);
}

function isResolvableRepository(
  repository: CodeRepository | ResolvableRepository,
): repository is ResolvableRepository {
  return (
    !("_id" in repository) &&
    typeof (repository as ResolvableRepository).id === "string"
  );
}

function getRepositoryIdString(
  repository: CodeRepository | ResolvableRepository,
): string {
  if (isResolvableRepository(repository)) {
    return repository.id;
  }

  return repository.id?.toString() || repository._id?.toString() || "";
}

function getRepositoryProvider(
  repository: CodeRepository | ResolvableRepository,
): CodeRepositoryType {
  return CodeHost.readType(repository.repositoryHostedAt);
}

export default class CodeOwnersResolver {
  private static defaultInstance: CodeOwnersResolver = new CodeOwnersResolver();

  private cache: OldestKeyMap<string, CacheEntry> = new OldestKeyMap<
    string,
    CacheEntry
  >();
  private ttlMs: number;
  private maxEntries: number;
  private now: () => number;

  public constructor(config?: CodeOwnersResolverConfig | undefined) {
    this.ttlMs = Math.max(0, config?.ttlMs ?? DEFAULT_CODE_OWNERS_CACHE_TTL_MS);
    this.maxEntries = Math.max(
      1,
      Math.floor(config?.maxEntries ?? DEFAULT_CODE_OWNERS_CACHE_MAX_ENTRIES),
    );
    this.now =
      config?.now ||
      ((): number => {
        return Date.now();
      });
  }

  public clearCache(): void {
    this.cache.clear();
  }

  public getCacheSize(): number {
    return this.cache.size;
  }

  public static clearCache(): void {
    CodeOwnersResolver.defaultInstance.clearCache();
  }

  public static getDefaultInstance(): CodeOwnersResolver {
    return CodeOwnersResolver.defaultInstance;
  }

  public static buildCacheKey(data: {
    projectId: ObjectID | string;
    repositoryId: string;
    branchName?: string | undefined;
  }): string {
    const projectPart: string =
      typeof data.projectId === "string"
        ? data.projectId
        : data.projectId.toString();
    const branchPart: string = (data.branchName || "").trim();

    return `${projectPart}:${data.repositoryId}:${branchPart}`;
  }

  /*
   * Fetch and parse a repository's CODEOWNERS file through `readFile`, using
   * the bounded LRU/TTL cache. Missing files across all candidate paths are
   * negatively cached; transient read failures are never cached and degrade
   * cleanly to `{ codeOwnersPath: null, file: null }`.
   */
  public async loadCodeOwners(data: {
    cacheKey: string;
    provider?: CodeRepositoryType | undefined;
    readFile: (filePath: string) => Promise<string | null>;
  }): Promise<LoadedCodeOwners> {
    const cached: CacheEntry | null = this.getCachedEntry(data.cacheKey);

    if (cached) {
      return {
        codeOwnersPath: cached.codeOwnersPath,
        file: cached.file,
      };
    }

    const searchPaths: ReadonlyArray<string> = getCodeOwnersSearchPaths(
      data.provider,
    );

    for (const candidatePath of searchPaths) {
      let text: string | null;

      try {
        text = await data.readFile(candidatePath);
      } catch (error) {
        logger.debug(
          `CodeOwnersResolver: could not read ${candidatePath} (${data.cacheKey}): ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
        // Transient error: do not cache failure so a later call can recover.
        return { codeOwnersPath: null, file: null };
      }

      if (text !== null) {
        const file: CodeOwnersFile = parseCodeOwners(text);
        this.setCachedEntry(data.cacheKey, {
          fetchedAt: this.now(),
          codeOwnersPath: candidatePath,
          file,
        });

        return { codeOwnersPath: candidatePath, file };
      }
    }

    // Confirmed absent across every host search path: cache negative result.
    this.setCachedEntry(data.cacheKey, {
      fetchedAt: this.now(),
      codeOwnersPath: null,
      file: null,
    });

    return { codeOwnersPath: null, file: null };
  }

  /*
   * Resolve CODEOWNERS for changed or broken file paths in a repository.
   * Never throws — degrades gracefully to an empty result when CODEOWNERS is
   * absent, unreadable, or the repository cannot be reached.
   */
  @CaptureSpan()
  public async resolveForPaths(data: {
    projectId: ObjectID;
    repository: CodeRepository | ResolvableRepository;
    branchName?: string | undefined;
    filePaths: ReadonlyArray<string>;
    excludeHandles?: ReadonlyArray<string> | undefined;
    excludeBots?: boolean | undefined;
    maxReviewers?: number | undefined;
    // Optional pre-opened reader or custom file fetcher (e.g. from caller or tests).
    reader?: CodeHostReader | undefined;
    readFile?: ((filePath: string) => Promise<string | null>) | undefined;
  }): Promise<ResolvedCodeOwners> {
    if (!data.filePaths || data.filePaths.length === 0) {
      return emptyResolvedCodeOwners();
    }

    const repositoryId: string = getRepositoryIdString(data.repository);

    if (!repositoryId) {
      return emptyResolvedCodeOwners();
    }

    const provider: CodeRepositoryType = getRepositoryProvider(data.repository);
    const branchName: string =
      (data.branchName || data.repository.mainBranchName || "main").trim() ||
      "main";
    const cacheKey: string = CodeOwnersResolver.buildCacheKey({
      projectId: data.projectId,
      repositoryId,
      branchName,
    });

    try {
      const readFile: ((filePath: string) => Promise<string | null>) | null =
        await this.buildFileReader({
          repository: data.repository,
          branchName,
          reader: data.reader,
          readFile: data.readFile,
        });

      if (!readFile) {
        return emptyResolvedCodeOwners();
      }

      const loaded: LoadedCodeOwners = await this.loadCodeOwners({
        cacheKey,
        provider,
        readFile,
      });

      if (!loaded.file) {
        return emptyResolvedCodeOwners();
      }

      return resolveCodeOwnersFromFile(loaded.file, {
        filePaths: data.filePaths,
        organizationName: data.repository.organizationName || undefined,
        excludeHandles: data.excludeHandles,
        excludeBots: data.excludeBots,
        maxReviewers: data.maxReviewers,
        provider,
        codeOwnersPath: loaded.codeOwnersPath,
      });
    } catch (error) {
      logger.debug(
        `CodeOwnersResolver: failed to resolve owners for repository ${repositoryId}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );

      return emptyResolvedCodeOwners();
    }
  }

  /*
   * Convenience wrapper that resolves a repository by id (scoped to projectId)
   * through CodeHostAccess and resolves CODEOWNERS for the given paths.
   */
  @CaptureSpan()
  public async resolveForRepositoryId(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    branchName?: string | undefined;
    filePaths: ReadonlyArray<string>;
    excludeHandles?: ReadonlyArray<string> | undefined;
    excludeBots?: boolean | undefined;
    maxReviewers?: number | undefined;
  }): Promise<ResolvedCodeOwners> {
    if (!data.filePaths || data.filePaths.length === 0) {
      return emptyResolvedCodeOwners();
    }

    try {
      const repositories: Array<ResolvableRepository> =
        await CodeRepositoryService.getResolvableRepositories(data.projectId, {
          repositoryIds: [data.codeRepositoryId.toString()],
        });
      const repository: ResolvableRepository | undefined = repositories[0];

      if (!repository) {
        return emptyResolvedCodeOwners();
      }

      return await this.resolveForPaths({
        projectId: data.projectId,
        repository,
        branchName: data.branchName,
        filePaths: data.filePaths,
        excludeHandles: data.excludeHandles,
        excludeBots: data.excludeBots,
        maxReviewers: data.maxReviewers,
      });
    } catch (error) {
      logger.debug(
        `CodeOwnersResolver: failed to load repository ${data.codeRepositoryId.toString()}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );

      return emptyResolvedCodeOwners();
    }
  }

  // Static delegates to the shared default instance.
  public static async resolveForPaths(data: {
    projectId: ObjectID;
    repository: CodeRepository | ResolvableRepository;
    branchName?: string | undefined;
    filePaths: ReadonlyArray<string>;
    excludeHandles?: ReadonlyArray<string> | undefined;
    excludeBots?: boolean | undefined;
    maxReviewers?: number | undefined;
    reader?: CodeHostReader | undefined;
    readFile?: ((filePath: string) => Promise<string | null>) | undefined;
  }): Promise<ResolvedCodeOwners> {
    return await CodeOwnersResolver.defaultInstance.resolveForPaths(data);
  }

  public static async resolveForRepositoryId(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    branchName?: string | undefined;
    filePaths: ReadonlyArray<string>;
    excludeHandles?: ReadonlyArray<string> | undefined;
    excludeBots?: boolean | undefined;
    maxReviewers?: number | undefined;
  }): Promise<ResolvedCodeOwners> {
    return await CodeOwnersResolver.defaultInstance.resolveForRepositoryId(
      data,
    );
  }

  private async buildFileReader(data: {
    repository: CodeRepository | ResolvableRepository;
    branchName: string;
    reader?: CodeHostReader | undefined;
    readFile?: ((filePath: string) => Promise<string | null>) | undefined;
  }): Promise<((filePath: string) => Promise<string | null>) | null> {
    if (data.readFile) {
      return data.readFile;
    }

    if (data.reader) {
      if (!data.reader.canReadCode) {
        return null;
      }

      const reader: CodeHostReader = data.reader;

      return async (filePath: string): Promise<string | null> => {
        const file: { content: string } | null = await reader.getFileContent({
          filePath,
          branchName: data.branchName,
        });

        return file ? file.content : null;
      };
    }

    if (isResolvableRepository(data.repository)) {
      const resolvable: ResolvableRepository = {
        ...data.repository,
        mainBranchName: data.branchName,
      };

      return async (filePath: string): Promise<string | null> => {
        return await CodeRepositoryServiceClass.getRepositoryFileText(
          resolvable,
          filePath,
        );
      };
    }

    const reader: CodeHostReader | null =
      await CodeHostAccess.getReaderForRepository(data.repository);

    if (!reader || !reader.canReadCode) {
      return null;
    }

    return async (filePath: string): Promise<string | null> => {
      const file: { content: string } | null = await reader.getFileContent({
        filePath,
        branchName: data.branchName,
      });

      return file ? file.content : null;
    };
  }

  private getCachedEntry(cacheKey: string): CacheEntry | null {
    if (this.ttlMs === 0) {
      return null;
    }

    const entry: CacheEntry | undefined = this.cache.get(cacheKey);

    if (!entry) {
      return null;
    }

    if (this.now() - entry.fetchedAt >= this.ttlMs) {
      this.cache.delete(cacheKey);
      return null;
    }

    // Refresh recency (LRU): delete and re-insert at the end of Map iteration order.
    this.cache.delete(cacheKey);
    this.cache.set(cacheKey, entry);

    return entry;
  }

  private setCachedEntry(cacheKey: string, entry: CacheEntry): void {
    if (this.ttlMs === 0) {
      return;
    }

    if (this.cache.has(cacheKey)) {
      this.cache.delete(cacheKey);
    }

    while (this.cache.size >= this.maxEntries) {
      const oldestKey: string | undefined = this.cache.oldestKey();

      if (oldestKey === undefined) {
        break;
      }

      this.cache.delete(oldestKey);
    }

    this.cache.set(cacheKey, entry);
  }
}

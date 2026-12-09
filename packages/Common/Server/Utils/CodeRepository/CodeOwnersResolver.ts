import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import { CodeHost } from "../../../Types/CodeRepository/CodeHost";
import ObjectID from "../../../Types/ObjectID";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import {
  CodeOwnersFile,
  parseCodeOwners,
} from "../../../Utils/CodeRepository/CodeOwners";
import CodeRepositoryService, {
  Service as CodeRepositoryServiceClass,
} from "../../Services/CodeRepositoryService";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import CodeHostAccess, { CodeHostReader } from "./CodeHost/CodeHostAccess";
import {
  ResolvedCodeOwners,
  emptyResolvedCodeOwners,
  getCodeOwnersSearchPaths,
  resolveCodeOwnersFromFile,
} from "./CodeOwnersMatching";
import { ResolvableRepository } from "./StackTraceRepoResolver";

// What matches owners without reading a repository, for those who import it from here.
export * from "./CodeOwnersMatching";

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

// Default in-memory CODEOWNERS cache bounds.
export const DEFAULT_CODE_OWNERS_CACHE_TTL_MS: number = 5 * 60 * 1000;
export const DEFAULT_CODE_OWNERS_CACHE_MAX_ENTRIES: number = 256;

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

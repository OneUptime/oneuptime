import CacheGenerations from "../../Infrastructure/CacheGenerations";
import Redis from "../../Infrastructure/Redis";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";
import type { ProjectCatalog } from "./OpenLineageIngest";

/*
 * EACH PROJECT'S CATALOG, KEPT A MINUTE PER SERVER, AND A CHANGE TO ITS
 * TABLES SEEN AT ONCE (#12282).
 *
 * OpenLineage's HTTP transport sends each run event on its own - a task's
 * START, RUNNING and COMPLETE, each Spark job's - and every event was
 * matched against the project's catalog read for it alone: its stores, and
 * up to 50,000 tables read from Postgres and built into entities, on the
 * request, for tables that change a few times a day. A Fivetran sync's end
 * read it again.
 *
 * Each process keeps the catalog it read under the generation its project
 * had when the read began (CacheGenerations, as ProjectStateListCache keeps
 * its lists), for ENTRY_TTL_MS at most, and the events that ask while it is
 * read share the read. A new generation starts when the tables a project's
 * catalog holds change: a collection that found tables, lost some or found
 * one back (TableHealthIngest), a store taken out of Data Observability
 * (DataObservabilityStoreSettings), a store deleted (DataStoreService) -
 * here at once, and on every other server as soon as CacheGenerations tells
 * it. A collection that only rewrites its tables' numbers changes nothing a
 * match reads, and starts none. What starts none is seen within
 * ENTRY_TTL_MS all the same: a table made or deleted through the API, a
 * store archived, renamed or pointed at another database, a write that went
 * round the code above or failed part way.
 *
 * Nothing is kept while Redis is not connected - a change made on another
 * server could not be seen here - nor under a generation Redis did not
 * answer: the catalog is read every time, as before. A read that fails is
 * not kept: the next event reads again.
 *
 * A catalog holds up to 50,000 tables, so the catalogs kept hold
 * MAX_TABLES_KEPT tables at most in all, the catalog used longest ago let
 * go first; one larger than that is not kept.
 *
 * The events share what is kept: a catalog is never changed once read
 * (ProjectCatalog's arrays are read-only).
 */

// A project's catalog, read or being read.
interface CatalogEntry {
  // The project's generation when the read began.
  generation: string;
  // When the read began (ms).
  readAt: number;
  catalog: Promise<ProjectCatalog>;
  // How many tables it holds: 0 while it is read.
  tables: number;
}

export class ProjectCatalogCache {
  // How long a catalog is kept at most, whatever its generation says.
  public static readonly ENTRY_TTL_MS: number = 60 * 1000;

  // How long a project's generation is kept, many times an entry's life.
  public static readonly GENERATION_TTL_SECONDS: number = 24 * 60 * 60;

  // The tables kept in all, over every project's catalog.
  public static readonly MAX_TABLES_KEPT: number = 100_000;

  // The projects whose catalogs are kept at most.
  public static readonly MAX_PROJECTS: number = 10_000;

  private readonly generations: CacheGenerations;

  // Each project's catalog by its id: the one used last, last.
  private readonly entries: Map<string, CatalogEntry> = new Map();

  // The tables of the catalogs kept.
  private tablesKept: number = 0;

  public constructor() {
    this.generations = new CacheGenerations({
      namespace: "data-observability-catalog",
      ttlSeconds: ProjectCatalogCache.GENERATION_TTL_SECONDS,
      maxKeys: ProjectCatalogCache.MAX_PROJECTS,
      description: "Data Observability catalogs",
    });
  }

  /*
   * The project's catalog: as kept, while its generation stands and for
   * ENTRY_TTL_MS at most, or read with `read` (once for all the events that
   * ask together).
   */
  public async getCatalog(
    projectId: ObjectID,
    read: () => Promise<ProjectCatalog>,
  ): Promise<ProjectCatalog> {
    if (!Redis.isConnected()) {
      return await read();
    }

    const key: string = projectId.toString();
    const generation: string = await this.generations.get(key);
    const now: number = Date.now();

    this.letExpiredGo(now);

    const kept: CatalogEntry | undefined = this.entries.get(key);

    if (kept && kept.generation === generation && this.isFresh(kept, now)) {
      // Used last: let go last.
      this.entries.delete(key);
      this.entries.set(key, kept);

      return await kept.catalog;
    }

    // A read that throws at once fails the same way as one that rejects.
    const catalog: Promise<ProjectCatalog> = Promise.resolve().then(read);

    // Under an outage's marker, a change made elsewhere could not be seen.
    if (!CacheGenerations.isSharedGeneration(generation)) {
      return await catalog;
    }

    const entry: CatalogEntry = {
      generation,
      readAt: now,
      catalog,
      tables: 0,
    };

    this.remove(key);
    this.entries.set(key, entry);

    catalog
      .then(
        (read: ProjectCatalog): void => {
          if (this.entries.get(key) !== entry) {
            return;
          }

          entry.tables = read.assets.length;
          this.tablesKept += entry.tables;
          this.keepWithinBounds();
        },
        (): void => {
          // A read that failed is not kept: the next event reads again.
          if (this.entries.get(key) === entry) {
            this.remove(key);
          }
        },
      )
      .catch((err: unknown): void => {
        // Keeping it failed: the events have their catalog all the same.
        logger.error(err);
      });

    return await catalog;
  }

  /*
   * Starts a new generation of each project's catalog: nothing read before
   * is matched against again, here or on any other server. Never throws.
   */
  public async forgetProjects(
    projectIds: Array<ObjectID | string | null | undefined>,
  ): Promise<void> {
    const keys: Array<string> = projectIds
      .map((projectId: ObjectID | string | null | undefined): string => {
        return projectId?.toString() || "";
      })
      .filter((key: string): boolean => {
        return Boolean(key);
      });

    if (keys.length === 0) {
      return;
    }

    for (const key of keys) {
      this.remove(key);
    }

    try {
      await this.generations.bump(keys);
    } catch (err) {
      // CacheGenerations does not throw; this is only ever a safety net.
      logger.error(err);
    }
  }

  // How many tables the catalogs kept hold. For tests.
  public getTablesKept(): number {
    return this.tablesKept;
  }

  // Drops everything this process keeps. For tests.
  public clear(): void {
    this.generations.clear();
    this.entries.clear();
    this.tablesKept = 0;
  }

  private isFresh(entry: CatalogEntry, now: number): boolean {
    return (
      now >= entry.readAt &&
      now - entry.readAt < ProjectCatalogCache.ENTRY_TTL_MS
    );
  }

  private remove(key: string): void {
    const entry: CatalogEntry | undefined = this.entries.get(key);

    if (entry) {
      this.entries.delete(key);
      this.tablesKept -= entry.tables;
    }
  }

  /*
   * The catalogs no event has used for longest come first: those run out
   * are let go, so a project that stopped sending keeps nothing.
   */
  private letExpiredGo(now: number): void {
    for (const [key, entry] of this.entries) {
      if (this.isFresh(entry, now)) {
        return;
      }

      this.remove(key);
    }
  }

  // The catalog used longest ago goes first, while too many tables are kept.
  private keepWithinBounds(): void {
    for (const key of this.entries.keys()) {
      if (
        this.tablesKept <= ProjectCatalogCache.MAX_TABLES_KEPT &&
        this.entries.size <= ProjectCatalogCache.MAX_PROJECTS
      ) {
        return;
      }

      this.remove(key);
    }
  }
}

// This process's catalogs.
const ProjectCatalogs: ProjectCatalogCache = new ProjectCatalogCache();

export default ProjectCatalogs;

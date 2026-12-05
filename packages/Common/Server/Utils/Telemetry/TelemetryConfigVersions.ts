import CacheGenerations from "../../Infrastructure/CacheGenerations";
import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";

/*
 * WHEN A PROJECT'S TELEMETRY CONFIGURATION CHANGED (#12534).
 *
 * Telemetry ingest reads a project's pipelines, drop filters, scrub rules,
 * metric pipeline rules and LLM model prices for its batches, on every
 * server its batches reach (the loaders' PipelineCache), and which projects
 * have each kind at all (ConfiguredProjects). Each was kept a minute, then
 * read again: every configured project's, per kind, once a minute on every
 * server, though it rarely changes - and a rule saved took up to a minute to
 * apply.
 *
 * Every write of these tables now says so. DatabaseService calls the hooks
 * below after each create, update and delete - also a write that skips the
 * services' own hooks - and ContiguousOrder after a move in a list:
 *
 *   1. the project's version of the kind, a new random token, is written to
 *      Valkey (under PROJECT_VERSION_NAMESPACE), once the write is done;
 *   2. then the kind's generation moves (CacheGenerations): every server
 *      hears of it within moments (Pub/Sub), and within
 *      CacheGenerations.SHARED_READ_TTL_MS without it.
 *
 * A server keeps what it read of a project with the kind's generation and
 * the project's version, both read before the configuration is
 * (getVersion, getProjectVersion). While the kind's generation holds,
 * nothing of the kind changed in any project: what was kept is used, with
 * no query and no Valkey read. When it moved, the project's version is read
 * again - from Valkey itself, never from anything a process kept - and only
 * a project whose version moved is read from Postgres again: one query per
 * server for a rule saved, not one per project. The version is written
 * before the generation moves, so a server that sees the generation move
 * reads the version that goes with it.
 *
 * A write that does not say whose project it was (a column written by id),
 * and a project's version Valkey did not take, move the generation of every
 * project of the kind instead: each is read again. A write of nothing but
 * what ingest keeps counting - a drop filter's count of what it dropped,
 * flushed every few seconds by every server - changes no configuration, and
 * moves nothing.
 *
 * What a server keeps is read again after CONFIG_KEPT_WHILE_UNCHANGED_MS
 * all the same, so a write from outside OneUptime - by hand, a migration -
 * is seen then. While the generations cannot be read (Valkey not
 * connected, or not answering), getVersion answers null, and the loaders
 * read again as before: a minute after what they kept was last known
 * current.
 */

// The kinds of telemetry configuration ingest reads, one loader each.
export enum TelemetryConfigKind {
  LogPipelines = "log-pipelines",
  LogDropFilters = "log-drop-filters",
  LogScrubRules = "log-scrub-rules",
  TracePipelines = "trace-pipelines",
  TraceDropFilters = "trace-drop-filters",
  TraceScrubRules = "trace-scrub-rules",
  MetricPipelineRules = "metric-pipeline-rules",
  LlmModelPrices = "llm-model-prices",
}

/*
 * The tables a loader reads, and the kind each belongs to: a pipeline's
 * processors are read with its pipelines.
 */
export const TELEMETRY_CONFIG_TABLES: Readonly<
  Record<string, TelemetryConfigKind>
> = {
  LogPipeline: TelemetryConfigKind.LogPipelines,
  LogPipelineProcessor: TelemetryConfigKind.LogPipelines,
  LogDropFilter: TelemetryConfigKind.LogDropFilters,
  LogScrubRule: TelemetryConfigKind.LogScrubRules,
  TracePipeline: TelemetryConfigKind.TracePipelines,
  TracePipelineProcessor: TelemetryConfigKind.TracePipelines,
  TraceDropFilter: TelemetryConfigKind.TraceDropFilters,
  TraceScrubRule: TelemetryConfigKind.TraceScrubRules,
  MetricPipelineRule: TelemetryConfigKind.MetricPipelineRules,
  LlmModelPrice: TelemetryConfigKind.LlmModelPrices,
};

/*
 * Columns of those tables that ingest keeps counting and never reads: a
 * drop filter's count of what it dropped, and when it last dropped
 * (DropFilterDropRecorder adds to them, with no hooks, every few seconds on
 * every server). A write of these alone changes no configuration.
 */
export const COLUMNS_INGEST_NEVER_READS: ReadonlySet<string> = new Set<string>([
  "droppedCount",
  "lastDroppedAt",
]);

/*
 * Where a kind stands, as every server reads it: what a server kept under
 * it is current while both generations hold.
 */
export interface TelemetryConfigVersion {
  // Moves with every write of the kind, in any project.
  kindGeneration: string;
  // Moves with a write that does not say whose project it was.
  everyProjectGeneration: string;
}

/*
 * How long a server keeps what it read of a project while nothing of the
 * kind changed: then it reads it again all the same, so a write from
 * outside OneUptime - by hand, a migration - is seen then.
 */
export const CONFIG_KEPT_WHILE_UNCHANGED_MS: number = 10 * 60 * 1000;

// What a project's version reads as before any write of it was recorded.
export const DEFAULT_PROJECT_VERSION: string = "0";

/*
 * After a change Valkey did not take, a process reads its generation this
 * long after the change, then this long after that, and so on - each read
 * writes the change to Valkey once it answers (CacheGenerations.get) - and
 * stops once Valkey took it, or after the last.
 */
export const RESEND_AFTER_MS: ReadonlyArray<number> = [
  2 * 1000,
  10 * 1000,
  60 * 1000,
  5 * 60 * 1000,
];

// The column a row's project is held in, on every table above.
const PROJECT_COLUMN: string = "projectId";

// The key of the generation of every project of a kind.
const EVERY_PROJECT_SUFFIX: string = ":*";

export default class TelemetryConfigVersions {
  /*
   * How long a generation and a project's version are kept in Valkey: many
   * times anything a server keeps under them. One that runs out reads as
   * changed, so what was kept under it is read again - never kept longer.
   */
  public static readonly GENERATION_TTL_SECONDS: number = 24 * 60 * 60;

  public static readonly PROJECT_VERSION_NAMESPACE: string =
    "telemetry-config-version";

  private static generations: CacheGenerations = new CacheGenerations({
    namespace: "telemetry-config-generation",
    ttlSeconds: TelemetryConfigVersions.GENERATION_TTL_SECONDS,
    // Two keys a kind.
    maxKeys: 100,
    description: "projects' telemetry configuration",
  });

  // Reads of a project's version under way: callers that ask together share one.
  private static projectVersionReads: Map<string, Promise<string | null>> =
    new Map<string, Promise<string | null>>();

  // The next read of a generation that tells Valkey of its change again, by key.
  private static resends: Map<string, ReturnType<typeof setTimeout>> = new Map<
    string,
    ReturnType<typeof setTimeout>
  >();

  // The kind a table's rows are, or null for a table no loader reads.
  public static getKindOfTable(
    tableName: string | null | undefined,
  ): TelemetryConfigKind | null {
    if (!tableName) {
      return null;
    }

    return Object.prototype.hasOwnProperty.call(
      TELEMETRY_CONFIG_TABLES,
      tableName,
    )
      ? TELEMETRY_CONFIG_TABLES[tableName]!
      : null;
  }

  /*
   * Where a kind stands, as every server reads it - or null while that
   * cannot be known (Valkey not connected, or not answering): a change made
   * in another process could not be seen. Never throws.
   */
  public static async getVersion(
    kind: TelemetryConfigKind,
  ): Promise<TelemetryConfigVersion | null> {
    if (!Redis.isConnected()) {
      return null;
    }

    try {
      const [kindGeneration, everyProjectGeneration]: [string, string] =
        await Promise.all([
          this.generations.get(kind),
          this.generations.get(this.getEveryProjectKey(kind)),
        ]);

      if (
        !CacheGenerations.isSharedGeneration(kindGeneration) ||
        !CacheGenerations.isSharedGeneration(everyProjectGeneration)
      ) {
        return null;
      }

      return {
        kindGeneration: kindGeneration,
        everyProjectGeneration: everyProjectGeneration,
      };
    } catch (err) {
      logger.debug(err);
      return null;
    }
  }

  // The same version: nothing of the kind changed between the two reads.
  public static isSameVersion(
    a: TelemetryConfigVersion | null | undefined,
    b: TelemetryConfigVersion | null | undefined,
  ): boolean {
    if (!a || !b) {
      return !a && !b;
    }

    return (
      a.kindGeneration === b.kindGeneration &&
      a.everyProjectGeneration === b.everyProjectGeneration
    );
  }

  /*
   * A project's version of a kind, read from Valkey itself (callers that
   * ask together share one read): DEFAULT_PROJECT_VERSION before any write
   * of it was recorded, null when it cannot be read. Never throws.
   */
  public static async getProjectVersion(
    kind: TelemetryConfigKind,
    projectId: string,
  ): Promise<string | null> {
    const key: string = this.getProjectKey(kind, projectId);
    const pending: Promise<string | null> | undefined =
      this.projectVersionReads.get(key);

    if (pending) {
      return await pending;
    }

    const read: Promise<string | null> = (async (): Promise<string | null> => {
      try {
        return (
          (await GlobalCache.getString(this.PROJECT_VERSION_NAMESPACE, key)) ||
          DEFAULT_PROJECT_VERSION
        );
      } catch (err) {
        logger.debug(err);
        return null;
      }
    })().finally((): void => {
      if (this.projectVersionReads.get(key) === read) {
        this.projectVersionReads.delete(key);
      }
    });

    this.projectVersionReads.set(key, read);

    return await read;
  }

  /*
   * The projects' configuration of a kind changed: each project's version
   * moves, then the kind's generation - or, with no project named or a
   * version Valkey did not take, the generation of every project of the
   * kind. Never throws.
   */
  public static async changed(
    kind: TelemetryConfigKind,
    projectIds: Array<string>,
  ): Promise<void> {
    try {
      const keys: Array<string> = Array.from(
        new Set<string>(
          projectIds
            .map((projectId: string): string => {
              return projectId.trim().toLowerCase();
            })
            .filter((projectId: string): boolean => {
              return projectId.length > 0;
            }),
        ),
      ).map((projectId: string): string => {
        return this.getProjectKey(kind, projectId);
      });

      if (keys.length === 0) {
        await this.changedForEveryProject(kind);
        return;
      }

      const version: string = CacheGenerations.newToken();

      try {
        await GlobalCache.setStrings(
          this.PROJECT_VERSION_NAMESPACE,
          keys.map((key: string): { key: string; value: string } => {
            return { key: key, value: version };
          }),
          { expiresInSeconds: this.GENERATION_TTL_SECONDS },
        );
      } catch (err) {
        logger.warn(
          `Telemetry configuration: Valkey did not take which projects' ${kind} changed, so every project's ${kind} is read again: ${err instanceof Error ? err.message : String(err)}`,
        );
        await this.changedForEveryProject(kind);
        return;
      }

      await this.bump(kind);
    } catch (err) {
      // A change that cannot be told is seen when what was kept runs out.
      logger.error(err);
    }
  }

  /*
   * Every project's configuration of a kind may have changed (a write that
   * does not say whose): each is read again. Never throws.
   */
  public static async changedForEveryProject(
    kind: TelemetryConfigKind,
  ): Promise<void> {
    try {
      await this.bump(this.getEveryProjectKey(kind));
    } catch (err) {
      logger.error(err);
    }
  }

  // After a row is created. Never throws.
  public static async afterCreate(data: {
    tableName: string | null | undefined;
    row: unknown;
  }): Promise<void> {
    await this.afterRowsWritten(data.tableName, [data.row]);
  }

  /*
   * After rows are updated - also when the update failed part way, after a
   * row was written; with no row matched, or nothing written but what
   * ingest keeps counting, nothing changed. Never throws.
   */
  public static async afterUpdate(data: {
    tableName: string | null | undefined;
    rows: Array<unknown>;
    written?: unknown;
  }): Promise<void> {
    if (this.isOnlyWhatIngestCounts(data.written)) {
      return;
    }

    await this.afterRowsWritten(data.tableName, data.rows, data.written);
  }

  // After rows are deleted, with their projects as read before. Never throws.
  public static async afterDelete(data: {
    tableName: string | null | undefined;
    rows: Array<unknown>;
  }): Promise<void> {
    await this.afterRowsWritten(data.tableName, data.rows);
  }

  /*
   * After a write that skips the hooks (a column written by id): it does
   * not say whose project it was, so every project's of the kind - unless
   * it wrote nothing but what ingest keeps counting. Never throws.
   */
  public static async afterWriteWithoutHooks(data: {
    tableName: string | null | undefined;
    written: unknown;
  }): Promise<void> {
    const kind: TelemetryConfigKind | null = this.getKindOfTable(
      data.tableName,
    );

    if (!kind || this.isOnlyWhatIngestCounts(data.written)) {
      return;
    }

    await this.changedForEveryProject(kind);
  }

  // Forget what this process keeps: for tests.
  public static clear(): void {
    this.generations.clear();
    this.projectVersionReads.clear();

    for (const timer of this.resends.values()) {
      clearTimeout(timer);
    }

    this.resends.clear();
  }

  /*
   * The projects of rows written to a table, and - should an update move a
   * row to another project - the one it was written to. A row whose project
   * is not known changes every project's.
   */
  private static async afterRowsWritten(
    tableName: string | null | undefined,
    rows: Array<unknown>,
    written?: unknown,
  ): Promise<void> {
    const kind: TelemetryConfigKind | null = this.getKindOfTable(tableName);

    if (!kind || rows.length === 0) {
      return;
    }

    const projectIds: Array<string> = [];

    for (const row of rows) {
      const projectId: string = this.getProjectIdOf(row);

      if (!projectId) {
        await this.changedForEveryProject(kind);
        return;
      }

      projectIds.push(projectId);
    }

    const writtenProjectId: string = this.getProjectIdOf(written);

    if (writtenProjectId) {
      projectIds.push(writtenProjectId);
    }

    await this.changed(kind, projectIds);
  }

  /*
   * Whether a write wrote columns, and only ones ingest keeps counting and
   * never reads (COLUMNS_INGEST_NEVER_READS). A write that says nothing of
   * what it wrote may have written anything.
   */
  private static isOnlyWhatIngestCounts(written: unknown): boolean {
    if (!written || typeof written !== "object") {
      return false;
    }

    const columns: Array<string> = Object.keys(written).filter(
      (column: string): boolean => {
        return (written as Record<string, unknown>)[column] !== undefined;
      },
    );

    return (
      columns.length > 0 &&
      columns.every((column: string): boolean => {
        return COLUMNS_INGEST_NEVER_READS.has(column);
      })
    );
  }

  private static getProjectIdOf(row: unknown): string {
    if (!row || typeof row !== "object") {
      return "";
    }

    const value: unknown = (row as Record<string, unknown>)[PROJECT_COLUMN];

    if (value === null || value === undefined) {
      return "";
    }

    return String(value).trim().toLowerCase();
  }

  /*
   * Moves a generation. When Valkey does not take it, this process counts
   * it at once (CacheGenerations keeps its own part) and writes it to
   * Valkey the next time it reads the generation while Valkey answers -
   * which a server that writes the configuration but ingests none may never
   * do: it reads it a few times on its own (RESEND_AFTER_MS), so every other
   * server hears of the change once Valkey answers again.
   */
  private static async bump(key: string): Promise<void> {
    await this.generations.bump([key]);

    if (this.generations.hasUnsentChange(key)) {
      this.scheduleResend(key, 0);
    } else {
      this.stopResend(key);
    }
  }

  private static scheduleResend(key: string, attempt: number): void {
    // A new change starts the reads over: each is told a while after it.
    this.stopResend(key);

    const delayMs: number | undefined = RESEND_AFTER_MS[attempt];

    if (delayMs === undefined) {
      return;
    }

    const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
      // Reading a generation writes a change Valkey did not take.
      void this.generations
        .get(key)
        .catch((): void => {
          // Read again at the next attempt.
        })
        .finally((): void => {
          if (this.resends.get(key) !== timer) {
            return;
          }

          if (this.generations.hasUnsentChange(key)) {
            this.scheduleResend(key, attempt + 1);
          } else {
            this.resends.delete(key);
          }
        });
    }, delayMs);

    timer.unref?.();
    this.resends.set(key, timer);
  }

  private static stopResend(key: string): void {
    const timer: ReturnType<typeof setTimeout> | undefined =
      this.resends.get(key);

    if (timer) {
      clearTimeout(timer);
      this.resends.delete(key);
    }
  }

  private static getProjectKey(
    kind: TelemetryConfigKind,
    projectId: string,
  ): string {
    return `${kind}:${projectId.trim().toLowerCase()}`;
  }

  private static getEveryProjectKey(kind: TelemetryConfigKind): string {
    return `${kind}${EVERY_PROJECT_SUFFIX}`;
  }
}

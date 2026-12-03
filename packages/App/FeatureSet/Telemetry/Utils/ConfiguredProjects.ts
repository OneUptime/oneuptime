import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "Common/Server/Services/DatabaseService";
import logger from "Common/Server/Utils/Logger";
import ProjectSet from "Common/Server/Utils/Telemetry/ProjectSet";
import TelemetryConfigVersions, {
  CONFIG_KEPT_WHILE_UNCHANGED_MS,
  TelemetryConfigKind,
  TelemetryConfigVersion,
} from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";
import DatabaseNotConnectedException from "Common/Types/Exception/DatabaseNotConnectedException";
import ObjectID from "Common/Types/ObjectID";

// A model with a projectId and an isEnabled column.
export type ConfigModelType = { new (): BaseModel };

/*
 * WHICH PROJECTS HAVE A TELEMETRY CONFIGURATION OF A KIND (#12281).
 *
 * Every ingest batch asks for its project's configuration of its signal:
 * pipelines, drop filters and scrub rules for logs; those and LLM model
 * prices for traces; pipeline rules for metrics. Each loader keeps a
 * project's for a minute, then reads it again, and on every server its
 * batches reach: each server read the configuration of every project
 * sending to it, eight queries a project a minute, nearly all of them
 * finding nothing, since most projects configure none of it.
 *
 * Which projects have an enabled row of a kind is now read with ONE query
 * for every project, once a minute per server (ProjectSet, as
 * TelemetryIngestAttributionSettings reads which projects have budgets).
 * A project not in it has none, and no query is made. Only a project with
 * one is read on its own, as before.
 *
 * A row saved is in the set within a minute on every server, as it was in
 * a project's own configuration before (a minute a project): a set is read
 * again 55 seconds after its last read, and is not used more than 5 seconds
 * past that while it is read again - the batch waits for the read. A read
 * that fails keeps what was read last. While nothing was ever read - the
 * first read failed, or Postgres is not connected - each project is read on
 * its own, as before: "not known" is never taken for "none", so no batch
 * goes without its scrub rules because a set could not be read.
 *
 * A set is now read again when a write of its kind says so, not every
 * minute (#12534): it is kept with where its kind stood when it was read
 * (TelemetryConfigVersions), for up to CONFIG_KEPT_WHILE_UNCHANGED_MS, and
 * read again - the batch waits for the read - once any project's
 * configuration of the kind changed, on every server within moments. While
 * where the kind stands cannot be read, a set is read again every minute,
 * as before; once it can be read again, the set is read again at once.
 */

// Together a minute: a set is never used more than a minute after its read.
export const CONFIGURED_PROJECTS_TTL_MS: number = 55 * 1000;
export const CONFIGURED_PROJECTS_MAX_STALE_MS: number = 5 * 1000;
export const CONFIGURED_PROJECTS_FAILED_READ_TTL_MS: number = 10 * 1000;
const FAILED_READ_LOG_INTERVAL_MS: number = 60 * 1000;

export default class ConfiguredProjects {
  /*
   * Reads which projects have an enabled row of a model: the project ids,
   * in lower case. Replaced in tests.
   */
  public static readProjectIds: (
    modelType: ConfigModelType,
  ) => Promise<Set<string>> = async (
    modelType: ConfigModelType,
  ): Promise<Set<string>> => {
    /*
     * The repository throws DatabaseNotConnectedException while Postgres is
     * not connected. A soft-deleted row is left out, as in any read of the
     * model.
     */
    const rows: Array<{ projectId: string | null }> =
      await new DatabaseService<BaseModel>(modelType)
        .getRepository()
        .createQueryBuilder("row")
        .select("row.projectId", "projectId")
        .distinct(true)
        .where("row.isEnabled = :isEnabled", { isEnabled: true })
        .getRawMany();

    const projectIds: Set<string> = new Set<string>();

    for (const row of rows) {
      if (row.projectId) {
        projectIds.add(String(row.projectId).toLowerCase());
      }
    }

    return projectIds;
  };

  private static all: Set<ConfiguredProjects> = new Set<ConfiguredProjects>();
  private static failedReadLastLoggedAt: number = Number.NEGATIVE_INFINITY;

  private readonly projects: ProjectSet;
  // The kind whose writes say when to read the set again.
  private readonly kind: TelemetryConfigKind | null;
  // Where the kind stands could not be read the last time it was asked.
  private wasVersionUnreadable: boolean = false;

  public constructor(data: {
    modelType: ConfigModelType;
    // What a project has, for the log: "log drop filters".
    what: string;
    kind?: TelemetryConfigKind | undefined;
  }) {
    this.kind = data.kind || null;
    this.projects = new ProjectSet(
      `which projects have ${data.what}`,
      (): Promise<Set<string>> => {
        return ConfiguredProjects.readProjectIds(data.modelType);
      },
      (what: string, err: unknown): void => {
        ConfiguredProjects.logFailedRead(what, err);
      },
      CONFIGURED_PROJECTS_TTL_MS,
      CONFIGURED_PROJECTS_FAILED_READ_TTL_MS,
      CONFIGURED_PROJECTS_MAX_STALE_MS,
      CONFIG_KEPT_WHILE_UNCHANGED_MS,
    );

    ConfiguredProjects.all.add(this);
  }

  /*
   * Whether a project may have an enabled row: false only when the set
   * was read and the project is not in it.
   */
  public async mayHave(projectId: ObjectID | string): Promise<boolean> {
    return (await this.has(projectId)) !== false;
  }

  /*
   * Whether a project has an enabled row, as far as this server knows: true
   * when the set was read and lists it, false when it was read and does
   * not, null while it was never read. A batch is not stored without the
   * scrub rules a project is known to have (#12550).
   */
  public async has(projectId: ObjectID | string): Promise<boolean | null> {
    const projectIds: Set<string> | null = await this.projects.getIfRead(
      await this.getVersion(),
    );

    if (projectIds === null) {
      return null;
    }

    return projectIds.has(projectId.toString().toLowerCase());
  }

  // Forget this set, so the next batch waits for a read: for tests.
  public clear(): void {
    this.projects.clear();
    this.wasVersionUnreadable = false;
  }

  /*
   * Where the kind stands, as the set's version: null while it cannot be
   * read (the set is read every minute then, as before). Once it can be
   * read again, the set is read again: a change made meanwhile may never
   * have been told.
   */
  private async getVersion(): Promise<string | null> {
    if (!this.kind) {
      return null;
    }

    const version: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(this.kind);

    if (!version) {
      this.wasVersionUnreadable = true;
      return null;
    }

    if (this.wasVersionUnreadable) {
      this.wasVersionUnreadable = false;
      this.projects.forget();
    }

    return `${version.kindGeneration}|${version.everyProjectGeneration}`;
  }

  // Forget every set: for tests.
  public static clearAll(): void {
    for (const configured of ConfiguredProjects.all) {
      configured.clear();
    }

    ConfiguredProjects.failedReadLastLoggedAt = Number.NEGATIVE_INFINITY;
  }

  private static logFailedRead(what: string, err: unknown): void {
    // Not connected (yet): each project is read on its own until it is.
    if (err instanceof DatabaseNotConnectedException) {
      return;
    }

    const now: number = Date.now();

    if (
      now - ConfiguredProjects.failedReadLastLoggedAt <
      FAILED_READ_LOG_INTERVAL_MS
    ) {
      return;
    }

    ConfiguredProjects.failedReadLastLoggedAt = now;
    logger.warn(
      `Telemetry ingest: could not read ${what}; what was read last is used, or each project is read on its own until it can be`,
    );
    logger.warn(err);
  }
}

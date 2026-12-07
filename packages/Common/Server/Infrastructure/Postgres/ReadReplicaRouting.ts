import PostgresAppInstance from "../PostgresDatabase";
import Redis, { ClientType } from "../Redis";
import logger from "../../Utils/Logger";
import AppMetrics from "../../Utils/Telemetry/AppMetrics";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../Types/ObjectID";
import { QueryRunner } from "typeorm";

/*
 * WHICH READS THE READ REPLICA SERVES (#12186).
 *
 * An install can run a Postgres read replica beside its primary
 * (DATABASE_READ_REPLICA_HOST, which the Helm chart sets whenever
 * CloudNativePG runs more than one instance). No read asked for it, so its
 * standbys sat idle. Now the API reads from it:
 *
 *  - the count of a list, and a count (BaseAPI's get-list and count), of
 *    any table;
 *  - the page of a list, and a record by its id (BaseAPI's get-list and
 *    get-item), of the tables that only grow (LISTS_FROM_REPLICA:
 *    timelines, activity feeds, logs) - written by the jobs behind an
 *    incident or a message, rarely changed after, read page by page;
 *
 * and only where that cannot show anyone less than they have just done:
 *
 *  - never right after the reader's own write: a person, API key, MCP
 *    client or workflow that wrote anything in the last
 *    READ_YOUR_WRITES_WINDOW_IN_MS reads from the primary (markWrite, from
 *    DatabaseService's writes, as each starts and once it is done);
 *  - never right after a write to the table in the project, by anyone - a
 *    job's included: a page open on the table hears of the change
 *    (Realtime) and reads it again at once, from the primary (markWrite,
 *    and markTableWrite as the change is announced);
 *  - never from a replica further behind than MAX_LAG_IN_MS, or cut off
 *    from the primary, asked on the very connection that would serve the
 *    read (isCaughtUp, from DatabaseService's withReadRepository);
 *  - never when those marks cannot be read or written (Valkey unreachable
 *    or slow): every such read is the primary's for a window.
 *
 * A write's marks last at least half the window after it is done, and a
 * replica that serves is at most MAX_LAG_IN_MS behind, so the replica has
 * every write whose marks are gone.
 *
 * A record read by its id that the replica does not have is read again
 * from the primary before the API says it is not there (BaseAPI.getItem).
 *
 * Without a read replica none of this runs: no mark is written or read, no
 * read moves, and no statement is added.
 */

export interface ReadReplicaRoutingStats {
  // Reads the replica served.
  servedByReplica: number;
  // Reads kept on the primary by a write in the window (the marks).
  keptOnPrimaryForWrites: number;
  // Reads kept on the primary by a replica too far behind, or that could not say.
  keptOnPrimaryForLag: number;
  // Reads kept on the primary because the marks could not be asked.
  keptOnPrimaryForMarks: number;
}

export enum ReadReplicaRoutingOutcome {
  Replica = "replica",
  PrimaryRecentWrite = "primary_recent_write",
  PrimaryReplicaBehind = "primary_replica_behind",
  PrimaryMarksUnavailable = "primary_marks_unavailable",
}

export default class ReadReplicaRouting {
  /*
   * How long a write keeps its writer's reads, and the reads of its table in
   * its project, on the primary. Several times MAX_LAG_IN_MS: a replica
   * allowed to serve has what was written longer ago than that.
   */
  public static readonly READ_YOUR_WRITES_WINDOW_IN_MS: number = 5000;

  // How far behind the primary a replica may be and still serve a read.
  public static readonly MAX_LAG_IN_MS: number = 1000;

  /*
   * How long a mark may take to write or read before the read is the
   * primary's, and the write goes on without it.
   */
  public static readonly MARK_TIMEOUT_IN_MS: number = 100;

  // Marks this process remembers having written, before it forgets the oldest.
  public static readonly MAX_REMEMBERED_MARKS: number = 10_000;

  /*
   * The tables whose pages and records - not only their counts - the replica
   * serves: those that only grow. A row is written once, by the job that
   * moved an incident on or sent a message, and at most has its outcome
   * written later (a message delivered); its readers read them page by page.
   * Not the calendar feeds, the threat and blocklist feeds or anything else
   * named a feed or a log that people edit.
   */
  public static readonly LISTS_FROM_REPLICA: ReadonlySet<string> =
    new Set<string>([
      // What happened to a record, state by state.
      "IncidentStateTimeline",
      "AlertStateTimeline",
      "ScheduledMaintenanceStateTimeline",
      "MonitorStatusTimeline",
      "IncidentEpisodeStateTimeline",
      "AlertEpisodeStateTimeline",
      "NetworkSiteStatusTimeline",
      "OnCallDutyPolicyExecutionLogTimeline",
      "UserOnCallLogTimeline",
      // Activity feeds.
      "IncidentFeed",
      "AlertFeed",
      "ScheduledMaintenanceFeed",
      "MonitorFeed",
      "IncidentEpisodeFeed",
      "AlertEpisodeFeed",
      "OnCallDutyPolicyFeed",
      "ServiceFeed",
      "ServiceLevelObjectiveFeed",
      "SecurityCaseFeed",
      "DataSecurityIssueFeed",
      "DataAssetFeed",
      "DataStoreFeed",
      "DatabaseServerFeed",
      "HostFeed",
      "DockerHostFeed",
      "DockerSwarmClusterFeed",
      "PodmanHostFeed",
      "KubernetesClusterFeed",
      "CephClusterFeed",
      "StorageArrayFeed",
      "ProxmoxClusterFeed",
      "VMwareVCenterFeed",
      "XcpNgPoolFeed",
      "OpenStackCloudFeed",
      "CloudAccountFeed",
      "CloudResourceFeed",
      // What was sent, to whom, and how it went; what ran.
      "SmsLog",
      "EmailLog",
      "CallLog",
      "PushNotificationLog",
      "WhatsAppLog",
      "TelegramLog",
      "WebhookLog",
      "IncomingCallLog",
      "WorkspaceNotificationLog",
      "UserOnCallLog",
      "OnCallDutyPolicyExecutionLog",
      "WorkflowLog",
      "LlmLog",
      "ProjectSCIMLog",
      "StatusPageSCIMLog",
      "AIRunEvent",
    ]);

  /*
   * How far the replica the connection reached is behind the primary, in
   * milliseconds:
   *  - none if it is no standby (the primary, or a standby promoted);
   *  - not known (NULL) if it streams from no primary - cut off, it would
   *    say it had replayed all it received, however long ago;
   *  - none if it has replayed all it received;
   *  - else the age of the last transaction it replayed (NULL if none since
   *    it started).
   * Every role may ask: pg_stat_wal_receiver shows any role that a WAL
   * receiver runs, and only pg_read_all_stats its details.
   */
  public static readonly LAG_QUERY: string = [
    `SELECT CASE`,
    `WHEN NOT pg_is_in_recovery() THEN 0`,
    `WHEN NOT EXISTS (SELECT 1 FROM pg_stat_wal_receiver) THEN NULL`,
    `WHEN pg_last_wal_receive_lsn() = pg_last_wal_replay_lsn() THEN 0`,
    `ELSE GREATEST(0, FLOOR(EXTRACT(EPOCH FROM (clock_timestamp() - pg_last_xact_replay_timestamp())) * 1000))`,
    `END AS "lagInMs"`,
  ].join(" ");

  private static stats: ReadReplicaRoutingStats =
    ReadReplicaRouting.getEmptyStats();

  // Marks this process wrote, by key: when, so as not to write them again.
  private static marked: Map<string, number> = new Map<string, number>();

  /*
   * Until when this process neither reads nor writes marks, and its reads
   * are the primary's: set when Valkey failed to answer for one.
   */
  private static marksUnavailableUntil: number = 0;

  /*
   * Whether the live DataSource has a read replica to route to
   * (PostgresAppInstance.hasReadReplica); never throws, so a write never
   * fails for asking.
   */
  public static hasReadReplica(): boolean {
    try {
      return (
        typeof PostgresAppInstance.hasReadReplica === "function" &&
        PostgresAppInstance.hasReadReplica()
      );
    } catch {
      return false;
    }
  }

  // Who a read or a write is by, if anyone: the key of their mark.
  public static getActorKey(
    props: DatabaseCommonInteractionProps | undefined,
  ): string | null {
    if (!props) {
      return null;
    }

    if (props.userId) {
      return `user:${props.userId.toString()}`;
    }

    if (props.apiKeyId) {
      return `api-key:${props.apiKeyId.toString()}`;
    }

    if (props.mcpOAuthGrantId) {
      return `mcp:${props.mcpOAuthGrantId.toString()}`;
    }

    if (props.workflowId) {
      return `workflow:${props.workflowId.toString()}`;
    }

    return null;
  }

  public static getActorMarkKey(actorKey: string): string {
    return `read-replica:wrote:actor:${actorKey}`;
  }

  public static getTableMarkKey(tenantId: ObjectID, tableName: string): string {
    return `read-replica:wrote:table:${tenantId.toString()}:${tableName}`;
  }

  // Whether the replica serves the pages and records of the table too.
  public static readsListsFromReplica(tableName: string): boolean {
    return ReadReplicaRouting.LISTS_FROM_REPLICA.has(tableName);
  }

  /*
   * Whether a read of the API's - one project's, by someone - may be the
   * replica's (see the top of this file): there is one, and neither the
   * reader nor anyone writing to the table in the project wrote in the
   * window. A read across projects, by no one, or that cannot ask is the
   * primary's.
   */
  public static async mayReadFromReplica(data: {
    props: DatabaseCommonInteractionProps | undefined;
    tableName: string;
  }): Promise<boolean> {
    if (!ReadReplicaRouting.hasReadReplica()) {
      return false;
    }

    const props: DatabaseCommonInteractionProps | undefined = data.props;

    if (!props || !props.tenantId || props.isMultiTenantRequest) {
      return false;
    }

    const actorKey: string | null = ReadReplicaRouting.getActorKey(props);

    if (!actorKey) {
      return false;
    }

    const client: ClientType | null = ReadReplicaRouting.getMarksClient();

    if (!client) {
      ReadReplicaRouting.count(
        ReadReplicaRoutingOutcome.PrimaryMarksUnavailable,
      );
      return false;
    }

    let marks: Array<string | null>;

    try {
      marks = await ReadReplicaRouting.withinMarkTimeout(
        client.mget(
          ReadReplicaRouting.getActorMarkKey(actorKey),
          ReadReplicaRouting.getTableMarkKey(props.tenantId, data.tableName),
        ),
      );
    } catch (err) {
      ReadReplicaRouting.setMarksUnavailable("read", err);
      ReadReplicaRouting.count(
        ReadReplicaRoutingOutcome.PrimaryMarksUnavailable,
      );
      return false;
    }

    if (
      !Array.isArray(marks) ||
      marks.some((mark: string | null): boolean => {
        return mark !== null && mark !== undefined;
      })
    ) {
      ReadReplicaRouting.count(ReadReplicaRoutingOutcome.PrimaryRecentWrite);
      return false;
    }

    return true;
  }

  /*
   * Marks a write: its writer's reads, and the reads of the table in the
   * projects it writes in, are the primary's for the window. Called as the
   * write starts and once it is done (DatabaseService). Nothing without a
   * read replica. Never fails the write: a mark it cannot write keeps this
   * process's reads on the primary instead.
   */
  public static async markWrite(data: {
    props: DatabaseCommonInteractionProps | undefined;
    tableName: string;
    tenantIds?: Array<ObjectID> | undefined;
  }): Promise<void> {
    if (!ReadReplicaRouting.hasReadReplica()) {
      return;
    }

    const keys: Set<string> = new Set<string>();
    const actorKey: string | null = ReadReplicaRouting.getActorKey(data.props);

    if (actorKey) {
      keys.add(ReadReplicaRouting.getActorMarkKey(actorKey));
    }

    const tenantIds: Array<ObjectID> = [...(data.tenantIds || [])];

    if (data.props?.tenantId) {
      tenantIds.push(data.props.tenantId);
    }

    for (const tenantId of tenantIds) {
      keys.add(ReadReplicaRouting.getTableMarkKey(tenantId, data.tableName));
    }

    await ReadReplicaRouting.writeMarks([...keys]);
  }

  /*
   * Marks a write to the table in the project, as its change is announced
   * (DatabaseService.onTriggerRealtime): a page open on it reads it again at
   * once, from the primary. Nothing without a read replica.
   */
  public static async markTableWrite(data: {
    tenantId: ObjectID;
    tableName: string;
  }): Promise<void> {
    if (!ReadReplicaRouting.hasReadReplica()) {
      return;
    }

    await ReadReplicaRouting.writeMarks([
      ReadReplicaRouting.getTableMarkKey(data.tenantId, data.tableName),
    ]);
  }

  /*
   * Whether the replica the connection reached is close enough behind the
   * primary to serve a read on it (LAG_QUERY, MAX_LAG_IN_MS). Not when it
   * cannot say. A connection that failed is thrown, as a read on it would
   * be (DatabaseService's withReadRepository reads from the primary then,
   * and counts it as a fallback).
   */
  public static async isCaughtUp(queryRunner: QueryRunner): Promise<boolean> {
    let rows: Array<Record<string, unknown>>;

    try {
      rows = await queryRunner.query(ReadReplicaRouting.LAG_QUERY);
    } catch (err) {
      if (PostgresAppInstance.isReadReplicaFailoverError(err)) {
        throw err;
      }

      logger.debug(
        `ReadReplicaRouting: could not ask the read replica how far behind it is; reading from the primary: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return false;
    }

    const lag: unknown = Array.isArray(rows) ? rows[0]?.["lagInMs"] : null;

    if (lag === null || lag === undefined || lag === "") {
      return false;
    }

    const lagInMs: number = Number(lag);

    return (
      Number.isFinite(lagInMs) && lagInMs <= ReadReplicaRouting.MAX_LAG_IN_MS
    );
  }

  public static recordServedByReplica(): void {
    ReadReplicaRouting.count(ReadReplicaRoutingOutcome.Replica);
  }

  public static recordKeptOnPrimaryForLag(): void {
    ReadReplicaRouting.count(ReadReplicaRoutingOutcome.PrimaryReplicaBehind);
  }

  public static getStats(): ReadReplicaRoutingStats {
    return { ...ReadReplicaRouting.stats };
  }

  public static resetForTests(): void {
    ReadReplicaRouting.stats = ReadReplicaRouting.getEmptyStats();
    ReadReplicaRouting.marked.clear();
    ReadReplicaRouting.marksUnavailableUntil = 0;
  }

  private static getEmptyStats(): ReadReplicaRoutingStats {
    return {
      servedByReplica: 0,
      keptOnPrimaryForWrites: 0,
      keptOnPrimaryForLag: 0,
      keptOnPrimaryForMarks: 0,
    };
  }

  private static count(outcome: ReadReplicaRoutingOutcome): void {
    switch (outcome) {
      case ReadReplicaRoutingOutcome.Replica:
        ReadReplicaRouting.stats.servedByReplica++;
        break;
      case ReadReplicaRoutingOutcome.PrimaryRecentWrite:
        ReadReplicaRouting.stats.keptOnPrimaryForWrites++;
        break;
      case ReadReplicaRoutingOutcome.PrimaryReplicaBehind:
        ReadReplicaRouting.stats.keptOnPrimaryForLag++;
        break;
      case ReadReplicaRoutingOutcome.PrimaryMarksUnavailable:
        ReadReplicaRouting.stats.keptOnPrimaryForMarks++;
        break;
    }

    try {
      AppMetrics.getDbReadReplicaRoutingCounter().add(1, {
        "db.system.name": "postgresql",
        outcome: outcome,
      });
    } catch {
      // A metric never fails a read.
    }
  }

  /*
   * Writes the marks, each with the window as its time to live - but one
   * this process wrote in the last half window, which is still there for
   * at least half a window more.
   */
  private static async writeMarks(keys: Array<string>): Promise<void> {
    try {
      await ReadReplicaRouting.writeDueMarks(keys);
    } catch (err) {
      // Never fails the write that marks.
      ReadReplicaRouting.setMarksUnavailable("write", err);
    }
  }

  private static async writeDueMarks(keys: Array<string>): Promise<void> {
    const now: number = Date.now();
    const halfWindow: number =
      ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS / 2;
    const due: Array<string> = keys.filter((key: string): boolean => {
      const markedAt: number | undefined = ReadReplicaRouting.marked.get(key);
      return markedAt === undefined || now - markedAt >= halfWindow;
    });

    if (due.length === 0) {
      return;
    }

    const client: ClientType | null = ReadReplicaRouting.getMarksClient();

    if (!client) {
      // This process's reads are the primary's meanwhile (getMarksClient).
      return;
    }

    try {
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      for (const key of due) {
        pipeline.set(
          key,
          "1",
          "PX",
          ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS,
        );
      }

      const results: Array<[Error | null, unknown]> | null =
        await ReadReplicaRouting.withinMarkTimeout(pipeline.exec());

      const failed: [Error | null, unknown] | undefined = (results || []).find(
        (result: [Error | null, unknown]): boolean => {
          return Boolean(result[0]);
        },
      );

      if (!results || failed) {
        throw failed?.[0] || new Error("Valkey did not answer.");
      }
    } catch (err) {
      ReadReplicaRouting.setMarksUnavailable("write", err);
      return;
    }

    if (
      ReadReplicaRouting.marked.size >= ReadReplicaRouting.MAX_REMEMBERED_MARKS
    ) {
      for (const [key, markedAt] of ReadReplicaRouting.marked) {
        if (now - markedAt >= halfWindow) {
          ReadReplicaRouting.marked.delete(key);
        }
      }

      if (
        ReadReplicaRouting.marked.size >=
        ReadReplicaRouting.MAX_REMEMBERED_MARKS
      ) {
        ReadReplicaRouting.marked.clear();
      }
    }

    for (const key of due) {
      ReadReplicaRouting.marked.set(key, now);
    }
  }

  /*
   * The Valkey client to read and write marks with: none while it is not
   * connected, or for a window after it failed to answer for a mark.
   */
  private static getMarksClient(): ClientType | null {
    if (Date.now() < ReadReplicaRouting.marksUnavailableUntil) {
      return null;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    return client;
  }

  private static setMarksUnavailable(
    action: "read" | "write",
    err: unknown,
  ): void {
    ReadReplicaRouting.marksUnavailableUntil =
      Date.now() + ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS;

    logger.warn(
      `ReadReplicaRouting: could not ${action} the marks of recent writes in Valkey; this process reads from the primary for the next ${
        ReadReplicaRouting.READ_YOUR_WRITES_WINDOW_IN_MS
      } ms: ${err instanceof Error ? err.message : String(err)}`,
    );
  }

  private static async withinMarkTimeout<T>(promise: Promise<T>): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    try {
      return await Promise.race([
        promise,
        new Promise<T>(
          (_resolve: (value: T) => void, reject: (reason: Error) => void) => {
            timer = setTimeout(() => {
              reject(
                new Error(
                  `Valkey took longer than ${ReadReplicaRouting.MARK_TIMEOUT_IN_MS} ms.`,
                ),
              );
            }, ReadReplicaRouting.MARK_TIMEOUT_IN_MS);
          },
        ),
      ]);
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }
}

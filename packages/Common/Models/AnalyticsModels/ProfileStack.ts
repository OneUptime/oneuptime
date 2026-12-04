import AnalyticsBaseModel from "./AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsTableEngine from "../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import AnalyticsTableColumn from "../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { ColumnAccessControl } from "../../Types/BaseDatabase/AccessControl";
import ObjectID from "../../Types/ObjectID";

/*
 * EACH PROFILE STACK'S FRAMES, STORED ONCE A PROJECT (#12234).
 *
 * A continuously profiled service samples the same few thousand stacks in
 * every profile, every 10 to 60 seconds. Each sample row of
 * ProfileSampleItemV3 carried its stack's frames: 93% of a row's bytes on
 * disk (242 of 260 bytes a row, measured on 200,000 samples of 3,000
 * stacks), stored again for every profile, since ZSTD only finds a repeat
 * within a block and one profile's stacks fill several. A sample row
 * already carries its stack's hash (stacktraceHash, the SHA-256 of its
 * frames joined by "|"), so the frames are stored here, once a project, and
 * a sample row carries the hash alone.
 *
 * Ingest (Server/Utils/Profile/ProfileStackStore.ts) writes a stack here
 * the first time a process sees it, and leaves a sample's frames out only
 * once this table has taken the stack, for at least as long as the sample
 * is kept, and every replica has had time to read it. Until then a sample
 * keeps its frames, as every sample written before #12234 does: the reads
 * take a stack's frames from its samples when they have them, and from
 * here when they do not (ProfileAggregationService, ProfileSampleService).
 * In the release that adds this table every sample keeps its frames, so a
 * rollback to the release before, which reads no stack stored here, loses
 * none: leaving them out waits for the release after (ProfileStackStore,
 * "IN TWO RELEASES"; #12728).
 *
 * One row per project and hash, kept for as long as the samples it was
 * written for may be on disk, rounded up to the next
 * PROFILE_STACK_RETENTION_STEP boundary (ProfileStackService.getStoredUntil),
 * so the processes that write a stack in the same week write the same row,
 * and the rows fold as they merge. A stack still sampled when its row's
 * retention comes near is written again, with the next boundary. Each
 * boundary's rows are a partition of their own, dropped whole once its day
 * is past: no sample of the stack is left by then, read or on disk.
 *
 * Only the server reads it, for the profile reads: no crudApiPath, no MCP
 * tools, no documentation, no read permission for anyone, and it stays out
 * of the AnalyticsModels registry the API, MCP, CLI and OpenAPI generators
 * read. Its service is registered with AnalyticsServices so boot creates
 * the table.
 */

/*
 * How much longer than its samples may be on disk a stack's row is kept, at
 * most: its retention is rounded up to a multiple of this many days.
 */
export const PROFILE_STACK_RETENTION_STEP_IN_DAYS: number = 7;

// Nobody reads or writes a row through the generic API: ingest and the profile reads, as the server.
const NO_ONE: ColumnAccessControl = {
  read: [],
  create: [],
  update: [],
};

export default class ProfileStack extends AnalyticsBaseModel {
  public constructor() {
    const projectIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "projectId",
      title: "Project ID",
      description:
        "The project whose samples the stack is of: a stack is stored once a project.",
      required: true,
      type: TableColumnType.ObjectID,
      isTenantId: true,
      accessControl: NO_ONE,
    });

    const stacktraceHashColumn: AnalyticsTableColumn = new AnalyticsTableColumn(
      {
        key: "stacktraceHash",
        title: "Stacktrace Hash",
        description:
          "The SHA-256 of the stack's frames joined by \"|\", as its samples' stacktraceHash.",
        required: true,
        type: TableColumnType.Text,
        codec: { codec: "ZSTD", level: 1 },
        accessControl: NO_ONE,
      },
    );

    const stacktraceColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "stacktrace",
      title: "Stacktrace",
      description:
        "The stack's frames (function@file:line), leaf first, as its samples carried them.",
      required: true,
      defaultValue: [],
      type: TableColumnType.ArrayText,
      codec: { codec: "ZSTD", level: 3 },
      accessControl: NO_ONE,
    });

    const retentionDateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "retentionDate",
      title: "Retention Date",
      description:
        "When the row is dropped: once no sample it was written for may be on disk, rounded up to the next boundary of PROFILE_STACK_RETENTION_STEP_IN_DAYS days.",
      required: true,
      type: TableColumnType.Date,
      codec: [{ codec: "DoubleDelta" }, { codec: "ZSTD", level: 1 }],
      accessControl: NO_ONE,
    });

    super({
      tableName: AnalyticsTableName.ProfileStack,
      /*
       * Rows of one (projectId, stacktraceHash) in one partition fold as they
       * merge. They hold the same frames and, a partition being one
       * retention boundary, the same retentionDate, so any one of them is
       * the row.
       */
      tableEngine: AnalyticsTableEngine.AggregatingMergeTree,
      singularName: "Profile Stack",
      pluralName: "Profile Stacks",
      // No crudApiPath, no MCP, no documentation: read by the profile reads only.
      enableMCP: false,
      enableDocumentation: false,
      accessControl: {
        read: [],
        create: [],
        update: [],
        delete: [],
      },
      tableDescription:
        "Each profile stack's frames, stored once a project for the samples written without them.",
      tableColumns: [
        projectIdColumn,
        stacktraceHashColumn,
        stacktraceColumn,
        retentionDateColumn,
      ],
      projections: [],
      // A read names the project and the hashes of the stacks it keeps.
      sortKeys: ["projectId", "stacktraceHash"],
      primaryKeys: ["projectId", "stacktraceHash"],
      // A boundary's rows expire together, so a whole partition is dropped, never rewritten.
      partitionKey: "toYYYYMMDD(retentionDate)",
      // A stack's rows, whoever wrote them, on one shard, where they fold.
      shardingKey: "cityHash64(projectId, stacktraceHash)",
      /*
       * index_granularity = 128 rather than 8,192: a read looks stacks up by
       * hash, one by one, and the hashes a window keeps are scattered over
       * the whole key. At 8,192 rows (some 25 MB of frames) a granule is
       * read for each stack looked up; at 128 a few hundred kilobytes are.
       */
      tableSettings: "index_granularity = 128, ttl_only_drop_parts = 1",
      ttlExpression: "retentionDate DELETE",
      includeBaseColumns: false,
      defaultSortColumn: "stacktraceHash",
    });
  }

  public get projectId(): ObjectID | undefined {
    return this.getColumnValue("projectId") as ObjectID | undefined;
  }

  public set projectId(v: ObjectID | undefined) {
    this.setColumnValue("projectId", v);
  }

  public get stacktraceHash(): string | undefined {
    return this.getColumnValue("stacktraceHash") as string | undefined;
  }

  public set stacktraceHash(v: string | undefined) {
    this.setColumnValue("stacktraceHash", v);
  }

  public get stacktrace(): Array<string> | undefined {
    return this.getColumnValue("stacktrace") as Array<string> | undefined;
  }

  public set stacktrace(v: Array<string> | undefined) {
    this.setColumnValue("stacktrace", v);
  }

  public get retentionDate(): Date | undefined {
    return this.getColumnValue("retentionDate") as Date | undefined;
  }

  public set retentionDate(v: Date | undefined) {
    this.setColumnValue("retentionDate", v);
  }
}

import { ResponseJSON } from "@clickhouse/client";
import ClickhouseDatabase from "../Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, {
  Results,
  TelemetryUsageAttributeFilter,
} from "./AnalyticsDatabaseService";
import ProfileStackService from "./ProfileStackService";
import ProfileSample from "../../Models/AnalyticsModels/ProfileSample";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject, JSONValue } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import FindBy from "../Types/AnalyticsDatabase/FindBy";
import { OnFind } from "../Types/AnalyticsDatabase/Hooks";
import Select from "../Types/AnalyticsDatabase/Select";
import { SQL, Statement } from "../Utils/AnalyticsDatabase/Statement";
import { getQuerySettings } from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import TelemetryRowRetention from "../Utils/Telemetry/TelemetryRowRetention";

/*
 * A SAMPLE'S FRAMES, WHEREVER THEY ARE KEPT (#12234).
 *
 * Once its gate is on, ingest writes a sample without its frames once its
 * stack is stored in ProfileStackV1 (Models/AnalyticsModels/ProfileStack):
 * an empty stacktrace, and the stack's hash. The release that adds the
 * table keeps every sample's frames, so a rollback to the release before
 * it, which reads no stored stack, loses none (ProfileStackStore, "IN TWO
 * RELEASES"; #12728 turns it on). Every read gives the frames back, so it
 * answers as it did when every sample carried them:
 *
 *   - the profile reads join the stored stacks into their own statements
 *     (ProfileAggregationService);
 *   - a generic read that selects the frames - the REST API's list and
 *     item, the pprof export - selects the stack's hash and project too,
 *     and each sample read without frames is given its stack's, looked up
 *     once a stack (onBeforeFind, onFindSuccess). The columns it added are
 *     taken off again. A grouped read returns no frames to give back;
 *   - usage billing counts a sample's frames as bytes of the sample, as
 *     when it carried them (groupTelemetryUsageByService).
 */

// The columns a sample's frames are looked up by.
const FRAMES_LOOKUP_COLUMNS: ReadonlyArray<"stacktraceHash" | "projectId"> = [
  "stacktraceHash",
  "projectId",
];

// A read that selects frames: the columns this service added to its select to look them up.
interface FramesRead {
  addedColumns: Array<"stacktraceHash" | "projectId">;
}

// One service's samples' share of a day's usage, as billing reads it.
interface TelemetryUsageRow {
  primaryEntityId: string;
  primaryEntityType: string | null;
  rowCount: number;
  estimatedBytes: number;
}

function readText(value: JSONValue | undefined): string {
  return typeof value === "string" ? value : "";
}

export class ProfileSampleService extends AnalyticsDatabaseService<ProfileSample> {
  public constructor(clickhouseDatabase?: ClickhouseDatabase | undefined) {
    super({ modelType: ProfileSample, database: clickhouseDatabase });
  }

  // Its resource's retention for profiles, as on ingest.
  protected override async getRetentionDateOnCreate(
    sample: ProfileSample,
  ): Promise<Date | null> {
    return await TelemetryRowRetention.getRetentionDate({
      row: sample,
      pillar: "profiles",
    });
  }

  // A read that selects frames selects what they are looked up by as well.
  protected override async onBeforeFind(
    findBy: FindBy<ProfileSample>,
  ): Promise<OnFind<ProfileSample>> {
    const onFind: OnFind<ProfileSample> = await super.onBeforeFind(findBy);
    const select: Select<ProfileSample> | undefined = onFind.findBy.select;
    const isGrouped: boolean =
      Object.keys(onFind.findBy.groupBy || {}).length > 0;

    if (!select || !select.stacktrace || isGrouped) {
      return onFind;
    }

    const framesRead: FramesRead = { addedColumns: [] };
    const lookupSelect: Select<ProfileSample> = { ...select };

    for (const column of FRAMES_LOOKUP_COLUMNS) {
      if (!lookupSelect[column]) {
        lookupSelect[column] = true;
        framesRead.addedColumns.push(column);
      }
    }

    return {
      findBy: { ...onFind.findBy, select: lookupSelect },
      carryForward: framesRead,
    };
  }

  // Each sample read without frames is given its stack's.
  protected override async onFindSuccess(
    onFind: OnFind<ProfileSample>,
    items: Array<ProfileSample>,
  ): Promise<OnFind<ProfileSample>> {
    const framesRead: FramesRead | null =
      (onFind.carryForward as FramesRead | null) || null;

    if (framesRead) {
      await this.giveFramesBack(items);

      for (const item of items) {
        for (const column of framesRead.addedColumns) {
          item.setColumnValue(column, undefined);
        }
      }
    }

    return await super.onFindSuccess(onFind, items);
  }

  /*
   * Gives each sample without frames its stack's frames, from the stacks
   * stored for its project: one lookup a project, MAX_STACKS_PER_LOOKUP
   * stacks a query. A sample whose stack is not stored keeps no frames, as
   * a sample written with none.
   */
  public async giveFramesBack(
    samples: ReadonlyArray<ProfileSample>,
  ): Promise<void> {
    const framelessByProject: Map<string, Array<ProfileSample>> = new Map<
      string,
      Array<ProfileSample>
    >();

    for (const sample of samples) {
      const frames: Array<string> | undefined = sample.stacktrace;
      const hash: string | undefined = sample.stacktraceHash;
      const projectId: string = sample.projectId?.toString() || "";

      if ((frames && frames.length > 0) || !hash || !projectId) {
        continue;
      }

      let frameless: Array<ProfileSample> | undefined =
        framelessByProject.get(projectId);

      if (!frameless) {
        frameless = [];
        framelessByProject.set(projectId, frameless);
      }

      frameless.push(sample);
    }

    for (const [projectId, frameless] of framelessByProject) {
      const framesByHash: Map<
        string,
        Array<string>
      > = await ProfileStackService.findFramesOfStacks({
        projectId: projectId,
        stacktraceHashes: frameless.map((sample: ProfileSample): string => {
          return sample.stacktraceHash || "";
        }),
      });

      for (const sample of frameless) {
        const frames: Array<string> | undefined = framesByHash.get(
          sample.stacktraceHash || "",
        );

        if (frames) {
          sample.stacktrace = [...frames];
        }
      }
    }
  }

  /*
   * Usage as billing reads it: each sample's bytes, its frames counted
   * whether the sample carries them or its stack is stored without it
   * (#12234), so a project is billed what it sent, as before. A sample
   * written without its frames is measured with an empty stacktrace, so
   * each such sample's stack's frames are added - their size less an empty
   * array's, both measured by ClickHouse as byteSize(*) measures a row.
   */
  public override async groupTelemetryUsageByService(data: {
    projectId: ObjectID;
    timestampColumnName: keyof ProfileSample | string;
    startDate: Date;
    endDate: Date;
    excludeNames?: Array<string> | undefined;
    attributeFilter?: TelemetryUsageAttributeFilter | undefined;
  }): Promise<Array<TelemetryUsageRow>> {
    const rows: Array<TelemetryUsageRow> =
      await super.groupTelemetryUsageByService(data);

    /*
     * Measured rows only: without byteSize(*), billing estimates every
     * sample at an average row's size, frames or none.
     */
    const isMeasured: boolean = rows.some((row: TelemetryUsageRow): boolean => {
      return row.estimatedBytes > 0;
    });

    if (!isMeasured) {
      return rows;
    }

    const leftOutBytes: Map<string, number> = await this.getLeftOutFramesBytes({
      projectId: data.projectId,
      timestampColumnName: data.timestampColumnName.toString(),
      startDate: data.startDate,
      endDate: data.endDate,
    });

    return rows.map((row: TelemetryUsageRow): TelemetryUsageRow => {
      const bytes: number =
        leftOutBytes.get(
          ProfileSampleService.toUsageKey(
            row.primaryEntityId,
            row.primaryEntityType,
          ),
        ) || 0;

      if (bytes <= 0 || row.estimatedBytes <= 0) {
        return row;
      }

      return { ...row, estimatedBytes: row.estimatedBytes + bytes };
    });
  }

  private static toUsageKey(
    primaryEntityId: string,
    primaryEntityType: string | null,
  ): string {
    return `${primaryEntityId}\u0000${primaryEntityType || ""}`;
  }

  // The statement of getLeftOutFramesBytes.
  public toLeftOutFramesBytesStatement(data: {
    projectId: ObjectID;
    timestampColumnName: string;
    startDate: Date;
    endDate: Date;
  }): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;
    const sampleTable: string = `${databaseName}.${this.model.tableName}`;
    const stackTable: string = `${databaseName}.${AnalyticsTableName.ProfileStack}`;

    // The window's samples written without frames.
    const frameless: Statement = SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND ${data.timestampColumnName} >= ${{
      type: TableColumnType.DateTime64,
      value: data.startDate,
    }} AND ${data.timestampColumnName} <= ${{
      type: TableColumnType.DateTime64,
      value: data.endDate,
    }} AND empty(stacktrace) AND stacktraceHash != ''`;

    const statement: Statement = SQL`SELECT primaryEntityId AS primaryEntityId, primaryEntityType AS primaryEntityType, sum(framelessSamples.framelessCount * storedStacks.framesBytes) AS leftOutBytes FROM (SELECT primaryEntityId, primaryEntityType, stacktraceHash, count() AS framelessCount FROM `;
    statement.append(sampleTable);
    statement.append(frameless);
    statement.append(
      SQL` GROUP BY primaryEntityId, primaryEntityType, stacktraceHash) AS framelessSamples INNER JOIN (SELECT stacktraceHash, byteSize(any(stacktrace)) - byteSize(CAST([] AS Array(String))) AS framesBytes FROM `,
    );
    statement.append(stackTable);
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM `,
    );
    statement.append(sampleTable);
    statement.append(frameless);
    statement.append(
      ` GROUP BY stacktraceHash) GROUP BY stacktraceHash) AS storedStacks USING (stacktraceHash) GROUP BY primaryEntityId, primaryEntityType`,
    );

    // A billing scan: no break on overflow, as groupTelemetryUsageByService's.
    statement.append(getQuerySettings({ maxExecutionTimeInSeconds: 120 }));

    return statement;
  }

  /*
   * The bytes of the frames the window's samples were written without, by
   * (primaryEntityId, primaryEntityType): for each such sample, its stack's
   * stored frames' byteSize less an empty array's.
   */
  public async getLeftOutFramesBytes(data: {
    projectId: ObjectID;
    timestampColumnName: string;
    startDate: Date;
    endDate: Date;
  }): Promise<Map<string, number>> {
    const result: Results = await this.executeQuery(
      this.toLeftOutFramesBytesStatement(data),
    );
    const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();
    const bytesByService: Map<string, number> = new Map<string, number>();

    for (const row of (response.data || []) as Array<JSONObject>) {
      const primaryEntityId: string = readText(row["primaryEntityId"]);
      const primaryEntityType: string = readText(row["primaryEntityType"]);
      const bytes: number = Number(row["leftOutBytes"]) || 0;

      if (primaryEntityId && bytes > 0) {
        bytesByService.set(
          ProfileSampleService.toUsageKey(
            primaryEntityId,
            primaryEntityType.trim() ? primaryEntityType : null,
          ),
          bytes,
        );
      }
    }

    return bytesByService;
  }
}

export default new ProfileSampleService();

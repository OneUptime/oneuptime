import { ResponseJSON } from "@clickhouse/client";
import ClickhouseDatabase from "../Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, { Results } from "./AnalyticsDatabaseService";
import ProfileStack, {
  PROFILE_STACK_RETENTION_STEP_IN_DAYS,
} from "../../Models/AnalyticsModels/ProfileStack";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../Types/Date";
import { JSONObject, JSONValue } from "../../Types/JSON";
import { SQL, Statement } from "../Utils/AnalyticsDatabase/Statement";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../Utils/AnalyticsDatabase/QuerySettingsHelper";

/*
 * THE PROFILE STACKS' TABLE (Models/AnalyticsModels/ProfileStack, #12234):
 * the rows ingest writes (Utils/Profile/ProfileStackStore.ts), and the
 * frames of the stacks a list of samples names (ProfileSampleService). The
 * profile reads join the table into their own statements
 * (ProfileAggregationService).
 */

// The most stacks one lookup names: 1,000 hashes are some 67 KB of a parameter's 128 KiB.
export const MAX_STACKS_PER_LOOKUP: number = 1000;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

const RETENTION_STEP_IN_MS: number =
  PROFILE_STACK_RETENTION_STEP_IN_DAYS * DAY_IN_MS;

/*
 * How long past its retentionDate a sample row may still be on disk: its
 * TTL is the midnight after its retentionDate, moved by up to a day to line
 * it up with its partition's day (RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY).
 * The reads stop returning it at its retentionDate, but usage billing's
 * scan of a past day asks no retentionDate, so a stack is kept as long as
 * any sample of it may be on disk.
 */
export const PROFILE_SAMPLE_ON_DISK_PAST_RETENTION_IN_DAYS: number = 2;

// A stack as ingest hands it over to be stored.
export interface ProfileStackEntry {
  stacktraceHash: string;
  frames: Array<string>;
  // ProfileStackService.getStoredUntil of the samples it is stored for.
  storedUntil: Date;
}

export class ProfileStackService extends AnalyticsDatabaseService<ProfileStack> {
  public constructor(clickhouseDatabase?: ClickhouseDatabase | undefined) {
    super({ modelType: ProfileStack, database: clickhouseDatabase });
  }

  /*
   * How long a stack is stored for samples kept until `sampleRetentionDate`:
   * until the first boundary of PROFILE_STACK_RETENTION_STEP_IN_DAYS days
   * since the epoch at or after the last moment such a sample may be on disk
   * (PROFILE_SAMPLE_ON_DISK_PAST_RETENTION_IN_DAYS past its retentionDate).
   * The processes that store a stack for the samples of one week store it
   * until the same instant, in one partition, where their rows fold.
   */
  public static getStoredUntil(sampleRetentionDate: Date): Date {
    const lastOnDisk: number =
      sampleRetentionDate.getTime() +
      PROFILE_SAMPLE_ON_DISK_PAST_RETENTION_IN_DAYS * DAY_IN_MS;

    return new Date(
      Math.ceil(lastOnDisk / RETENTION_STEP_IN_MS) * RETENTION_STEP_IN_MS,
    );
  }

  // The rows one write of a project's stacks is.
  public static toRows(data: {
    projectId: string;
    stacks: ReadonlyArray<ProfileStackEntry>;
  }): Array<JSONObject> {
    return data.stacks.map((stack: ProfileStackEntry): JSONObject => {
      return {
        projectId: data.projectId,
        stacktraceHash: stack.stacktraceHash,
        stacktrace: stack.frames,
        retentionDate: OneUptimeDate.toClickhouseDateTime(stack.storedUntil),
      };
    });
  }

  // One lookup's statement: the frames of each of a project's stacks named.
  public toFindFramesStatement(data: {
    projectId: string;
    stacktraceHashes: Array<string>;
  }): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    // Any row of a hash: they all hold the same frames.
    const statement: Statement = SQL`SELECT stacktraceHash, any(stacktrace) AS storedFrames FROM `;
    statement.append(`${databaseName}.${this.model.tableName}`);
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND stacktraceHash IN (${{
        type: TableColumnType.Text,
        value: new Includes(data.stacktraceHashes),
      }}) GROUP BY stacktraceHash`,
    );
    statement.append(getQuerySettings(INTERACTIVE_READ_TIME_LIMIT));

    return statement;
  }

  /*
   * The frames of each of a project's stacks the table holds, by hash: one
   * query for up to MAX_STACKS_PER_LOOKUP stacks. A hash the table does not
   * hold is left out.
   */
  public async findFramesOfStacks(data: {
    projectId: string;
    stacktraceHashes: ReadonlyArray<string>;
  }): Promise<Map<string, Array<string>>> {
    const framesByHash: Map<string, Array<string>> = new Map<
      string,
      Array<string>
    >();
    const hashes: Array<string> = Array.from(
      new Set<string>(
        data.stacktraceHashes.filter((hash: string): boolean => {
          return typeof hash === "string" && hash.length > 0;
        }),
      ),
    );

    for (
      let start: number = 0;
      start < hashes.length;
      start += MAX_STACKS_PER_LOOKUP
    ) {
      const result: Results = await this.executeQuery(
        this.toFindFramesStatement({
          projectId: data.projectId,
          stacktraceHashes: hashes.slice(start, start + MAX_STACKS_PER_LOOKUP),
        }),
      );
      const response: ResponseJSON<JSONObject> =
        await result.json<JSONObject>();

      for (const row of (response.data || []) as Array<JSONObject>) {
        const hash: JSONValue | undefined = row["stacktraceHash"];
        const frames: JSONValue | undefined = row["storedFrames"];

        if (typeof hash === "string" && Array.isArray(frames)) {
          framesByHash.set(
            hash,
            frames.map((frame: JSONValue): string => {
              return typeof frame === "string" ? frame : String(frame);
            }),
          );
        }
      }
    }

    return framesByHash;
  }
}

export default new ProfileStackService();

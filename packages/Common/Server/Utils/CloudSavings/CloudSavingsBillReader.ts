import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import CloudSavingsAction from "../../../Models/DatabaseModels/CloudSavingsAction";
import Includes from "../../../Types/BaseDatabase/Includes";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import {
  addUtcDays,
  getCloudCostResourceKey,
} from "../../../Types/Cloud/CloudCost";
import {
  CloudSavingsActionStatus,
  CloudSavingsMeasurement,
  CloudSavingsTarget,
} from "../../../Types/Cloud/CloudSavingsAction";
import {
  CloudSavingsCostRead,
  CloudSavingsJudgement,
  CloudSavingsMeasureWindows,
  getCloudSavingsMeasureWindows,
  judgeCloudSavings,
} from "../../../Types/Cloud/CloudSavingsMeasure";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import CloudCostService from "../../Services/CloudCostService";
import CloudResourceService from "../../Services/CloudResourceService";
import CloudSavingsActionService from "../../Services/CloudSavingsActionService";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import logger from "../Logger";

/*
 * PROVED BY THE BILL (#11010): after each read of a project's costs
 * (CloudConnectionLanes' cost lane), every change still being measured is
 * read against what its cloud billed its resource before and after it
 * (Types/Cloud/CloudSavingsMeasure). The Savings page's Saved this month
 * adds up only what the bill showed.
 *
 * A resource is billed under the id its cloud's bill names it by - an
 * ARN, an instance id, an ARM id, a full resource name - so each change is
 * looked for under each of those it has: the saving's own id, the bare id
 * its change was made to, and the id OneUptime holds the resource by.
 *
 * The changes of one account are read together (#12272): one statement
 * for what each of their resources' ids was billed on each day their
 * windows cover (buildCostDaysStatement, which the skip index on
 * resourceId can prune by), and one for how many rows the account has on
 * the last day of their after-windows (buildAccountDaysStatement). Each
 * change's figures are added up from those (readCosts) as the statement
 * each change used to send added them up: a hundred changes in one account
 * were a hundred reads of the same days of its costs.
 */

const COST_TABLE: string = AnalyticsTableName.CloudCost;

const COST_QUERY_SETTINGS: string = getQuerySettings({
  maxExecutionTimeInSeconds: 60,
  timeoutOverflowMode: "throw",
});

// The changes measured in one project in one run, at most.
export const CLOUD_SAVINGS_MEASURED_PER_RUN: number = 100;

/*
 * What one of a change's ids was billed on one day: a row of
 * buildCostDaysStatement.
 */
export interface CloudSavingsCostDay {
  resourceId: string;
  // The day, as ClickHouse writes a DateTime ("2026-11-03 00:00:00").
  day: string;
  // Its UTC date ("2026-11-03").
  utcDate: string;
  // NaN when ClickHouse's sum was not a number.
  cost: number;
  // The day's rows that billed something (cost != 0).
  billedRows: number;
}

// How many rows of the account's costs a day has: a row of buildAccountDaysStatement.
export interface CloudSavingsAccountDay {
  day: string;
  rowCount: number;
}

// A day the account's rows are counted on: from `start`, before `end`.
export interface CloudSavingsDayRange {
  start: Date;
  end: Date;
}

// A change ready to be read against the bill.
interface MeasuredChange {
  action: CloudSavingsAction;
  projectId: ObjectID;
  cloudAccountId: ObjectID;
  appliedAt: Date;
  keys: Array<string>;
  windows: CloudSavingsMeasureWindows;
}

export default class CloudSavingsBillReader {
  // The ids a change's resource may be billed under.
  public static getCostKeys(data: {
    action: CloudSavingsAction;
    providerResourceId?: string | undefined;
  }): Array<string> {
    const provider: string = String(data.action.provider || "");
    const target: CloudSavingsTarget | undefined = data.action.target as
      | CloudSavingsTarget
      | undefined;

    return Array.from(
      new Set<string>(
        [
          data.action.resourceId || "",
          target?.armId || "",
          target?.id || "",
          data.providerResourceId || "",
        ]
          .map((id: string): string => {
            return getCloudCostResourceKey(provider, id);
          })
          .filter((key: string): boolean => {
            return key.length > 0;
          }),
      ),
    );
  }

  /*
   * What each of the ids was billed on each day from `start` to before
   * `end`: one row per id and day, with how many of the day's rows billed
   * something.
   */
  public static buildCostDaysStatement(data: {
    projectId: ObjectID;
    cloudAccountId: ObjectID;
    keys: Array<string>;
    start: Date;
    end: Date;
  }): Statement {
    // Not `AS cost`: the alias would stand for `cost` in countIf, an aggregate in an aggregate.
    const statement: Statement = SQL`SELECT resourceId, day, toDate(day, 'UTC') AS utcDate, sum(cost) AS dayCost, countIf(cost != 0) AS billedRows FROM ${COST_TABLE} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND cloudAccountId = ${{
      type: TableColumnType.ObjectID,
      value: data.cloudAccountId,
    }} AND day >= ${{
      type: TableColumnType.Date,
      value: data.start,
    }} AND day < ${{
      type: TableColumnType.Date,
      value: data.end,
    }} AND resourceId IN ${{
      type: TableColumnType.Text,
      value: new Includes(data.keys),
    }} GROUP BY resourceId, day`;

    statement.append(COST_QUERY_SETTINGS);

    return statement;
  }

  // How many rows of the account's costs each of the days has.
  public static buildAccountDaysStatement(data: {
    projectId: ObjectID;
    cloudAccountId: ObjectID;
    days: Array<CloudSavingsDayRange>;
  }): Statement {
    const statement: Statement = SQL`SELECT day, count() AS rowCount FROM ${COST_TABLE} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND cloudAccountId = ${{
      type: TableColumnType.ObjectID,
      value: data.cloudAccountId,
    }} AND (`;

    // No day to count: still a statement, one that counts nothing.
    if (data.days.length === 0) {
      statement.append("0");
    }

    data.days.forEach((range: CloudSavingsDayRange, index: number): void => {
      if (index > 0) {
        statement.append(" OR ");
      }

      statement.append(
        SQL`(day >= ${{
          type: TableColumnType.Date,
          value: range.start,
        }} AND day < ${{
          type: TableColumnType.Date,
          value: range.end,
        }})`,
      );
    });

    statement.append(") GROUP BY day");
    statement.append(COST_QUERY_SETTINGS);

    return statement;
  }

  public static readCostDays(
    rows: Array<JSONObject>,
  ): Array<CloudSavingsCostDay> {
    return rows.map((row: JSONObject): CloudSavingsCostDay => {
      return {
        resourceId: String(row["resourceId"] ?? ""),
        day: String(row["day"] ?? ""),
        utcDate: String(row["utcDate"] ?? ""),
        // A sum that was not a number reaches JSON as null: it stays one.
        cost:
          row["dayCost"] === null || row["dayCost"] === undefined
            ? NaN
            : Number(row["dayCost"]),
        billedRows: Number(row["billedRows"]) || 0,
      };
    });
  }

  public static readAccountDays(
    rows: Array<JSONObject>,
  ): Array<CloudSavingsAccountDay> {
    return rows.map((row: JSONObject): CloudSavingsAccountDay => {
      return {
        day: String(row["day"] ?? ""),
        rowCount: Number(row["rowCount"]) || 0,
      };
    });
  }

  /*
   * One change's figures, from its account's days: what its ids were
   * billed in its windows, on how many days before it they billed
   * something, and whether the account has rows on its after-window's last
   * day. A day is in a window as ClickHouse compares a DateTime with one:
   * by the same text, which orders as the times do. Pure.
   */
  public static readCosts(data: {
    keys: Array<string>;
    windows: CloudSavingsMeasureWindows;
    costDays: Array<CloudSavingsCostDay>;
    accountDays: Array<CloudSavingsAccountDay>;
  }): CloudSavingsCostRead {
    // Never billed by name: nothing was read for it.
    if (data.keys.length === 0) {
      return {
        beforeTotal: 0,
        beforeDays: 0,
        afterTotal: 0,
        isAccountReadThrough: false,
      };
    }

    const keys: Set<string> = new Set(data.keys);
    const at: (date: Date) => string = (date: Date): string => {
      return OneUptimeDate.toClickhouseDateTime(date);
    };
    const beforeStart: string = at(data.windows.beforeStart);
    const beforeEnd: string = at(data.windows.beforeEnd);
    const afterStart: string = at(data.windows.afterStart);
    const afterEnd: string = at(data.windows.afterEnd);
    const lastDay: string = at(addUtcDays(data.windows.afterEnd, -1));
    const billedDates: Set<string> = new Set();
    let beforeTotal: number = 0;
    let afterTotal: number = 0;
    let lastDayRows: number = 0;

    for (const costDay of data.costDays) {
      if (!keys.has(costDay.resourceId)) {
        continue;
      }

      if (costDay.day >= beforeStart && costDay.day < beforeEnd) {
        beforeTotal += costDay.cost;

        if (costDay.billedRows > 0) {
          billedDates.add(costDay.utcDate);
        }
      }

      if (costDay.day >= afterStart && costDay.day < afterEnd) {
        afterTotal += costDay.cost;
      }
    }

    for (const accountDay of data.accountDays) {
      if (accountDay.day >= lastDay && accountDay.day < afterEnd) {
        lastDayRows += accountDay.rowCount;
      }
    }

    // A sum that was not a number reads as nothing, as it always has.
    const finite: (value: number) => number = (value: number): number => {
      return Number.isFinite(value) ? value : 0;
    };

    return {
      beforeTotal: finite(beforeTotal),
      beforeDays: billedDates.size,
      afterTotal: finite(afterTotal),
      isAccountReadThrough: data.windows.afterDays > 0 && lastDayRows > 0,
    };
  }

  // The changes of a project still being measured, measured. Never throws.
  public static async measureProject(data: {
    projectId: ObjectID;
    now: Date;
  }): Promise<number> {
    let measured: number = 0;

    try {
      const actions: Array<CloudSavingsAction> =
        await CloudSavingsActionService.findBy({
          query: {
            projectId: data.projectId,
            measurement: CloudSavingsMeasurement.Measuring,
            status: new Includes([
              CloudSavingsActionStatus.Applied,
              CloudSavingsActionStatus.AppliedWithoutAsking,
              CloudSavingsActionStatus.Undone,
            ]),
          },
          select: {
            _id: true,
            projectId: true,
            cloudAccountId: true,
            cloudResourceId: true,
            provider: true,
            resourceId: true,
            target: true,
            monthlySavings: true,
            appliedAt: true,
            undoneAt: true,
          },
          skip: 0,
          limit: CLOUD_SAVINGS_MEASURED_PER_RUN,
          props: { isRoot: true },
        });

      // One account's changes at a time: one that fails leaves the others measured.
      for (const changes of (
        await CloudSavingsBillReader.getChangesByAccount({
          actions,
          now: data.now,
        })
      ).values()) {
        try {
          measured += await CloudSavingsBillReader.measureAccount({
            changes,
            now: data.now,
          });
        } catch (error) {
          logger.error(
            `Cloud savings: the changes in account ${changes[0]!.cloudAccountId.toString()} of project ${data.projectId.toString()} could not be read against the bill: ${error}`,
          );
        }
      }
    } catch (error) {
      logger.error(
        `Cloud savings: the changes of project ${data.projectId.toString()} could not be read against the bill: ${error}`,
      );
    }

    return measured;
  }

  // One change, measured: whether the bill settled it.
  public static async measure(data: {
    action: CloudSavingsAction;
    now: Date;
  }): Promise<boolean> {
    let measured: number = 0;

    for (const changes of (
      await CloudSavingsBillReader.getChangesByAccount({
        actions: [data.action],
        now: data.now,
      })
    ).values()) {
      measured += await CloudSavingsBillReader.measureAccount({
        changes,
        now: data.now,
      });
    }

    return measured > 0;
  }

  /*
   * The changes that can be measured, each with its ids and windows, by
   * account. Their resources' ids are read in one query.
   */
  private static async getChangesByAccount(data: {
    actions: Array<CloudSavingsAction>;
    now: Date;
  }): Promise<Map<string, Array<MeasuredChange>>> {
    const actions: Array<CloudSavingsAction> = data.actions.filter(
      (action: CloudSavingsAction): boolean => {
        return Boolean(
          action.id &&
            action.projectId &&
            action.appliedAt &&
            action.cloudAccountId,
        );
      },
    );
    const resourceIds: Array<string> = [];

    for (const action of actions) {
      const resourceId: string = action.cloudResourceId?.toString() || "";

      if (resourceId && !resourceIds.includes(resourceId)) {
        resourceIds.push(resourceId);
      }
    }

    const providerResourceIds: Map<string, string | undefined> = new Map();

    if (resourceIds.length > 0) {
      const resources: Array<CloudResource> = await CloudResourceService.findBy(
        {
          query: { _id: new Includes(resourceIds) },
          select: { _id: true, providerResourceId: true },
          skip: 0,
          limit: resourceIds.length,
          props: { isRoot: true },
        },
      );

      for (const resource of resources) {
        if (resource.id) {
          providerResourceIds.set(
            resource.id.toString(),
            resource.providerResourceId,
          );
        }
      }
    }

    const byAccount: Map<string, Array<MeasuredChange>> = new Map();

    for (const action of actions) {
      const appliedAt: Date = new Date(action.appliedAt!);
      const change: MeasuredChange = {
        action,
        projectId: action.projectId!,
        cloudAccountId: action.cloudAccountId!,
        appliedAt,
        keys: CloudSavingsBillReader.getCostKeys({
          action,
          providerResourceId: action.cloudResourceId
            ? providerResourceIds.get(action.cloudResourceId.toString())
            : undefined,
        }),
        windows: getCloudSavingsMeasureWindows({
          appliedAt,
          now: data.now,
          undoneAt: action.undoneAt,
        }),
      };
      const account: string = `${change.projectId.toString()}:${change.cloudAccountId.toString()}`;
      const changes: Array<MeasuredChange> = byAccount.get(account) || [];

      changes.push(change);
      byAccount.set(account, changes);
    }

    return byAccount;
  }

  /*
   * One account's changes, read against its bill in at most two
   * statements, and each one's judgement written back: how many the bill
   * settled.
   */
  private static async measureAccount(data: {
    changes: Array<MeasuredChange>;
    now: Date;
  }): Promise<number> {
    const read: Array<MeasuredChange> = data.changes.filter(
      (change: MeasuredChange): boolean => {
        return change.keys.length > 0;
      },
    );
    let costDays: Array<CloudSavingsCostDay> = [];
    let accountDays: Array<CloudSavingsAccountDay> = [];

    if (read.length > 0) {
      const first: MeasuredChange = read[0]!;
      const keys: Set<string> = new Set();
      const lastDays: Map<string, CloudSavingsDayRange> = new Map();
      let start: Date = first.windows.beforeStart;
      let end: Date = first.windows.afterEnd;

      for (const change of read) {
        for (const key of change.keys) {
          keys.add(key);
        }

        if (change.windows.beforeStart.getTime() < start.getTime()) {
          start = change.windows.beforeStart;
        }

        if (change.windows.afterEnd.getTime() > end.getTime()) {
          end = change.windows.afterEnd;
        }

        // Read through only once there is an after-window to read through.
        if (change.windows.afterDays > 0) {
          lastDays.set(change.windows.afterEnd.toISOString(), {
            start: addUtcDays(change.windows.afterEnd, -1),
            end: change.windows.afterEnd,
          });
        }
      }

      costDays = CloudSavingsBillReader.readCostDays(
        await CloudSavingsBillReader.readRows(
          CloudSavingsBillReader.buildCostDaysStatement({
            projectId: first.projectId,
            cloudAccountId: first.cloudAccountId,
            keys: Array.from(keys),
            start,
            end,
          }),
        ),
      );

      if (lastDays.size > 0) {
        accountDays = CloudSavingsBillReader.readAccountDays(
          await CloudSavingsBillReader.readRows(
            CloudSavingsBillReader.buildAccountDaysStatement({
              projectId: first.projectId,
              cloudAccountId: first.cloudAccountId,
              days: Array.from(lastDays.values()),
            }),
          ),
        );
      }
    }

    let measured: number = 0;

    for (const change of data.changes) {
      const judgement: CloudSavingsJudgement = judgeCloudSavings({
        windows: change.windows,
        costs: CloudSavingsBillReader.readCosts({
          keys: change.keys,
          windows: change.windows,
          costDays,
          accountDays,
        }),
        promisedMonthly: Number(change.action.monthlySavings) || 0,
        appliedAt: change.appliedAt,
        now: data.now,
      });

      await CloudSavingsActionService.updateOneById({
        id: change.action.id!,
        data: {
          measurement: judgement.measurement,
          measuredAt: data.now,
          ...(judgement.costBeforeDaily !== undefined
            ? { costBeforeDaily: judgement.costBeforeDaily }
            : {}),
          ...(judgement.costAfterDaily !== undefined
            ? { costAfterDaily: judgement.costAfterDaily }
            : {}),
          ...(judgement.realisedMonthlySavings !== undefined
            ? { realisedMonthlySavings: judgement.realisedMonthlySavings }
            : {}),
        } as never,
        props: { isRoot: true, ignoreHooks: true },
      });

      if (judgement.measurement !== CloudSavingsMeasurement.Measuring) {
        measured++;
      }
    }

    return measured;
  }

  private static async readRows(
    statement: Statement,
  ): Promise<Array<JSONObject>> {
    const result: Results = await CloudCostService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return response.data || [];
  }
}

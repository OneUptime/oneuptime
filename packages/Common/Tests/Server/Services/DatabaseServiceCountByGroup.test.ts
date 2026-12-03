import IncidentService from "../../../Server/Services/IncidentService";
import MonitorService from "../../../Server/Services/MonitorService";
import AggregateBy, {
  AggregateRow,
} from "../../../Server/Types/Database/AggregateBy";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  COUNT_BY_GROUP_MAX_GROUPS,
  CountByGroupResult,
} from "../../../Types/Database/CountByGroup";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import BadDataException from "../../../Types/Exception/BadDataException";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import { afterEach, describe, expect, it, jest } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * A GROUPED COUNT, ON THE SERVER (#12436).
 *
 * DatabaseService.countByGroup answers POST <path>/count-by-group: how many
 * of the records a query matches there are of each value of a few columns,
 * in one read, where a strip of tiles asked one count a tile. The columns
 * come from the request, so they are the boundary: each is only ever
 * looked up on the model, and the SQL is written from the model's own
 * column, never from the name sent. Held here, with no database (a read
 * that gets past every check meets DatabaseNotConnectedException):
 *
 *   - which services may answer one: those that read their records as
 *     DatabaseService does, not those with read hooks of their own;
 *   - which columns may be grouped on: the model's, of a kind with few
 *     values, holding nothing secret, never one a record alone holds;
 *   - that the reader's own read is checked, with the columns grouped on as
 *     a list read's select - a column they may not read is refused;
 *   - the read aggregateBy is asked, and the answer made of its rows.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12436000-0000-4000-8000-0000000000aa",
);

const STATUS_ID: string = "12436000-0000-4000-8000-0000000000b1";

function memberProps(): DatabaseCommonInteractionProps {
  const tenantPermission: UserTenantAccessPermission = {
    projectId: PROJECT_ID,
    _type: "UserTenantAccessPermission",
    permissions: [
      {
        _type: "UserPermission",
        permission: Permission.ProjectMember,
        labelIds: [],
        isBlockPermission: false,
      },
    ],
  };

  return {
    userId: ObjectID.generate(),
    tenantId: PROJECT_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: tenantPermission,
    },
  };
}

async function countByGroupError(data: {
  groupBy: Array<string>;
  props?: DatabaseCommonInteractionProps | undefined;
  service?: typeof MonitorService | typeof IncidentService | undefined;
}): Promise<Error> {
  try {
    await (data.service || MonitorService).countByGroup({
      query: { projectId: PROJECT_ID },
      groupBy: data.groupBy,
      props: data.props || { isRoot: true },
    });
  } catch (error) {
    return error as Error;
  }

  throw new Error("countByGroup answered, where it was to refuse.");
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which services answer a grouped count", () => {
  it("one that reads its records as DatabaseService does: monitors", () => {
    expect(MonitorService.canCountByGroup()).toBe(true);
  });

  it("not one with read hooks of its own, which keep records from some readers: incidents", async () => {
    // Private incidents are kept to their owners by IncidentService's own reads.
    expect(IncidentService.canCountByGroup()).toBe(false);

    const error: Error = await countByGroupError({
      service: IncidentService,
      groupBy: ["currentIncidentStateId"],
    });

    expect(error).toBeInstanceOf(BadDataException);
    expect(error.message).toBe(
      "Incidents can't be counted by group. Count them with /count, one value at a time.",
    );
  });
});

describe("the columns a grouped count groups on", () => {
  it.each([
    ["a status, an id of another record", ["currentMonitorStatusId"]],
    ["a flag", ["disableActiveMonitoring"]],
    ["a kind", ["monitorType"]],
    [
      "three of them",
      ["currentMonitorStatusId", "disableActiveMonitoring", "monitorType"],
    ],
  ])("are accepted: %s", async (_what: string, groupBy: Array<string>) => {
    // Accepted: the read goes on to the database, which this suite has none of.
    const error: Error = await countByGroupError({ groupBy: groupBy });

    expect(error).toBeInstanceOf(DatabaseNotConnectedException);
  });

  it.each([
    [
      "a column the model does not have",
      "statusName",
      'Can\'t group by "statusName": Monitor has no such column.',
    ],
    [
      "a retired column",
      "deletedByUserId",
      'Can\'t group by "deletedByUserId": Monitor has no such column.',
    ],
  ])("refuse %s", async (_what: string, column: string, message: string) => {
    const error: Error = await countByGroupError({ groupBy: [column] });

    expect(error).toBeInstanceOf(BadDataException);
    expect(error.message).toBe(message);
  });

  it.each([
    ["the record's own id", "_id"],
    ["a slug, which each record has its own of", "slug"],
    ["a description, which is text of any length", "description"],
    ["a date, whose groups are as many as the records", "createdAt"],
    ["a relation", "currentMonitorStatus"],
    ["a JSON document", "monitorSteps"],
    ["a hashed secret", "serverMonitorSecretKeyHash"],
  ])("refuse %s", async (_what: string, column: string) => {
    const error: Error = await countByGroupError({ groupBy: [column] });

    expect(error).toBeInstanceOf(BadDataException);
    expect(error.message).toBe(
      `Can't group by "${column}": group by a column with few values, such as a status, a kind, a flag or the id of another record.`,
    );
  });

  it.each([
    ["unique to a record", { unique: true }],
    ["hashed", { hashed: true }],
    ["encrypted", { encrypted: true }],
    ["secret", { secret: true }],
    ["shown once", { shownOnce: true }],
  ])(
    "refuse a column of a kind with few values that is %s",
    async (_what: string, flag: Partial<TableColumnMetadata>) => {
      const monitor: Monitor = new Monitor();
      const original: TableColumnMetadata =
        monitor.getTableColumnMetadata("monitorType");

      jest
        .spyOn(Monitor.prototype, "getTableColumnMetadata")
        .mockImplementation((column: string): TableColumnMetadata => {
          return column === "monitorType"
            ? ({ ...original, ...flag } as TableColumnMetadata)
            : (original as TableColumnMetadata);
        });

      const error: Error = await countByGroupError({
        groupBy: ["monitorType"],
      });

      expect(error).toBeInstanceOf(BadDataException);
      expect(error.message).toBe(
        'Can\'t group by "monitorType": group by a column with few values, such as a status, a kind, a flag or the id of another record.',
      );
    },
  );

  it("refuse a list of columns the request names wrongly, before anything else", async () => {
    for (const groupBy of [
      [],
      ["monitorType", "monitorType"],
      ['monitorType"; DROP TABLE "Monitor'],
      ["a", "b", "c", "d"],
    ]) {
      const error: Error = await countByGroupError({ groupBy: groupBy });

      expect(error).toBeInstanceOf(BadDataException);
    }
  });
});

describe("the reader's own read", () => {
  it("is checked with the columns grouped on, as a list read's select is", async () => {
    const refusal: Error = new BadDataException("checked");
    const checkRead: SpyInstance = jest
      .spyOn(ModelPermission, "checkReadQueryPermission")
      .mockRejectedValue(refusal as never) as unknown as SpyInstance;
    const props: DatabaseCommonInteractionProps = memberProps();

    const error: Error = await countByGroupError({
      groupBy: ["currentMonitorStatusId", "disableActiveMonitoring"],
      props: props,
    });

    expect(error).toBe(refusal);
    expect(checkRead).toHaveBeenCalledTimes(1);
    expect(checkRead.mock.calls[0]![0]).toBe(Monitor);
    expect(checkRead.mock.calls[0]![1]).toEqual({ projectId: PROJECT_ID });
    expect(checkRead.mock.calls[0]![2]).toEqual({
      currentMonitorStatusId: true,
      disableActiveMonitoring: true,
    });
    expect(checkRead.mock.calls[0]![3]).toBe(props);
  });

  it("lets a member group by the columns they read", async () => {
    const error: Error = await countByGroupError({
      groupBy: ["currentMonitorStatusId", "disableActiveMonitoring"],
      props: memberProps(),
    });

    // Past every check: on to the database.
    expect(error).toBeInstanceOf(DatabaseNotConnectedException);
  });

  it("refuses a column the reader may not read, as a list read selecting it is refused", async () => {
    // Nobody but OneUptime itself reads it.
    expect(
      new Monitor().getColumnAccessControlFor("probeMonitorStepsVersion")
        ?.read || [],
    ).toEqual([]);

    let listReadRefusal: Error | null = null;

    try {
      await ModelPermission.checkReadQueryPermission(
        Monitor,
        { projectId: PROJECT_ID },
        { probeMonitorStepsVersion: true },
        memberProps(),
      );
    } catch (error) {
      listReadRefusal = error as Error;
    }

    expect(listReadRefusal).not.toBeNull();

    const error: Error = await countByGroupError({
      groupBy: ["probeMonitorStepsVersion"],
      props: memberProps(),
    });

    expect(error).not.toBeInstanceOf(DatabaseNotConnectedException);
    expect(error.constructor).toBe(listReadRefusal!.constructor);
    expect(error.message).toBe(listReadRefusal!.message);
  });
});

describe("the read it asks of aggregateBy, and the answer it makes of the rows", () => {
  function answerWith(rows: Array<AggregateRow>): SpyInstance {
    return jest
      .spyOn(MonitorService, "aggregateBy")
      .mockResolvedValue(rows as never) as unknown as SpyInstance;
  }

  it("groups on the model's own columns, largest groups first, one past the most it answers", async () => {
    const aggregate: SpyInstance = answerWith([]);
    const props: DatabaseCommonInteractionProps = memberProps();

    await MonitorService.countByGroup({
      query: { projectId: PROJECT_ID, isArchived: false },
      groupBy: ["currentMonitorStatusId", "disableActiveMonitoring"],
      props: props,
      useReadReplica: true,
    });

    expect(aggregate).toHaveBeenCalledTimes(1);

    const asked: AggregateBy<Monitor> = aggregate.mock
      .calls[0]![0] as AggregateBy<Monitor>;

    expect(asked).toEqual({
      query: { projectId: PROJECT_ID, isArchived: false },
      props: props,
      select: [{ expression: "COUNT(*)", alias: "recordCount" }],
      groupBy: [
        {
          expression: '"Monitor"."currentMonitorStatusId"',
          alias: "group0",
        },
        {
          expression: '"Monitor"."disableActiveMonitoring"',
          alias: "group1",
        },
      ],
      orderBy: [
        { expression: '"recordCount"', sortOrder: SortOrder.Descending },
      ],
      limit: COUNT_BY_GROUP_MAX_GROUPS + 1,
      readColumns: {
        currentMonitorStatusId: true,
        disableActiveMonitoring: true,
      },
      useReadReplica: true,
    });
  });

  it("answers each group's values by the column's name, and its count as a number", async () => {
    answerWith([
      { group0: STATUS_ID, group1: false, recordCount: "9001" },
      { group0: STATUS_ID, group1: true, recordCount: 12 },
      { group0: null, group1: false, recordCount: "1" },
    ]);

    const result: CountByGroupResult = await MonitorService.countByGroup({
      query: { projectId: PROJECT_ID },
      groupBy: ["currentMonitorStatusId", "disableActiveMonitoring"],
      props: { isRoot: true },
    });

    expect(result).toEqual({
      groups: [
        {
          values: {
            currentMonitorStatusId: STATUS_ID,
            disableActiveMonitoring: false,
          },
          count: 9001,
        },
        {
          values: {
            currentMonitorStatusId: STATUS_ID,
            disableActiveMonitoring: true,
          },
          count: 12,
        },
        {
          values: {
            currentMonitorStatusId: null,
            disableActiveMonitoring: false,
          },
          count: 1,
        },
      ],
      hasMore: false,
    });
  });

  it("says a date as the API writes one, and a value the row lacks as nothing", async () => {
    answerWith([
      {
        group0: new Date("2026-12-03T10:00:00.000Z"),
        recordCount: "2",
      },
      { recordCount: "3" },
    ]);

    const result: CountByGroupResult = await MonitorService.countByGroup({
      query: {},
      groupBy: ["monitorType"],
      props: { isRoot: true },
    });

    expect(result.groups).toEqual([
      { values: { monitorType: "2026-12-03T10:00:00.000Z" }, count: 2 },
      { values: { monitorType: null }, count: 3 },
    ]);
  });

  it(`answers the largest ${COUNT_BY_GROUP_MAX_GROUPS} groups, and says there were more`, async () => {
    const rows: Array<AggregateRow> = [];

    for (let index: number = 0; index <= COUNT_BY_GROUP_MAX_GROUPS; index++) {
      rows.push({
        group0: `kind-${index}`,
        recordCount: String(COUNT_BY_GROUP_MAX_GROUPS + 1 - index),
      });
    }

    answerWith(rows);

    const result: CountByGroupResult = await MonitorService.countByGroup({
      query: {},
      groupBy: ["monitorType"],
      props: { isRoot: true },
    });

    expect(result.groups).toHaveLength(COUNT_BY_GROUP_MAX_GROUPS);
    expect(result.groups[0]).toEqual({
      values: { monitorType: "kind-0" },
      count: COUNT_BY_GROUP_MAX_GROUPS + 1,
    });
    expect(result.hasMore).toBe(true);

    answerWith(rows.slice(0, COUNT_BY_GROUP_MAX_GROUPS));

    expect(
      (
        await MonitorService.countByGroup({
          query: {},
          groupBy: ["monitorType"],
          props: { isRoot: true },
        })
      ).hasMore,
    ).toBe(false);
  });

  it("finds nothing, without a read, for a query on a column no record has held", async () => {
    const aggregate: SpyInstance = answerWith([
      { group0: "x", recordCount: "5" },
    ]);

    const result: CountByGroupResult = await MonitorService.countByGroup({
      query: {
        projectId: PROJECT_ID,
        deletedByUserId: ObjectID.generate(),
      } as never,
      groupBy: ["monitorType"],
      props: { isRoot: true },
    });

    expect(result).toEqual({ groups: [], hasMore: false });
    expect(aggregate).not.toHaveBeenCalled();
  });
});

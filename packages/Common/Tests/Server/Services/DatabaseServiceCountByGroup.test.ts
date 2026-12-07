import AIInsightService from "../../../Server/Services/AIInsightService";
import AlertService from "../../../Server/Services/AlertService";
import DatabaseServerService from "../../../Server/Services/DatabaseServerService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import DataSecurityFlowService from "../../../Server/Services/DataSecurityFlowService";
import ServiceLevelObjectiveService from "../../../Server/Services/ServiceLevelObjectiveService";
import IncidentService, {
  Service as IncidentServiceClass,
} from "../../../Server/Services/IncidentService";
import MonitorService, {
  Service as MonitorServiceClass,
} from "../../../Server/Services/MonitorService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import DatabaseRequestType from "../../../Server/Types/BaseDatabase/DatabaseRequestType";
import CountBy from "../../../Server/Types/Database/CountBy";
import FindBy from "../../../Server/Types/Database/FindBy";
import { OnFind } from "../../../Server/Types/Database/Hooks";
import Query from "../../../Server/Types/Database/Query";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import Incident from "../../../Models/DatabaseModels/Incident";
import PositiveNumber from "../../../Types/PositiveNumber";
import { FindOperator } from "typeorm";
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
 *     DatabaseService does, not those with read hooks of their own -
 *     unless they narrow a grouped count's query as their count does
 *     (narrowGroupedCountQuery, #12442), in the class that declares them;
 *   - that such a service's grouped count reads what its count reads: a
 *     member's leaves out the private incidents they do not own, and the
 *     exception groups' leaves out merged ones and keeps to the reader's
 *     scope;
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

function memberProps(
  permission: Permission = Permission.ProjectMember,
): DatabaseCommonInteractionProps {
  const tenantPermission: UserTenantAccessPermission = {
    projectId: PROJECT_ID,
    _type: "UserTenantAccessPermission",
    permissions: [
      {
        _type: "UserPermission",
        permission: permission,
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
  service?:
    | typeof MonitorService
    | typeof IncidentService
    | typeof AlertService
    | undefined;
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

  it("not one with read hooks of its own, which keep records from some readers: alerts", async () => {
    // Private alerts are kept to their owners by AlertService's own reads.
    expect(AlertService.canCountByGroup()).toBe(false);

    const error: Error = await countByGroupError({
      service: AlertService,
      groupBy: ["currentAlertStateId"],
    });

    expect(error).toBeInstanceOf(BadDataException);
    expect(error.message).toBe(
      "Alerts can't be counted by group. Count them with /count, one value at a time.",
    );
  });

  /*
   * Before #12442 both were refused: the Postmortems list's tiles and the
   * exceptions' Error Class facet asked one count a value.
   */
  it("one whose read hooks narrow a grouped count as its count does: incidents, exception groups", async () => {
    expect(IncidentService.canCountByGroup()).toBe(true);
    expect(TelemetryExceptionService.canCountByGroup()).toBe(true);

    // Past every check: on to the database, which this suite has none of.
    const error: Error = await countByGroupError({
      service: IncidentService,
      groupBy: ["postmortemStatusId"],
    });

    expect(error).toBeInstanceOf(DatabaseNotConnectedException);
  });

  /*
   * The strips that count in one grouped read (#12442), each by the columns
   * it groups on (their GROUP_BY in the Dashboard): each is answered, past
   * every check, by aggregateBy - and a reader of its list may read them.
   */
  it.each([
    [
      "the SLOs' status strip",
      ServiceLevelObjectiveService,
      ["isEnabled", "sloStatus"],
      Permission.ProjectMember,
    ],
    [
      "the Postmortems' tiles",
      IncidentService,
      ["postmortemStatusId"],
      Permission.ProjectMember,
    ],
    [
      "the AI insights' triage strip",
      AIInsightService,
      ["status"],
      Permission.ProjectMember,
    ],
    [
      "the exceptions' Error Class facet",
      TelemetryExceptionService,
      ["errorClass"],
      Permission.ProjectMember,
    ],
    [
      "the Databases' stat strip",
      DatabaseServerService,
      ["discoverySource", "otelCollectorStatus"],
      Permission.ProjectMember,
    ],
    [
      "the Data Flows' kinds",
      DataSecurityFlowService,
      ["kind"],
      Permission.SecurityViewer,
    ],
  ])(
    "%s",
    async (
      _strip: string,
      service: { canCountByGroup: () => boolean },
      groupBy: Array<string>,
      readerPermission: Permission,
    ) => {
      const counted: {
        aggregateBy: (...args: Array<unknown>) => Promise<unknown>;
        countByGroup: (data: {
          query: Record<string, unknown>;
          groupBy: Array<string>;
          props: DatabaseCommonInteractionProps;
        }) => Promise<CountByGroupResult>;
      } = service as never;

      expect(service.canCountByGroup()).toBe(true);

      const aggregate: SpyInstance = jest
        .spyOn(counted, "aggregateBy")
        .mockResolvedValue([] as never) as unknown as SpyInstance;

      await expect(
        counted.countByGroup({
          query: { projectId: PROJECT_ID },
          groupBy: groupBy,
          props: { isRoot: true },
        }),
      ).resolves.toEqual({ groups: [], hasMore: false });
      expect(aggregate).toHaveBeenCalledTimes(1);

      // And a reader of the list may read the columns, as a list read selecting them.
      const readColumns: Record<string, boolean> = {};

      for (const column of groupBy) {
        readColumns[column] = true;
      }

      await expect(
        ModelPermission.checkReadQueryPermission(
          (service as unknown as { modelType: typeof Monitor }).modelType,
          { projectId: PROJECT_ID },
          readColumns as never,
          memberProps(readerPermission),
        ),
      ).resolves.toBeDefined();
    },
  );

  it("not a class below one of those that adds a read hook of its own: its narrowing is not known", () => {
    class IncidentsNarrowedFurther extends IncidentServiceClass {
      protected override async onBeforeFind(
        findBy: FindBy<Incident>,
      ): Promise<OnFind<Incident>> {
        return await super.onBeforeFind(findBy);
      }
    }

    class IncidentsCountedTheirOwnWay extends IncidentServiceClass {
      public override async countBy(
        countBy: CountBy<Incident>,
      ): Promise<PositiveNumber> {
        return await super.countBy(countBy);
      }
    }

    expect(new IncidentsNarrowedFurther().canCountByGroup()).toBe(false);
    expect(new IncidentsCountedTheirOwnWay().canCountByGroup()).toBe(false);
    // The class itself still answers.
    expect(new IncidentServiceClass().canCountByGroup()).toBe(true);
  });

  it("not a service whose read hook was set on it, rather than declared", () => {
    const monitors: MonitorServiceClass = new MonitorServiceClass();
    expect(monitors.canCountByGroup()).toBe(true);

    (
      monitors as unknown as { countBy: () => Promise<PositiveNumber> }
    ).countBy = async (): Promise<PositiveNumber> => {
      return new PositiveNumber(0);
    };

    expect(monitors.canCountByGroup()).toBe(false);

    // Nor a narrowing set on it: the hooks it narrows are its class's.
    const incidents: IncidentServiceClass = new IncidentServiceClass();

    (
      incidents as unknown as {
        narrowGroupedCountQuery: (query: Query<Incident>) => Promise<unknown>;
      }
    ).narrowGroupedCountQuery = async (
      query: Query<Incident>,
    ): Promise<unknown> => {
      return query;
    };

    expect(incidents.canCountByGroup()).toBe(false);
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

/*
 * WHAT A SERVICE THAT NARROWS ITS READS COUNTS BY GROUP (#12442).
 *
 * The query aggregateBy is asked is the one the service's own count hands
 * DatabaseService.countBy, for each kind of reader: the narrowing is the
 * count's own, not a copy of it.
 */
describe("a grouped count of incidents and of exception groups reads what their count reads", () => {
  interface QueriesAsked {
    // What the service's countBy went on to DatabaseService.countBy with.
    counted: Record<string, unknown>;
    // What its countByGroup asked aggregateBy.
    grouped: Record<string, unknown>;
    asked: AggregateBy<Incident>;
  }

  async function queriesAsked(data: {
    service: typeof IncidentService | typeof TelemetryExceptionService;
    query: () => Record<string, unknown>;
    groupBy: Array<string>;
    props: DatabaseCommonInteractionProps;
  }): Promise<QueriesAsked> {
    const counted: SpyInstance = jest
      .spyOn(DatabaseService.prototype, "countBy")
      .mockResolvedValue(
        new PositiveNumber(0) as never,
      ) as unknown as SpyInstance;
    const aggregate: SpyInstance = jest
      .spyOn(data.service, "aggregateBy")
      .mockResolvedValue([] as never) as unknown as SpyInstance;

    await data.service.countBy({
      query: data.query() as never,
      props: data.props,
    });
    await data.service.countByGroup({
      query: data.query() as never,
      groupBy: data.groupBy,
      props: data.props,
    });

    expect(counted).toHaveBeenCalledTimes(1);
    expect(aggregate).toHaveBeenCalledTimes(1);

    const asked: AggregateBy<Incident> = aggregate.mock
      .calls[0]![0] as AggregateBy<Incident>;

    return {
      counted: (counted.mock.calls[0]![0] as CountBy<Incident>).query as Record<
        string,
        unknown
      >,
      grouped: asked.query as Record<string, unknown>,
      asked: asked,
    };
  }

  /*
   * A clause on a private switch, as the database is handed it: its SQL on
   * the column (its parameter's name is drawn at random each time) and the
   * values bound to it.
   */
  function clauseOf(value: unknown): unknown {
    if (!(value instanceof FindOperator)) {
      return value;
    }

    const operator: FindOperator<unknown> = value as FindOperator<unknown>;

    return {
      type: operator.type,
      sql: operator.getSql
        ? operator
            .getSql('"Incident"."isPrivate"')
            .replace(/uidPriv_[A-Za-z0-9]+/g, "uidPriv")
        : null,
      values: Object.values(operator.objectLiteralParameters || {}).map(
        (parameter: unknown): string => {
          return String(parameter);
        },
      ),
    };
  }

  // A query as the database is handed it, each clause by its SQL.
  function queryOf(query: Record<string, unknown>): Record<string, unknown> {
    const described: Record<string, unknown> = {};

    for (const [column, value] of Object.entries(query)) {
      described[column] = clauseOf(value);
    }

    return described;
  }

  function propsWith(
    permission: Permission,
    userId: ObjectID | undefined,
  ): DatabaseCommonInteractionProps {
    const props: DatabaseCommonInteractionProps = memberProps();
    const tenantPermission: UserTenantAccessPermission =
      props.userTenantAccessPermission![PROJECT_ID.toString()]!;

    tenantPermission.permissions[0]!.permission = permission;
    props.userId = userId;

    return props;
  }

  it("a member's leaves out the private incidents they do not own, with the very clause their count carries", async () => {
    const userId: ObjectID = ObjectID.generate();
    const { counted, grouped, asked }: QueriesAsked = await queriesAsked({
      service: IncidentService,
      query: (): Record<string, unknown> => {
        return { projectId: PROJECT_ID };
      },
      groupBy: ["postmortemStatusId"],
      props: propsWith(Permission.ProjectMember, userId),
    });

    expect(grouped["projectId"]).toEqual(PROJECT_ID);
    expect(grouped["isPrivate"]).toBeInstanceOf(FindOperator);
    expect(clauseOf(grouped["isPrivate"])).toEqual(
      clauseOf(counted["isPrivate"]),
    );

    const clause: { sql: string; values: Array<string> } = clauseOf(
      grouped["isPrivate"],
    ) as { sql: string; values: Array<string> };

    // Public incidents, and the private ones the member or their team owns.
    expect(clause.sql).toContain('"Incident"."isPrivate" = FALSE');
    expect(clause.sql).toContain('FROM "IncidentOwnerUser"');
    expect(clause.sql).toContain('FROM "IncidentOwnerTeam"');
    expect(clause.values).toEqual([userId.toString()]);

    // Grouped on the incidents' own column, as a strip asks.
    expect(asked.groupBy).toEqual([
      { expression: '"Incident"."postmortemStatusId"', alias: "group0" },
    ]);
  });

  it("a caller who is no person - an API key - counts only public incidents, as their count does", async () => {
    const { counted, grouped }: QueriesAsked = await queriesAsked({
      service: IncidentService,
      query: (): Record<string, unknown> => {
        return { projectId: PROJECT_ID };
      },
      groupBy: ["postmortemStatusId"],
      props: propsWith(Permission.ProjectMember, undefined),
    });

    expect(clauseOf(grouped["isPrivate"])).toEqual(
      clauseOf(counted["isPrivate"]),
    );
    expect(
      (clauseOf(grouped["isPrivate"]) as { sql: string }).sql,
    ).not.toContain("IncidentOwnerUser");
  });

  it.each([
    ["a project admin", Permission.ProjectAdmin],
    ["a project owner", Permission.ProjectOwner],
  ])(
    "%s counts every incident, as their count does",
    async (_who: string, permission: Permission) => {
      const { counted, grouped }: QueriesAsked = await queriesAsked({
        service: IncidentService,
        query: (): Record<string, unknown> => {
          return { projectId: PROJECT_ID };
        },
        groupBy: ["postmortemStatusId"],
        props: propsWith(permission, ObjectID.generate()),
      });

      expect(grouped).toEqual({ projectId: PROJECT_ID });
      expect(counted).toEqual({ projectId: PROJECT_ID });
    },
  );

  it("a private switch the reader filters on keeps their own condition, beside the clause", async () => {
    const { counted, grouped }: QueriesAsked = await queriesAsked({
      service: IncidentService,
      query: (): Record<string, unknown> => {
        return { projectId: PROJECT_ID, isPrivate: true };
      },
      groupBy: ["postmortemStatusId"],
      props: propsWith(Permission.ProjectMember, ObjectID.generate()),
    });

    expect(grouped["isPrivate"]).toBeInstanceOf(FindOperator);
    expect((grouped["isPrivate"] as FindOperator<unknown>).type).toBe("and");
    expect((counted["isPrivate"] as FindOperator<unknown>).type).toBe("and");
  });

  it("exception groups: merged ones left out and the reader's scope kept, beside the list's every filter", async () => {
    const scope: SpyInstance = jest
      .spyOn(TelemetryExceptionService, "addExceptionScope")
      .mockImplementation((async (
        query: Record<string, unknown>,
        _props: DatabaseCommonInteractionProps,
        operation: DatabaseRequestType,
      ): Promise<Record<string, unknown>> => {
        return { ...query, primaryEntityId: `scoped for ${operation}` };
      }) as never) as unknown as SpyInstance;
    const props: DatabaseCommonInteractionProps = memberProps();

    const { counted, grouped, asked }: QueriesAsked = await queriesAsked({
      service: TelemetryExceptionService,
      query: (): Record<string, unknown> => {
        return {
          projectId: PROJECT_ID,
          isResolved: false,
          isArchived: false,
        };
      },
      groupBy: ["errorClass"],
      props: props,
    });

    expect(queryOf(grouped)).toEqual(queryOf(counted));
    expect(queryOf(grouped)).toEqual(
      queryOf({
        projectId: PROJECT_ID,
        isResolved: false,
        isArchived: false,
        mergedIntoTelemetryExceptionId: QueryHelper.isNull(),
        formerFingerprintOfTelemetryExceptionId: QueryHelper.isNull(),
        primaryEntityId: `scoped for ${DatabaseRequestType.Read}`,
      }),
    );

    // Scoped for a read, for this reader, both times.
    expect(scope).toHaveBeenCalledTimes(2);

    for (const call of scope.mock.calls) {
      expect(call[1]).toBe(props);
      expect(call[2]).toBe(DatabaseRequestType.Read);
    }

    expect(asked.groupBy).toEqual([
      { expression: '"TelemetryException"."errorClass"', alias: "group0" },
    ]);
    expect(asked.readColumns).toEqual({ errorClass: true });
  });

  it("exception groups named by id are read as asked, merged or not, as their count reads them", async () => {
    jest
      .spyOn(TelemetryExceptionService, "addExceptionScope")
      .mockImplementation((async (
        query: Record<string, unknown>,
      ): Promise<Record<string, unknown>> => {
        return query;
      }) as never);
    const id: ObjectID = ObjectID.generate();

    const { counted, grouped }: QueriesAsked = await queriesAsked({
      service: TelemetryExceptionService,
      query: (): Record<string, unknown> => {
        return { projectId: PROJECT_ID, _id: id };
      },
      groupBy: ["errorClass"],
      props: memberProps(),
    });

    expect(grouped).toEqual(counted);
    expect(grouped).toEqual({ projectId: PROJECT_ID, _id: id });
  });
});

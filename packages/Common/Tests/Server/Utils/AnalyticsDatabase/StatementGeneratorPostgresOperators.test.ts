import { ClickhouseAppInstance } from "../../../../Server/Infrastructure/ClickhouseDatabase";
import AnalyticsQueryHelper from "../../../../Server/Types/AnalyticsDatabase/QueryHelper";
import PostgresQueryHelper from "../../../../Server/Types/Database/QueryHelper";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator, {
  getPostgresQueryOperatorMessage,
  holdsPostgresQueryOperator,
  isPostgresQueryOperator,
} from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import "../../TestingUtils/Init";
import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Route from "../../../../Types/API/Route";
import AnalyticsTableEngine from "../../../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableColumn from "../../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import NotEqual from "../../../../Types/BaseDatabase/NotEqual";
import Search from "../../../../Types/BaseDatabase/Search";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import {
  Any,
  ArrayContains,
  Between,
  Equal,
  FindOperator,
  ILike,
  In,
  IsNull,
  LessThan,
  Like,
  MoreThan,
  Not,
  Raw,
} from "typeorm";
import { beforeEach, describe, expect, test } from "@jest/globals";
import { toClickhouseRequest } from "../../../Helpers/ClickhouseRequest";
import { echoStatement } from "../../../Helpers/StatementEcho";

/*
 * A POSTGRES QUERY OPERATOR IN A CLICKHOUSE READ IS REFUSED, NAMING ITS
 * COLUMN (#12542).
 *
 * A security case's Impact read its records' changes with Postgres's
 * QueryHelper.any. The compiler had no branch for a TypeORM operator, so it
 * bound the operator object as the column's value, and the ClickHouse
 * client failed writing the request: "TypeError: Cannot convert a Symbol
 * value to a string", logged far from the read that caused it, for every
 * case. In a map column the operator's fields read as keys nobody wrote,
 * and the read quietly matched nothing. Now the compiler refuses one -
 * wherever in a column's filter it is - before anything is sent, and says
 * which operators ClickHouse reads.
 */

class ChangeLikeModel extends AnalyticsBaseModel {
  public constructor() {
    super({
      tableName: "<change-like-table>",
      singularName: "<singular>",
      pluralName: "<plural>",
      tableColumns: [
        new AnalyticsTableColumn({
          key: "projectId",
          title: "<title>",
          description: "<description>",
          required: true,
          type: TableColumnType.ObjectID,
        }),
        new AnalyticsTableColumn({
          key: "primaryEntityId",
          title: "<title>",
          description: "<description>",
          required: false,
          type: TableColumnType.ObjectID,
        }),
        new AnalyticsTableColumn({
          key: "title",
          title: "<title>",
          description: "<description>",
          required: false,
          type: TableColumnType.Text,
        }),
        new AnalyticsTableColumn({
          key: "count",
          title: "<title>",
          description: "<description>",
          required: false,
          type: TableColumnType.Number,
        }),
        new AnalyticsTableColumn({
          key: "time",
          title: "<title>",
          description: "<description>",
          required: true,
          type: TableColumnType.DateTime64,
        }),
        new AnalyticsTableColumn({
          key: "attributeKeys",
          title: "<title>",
          description: "<description>",
          required: true,
          defaultValue: [],
          type: TableColumnType.ArrayText,
        }),
        new AnalyticsTableColumn({
          key: "attributes",
          title: "<title>",
          description: "<description>",
          required: true,
          defaultValue: {},
          type: TableColumnType.MapStringString,
        }),
        new AnalyticsTableColumn({
          key: "details",
          title: "<title>",
          description: "<description>",
          required: false,
          type: TableColumnType.JSON,
        }),
      ],
      crudApiPath: new Route("route"),
      primaryKeys: ["projectId", "time"],
      sortKeys: ["projectId", "time"],
      partitionKey: "toYYYYMMDD(time)",
      tableEngine: AnalyticsTableEngine.MergeTree,
    });
  }
}

const SERVICE_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000000d0001",
);
const HOST_ID: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-0000000d0002");
const SINCE: Date = new Date("2026-11-20T06:00:00.000Z");

let generator: StatementGenerator<ChangeLikeModel>;

beforeEach(() => {
  generator = new StatementGenerator<ChangeLikeModel>({
    modelType: ChangeLikeModel,
    database: ClickhouseAppInstance,
  });
});

function where(query: Record<string, unknown>): Statement {
  return generator.toWhereStatement(query as never);
}

function refusal(query: Record<string, unknown>): unknown {
  try {
    where(query);
  } catch (error) {
    return error;
  }

  return null;
}

describe("a Postgres operator in a ClickHouse read", () => {
  test("the read #12542 found, as it was written, is refused naming its column - where the client once failed", () => {
    const query: Record<string, unknown> = {
      projectId: SERVICE_ID,
      time: new InBetween(SINCE, new Date(SINCE.getTime() + 60 * 60 * 1000)),
      primaryEntityId: PostgresQueryHelper.any([SERVICE_ID, HOST_ID]),
    };
    const error: unknown = refusal(query);

    expect(error).toBeInstanceOf(BadDataException);
    expect((error as Error).message).toBe(
      getPostgresQueryOperatorMessage("primaryEntityId"),
    );
    expect((error as Error).message).toContain("primaryEntityId");
    expect((error as Error).message).toContain("Includes");
  });

  // Postgres's QueryHelper, by what the code base calls most.
  test.each([
    ["any", PostgresQueryHelper.any([SERVICE_ID])],
    ["isNull", PostgresQueryHelper.isNull()],
    ["notNull", PostgresQueryHelper.notNull()],
    ["greaterThan", PostgresQueryHelper.greaterThan(SINCE)],
    ["greaterThanEqualTo", PostgresQueryHelper.greaterThanEqualTo(SINCE)],
    ["lessThan", PostgresQueryHelper.lessThan(SINCE)],
    ["lessThanEqualTo", PostgresQueryHelper.lessThanEqualTo(SINCE)],
    ["inBetween", PostgresQueryHelper.inBetween(SINCE, SINCE)],
    ["notEquals", PostgresQueryHelper.notEquals("checkout")],
    ["search", PostgresQueryHelper.search("checkout")],
    ["findWithSameText", PostgresQueryHelper.findWithSameText("checkout")],
    ["notIn", PostgresQueryHelper.notIn(["checkout"])],
    ["notInOrNull", PostgresQueryHelper.notInOrNull(["checkout"])],
    ["startsWith", PostgresQueryHelper.startsWith("check")],
  ])(
    "QueryHelper.%s is refused on a column of every kind",
    (_name: string, operator: unknown) => {
      expect(isPostgresQueryOperator(operator)).toBe(true);

      for (const column of [
        "primaryEntityId",
        "title",
        "count",
        "time",
        "attributeKeys",
        "attributes",
        "details",
      ]) {
        const error: unknown = refusal({ [column]: operator });

        expect(error).toBeInstanceOf(BadDataException);
        expect((error as Error).message).toBe(
          getPostgresQueryOperatorMessage(column),
        );
      }
    },
  );

  // typeorm's own, imported straight from it.
  test.each([
    ["In", In(["checkout"])],
    [
      "Raw",
      Raw((alias: string): string => {
        return `${alias} = 1`;
      }),
    ],
    ["Not", Not("checkout")],
    ["IsNull", IsNull()],
    ["MoreThan", MoreThan(1)],
    ["LessThan", LessThan(1)],
    ["Between", Between(1, 2)],
    ["Like", Like("check%")],
    ["ILike", ILike("check%")],
    ["Any", Any(["checkout"])],
    ["ArrayContains", ArrayContains(["checkout"])],
    ["Equal", Equal("checkout")],
  ])("typeorm's %s is refused", (_name: string, operator: unknown) => {
    expect(isPostgresQueryOperator(operator)).toBe(true);
    expect(refusal({ title: operator })).toBeInstanceOf(BadDataException);
  });

  test("among the operators AND-ed onto one column", () => {
    expect(
      refusal({
        attributeKeys: [
          new Includes(["service.name"]),
          PostgresQueryHelper.notEquals("db.system"),
        ],
      }),
    ).toBeInstanceOf(BadDataException);
  });

  test("as a map column's key: it once read '[object Object]', matching nothing", () => {
    expect(
      refusal({
        attributes: {
          "service.name": "checkout",
          "oneuptime.resource.id": PostgresQueryHelper.any([SERVICE_ID]),
        },
      }),
    ).toBeInstanceOf(BadDataException);
  });

  test("as a whole map column: its fields once read as keys nobody wrote", () => {
    expect(
      refusal({ attributes: PostgresQueryHelper.any([SERVICE_ID]) }),
    ).toBeInstanceOf(BadDataException);
  });

  test("deep in a JSON column's object", () => {
    expect(
      refusal({
        details: {
          request: { headers: { host: PostgresQueryHelper.isNull() } },
        },
      }),
    ).toBeInstanceOf(BadDataException);
  });

  test("inside a ClickHouse operator's own values", () => {
    expect(
      refusal({
        primaryEntityId: new Includes([
          PostgresQueryHelper.any([SERVICE_ID]) as unknown as string,
        ]),
      }),
    ).toBeInstanceOf(BadDataException);
  });

  test("names the first column that holds one, whichever columns before it are fine", () => {
    const error: unknown = refusal({
      projectId: SERVICE_ID,
      title: new Search("checkout"),
      count: PostgresQueryHelper.greaterThan(3),
      attributes: { k: PostgresQueryHelper.isNull() },
    });

    expect((error as Error).message).toBe(
      getPostgresQueryOperatorMessage("count"),
    );
  });
});

describe("ClickHouse's own operators", () => {
  test("the read #12542 now makes: the records' ids as a list ClickHouse matches, and a request the client writes", () => {
    const statement: Statement = where({
      projectId: SERVICE_ID,
      primaryEntityId: new Includes([SERVICE_ID, HOST_ID]),
    });

    expect(echoStatement(statement)).toBe(
      `AND projectId = '${SERVICE_ID.toString()}' AND primaryEntityId IN _CAST(['${SERVICE_ID.toString()}', '${HOST_ID.toString()}'], 'Array(String)')`,
    );
    expect(
      toClickhouseRequest(statement).get(
        `param_${Object.keys(statement.query_params).pop()}`,
      ),
    ).toBe(`['${SERVICE_ID.toString()}','${HOST_ID.toString()}']`);
  });

  test("ClickHouse's QueryHelper.any reads as Includes does", () => {
    const helper: Statement = where({
      primaryEntityId: AnalyticsQueryHelper.any([SERVICE_ID, HOST_ID]),
    });
    const includes: Statement = where({
      primaryEntityId: new Includes([SERVICE_ID, HOST_ID]),
    });

    expect(helper.query).toBe(includes.query);
    expect(helper.query_params).toEqual(includes.query_params);
  });

  test("every other filter compiles as it did: operators, maps, lists and plain values", () => {
    const statement: Statement = where({
      projectId: SERVICE_ID,
      title: new NotEqual("checkout"),
      time: new InBetween(SINCE, SINCE),
      count: 3,
      attributeKeys: new Includes(["service.name"]),
      attributes: { "service.name": "checkout" },
      details: { region: "eu" },
    });

    expect(() => {
      return toClickhouseRequest(statement);
    }).not.toThrow();
    expect(echoStatement(statement)).toContain(
      "attributes['service.name'] = 'checkout'",
    );
  });
});

describe("what is known as a Postgres operator", () => {
  test("TypeORM's operators, by the mark TypeORM reads them by", () => {
    expect(isPostgresQueryOperator(new FindOperator("in", ["a"]))).toBe(true);
    expect(isPostgresQueryOperator(Equal("a"))).toBe(true);
    // A copy of typeorm of its own would mark its operators the same way.
    expect(
      isPostgresQueryOperator({ "@instanceof": Symbol.for("FindOperator") }),
    ).toBe(true);
  });

  test("never ClickHouse's operators, ids, dates, plain values or another mark", () => {
    for (const value of [
      new Includes(["a"]),
      new InBetween(SINCE, SINCE),
      new Search("a"),
      SERVICE_ID,
      SINCE,
      "FindOperator",
      3,
      true,
      null,
      undefined,
      [],
      {},
      { "@instanceof": "FindOperator" },
      { "@instanceof": Symbol.for("SelectQueryBuilder") },
    ]) {
      expect(isPostgresQueryOperator(value)).toBe(false);
      expect(holdsPostgresQueryOperator(value)).toBe(false);
    }
  });

  test("held in lists, maps and ClickHouse's operators, to a depth a filter nests", () => {
    let nested: unknown = PostgresQueryHelper.isNull();

    for (let depth: number = 0; depth < 7; depth++) {
      nested = { inner: nested };
    }

    expect(holdsPostgresQueryOperator(nested)).toBe(true);
    expect(holdsPostgresQueryOperator([[PostgresQueryHelper.isNull()]])).toBe(
      true,
    );
    expect(
      holdsPostgresQueryOperator(
        new Includes([PostgresQueryHelper.isNull() as unknown as string]),
      ),
    ).toBe(true);
  });
});

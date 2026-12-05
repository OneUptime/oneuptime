import { describe, expect, test } from "@jest/globals";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  primaryEntityTypeIs,
  primaryEntityTypeIsAnyOf,
  primaryEntityTypeIsService,
  primaryEntityTypeIsServiceOrUntyped,
  primaryEntityTypeIsSql,
} from "../../../../Server/Utils/Telemetry/PrimaryEntityTypeCondition";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import ObjectID from "../../../../Types/ObjectID";
import ServiceType from "../../../../Types/Telemetry/ServiceType";

/*
 * The conditions a read of one owner type is written with (issue #12641):
 * on assumeNotNull(primaryEntityType), which idx_service_type can read, the
 * type bound as a parameter. Whether the index skips with them, and whether
 * they find the same rows as the plain comparisons, is measured in a real
 * ClickHouse by PrimaryEntityTypeConditionClickhouseIntegration.
 */

const ALL_TYPES: Array<ServiceType> = Object.values(ServiceType);

// A comparison on the column itself, which the index cannot read.
const PLAIN_COMPARISON: RegExp =
  /(?<![\w.(])primaryEntityType(?![\w])\s*(?:=|IN\b)/;

describe("primaryEntityTypeIs", () => {
  test("compares assumeNotNull(primaryEntityType), the type bound as a String", () => {
    const statement: Statement = primaryEntityTypeIs(ServiceType.Host);

    expect(statement.query).toBe(
      "assumeNotNull(primaryEntityType) = {p0:String}",
    );
    expect(statement.query_params).toStrictEqual({ p0: "Host" });
  });

  test.each(ALL_TYPES)(
    "binds %s as a parameter, never writing it into the query",
    (type: ServiceType) => {
      const statement: Statement = primaryEntityTypeIs(type);

      expect(statement.query).toBe(
        "assumeNotNull(primaryEntityType) = {p0:String}",
      );
      expect(statement.query_params).toStrictEqual({ p0: type });
      expect(statement.query).not.toMatch(PLAIN_COMPARISON);
    },
  );

  test("appended to a read, it takes the next parameter after the read's own", () => {
    const statement: Statement = SQL`SELECT count() FROM LogItemV3 WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: ObjectID.generate(),
    }}`;

    statement.append(" AND ");
    statement.append(primaryEntityTypeIs(ServiceType.RealUserMonitor));

    expect(statement.query).toBe(
      "SELECT count() FROM LogItemV3 WHERE projectId = {p0:String} AND assumeNotNull(primaryEntityType) = {p1:String}",
    );
    expect(statement.query_params["p1"]).toBe("RealUserMonitor");
  });

  test("each call is a statement of its own: appending to one leaves the next as it was", () => {
    const first: Statement = primaryEntityTypeIs(ServiceType.Host);

    first.append(" AND kind = 'SPAN_KIND_SERVER'");

    expect(primaryEntityTypeIs(ServiceType.Host).query).toBe(
      "assumeNotNull(primaryEntityType) = {p0:String}",
    );
  });
});

describe("primaryEntityTypeIsSql", () => {
  test("the same condition as text, the type quoted", () => {
    expect(primaryEntityTypeIsSql(ServiceType.OpenTelemetry)).toBe(
      "assumeNotNull(primaryEntityType) = 'OpenTelemetry'",
    );
  });

  test.each(ALL_TYPES)("quotes %s as it is", (type: ServiceType) => {
    expect(primaryEntityTypeIsSql(type)).toBe(
      `assumeNotNull(primaryEntityType) = '${type}'`,
    );
    expect(primaryEntityTypeIsSql(type)).not.toMatch(PLAIN_COMPARISON);
  });

  test("a quote or a backslash cannot end the literal", () => {
    expect(primaryEntityTypeIsSql("it's\\" as ServiceType)).toBe(
      "assumeNotNull(primaryEntityType) = 'it\\'s\\\\'",
    );
    expect(primaryEntityTypeIsSql("x' OR 1 = 1 --" as ServiceType)).toBe(
      "assumeNotNull(primaryEntityType) = 'x\\' OR 1 = 1 --'",
    );
  });
});

describe("primaryEntityTypeIsService", () => {
  test("OpenTelemetry or '', and not NULL, the OpenTelemetry bound", () => {
    const statement: Statement = primaryEntityTypeIsService();

    expect(statement.query).toBe(
      "(assumeNotNull(primaryEntityType) IN ('', {p0:String}) AND isNotNull(primaryEntityType))",
    );
    expect(statement.query_params).toStrictEqual({ p0: "OpenTelemetry" });
    expect(statement.query).not.toMatch(PLAIN_COMPARISON);
  });

  test("bracketed, so an OR beside it cannot reach into it", () => {
    const statement: Statement = SQL`SELECT 1 WHERE TRUE`;

    statement.append(" AND ");
    statement.append(primaryEntityTypeIsService());
    statement.append(" OR FALSE");

    expect(statement.query).toBe(
      "SELECT 1 WHERE TRUE AND (assumeNotNull(primaryEntityType) IN ('', {p0:String}) AND isNotNull(primaryEntityType)) OR FALSE",
    );
  });
});

describe("primaryEntityTypeIsAnyOf (#12274)", () => {
  test("a Service's and the types asked for, not NULL, each type bound", () => {
    const statement: Statement = primaryEntityTypeIsAnyOf({
      services: true,
      types: [ServiceType.Host, ServiceType.RealUserMonitor],
    });

    expect(statement.query).toBe(
      "(assumeNotNull(primaryEntityType) IN ('', {p0:String}, {p1:String}, {p2:String}) AND isNotNull(primaryEntityType))",
    );
    expect(statement.query_params).toStrictEqual({
      p0: "OpenTelemetry",
      p1: "Host",
      p2: "RealUserMonitor",
    });
    expect(statement.query).not.toMatch(PLAIN_COMPARISON);
  });

  test("the types alone: no '' and no OpenTelemetry", () => {
    const statement: Statement = primaryEntityTypeIsAnyOf({
      services: false,
      types: [ServiceType.KubernetesCluster],
    });

    expect(statement.query).toBe(
      "(assumeNotNull(primaryEntityType) IN ({p0:String}) AND isNotNull(primaryEntityType))",
    );
    expect(statement.query_params).toStrictEqual({ p0: "KubernetesCluster" });
  });

  test("a Service's alone reads the rows primaryEntityTypeIsService reads", () => {
    const statement: Statement = primaryEntityTypeIsAnyOf({
      services: true,
      types: [],
    });

    expect(statement.query).toBe(primaryEntityTypeIsService().query);
    expect(statement.query_params).toStrictEqual(
      primaryEntityTypeIsService().query_params,
    );
  });

  test("a type asked for twice is bound once", () => {
    const statement: Statement = primaryEntityTypeIsAnyOf({
      services: false,
      types: [ServiceType.Host, ServiceType.Host, ServiceType.IoTDevice],
    });

    expect(statement.query_params).toStrictEqual({
      p0: "Host",
      p1: "IoTDevice",
    });
  });

  test("every type of the catalog, in one condition", () => {
    const statement: Statement = primaryEntityTypeIsAnyOf({
      services: true,
      types: ALL_TYPES,
    });

    expect(Object.values(statement.query_params)).toEqual([
      "OpenTelemetry",
      ...ALL_TYPES,
    ]);
    expect(statement.query).not.toMatch(PLAIN_COMPARISON);
  });

  test("nothing asked for matches no row", () => {
    const statement: Statement = SQL`SELECT count() FROM ExceptionItemV3 WHERE TRUE AND `;

    statement.append(primaryEntityTypeIsAnyOf({ services: false, types: [] }));

    expect(statement.query).toBe(
      "SELECT count() FROM ExceptionItemV3 WHERE TRUE AND 0",
    );
    expect(statement.query_params).toStrictEqual({});
  });

  test("bracketed and numbered after the read's own parameters", () => {
    const statement: Statement = SQL`SELECT 1 WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: ObjectID.generate(),
    }} AND `;

    statement.append(
      primaryEntityTypeIsAnyOf({
        services: true,
        types: [ServiceType.ServerlessFunction],
      }),
    );
    statement.append(" OR FALSE");

    expect(statement.query).toBe(
      "SELECT 1 WHERE projectId = {p0:String} AND (assumeNotNull(primaryEntityType) IN ('', {p1:String}, {p2:String}) AND isNotNull(primaryEntityType)) OR FALSE",
    );
    expect(statement.query_params["p2"]).toBe("ServerlessFunction");
  });
});

describe("primaryEntityTypeIsServiceOrUntyped", () => {
  test("OpenTelemetry, '' or NULL: assumeNotNull reads a NULL as ''", () => {
    const statement: Statement = primaryEntityTypeIsServiceOrUntyped();

    expect(statement.query).toBe(
      "assumeNotNull(primaryEntityType) IN ('', {p0:String})",
    );
    expect(statement.query_params).toStrictEqual({ p0: "OpenTelemetry" });
    expect(statement.query).not.toContain("isNotNull");
    expect(statement.query).not.toMatch(PLAIN_COMPARISON);
  });
});

describe("the detector these tests use", () => {
  test.each([
    "primaryEntityType = 'Host'",
    "AND primaryEntityType = {p3:String}",
    "primaryEntityType IN ('Host')",
    "(primaryEntityType = '' OR primaryEntityType = 'OpenTelemetry')",
  ])("finds a plain comparison: %s", (sql: string) => {
    expect(sql).toMatch(PLAIN_COMPARISON);
  });

  test.each([
    "assumeNotNull(primaryEntityType) = 'Host'",
    "ifNull(primaryEntityType, '') = ''",
    "primaryEntityTypes = 'x'",
    "t.primaryEntityType = 'Host'",
  ])("leaves alone: %s", (sql: string) => {
    expect(sql).not.toMatch(PLAIN_COMPARISON);
  });
});

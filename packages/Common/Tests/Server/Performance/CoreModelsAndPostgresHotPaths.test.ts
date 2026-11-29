import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import CommonModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/CommonModel";
import Log from "../../../Models/AnalyticsModels/Log";
import Metric from "../../../Models/AnalyticsModels/Metric";
import Span from "../../../Models/AnalyticsModels/Span";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import PostgresQueryLogger from "../../../Server/Infrastructure/Postgres/PostgresQueryLogger";
import SchemaMigrationRunner from "../../../Server/Infrastructure/Postgres/SchemaMigrationRunner";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import nextQueryParameterName from "../../../Server/Types/Database/QueryParameterName";
import EventLoopStalls from "../../../Server/Utils/EventLoopStalls";
import AnalyticsTableColumn from "../../../Types/AnalyticsDatabase/TableColumn";
import AnalyticsTableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import ModelPermission from "../../../Types/BaseDatabase/ModelPermission";
import {
  getCanonicalModelByType,
  getCanonicalModelOrNew,
} from "../../../Types/Database/CanonicalModelInstance";
import {
  TableColumnMetadata,
  getTableColumn,
  getTableColumnsReadonly,
} from "../../../Types/Database/TableColumn";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import Dictionary from "../../../Types/Dictionary";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "../../../Types/HeldPermissions";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { DataSourceOptions } from "typeorm";
import { stripVTControlCharacters } from "util";

describe("Core models, serialization, permissions, and Postgres ORM hot paths", () => {
  afterEach(() => {
    EventLoopStalls.stop();
    jest.restoreAllMocks();
  });

  describe("AnalyticsBaseModel & CommonModel schema caching and fast cloning", () => {
    test("fromJSONArray creates independent instances with O(1) column lookups and round-trip parity", () => {
      const id1: ObjectID = ObjectID.generate();
      const id2: ObjectID = ObjectID.generate();
      const projectId: ObjectID = ObjectID.generate();
      const serviceId: ObjectID = ObjectID.generate();

      const rows: Array<Log> = AnalyticsBaseModel.fromJSONArray<Log>(
        [
          {
            _id: id1.toString(),
            projectId: projectId.toString(),
            primaryEntityId: serviceId.toString(),
            body: "first log body",
            severityNumber: 9,
          },
          {
            _id: id2.toString(),
            projectId: projectId.toString(),
            primaryEntityId: serviceId.toString(),
            body: "second log body",
            severityNumber: 17,
          },
        ],
        Log,
      );

      expect(rows).toHaveLength(2);
      expect(rows[0]).toBeInstanceOf(Log);
      expect(rows[0]).toBeInstanceOf(AnalyticsBaseModel);
      expect(rows[0]).toBeInstanceOf(CommonModel);
      expect(rows[1]).toBeInstanceOf(Log);

      // Data must be strictly isolated per instance.
      expect(rows[0]!.body).toBe("first log body");
      expect(rows[1]!.body).toBe("second log body");
      rows[0]!.body = "mutated";
      expect(rows[1]!.body).toBe("second log body");

      // O(1) helpers match schema metadata.
      expect(rows[0]!.hasColumn("body")).toBe(true);
      expect(rows[0]!.hasColumn("doesNotExist")).toBe(false);
      expect(rows[0]!.getTenantColumn()?.key).toBe("projectId");
      expect(rows[0]!.getColumnAccessControlFor("body")).not.toBeNull();
      expect(rows[0]!.getColumnAccessControlFor("doesNotExist")).toBeNull();

      // getColumnAccessControlForAllColumns returns a fresh defensive copy.
      const acl1: Record<string, unknown> =
        rows[0]!.getColumnAccessControlForAllColumns();
      delete acl1["body"];
      expect(
        rows[1]!.getColumnAccessControlForAllColumns()["body"],
      ).toBeDefined();

      // toJSON produces expected serialized payload.
      const serialized: JSONObject = rows[1]!.toJSON();
      expect(serialized["body"]).toBe("second log body");
      expect(serialized["severityNumber"]).toBe(17);
    });

    test("direct constructor calls share compiled schema safely across different AnalyticsModels", () => {
      const logA: Log = new Log();
      const logB: Log = new Log();
      const span: Span = new Span();
      const metric: Metric = new Metric();

      logA.body = "a";
      logB.body = "b";

      expect(logA.body).toBe("a");
      expect(logB.body).toBe("b");
      expect(logA.tableName).toBe(logB.tableName);
      expect(logA.tableName).not.toBe(span.tableName);
      expect(span.tableName).not.toBe(metric.tableName);
      expect(metric.getTableColumn("value")?.key).toBe("value");
    });

    test("custom AnalyticsBaseModel subclass with custom mutable field falls back safely without sharing state", () => {
      class CustomAnalyticsModel extends AnalyticsBaseModel {
        public extraBag: Array<string> = [];

        public constructor() {
          super({
            tableName: "CustomTestTable",
            singularName: "Custom",
            pluralName: "Customs",
            tableColumns: [
              new AnalyticsTableColumn({
                key: "projectId",
                title: "Project ID",
                description: "Project",
                required: true,
                type: AnalyticsTableColumnType.ObjectID,
                isTenantId: true,
              }),
            ],
            primaryKeys: ["projectId"],
            sortKeys: ["projectId"],
            partitionKey: "projectId",
          });
        }
      }

      const items: Array<CustomAnalyticsModel> =
        AnalyticsBaseModel.fromJSONArray<CustomAnalyticsModel>(
          [
            { projectId: ObjectID.generate().toString() },
            { projectId: ObjectID.generate().toString() },
          ],
          CustomAnalyticsModel,
        );

      items[0]!.extraBag.push("only-first");
      expect(items[1]!.extraBag).toEqual([]);
    });
  });

  describe("TableColumn, CanonicalModelInstance, and DatabaseBaseModel caching", () => {
    test("getCanonicalModelByType and getCanonicalModelOrNew reuse a frozen singleton", () => {
      const m1: Monitor | null = getCanonicalModelByType(Monitor);
      const m2: Monitor = getCanonicalModelOrNew(Monitor);

      expect(m1).not.toBeNull();
      expect(m1).toBe(m2);
      expect(Object.isFrozen(m1)).toBe(true);
    });

    test("getTableColumn resolves via class cache and matches getTableColumnsReadonly", () => {
      const monitor: Monitor = new Monitor();
      const colFromCache: TableColumnMetadata = getTableColumn(monitor, "name");
      const dict: Readonly<Dictionary<TableColumnMetadata>> =
        getTableColumnsReadonly(monitor);

      expect(colFromCache).toBeDefined();
      expect(colFromCache).toBe(dict["name"]);
      expect(getTableColumn(monitor, "project")?.modelType).toBeDefined();
    });

    test("DatabaseBaseModel column ACL cache is fast and immune to caller mutations", () => {
      const monitor: Monitor = new Monitor();

      const nameAcl: ColumnAccessControl | null =
        monitor.getColumnAccessControlFor("name");
      const idAcl: ColumnAccessControl | null =
        monitor.getColumnAccessControlFor("_id");
      expect(nameAcl).not.toBeNull();
      expect(idAcl).not.toBeNull();
      expect(idAcl?.read).toEqual(monitor.readRecordPermissions);

      const copy: Dictionary<ColumnAccessControl> =
        monitor.getColumnAccessControlForAllColumns();
      delete copy["name"];
      expect(monitor.getColumnAccessControlFor("name")).toBe(nameAcl);
    });

    test("DatabaseBaseModel.toJSONObject serializes scalar and EntityArray columns accurately", () => {
      const monitor: Monitor = new Monitor();
      monitor._id = ObjectID.generate().toString();
      monitor.name = "API Health";

      const label: Label = new Label();
      label._id = ObjectID.generate().toString();
      label.name = "production";
      monitor.labels = [label];

      const json: JSONObject = DatabaseBaseModel.toJSONObject(monitor, Monitor);
      expect(json["_id"]).toBe(monitor._id);
      expect(json["name"]).toBe("API Health");
      expect(Array.isArray(json["labels"])).toBe(true);
      expect((json["labels"] as Array<JSONObject>)[0]!["name"]).toBe(
        "production",
      );
    });
  });

  describe("JSONFunctions fast-path serialization and object utilities", () => {
    test("serialize and deserialize preserve primitives, whitespace strings, nulls, Dates, ObjectIDs, and nested arrays", () => {
      const id: ObjectID = ObjectID.generate();
      const now: Date = new Date("2026-01-15T12:00:00.000Z");
      const input: JSONObject = {
        empty: "",
        spaces: "   ",
        text: "hello world",
        num: 42,
        zero: 0,
        boolTrue: true,
        boolFalse: false,
        nullable: null,
        id,
        now,
        nested: [["k", "v"], 1, null, true],
      };

      const serialized: JSONObject = JSONFunctions.serialize(input);
      expect(serialized["empty"]).toBe("");
      expect(serialized["spaces"]).toBe("   ");
      expect(serialized["text"]).toBe("hello world");
      expect(serialized["num"]).toBe(42);
      expect(serialized["zero"]).toBe(0);
      expect(serialized["boolTrue"]).toBe(true);
      expect(serialized["boolFalse"]).toBe(false);
      expect(serialized["nullable"]).toBeNull();
      expect(serialized["nested"]).toEqual([["k", "v"], 1, null, true]);

      const deserialized: JSONObject = JSONFunctions.deserialize(serialized);
      expect(deserialized["empty"]).toBe("");
      expect(deserialized["spaces"]).toBe("   ");
      expect(deserialized["text"]).toBe("hello world");
      expect(deserialized["boolFalse"]).toBe(false);
      expect(deserialized["nullable"]).toBeNull();
      expect(deserialized["id"]).toBeInstanceOf(ObjectID);
      expect((deserialized["id"] as ObjectID).toString()).toBe(id.toString());
      expect(deserialized["now"]).toBeInstanceOf(Date);
    });

    test("removeCircularReferences handles cyclic graphs cleanly", () => {
      const a: JSONObject = { name: "root", child: { value: 1 } };
      (a["child"] as JSONObject)["parent"] = a;

      const cleaned: JSONObject = JSONFunctions.removeCircularReferences(a);
      expect(cleaned["name"]).toBe("root");
      expect((cleaned["child"] as JSONObject)["value"]).toBe(1);
      expect((cleaned["child"] as JSONObject)["parent"]).toBeUndefined();
    });

    test("isEqualObject accurately compares own keys and values", () => {
      expect(
        JSONFunctions.isEqualObject({ a: 1, b: "x" }, { b: "x", a: 1 }),
      ).toBe(true);
      expect(
        JSONFunctions.isEqualObject(
          { a: 1, b: undefined },
          { a: 1, c: undefined },
        ),
      ).toBe(false);
      expect(JSONFunctions.isEqualObject({ a: 1 }, { a: 2 })).toBe(false);
    });
  });

  describe("HeldPermissions & ModelPermission caching", () => {
    test("fromRows deduplicates in linear time and ModelPermission.hasPermissions respects blocks and cache invalidation", () => {
      const rows: Array<UserPermission> = [
        {
          _type: "UserPermission",
          permission: Permission.ReadProjectMonitor,
          labelIds: [],
          isBlockPermission: false,
        },
        {
          _type: "UserPermission",
          permission: Permission.ReadProjectMonitor,
          labelIds: [],
          isBlockPermission: false,
        },
        {
          _type: "UserPermission",
          permission: Permission.DeleteProjectMonitor,
          labelIds: [],
          isBlockPermission: true,
        },
      ];

      const held: HeldPermissions = HeldPermissionsUtil.fromRows({ rows });
      expect(held.allowed).toEqual([Permission.ReadProjectMonitor]);
      expect(held.blocked).toEqual([Permission.DeleteProjectMonitor]);

      const tenantPermissions: UserTenantAccessPermission = {
        _type: "UserTenantAccessPermission",
        projectId: ObjectID.generate(),
        permissions: [...rows],
        isBlockPermission: false,
      };

      expect(
        ModelPermission.hasPermissions(tenantPermissions, [
          Permission.ReadProjectMonitor,
        ]),
      ).toBe(true);
      expect(
        ModelPermission.hasPermissions(tenantPermissions, [
          Permission.DeleteProjectMonitor,
        ]),
      ).toBe(false);

      // Mutating rows length invalidates the cache entry cleanly.
      tenantPermissions.permissions.push({
        _type: "UserPermission",
        permission: Permission.ReadProjectMonitor,
        labelIds: [],
        isBlockPermission: true,
      });

      expect(
        ModelPermission.hasPermissions(tenantPermissions, [
          Permission.ReadProjectMonitor,
        ]),
      ).toBe(false);
    });
  });

  describe("QueryParameterName & Postgres infrastructure optimizations", () => {
    test("nextQueryParameterName generates pure-alphabetic collision-free names", () => {
      const seen: Set<string> = new Set<string>();
      for (let i: number = 0; i < 5_000; i++) {
        const name: string = nextQueryParameterName();
        expect(name).toMatch(/^[a-z]+$/);
        expect(seen.has(name)).toBe(false);
        seen.add(name);
      }

      const op1: { objectLiteralParameters: Record<string, unknown> } =
        QueryHelper.equalTo("alpha") as {
          objectLiteralParameters: Record<string, unknown>;
        };
      const op2: { objectLiteralParameters: Record<string, unknown> } =
        QueryHelper.equalTo("beta") as {
          objectLiteralParameters: Record<string, unknown>;
        };
      const key1: string = Object.keys(op1.objectLiteralParameters)[0]!;
      const key2: string = Object.keys(op2.objectLiteralParameters)[0]!;
      expect(key1).not.toBe(key2);
    });

    test("SchemaMigrationRunner.getDataSourceOptions skips loading entities and uses a single connection", () => {
      const baseOptions: DataSourceOptions = {
        type: "postgres",
        entities: [Monitor, Label],
        migrationsRun: true,
        synchronize: true,
        extra: { max: 50, lock_timeout: 9999 },
      } as unknown as DataSourceOptions;

      const migrationOptions: {
        entities: Array<unknown>;
        migrationsRun: boolean;
        synchronize: boolean;
        extra: Record<string, unknown>;
      } = SchemaMigrationRunner.getDataSourceOptions(
        baseOptions,
      ) as unknown as {
        entities: Array<unknown>;
        migrationsRun: boolean;
        synchronize: boolean;
        extra: Record<string, unknown>;
      };

      expect(migrationOptions.entities).toEqual([]);
      expect(migrationOptions.migrationsRun).toBe(false);
      expect(migrationOptions.synchronize).toBe(false);
      expect(migrationOptions.extra["max"]).toBe(1);
      expect(migrationOptions.extra["lock_timeout"]).toBe(2000);
    });

    test("PostgresQueryLogger truncates huge slow queries and large parameter arrays", () => {
      const printed: Array<string> = [];
      jest
        .spyOn(console, "log")
        .mockImplementation((...args: Array<unknown>) => {
          printed.push(args.map(String).join(" "));
        });
      jest.spyOn(EventLoopStalls, "getBlockedStretchBefore").mockReturnValue(0);

      const queryLogger: PostgresQueryLogger = new PostgresQueryLogger({
        slowQueryThresholdMs: 1000,
      });

      const hugeQuery: string = `SELECT ${"x".repeat(10_000)} FROM "Monitor"`;
      const hugeParams: Array<unknown> = Array.from(
        { length: 80 },
        (_v: unknown, idx: number) => {
          return idx === 0
            ? "y".repeat(500)
            : idx === 1
              ? Buffer.from("secret-bytes")
              : idx;
        },
      );

      queryLogger.logQuerySlow(2_500, hugeQuery, hugeParams);

      const output: string = stripVTControlCharacters(printed.join("\n"));
      expect(output).toContain("truncated 6022 chars");
      expect(output).toContain("[500 chars]");
      expect(output).toContain("<Buffer 12 bytes>");
      expect(output).toContain("+30 more parameters");
    });
  });
});

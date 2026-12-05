import Entities from "../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import RelatedIdsRead, {
  RelatedIdsPlan,
} from "../../../../Server/Infrastructure/Postgres/RelatedIdsRead";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import AuditLogService from "../../../../Server/Services/AuditLogService";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import WorkflowListeners from "../../../../Server/Utils/Workflow/WorkflowListeners";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";
import { PostgresQueryRunner } from "typeorm/driver/postgres/PostgresQueryRunner";
import { RelationMetadata } from "typeorm/metadata/RelationMetadata";

/*
 * An audited delete's read of its rows on Postgres (#12187): the rows'
 * own columns in the read, the rows they relate to read by id after it
 * without a join (RelatedIdsRead) - against the read that joined every
 * relation, as the delete made it before. The same records, the same
 * columns, the same related records: those deleted, or not there, left
 * out as the joins left them out. And a delete that reads so: no
 * statement joins a relation, and the audit log is given each row as the
 * joins gave it.
 *
 * Opt in with RUN_POSTGRES_RELATED_IDS_READ_TESTS=true against a migrated
 * database (the tables are copied from its public schema into one of this
 * suite's own, dropped afterwards):
 *
 *   RUN_POSTGRES_RELATED_IDS_READ_TESTS=true \
 *   RELATED_IDS_READ_TEST_DATABASE_HOST=127.0.0.1 \
 *   RELATED_IDS_READ_TEST_DATABASE_PORT=5400 \
 *   DATABASE_USERNAME=postgres DATABASE_PASSWORD=... \
 *   npx jest --runInBand Tests/Server/Infrastructure/Postgres/RelatedIdsReadPostgres.test.ts
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_RELATED_IDS_READ_TESTS"] === "true"
    ? describe
    : describe.skip;

type Row = Record<string, unknown>;
type ModelType = { new (): BaseModel };

describePostgres(
  "an audited delete's read of its rows, on Postgres (#12187)",
  () => {
    const schema: string = `related_ids_read_${ObjectID.generate().toString().split("-").join("")}`;
    let database: DataSource;
    let sequence: number = 0;
    const recorded: Array<string> = [];
    let isRecording: boolean = false;

    const projectId: string = ObjectID.generate().toString();
    const batchProjectId: string = ObjectID.generate().toString();

    // The rows the tests look at, by name.
    const ids: Record<string, string> = {};

    function nextId(): string {
      return ObjectID.generate().toString();
    }

    const columnsByTable: Map<
      string,
      Array<{
        column_name: string;
        data_type: string;
        udt_name: string;
        character_maximum_length: number | null;
      }>
    > = new Map();

    // A row of `table` with every column that must have a value given one.
    async function fill(table: string, row: Row): Promise<Row> {
      if (!columnsByTable.has(table)) {
        columnsByTable.set(
          table,
          await database.query(
            `SELECT column_name, data_type, udt_name, character_maximum_length
           FROM information_schema.columns
           WHERE table_schema = $1 AND table_name = $2
           AND is_nullable = 'NO' AND column_default IS NULL`,
            [schema, table],
          ),
        );
      }

      const filled: Row = {};

      for (const column of columnsByTable.get(table)!) {
        if (column.data_type === "uuid") {
          filled[column.column_name] = nextId();
        } else if (
          column.data_type === "character varying" ||
          column.data_type === "text"
        ) {
          sequence++;
          filled[column.column_name] = `v${sequence}`.slice(
            0,
            column.character_maximum_length || 100,
          );
        } else if (
          [
            "integer",
            "bigint",
            "numeric",
            "smallint",
            "double precision",
          ].includes(column.data_type)
        ) {
          filled[column.column_name] = 0;
        } else if (column.data_type === "boolean") {
          filled[column.column_name] = false;
        } else if (column.data_type.startsWith("timestamp")) {
          filled[column.column_name] = new Date();
        } else if (
          column.data_type === "jsonb" ||
          column.data_type === "json"
        ) {
          filled[column.column_name] = "{}";
        } else if (column.data_type === "USER-DEFINED") {
          const values: Array<{ value: string }> = await database.query(
            `SELECT unnest(enum_range(NULL::"${schema}"."${column.udt_name}"))::text AS value`,
          );
          filled[column.column_name] = values[0]?.value;
        }
      }

      return { ...filled, _id: nextId(), version: 1, ...row };
    }

    async function insert(table: string, rows: Array<Row>): Promise<void> {
      for (const row of rows) {
        const columns: Array<string> = Object.keys(row);

        await database.query(
          `INSERT INTO "${schema}"."${table}" (${columns
            .map((column: string) => {
              return `"${column}"`;
            })
            .join(", ")}) VALUES (${columns
            .map((_column: string, index: number) => {
              return `$${index + 1}`;
            })
            .join(", ")})`,
          columns.map((column: string) => {
            return row[column];
          }),
        );
      }
    }

    // A row of `table`, with a name and a slug where it has them; its id kept as `name`.
    async function add(
      table: string,
      name: string,
      row: Row = {},
    ): Promise<string> {
      const metadata: ReturnType<DataSource["getMetadata"]> =
        database.getMetadata(table);
      const filled: Row = await fill(table, {
        ...(metadata.findColumnWithPropertyName("projectId")
          ? { projectId: projectId }
          : {}),
        ...(metadata.findColumnWithPropertyName("name") ? { name: name } : {}),
        ...(metadata.findColumnWithPropertyName("slug")
          ? { slug: `${name}-${nextId()}` }
          : {}),
        ...row,
      });

      await insert(table, [filled]);
      ids[name] = filled["_id"] as string;

      return filled["_id"] as string;
    }

    async function link(
      Model: ModelType,
      list: string,
      ownerId: string,
      relatedIds: Array<string>,
    ): Promise<void> {
      const relation: RelationMetadata = database
        .getMetadata(Model)
        .findRelationWithPropertyPath(list)!;

      await insert(
        relation.junctionEntityMetadata!.tableName,
        relatedIds.map((relatedId: string) => {
          return {
            [relation.joinColumns[0]!.databaseName]: ownerId,
            [relation.inverseJoinColumns[0]!.databaseName]: relatedId,
          };
        }),
      );
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host: process.env["RELATED_IDS_READ_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["RELATED_IDS_READ_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["RELATED_IDS_READ_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      // Each model's table, and the tables of every relation it has.
      const tables: Set<string> = new Set<string>(["Project"]);

      for (const Model of [Monitor, Incident] as Array<ModelType>) {
        tables.add(database.getMetadata(Model).tableName);

        for (const relation of database.getMetadata(Model).relations) {
          tables.add(relation.inverseEntityMetadata.tableName);

          if (relation.junctionEntityMetadata) {
            tables.add(relation.junctionEntityMetadata.tableName);
          }
        }
      }

      for (const table of tables) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      for (const id of [projectId, batchProjectId]) {
        await insert("Project", [
          await fill("Project", { _id: id, name: `P ${id}`, slug: id }),
        ]);
      }

      const deletedAt: Date = new Date();

      await add("User", "user");
      await add("MonitorStatus", "status");
      await add("MonitorStatus", "deletedStatus", { deletedAt });
      await add("Label", "label1");
      await add("Label", "label2");
      await add("Label", "deletedLabel", { deletedAt });
      await add("Service", "service");
      await add("Host", "host");

      // A monitor with something in its lists, a deleted related record among them.
      await add("Monitor", "monitorA", {
        currentMonitorStatusId: ids["status"],
        createdByUserId: ids["user"],
      });
      // Its status deleted; nothing in its lists.
      await add("Monitor", "monitorB", {
        currentMonitorStatusId: ids["deletedStatus"],
      });
      // A deleted monitor: no read reads it.
      await add("Monitor", "deletedMonitor", { deletedAt });
      // Its status not there at all.
      await add("Monitor", "monitorC", { currentMonitorStatusId: nextId() });

      await link(Monitor, "labels", ids["monitorA"]!, [
        ids["label1"]!,
        ids["label2"]!,
        ids["deletedLabel"]!,
      ]);
      await link(Monitor, "services", ids["monitorA"]!, [ids["service"]!]);
      await link(Monitor, "hosts", ids["monitorC"]!, [ids["host"]!]);
      await link(Monitor, "dependsOnMonitors", ids["monitorA"]!, [
        ids["monitorB"]!,
        ids["deletedMonitor"]!,
      ]);
      await link(Monitor, "labels", ids["monitorC"]!, [ids["label2"]!]);

      await add("IncidentState", "state");
      await add("IncidentState", "deletedState", { deletedAt });
      await add("IncidentSeverity", "severity");

      await add("Incident", "incidentA", {
        currentIncidentStateId: ids["state"],
        incidentSeverityId: ids["severity"],
        createdByUserId: ids["user"],
      });
      await add("Incident", "incidentB", {
        currentIncidentStateId: ids["deletedState"],
        incidentSeverityId: ids["severity"],
      });

      await link(Incident, "monitors", ids["incidentA"]!, [
        ids["monitorA"]!,
        ids["monitorB"]!,
        ids["deletedMonitor"]!,
      ]);
      await link(Incident, "labels", ids["incidentA"]!, [
        ids["label1"]!,
        ids["deletedLabel"]!,
      ]);
      await link(Incident, "hosts", ids["incidentB"]!, [ids["host"]!]);

      // A project of 30 monitors, each with two labels and one service.
      for (let index: number = 0; index < 30; index++) {
        const id: string = await add("Monitor", `batch${index}`, {
          projectId: batchProjectId,
          currentMonitorStatusId: ids["status"],
        });

        await link(Monitor, "labels", id, [ids["label1"]!, ids["label2"]!]);
        await link(Monitor, "services", id, [ids["service"]!]);
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      jest.spyOn(PostgresAppInstance, "hasReadReplica").mockReturnValue(false);
      jest.spyOn(WorkflowListeners, "isAnyListening").mockResolvedValue(false);

      const originalQuery: PostgresQueryRunner["query"] =
        PostgresQueryRunner.prototype.query;

      jest
        .spyOn(PostgresQueryRunner.prototype, "query")
        .mockImplementation(function (
          this: PostgresQueryRunner,
          ...args: Parameters<PostgresQueryRunner["query"]>
        ): ReturnType<PostgresQueryRunner["query"]> {
          if (isRecording) {
            recorded.push(String(args[0]));
          }

          return originalQuery.apply(this, args);
        } as PostgresQueryRunner["query"]);
    }, 300000);

    afterEach(() => {
      isRecording = false;
    });

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    async function statementsOf(
      run: () => Promise<void>,
    ): Promise<Array<string>> {
      recorded.length = 0;
      isRecording = true;

      try {
        await run();
      } finally {
        isRecording = false;
      }

      return [...recorded];
    }

    type Readable = {
      _findBy: (findBy: Row) => Promise<Array<BaseModel>>;
      addAuditSnapshotColumnsToDeleteSelect: (select: Row) => RelatedIdsPlan;
    };

    // The read an audited delete made before: every column, every relation joined.
    async function readJoined(
      Model: ModelType,
      query: Row,
    ): Promise<Array<BaseModel>> {
      const service: Readable = new DatabaseService<BaseModel>(
        Model,
      ) as unknown as Readable;
      const select: Row = {};

      for (const column of new Model().getTableColumns().columns) {
        select[column] = true;
      }

      return await service._findBy({
        query,
        select,
        skip: 0,
        limit: 10000,
        props: { isRoot: true, ignoreHooks: true },
      });
    }

    // The read an audited delete makes: its own columns, its relations by id.
    async function readById(
      Model: ModelType,
      query: Row,
    ): Promise<Array<BaseModel>> {
      const service: Readable = new DatabaseService<BaseModel>(
        Model,
      ) as unknown as Readable;
      const select: Row = {};
      const plan: RelatedIdsPlan =
        service.addAuditSnapshotColumnsToDeleteSelect(select);
      const records: Array<BaseModel> = await service._findBy({
        query,
        select,
        skip: 0,
        limit: 10000,
        props: { isRoot: true, ignoreHooks: true },
      });

      await RelatedIdsRead.read({
        manager: database.manager,
        metadata: database.getMetadata(Model),
        records: records,
        plan: plan,
        withDeleted: false,
      });

      return records;
    }

    // A related record as compared: its model and the columns it holds.
    function relatedOf(value: BaseModel): Row {
      return {
        model: value.constructor.name,
        _id: value._id,
        holds: Object.keys(value)
          .filter((key: string) => {
            return (value as unknown as Row)[key] !== undefined;
          })
          .sort(),
      };
    }

    function valueOf(value: unknown): unknown {
      if (value instanceof ObjectID) {
        return `ObjectID:${value.toString()}`;
      }

      if (value instanceof Date) {
        return `Date:${value.toISOString()}`;
      }

      return value;
    }

    // A record as compared: every column of its model, relations by what they hold.
    function compared(Model: ModelType, record: BaseModel): Row {
      const model: BaseModel = new Model();
      const row: Row = {};

      for (const column of model.getTableColumns().columns) {
        const value: unknown = (record as unknown as Row)[column];

        if (!model.isEntityColumn(column)) {
          row[column] = valueOf(value);
        } else if (Array.isArray(value)) {
          row[column] = (value as Array<BaseModel>)
            .map(relatedOf)
            .sort((a: Row, b: Row) => {
              return String(a["_id"]).localeCompare(String(b["_id"]));
            });
        } else if (value && typeof value === "object") {
          row[column] = relatedOf(value as BaseModel);
        } else {
          row[column] = value === null ? null : `(${typeof value})`;
        }
      }

      return row;
    }

    function comparedAll(
      Model: ModelType,
      records: Array<BaseModel>,
    ): Array<Row> {
      return records
        .map((record: BaseModel) => {
          return compared(Model, record);
        })
        .sort((a: Row, b: Row) => {
          return String(a["_id"]).localeCompare(String(b["_id"]));
        });
    }

    function idsOf(value: unknown): Array<string> {
      return ((value as Array<BaseModel>) || [])
        .map((related: BaseModel) => {
          return String(related._id);
        })
        .sort();
    }

    function find(records: Array<BaseModel>, name: string): BaseModel {
      return records.find((record: BaseModel) => {
        return record._id === ids[name];
      })!;
    }

    test("a project's monitors: every record, column and related record the joins gave, the deleted ones left out as they left them out", async () => {
      const joined: Array<BaseModel> = await readJoined(Monitor, { projectId });
      const byId: Array<BaseModel> = await readById(Monitor, { projectId });

      expect(comparedAll(Monitor, byId)).toEqual(comparedAll(Monitor, joined));

      // What the rows above hold, so that the comparison has something to compare.
      expect(byId).toHaveLength(3);

      const monitorA: Monitor = find(byId, "monitorA") as Monitor;
      const monitorB: Monitor = find(byId, "monitorB") as Monitor;
      const monitorC: Monitor = find(byId, "monitorC") as Monitor;

      expect(idsOf(monitorA.labels)).toEqual(
        [ids["label1"]!, ids["label2"]!].sort(),
      );
      expect(idsOf(monitorA.dependsOnMonitors)).toEqual([ids["monitorB"]!]);
      expect(idsOf(monitorA.services)).toEqual([ids["service"]!]);
      expect(monitorA.currentMonitorStatus!._id).toBe(ids["status"]);
      expect(monitorA.createdByUser!._id).toBe(ids["user"]);
      expect(monitorA.project!._id).toBe(projectId);
      expect(monitorA.hosts).toEqual([]);

      expect(monitorB.currentMonitorStatus).toBeNull();
      expect(monitorB.createdByUser).toBeNull();
      expect(monitorB.labels).toEqual([]);

      expect(monitorC.currentMonitorStatus).toBeNull();
      expect(idsOf(monitorC.hosts)).toEqual([ids["host"]!]);
      expect(idsOf(monitorC.labels)).toEqual([ids["label2"]!]);
    });

    test("a project's incidents: the same, for a model with more lists", async () => {
      const joined: Array<BaseModel> = await readJoined(Incident, {
        projectId,
      });
      const byId: Array<BaseModel> = await readById(Incident, { projectId });

      expect(comparedAll(Incident, byId)).toEqual(
        comparedAll(Incident, joined),
      );
      expect(byId).toHaveLength(2);

      const incidentA: Incident = find(byId, "incidentA") as Incident;
      const incidentB: Incident = find(byId, "incidentB") as Incident;

      expect(idsOf(incidentA.monitors)).toEqual(
        [ids["monitorA"]!, ids["monitorB"]!].sort(),
      );
      expect(idsOf(incidentA.labels)).toEqual([ids["label1"]!]);
      expect(incidentA.currentIncidentState!._id).toBe(ids["state"]);
      expect(incidentA.incidentSeverity!._id).toBe(ids["severity"]);
      expect(incidentB.currentIncidentState).toBeNull();
      expect(idsOf(incidentB.hosts)).toEqual([ids["host"]!]);
    });

    test("the read joins nothing: its own columns, then two statements, of join tables and primary keys", async () => {
      const joinedStatements: Array<string> = await statementsOf(async () => {
        await readJoined(Monitor, { _id: ids["monitorA"] });
      });
      const byIdStatements: Array<string> = await statementsOf(async () => {
        await readById(Monitor, { _id: ids["monitorA"] });
      });

      // Before: the read itself joined each to-one relation.
      expect(
        joinedStatements.some((sql: string) => {
          return sql.includes(`"Monitor__Monitor_project"`);
        }),
      ).toBe(true);

      expect(byIdStatements).toHaveLength(3);
      for (const sql of byIdStatements) {
        expect(sql).not.toContain("JOIN");
      }
      expect(byIdStatements[1]).toContain(`AS "list"`);
      expect(byIdStatements[2]).toContain(`AS "target"`);
    });

    test("deleting a monitor: no statement joins one of its relations, and the audit log is given the monitor as the joins gave it", async () => {
      const recordDelete: ReturnType<typeof jest.spyOn> = jest
        .spyOn(AuditLogService, "recordDelete")
        .mockResolvedValue(undefined as never);
      recordDelete.mockClear();
      const before: Array<BaseModel> = await readJoined(Monitor, {
        _id: ids["monitorA"],
      });

      const statements: Array<string> = await statementsOf(async () => {
        await new DatabaseService<Monitor>(Monitor).deleteOneById({
          id: new ObjectID(ids["monitorA"]!),
          props: { isRoot: true },
        });
      });

      for (const sql of statements) {
        expect(sql).not.toContain(`"Monitor__Monitor_`);
      }

      expect(recordDelete).toHaveBeenCalledTimes(1);

      const deletedItem: BaseModel = (
        recordDelete.mock.calls[0]![0] as { deletedItem: BaseModel }
      ).deletedItem;

      expect(compared(Monitor, deletedItem)).toEqual(
        compared(Monitor, before[0]!),
      );

      // The entry's columns: its own, and the ids of the records it relates to.
      expect((deletedItem as Monitor).name).toBe("monitorA");
      expect(idsOf((deletedItem as Monitor).labels)).toEqual(
        [ids["label1"]!, ids["label2"]!].sort(),
      );
      expect(idsOf((deletedItem as Monitor).services)).toEqual([
        ids["service"]!,
      ]);

      const left: Array<{ count: string }> = await database.query(
        `SELECT COUNT(*)::text AS "count" FROM "${schema}"."Monitor" WHERE "_id" = $1`,
        [ids["monitorA"]],
      );
      expect(left[0]!.count).toBe("0");
    });

    test("deleting a project's monitors: each in the audit log as the joins gave it", async () => {
      const recordDelete: ReturnType<typeof jest.spyOn> = jest
        .spyOn(AuditLogService, "recordDelete")
        .mockResolvedValue(undefined as never);
      recordDelete.mockClear();
      const before: Array<BaseModel> = await readJoined(Monitor, {
        projectId: batchProjectId,
      });

      expect(before).toHaveLength(30);

      const deleted: number = await new DatabaseService<Monitor>(
        Monitor,
      ).deleteBy({
        query: { projectId: new ObjectID(batchProjectId) },
        limit: 1000,
        skip: 0,
        props: { isRoot: true },
      });

      expect(deleted).toBe(30);
      expect(recordDelete).toHaveBeenCalledTimes(30);
      expect(
        comparedAll(
          Monitor,
          recordDelete.mock.calls.map((call: Array<unknown>) => {
            return (call[0] as { deletedItem: BaseModel }).deletedItem;
          }),
        ),
      ).toEqual(comparedAll(Monitor, before));
    });
  },
);

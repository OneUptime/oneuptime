import Entities from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AuditLogService from "../../../Server/Services/AuditLogService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentInternalNoteService from "../../../Server/Services/IncidentInternalNoteService";
import IncidentPublicNoteService from "../../../Server/Services/IncidentPublicNoteService";
import IncidentService from "../../../Server/Services/IncidentService";
import MutableMetricService from "../../../Server/Services/MutableMetricService";
import MeasurementMetricWriter from "../../../Server/Utils/Measurement/MeasurementMetricWriter";
import ProjectUsageCache from "../../../Server/Utils/ProjectProducts/ProjectUsageCache";
import StatusPageOverviewCache from "../../../Server/Utils/StatusPage/StatusPageOverviewCache";
import WorkflowListeners from "../../../Server/Utils/Workflow/WorkflowListeners";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../Utils/API";
import { getJestSpyOn } from "../../Spy";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, Logger, QueryRunner } from "typeorm";

jest.mock("../../../Server/Utils/Logger");

/*
 * A DELETE ASKS ONCE, BEFORE ITS DELETE, WHICH OF ITS ROWS A WORKFLOW MAY
 * HEAR GO - ON A MIGRATED POSTGRES (#12195).
 *
 * Each deleted row's On Delete asked for itself whether a workflow of its
 * project listened and, when one did, whether the row was a private incident,
 * alert or episode or part of one - once the DELETE was done. The rows were
 * gone by then: a private incident, or a note of one, read as nothing, not
 * private, and its On Delete went to the project's workflows. Now a delete
 * asks once for all its rows, before its DELETE
 * (DatabaseService.getWorkflowEventsOfRows), and a service's own
 * onTriggerWorkflow - a public note's - hands the answer on.
 *
 * Through the production services' deleteBy, with their own hooks left out
 * (ignoreHooks) and the workflow service, live updates, the audit log,
 * ClickHouse and Redis stubbed; a workflow of the project listens to every
 * delete (WorkflowListeners, counted). For an incident's internal notes, its
 * public notes and incidents themselves, of a public and a private incident:
 *
 *   - one lookup of the project's listeners, and one read of which rows are
 *     private - two statements for a note (its rows, then their incidents),
 *     one for an incident - made before the DELETE;
 *   - an On Delete posted for each row of the public incident, and none for
 *     the private one's.
 *
 * Opt in with RUN_POSTGRES_DELETE_WORKFLOW_EVENTS_TESTS=true against a
 * database the registered migrations have been applied to
 * (DELETE_WORKFLOW_EVENTS_TEST_DATABASE_HOST, _PORT, _NAME;
 * DATABASE_USERNAME / DATABASE_PASSWORD). The tables it deletes from are
 * copied from public into a schema of its own (LIKE ... INCLUDING ALL, no
 * foreign keys), every row is synthetic, and the schema is dropped
 * afterwards. CI runs it in .github/workflows/postgres-schema-drift.yaml.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_DELETE_WORKFLOW_EVENTS_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.setTimeout(10 * 60 * 1000);

// The tables the deletes here write; every other table is read from public.
const TABLES: Array<string> = [
  "Incident",
  "IncidentInternalNote",
  "IncidentPublicNote",
];

// Statements that open, close or name a transaction, not kept.
const TRANSACTION_CONTROL: RegExp =
  /^\s*(START TRANSACTION|BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE SAVEPOINT|SET )/i;

// Every statement the DataSource runs while keeping is on, and any Postgres rejects.
class StatementLog implements Logger {
  public statements: Array<string> = [];
  public failures: Array<string> = [];
  public isKeeping: boolean = false;

  public logQuery(
    query: string,
    _parameters?: Array<unknown>,
    _queryRunner?: QueryRunner,
  ): void {
    if (this.isKeeping && !TRANSACTION_CONTROL.test(query)) {
      this.statements.push(query);
    }
  }

  public logQueryError(error: string | Error, query: string): void {
    this.failures.push(
      `${error instanceof Error ? error.message : error} in: ${query}`,
    );
  }

  public logQuerySlow(): void {}
  public logSchemaBuild(): void {}
  public logMigration(): void {}
  public log(): void {}
}

type AnyService = DatabaseService<BaseModel>;

// A read of which rows are private: which rows, and the statements it made.
interface PrivacyRead {
  ids: Array<string>;
  from: number;
  to: number;
}

interface Family {
  name: string;
  table: string;
  service: AnyService;
  // The statements of one read of which of its rows are private.
  privacyStatements: number;
}

describePostgres(
  "a delete asks once, before its DELETE, which rows a workflow may hear go, on a migrated Postgres (#12195)",
  () => {
    const schema: string = `delete_workflow_events_${Date.now()}`;
    const statementLog: StatementLog = new StatementLog();
    let database: DataSource;

    const projectId: ObjectID = ObjectID.generate();
    const publicIncidentId: string = ObjectID.generate().toString();
    const privateIncidentId: string = ObjectID.generate().toString();

    // Each table's rows: of the public incident, and of the private one.
    let rowsOf: Record<
      string,
      { public: Array<string>; private: Array<string> }
    > = {};

    const FAMILIES: Array<Family> = [
      {
        name: "an incident's internal notes",
        table: "IncidentInternalNote",
        service: IncidentInternalNoteService as unknown as AnyService,
        privacyStatements: 2,
      },
      {
        name: "an incident's public notes (a service with its own onTriggerWorkflow)",
        table: "IncidentPublicNote",
        service: IncidentPublicNoteService as unknown as AnyService,
        privacyStatements: 2,
      },
      {
        name: "incidents themselves",
        table: "Incident",
        service: IncidentService as unknown as AnyService,
        privacyStatements: 1,
      },
    ];

    const insert: (
      table: string,
      row: Record<string, unknown>,
    ) => Promise<string> = async (
      table: string,
      row: Record<string, unknown>,
    ): Promise<string> => {
      const record: Record<string, unknown> = {
        _id: ObjectID.generate().toString(),
        projectId: projectId.toString(),
        version: 1,
        ...row,
      };
      const columns: Array<string> = Object.keys(record);

      await database.query(
        `INSERT INTO "${schema}"."${table}" (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES (${columns
          .map((_column: string, index: number): string => {
            return `$${index + 1}`;
          })
          .join(", ")})`,
        columns.map((column: string): unknown => {
          return record[column];
        }),
      );

      return record["_id"] as string;
    };

    // A public and a private incident, each with three of each kind of note.
    const seed: () => Promise<void> = async (): Promise<void> => {
      for (const table of TABLES) {
        await database.query(`DELETE FROM "${schema}"."${table}"`);
      }

      rowsOf = {
        Incident: { public: [publicIncidentId], private: [privateIncidentId] },
        IncidentInternalNote: { public: [], private: [] },
        IncidentPublicNote: { public: [], private: [] },
      };

      await insert("Incident", {
        _id: publicIncidentId,
        title: "Checkout is slow",
        slug: `checkout-${publicIncidentId}`,
        currentIncidentStateId: ObjectID.generate().toString(),
        incidentSeverityId: ObjectID.generate().toString(),
        isPrivate: false,
      });
      await insert("Incident", {
        _id: privateIncidentId,
        title: "Payroll export is leaking salaries",
        slug: `payroll-${privateIncidentId}`,
        currentIncidentStateId: ObjectID.generate().toString(),
        incidentSeverityId: ObjectID.generate().toString(),
        isPrivate: true,
      });

      for (const table of ["IncidentInternalNote", "IncidentPublicNote"]) {
        for (let index: number = 0; index < 3; index++) {
          rowsOf[table]!.public.push(
            await insert(table, {
              incidentId: publicIncidentId,
              note: `Rolled back the deploy (${index}).`,
            }),
          );
          rowsOf[table]!.private.push(
            await insert(table, {
              incidentId: privateIncidentId,
              note: `The export ran from a contractor's laptop (${index}).`,
            }),
          );
        }
      }
    };

    // The On Delete events posted: "<table route> <id>".
    let posted: Array<string> = [];
    const privacyReads: Array<PrivacyRead> = [];

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["DELETE_WORKFLOW_EVENTS_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["DELETE_WORKFLOW_EVENTS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["DELETE_WORKFLOW_EVENTS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        // No schema of its own: table names stay unqualified, so the copies are found first.
        synchronize: false,
        logging: ["query", "error"],
        logger: statementLog,
        extra: { options: `-c search_path=${schema},public`, max: 5 },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }
    }, 600000);

    afterAll(async () => {
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    }, 120000);

    beforeEach(async () => {
      getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
        database,
      );

      // Live updates, the audit log, ClickHouse and Redis run elsewhere.
      getJestSpyOn(
        DatabaseService.prototype,
        "onTriggerRealtime",
      ).mockResolvedValue(undefined as never);
      getJestSpyOn(AuditLogService, "recordDelete").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(
        MutableMetricService,
        "tombstoneEntityMetrics",
      ).mockResolvedValue(undefined as never);
      getJestSpyOn(MeasurementMetricWriter, "tombstoneAll").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(StatusPageOverviewCache, "forgetProjects").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(ProjectUsageCache, "afterDelete").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(GlobalCache, "getJSONObject").mockResolvedValue(
        null as never,
      );
      getJestSpyOn(GlobalCache, "setJSON").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(GlobalCache, "deleteKey").mockResolvedValue(
        undefined as never,
      );

      // A workflow of the project listens to every delete.
      getJestSpyOn(WorkflowListeners, "isAnyListening").mockResolvedValue(
        true as never,
      );

      // The workflow service: what is posted to it.
      posted = [];
      getJestSpyOn(API, "post").mockImplementation((async (options: {
        url: { route: { toString: () => string } };
        data: { data: { _id: string } };
      }) => {
        const route: Array<string> = options.url.route
          .toString()
          .split("/")
          .filter((segment: string): boolean => {
            return segment.length > 0;
          });

        posted.push(`${route.slice(-2).join(" ")} ${options.data.data._id}`);

        return {};
      }) as never);

      // Each read of which rows are private, and the statements it made, as before.
      privacyReads.length = 0;

      for (const family of FAMILIES) {
        getJestSpyOn(family.service, "onTriggerRealtime").mockResolvedValue(
          undefined as never,
        );

        const read: (ids: Array<ObjectID>) => Promise<Set<string>> =
          family.service.getPrivateRecordIds.bind(family.service);

        getJestSpyOn(family.service, "getPrivateRecordIds").mockImplementation(
          (async (ids: Array<ObjectID>): Promise<Set<string>> => {
            const from: number = statementLog.statements.length;

            try {
              return await read(ids);
            } finally {
              privacyReads.push({
                ids: ids
                  .map((id: ObjectID): string => {
                    return id.toString();
                  })
                  .sort(),
                from: from,
                to: statementLog.statements.length,
              });
            }
          }) as never,
        );
      }

      statementLog.failures = [];
      statementLog.statements = [];
      await seed();
    });

    afterEach(() => {
      jest.restoreAllMocks();
      statementLog.isKeeping = false;

      // A statement Postgres rejected fails the test, caught or not.
      expect(statementLog.failures).toEqual([]);
    });

    test.each(
      FAMILIES.map((family: Family): [string, Family] => {
        return [family.name, family];
      }),
    )(
      "%s: one lookup and one read of which rows are private, before the DELETE; no On Delete for the private incident's",
      async (_name: string, family: Family) => {
        const route: string = family.table
          .replace(/([a-z])([A-Z])/g, "$1-$2")
          .toLowerCase();
        const rows: { public: Array<string>; private: Array<string> } =
          rowsOf[family.table]!;
        const all: Array<string> = [...rows.public, ...rows.private].sort();

        statementLog.isKeeping = true;

        const deleted: number = await family.service.deleteBy({
          query: { projectId: projectId } as never,
          limit: LIMIT_MAX,
          skip: 0,
          props: { isRoot: true, tenantId: projectId, ignoreHooks: true },
        });

        statementLog.isKeeping = false;

        // Every row is gone.
        expect(deleted).toBe(all.length);
        const left: Array<{ count: string }> = await database.query(
          `SELECT COUNT(*) AS count FROM "${schema}"."${family.table}"`,
        );
        expect(Number(left[0]!.count)).toBe(0);

        // One lookup of the project's listeners.
        expect(
          jest.mocked(WorkflowListeners.isAnyListening).mock.calls.length,
        ).toBe(1);

        // One read of which rows are private, of every row, before the DELETE.
        expect(
          privacyReads.map((read: PrivacyRead) => {
            return read.ids;
          }),
        ).toEqual([all]);

        const deleteAt: number = statementLog.statements.findIndex(
          (statement: string): boolean => {
            return new RegExp(`^\\s*DELETE FROM "${family.table}"`, "i").test(
              statement,
            );
          },
        );

        expect(deleteAt).toBeGreaterThanOrEqual(0);
        expect(privacyReads[0]!.to).toBeLessThanOrEqual(deleteAt);
        expect(privacyReads[0]!.to - privacyReads[0]!.from).toBe(
          family.privacyStatements,
        );

        // An On Delete for each row of the public incident, and none for the private one's.
        expect(posted.sort()).toEqual(
          rows.public
            .map((id: string): string => {
              return `${route} on-delete ${id}`;
            })
            .sort(),
        );
      },
    );

    test("one row deleted by its id: asked before its DELETE too - a private incident's note posts nothing", async () => {
      const noteId: string = rowsOf["IncidentInternalNote"]!.private[0]!;

      statementLog.isKeeping = true;

      await expect(
        IncidentInternalNoteService.deleteOneBy({
          query: { _id: noteId } as never,
          props: { isRoot: true, tenantId: projectId, ignoreHooks: true },
        }),
      ).resolves.toBe(1);

      statementLog.isKeeping = false;

      expect(
        privacyReads.map((read: PrivacyRead) => {
          return read.ids;
        }),
      ).toEqual([[noteId]]);
      expect(posted).toEqual([]);

      // And a note of the public incident posts its On Delete.
      const publicNoteId: string = rowsOf["IncidentInternalNote"]!.public[0]!;

      await expect(
        IncidentInternalNoteService.deleteOneBy({
          query: { _id: publicNoteId } as never,
          props: { isRoot: true, tenantId: projectId, ignoreHooks: true },
        }),
      ).resolves.toBe(1);

      expect(posted).toEqual([
        `incident-internal-note on-delete ${publicNoteId}`,
      ]);
    });
  },
);
